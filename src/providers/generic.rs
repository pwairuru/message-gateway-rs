//! Generic multipart-form provider (`provider_key = "generic"`).
//!
//! Mirrors `app/providers/impl/generic_provider.py`: same phone normalization
//! as RouteMobile (strip '+', leading 0 / 9-digit → 254 prefix), then POSTs
//! an exact hand-built multipart body (fixed boundary
//! `----WebKitFormBoundary7MA4YWxkTrZu0gW`, fields `phone` / `message` /
//! `cashflowSummary`) to the configured `server` URL.
//!
//! Mapping onto the [`Provider`] trait: the Python provider only RAISES for
//! a missing `server` config (→ `Err(ProviderError::Transport)`); every
//! other outcome — HTTP 200, any other HTTP status, even connect/timeout
//! failures (caught `httpx.RequestError` inside) — RETURNS normally carrying
//! the provider-reported status/error. The dispatch layer then forces 200 on
//! `Ok` (the known Python quirk) and persists `response` +
//! `delivery_error_message`. Python also stamps `submitted_on_date` and
//! `type = "DEFAULT_TYPE"` — row persistence is the dispatch layer's job,
//! not this file's.

use chrono::Utc;

use crate::{
    models::{OutboundMessage, SmsBridgeWithConfigs},
    phone::normalize_phone,
    providers::{Provider, ProviderContext, ProviderError, ProviderSendResult},
};

pub struct GenericProvider {
    pub ctx: ProviderContext,
}

impl GenericProvider {
    pub fn new(ctx: ProviderContext) -> Self {
        Self { ctx }
    }
}

/// Exact boundary from `generic_provider.py`.
pub const BOUNDARY: &str = "----WebKitFormBoundary7MA4YWxkTrZu0gW";

/// Byte-exact equivalent of `_build_multipart_body` (CRLF separators,
/// trailing `--{boundary}--` line).
fn build_multipart_body(phone: &str, msgtext: &str, cashflow_summary: &str) -> Vec<u8> {
    format!(
        "--{b}\r\n\
         Content-Disposition: form-data; name=\"phone\"\r\n\
         \r\n\
         {phone}\r\n\
         --{b}\r\n\
         Content-Disposition: form-data; name=\"message\"\r\n\
         \r\n\
         {msgtext}\r\n\
         --{b}\r\n\
         Content-Disposition: form-data; name=\"cashflowSummary\"\r\n\
         \r\n\
         {cashflow_summary}\r\n\
         --{b}--\r\n",
        b = BOUNDARY,
        phone = phone,
        msgtext = msgtext,
        cashflow_summary = cashflow_summary,
    )
    .into_bytes()
}

/// Exact equivalent of `_parse_generic_response`.
fn parse_generic_response(response: &str) -> String {
    let lower = response.to_lowercase();
    if lower.contains("success") {
        "Message submitted successfully".to_string()
    } else if lower.contains("error") {
        format!("Error in submission: {response}")
    } else {
        format!("Unknown response: {response}")
    }
}

#[async_trait::async_trait]
impl Provider for GenericProvider {
    fn key(&self) -> &'static str {
        "generic"
    }

    async fn send_message(
        &self,
        bridge: &SmsBridgeWithConfigs,
        message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError> {
        let server = bridge.get_config_value("server").unwrap_or("");
        if server.is_empty() {
            return Err(ProviderError::Transport(
                "Generic bridge missing 'server' config".to_string(),
            ));
        }
        let cashflow_summary = bridge.get_config_value("cashflowSummary").unwrap_or("");

        let msgtext = message.message.clone().unwrap_or_default();
        let destination = normalize_phone(&message.mobile_number, false);

        tracing::info!("Generic URL: {server}");
        let body = build_multipart_body(&destination, &msgtext, cashflow_summary);

        // `ctx.http` already carries PROVIDER_HTTP_TIMEOUT (see
        // `ProviderContext::new`), matching `httpx.AsyncClient(HTTP_TIMEOUT)`.
        let respond = || async {
            let resp = self
                .ctx
                .http
                .post(server)
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(body)
                .send()
                .await?;
            let status = resp.status().as_u16();
            let text = resp.text().await?;
            Ok::<(u16, String), reqwest::Error>((status, text))
        };
        let (status_code, data) = match respond().await {
            Ok(ok) => ok,
            Err(e) => {
                // Python catches httpx.RequestError INSIDE the provider and
                // returns normally (status forced 200 by the service layer).
                tracing::error!("Error sending message to Generic: {e}");
                return Ok(ProviderSendResult {
                    external_id: None,
                    response_body: None,
                    delivered_on: None,
                    delivery_status: 400,
                    delivery_error_message: Some(format!(
                        "Error connecting to Generic: {e}"
                    )),
                });
            }
        };

        tracing::info!("Generic response: {data}");
        let detail = parse_generic_response(&data);
        if status_code == 200 {
            tracing::info!("Generic message sent successfully, status=200");
            Ok(ProviderSendResult {
                external_id: None,
                response_body: Some(data),
                delivered_on: Some(Utc::now()),
                delivery_status: 200,
                // Python keeps the success string in delivery_error_message.
                delivery_error_message: Some(detail),
            })
        } else {
            tracing::info!("Generic message failed, status=400 ({detail})");
            Ok(ProviderSendResult {
                external_id: None,
                response_body: Some(data),
                delivered_on: None,
                delivery_status: 400,
                delivery_error_message: Some(detail),
            })
        }
    }

    async fn send_email(
        &self,
        _bridge: &SmsBridgeWithConfigs,
        _message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError> {
        // Python `pass` (no-op, no log).
        Ok(ProviderSendResult {
            external_id: None,
            response_body: None,
            delivered_on: None,
            delivery_status: 200,
            delivery_error_message: None,
        })
    }

    async fn update_status_by_message_id(
        &self,
        _bridge: &SmsBridgeWithConfigs,
        _external_id: &str,
        _orchestrator: Option<&str>,
    ) -> Result<Option<i32>, ProviderError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_body_byte_exact() {
        let body = build_multipart_body("254722000000", "hello", "CF1");
        // NOTE: the boundary constant itself starts with 4 dashes and
        // Python prepends "--", so on the wire each delimiter line starts
        // with 6 dashes (byte-exact parity with `_build_multipart_body`).
        let expected = concat!(
            "------WebKitFormBoundary7MA4YWxkTrZu0gW\r\n",
            "Content-Disposition: form-data; name=\"phone\"\r\n",
            "\r\n",
            "254722000000\r\n",
            "------WebKitFormBoundary7MA4YWxkTrZu0gW\r\n",
            "Content-Disposition: form-data; name=\"message\"\r\n",
            "\r\n",
            "hello\r\n",
            "------WebKitFormBoundary7MA4YWxkTrZu0gW\r\n",
            "Content-Disposition: form-data; name=\"cashflowSummary\"\r\n",
            "\r\n",
            "CF1\r\n",
            "------WebKitFormBoundary7MA4YWxkTrZu0gW--\r\n",
        );
        assert_eq!(body, expected.as_bytes());
    }

    #[test]
    fn response_parser_branches() {
        assert_eq!(
            parse_generic_response("SUCCESS id=1"),
            "Message submitted successfully"
        );
        assert_eq!(
            parse_generic_response("Submission Error: bad phone"),
            "Error in submission: Submission Error: bad phone"
        );
        assert_eq!(
            parse_generic_response("weird"),
            "Unknown response: weird"
        );
        // `success` wins over `error`, mirroring the Python if/elif order.
        assert_eq!(
            parse_generic_response("error but success"),
            "Message submitted successfully"
        );
    }
}
