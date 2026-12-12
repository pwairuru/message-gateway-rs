//! Dummy provider (`provider_key = "Dummy"`).
//!
//! Mirrors `app/providers/impl/dummy_provider.py`: keyword rules on the
//! uppercased message text (`DELIVERED` → delivered, `FAILED` → failure,
//! `PENDING` → queued, `WAITING` → sent, anything else → delivered).
//!
//! Mapping onto the [`Provider`] trait: the Python provider NEVER raises —
//! it sets `delivery_status`/`delivery_error_message` on the row and
//! returns normally, and the service layer then forces `delivery_status =
//! 200` (the known quirk). So every keyword path returns `Ok` carrying the
//! provider-reported status/error, and the dispatch layer forces 200.
//! Queued/sent states have no `delivered_on` date, so callers can tell them
//! apart from delivered rows; the numeric 100/150 codes travel in
//! [`ProviderSendResult::delivery_status`].

use chrono::Utc;

use crate::{
    models::{OutboundMessage, SmsBridgeWithConfigs},
    providers::{Provider, ProviderContext, ProviderError, ProviderSendResult},
};

pub struct DummyProvider {
    pub ctx: ProviderContext,
}

impl DummyProvider {
    pub fn new(ctx: ProviderContext) -> Self {
        Self { ctx }
    }
}

/// Classify uppercased message text → `(delivery_status, delivered)`,
/// mirroring the `if/elif` chain in `dummy_provider.py` exactly
/// (`DELIVERED` wins over `FAILED`, etc.).
fn classify(upper: &str) -> (i32, bool) {
    if upper.contains("DELIVERED") {
        (200, true)
    } else if upper.contains("FAILED") {
        (400, false)
    } else if upper.contains("PENDING") {
        (100, false)
    } else if upper.contains("WAITING") {
        (150, false)
    } else {
        (200, true)
    }
}

fn empty_result() -> ProviderSendResult {
    ProviderSendResult {
        external_id: None,
        response_body: None,
        delivered_on: None,
        delivery_status: 200,
        delivery_error_message: None,
    }
}

#[async_trait::async_trait]
impl Provider for DummyProvider {
    fn key(&self) -> &'static str {
        "Dummy"
    }

    async fn send_message(
        &self,
        _bridge: &SmsBridgeWithConfigs,
        message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError> {
        let text = message.message.clone().unwrap_or_default().to_uppercase();
        let (status, delivered) = classify(&text);
        tracing::info!("Dummy provider sent message, status={status}");
        // Python quirk: NEVER raises. FAILED (400) is reported by returning
        // normally with the error text set — the service layer then forces
        // 200 on the row. Dispatch/retry persist `delivery_error_message`.
        if status == 400 {
            return Ok(ProviderSendResult {
                delivery_status: 400,
                delivery_error_message: Some(
                    "User requested FAILURE for testing".to_string(),
                ),
                ..empty_result()
            });
        }
        let mut out = empty_result();
        out.delivery_status = status;
        if delivered {
            out.delivered_on = Some(Utc::now());
        }
        Ok(out)
    }

    async fn send_email(
        &self,
        _bridge: &SmsBridgeWithConfigs,
        _message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError> {
        tracing::info!("Dummy provider send_email called (no-op)");
        Ok(empty_result())
    }

    async fn update_status_by_message_id(
        &self,
        _bridge: &SmsBridgeWithConfigs,
        external_id: &str,
        _orchestrator: Option<&str>,
    ) -> Result<Option<i32>, ProviderError> {
        tracing::info!(
            "Dummy provider update_status_by_message_id called for {external_id} (no-op)"
        );
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{SmsBridge, SmsBridgeWithConfigs};

    fn bridge() -> SmsBridgeWithConfigs {
        SmsBridgeWithConfigs {
            bridge: SmsBridge {
                id: 1,
                tenant_id: 1,
                tenant_phone_no: "+254700000000".to_string(),
                provider_name: "Dummy".to_string(),
                country_code: "254".to_string(),
                provider_key: "Dummy".to_string(),
                description: String::new(),
                created_on: None,
                last_modified_on: None,
            },
            bridge_configurations: vec![],
        }
    }

    fn message(text: &str) -> OutboundMessage {
        OutboundMessage {
            id: 1,
            tenant_id: 1,
            external_id: None,
            internal_id: Some(1),
            submitted_on_date: None,
            delivered_on_date: None,
            delivery_status: 100,
            delivery_error_message: None,
            source_address: None,
            mobile_number: "0722000000".to_string(),
            message: Some(text.to_string()),
            email: None,
            sms_bridge_id: 1,
            response: None,
            r#type: "DEFAULT_TYPE".to_string(),
            retry_status: None,
            retry_count: 0,
            last_retry_at: None,
        }
    }

    fn provider() -> DummyProvider {
        DummyProvider::new(ProviderContext::new(10.0))
    }

    #[test]
    fn classify_keyword_order_matches_python() {
        // classify() takes already-uppercased text (send_message uppercases).
        assert_eq!(classify("PLEASE DELIVERED ASAP"), (200, true));
        assert_eq!(classify("REQUEST FAILED HERE"), (400, false));
        assert_eq!(classify("STILL PENDING"), (100, false));
        assert_eq!(classify("STILL WAITING"), (150, false));
        assert_eq!(classify("HELLO WORLD"), (200, true));
        // Python checks DELIVERED first: wins over FAILED in the same text.
        assert_eq!(classify("DELIVERED BUT ALSO FAILED"), (200, true));
    }

    #[tokio::test]
    async fn send_delivered_and_default_have_date() {
        let p = provider();
        let b = bridge();
        for text in ["job DELIVERED ok", "plain hello"] {
            let out = p.send_message(&b, &message(text)).await.unwrap();
            assert!(out.delivered_on.is_some(), "text={text}");
            assert!(out.external_id.is_none());
        }
    }

    #[tokio::test]
    async fn send_pending_waiting_ok_without_date() {
        let p = provider();
        let b = bridge();
        for (text, status) in [("txn PENDING", 100), ("txn WAITING", 150)] {
            let out = p.send_message(&b, &message(text)).await.unwrap();
            assert!(out.delivered_on.is_none(), "text={text}");
            assert_eq!(out.delivery_status, status, "text={text}");
        }
    }

    #[tokio::test]
    async fn send_failed_returns_ok_carrying_400_quirk() {
        // Python quirk: Dummy FAILED never raises; it reports 400 by
        // returning normally, and the service layer forces 200 on the row.
        let p = provider();
        let b = bridge();
        let out = p
            .send_message(&b, &message("please FAILED now"))
            .await
            .unwrap();
        assert_eq!(out.delivery_status, 400);
        assert_eq!(
            out.delivery_error_message.as_deref(),
            Some("User requested FAILURE for testing")
        );
        assert!(out.delivered_on.is_none());
    }

    #[tokio::test]
    async fn send_email_noop_and_status_none() {
        let p = provider();
        let b = bridge();
        let out = p.send_email(&b, &message("hi")).await.unwrap();
        assert!(out.delivered_on.is_none());
        let status = p
            .update_status_by_message_id(&b, "ext-1", None)
            .await
            .unwrap();
        assert!(status.is_none());
    }
}
