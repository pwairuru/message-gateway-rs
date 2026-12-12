//! Shared provider types, `Provider` trait and registry.
//!
//! Mirrors `app/providers/provider.py` (`send_message`, `send_email`,
//! `update_status_by_message_id`) and `provider_factory.py` (lookup by
//! `provider_key`).
//!
//! Wave-2 agents: implement the four backends in
//! `dummy.rs`, `routemobile.rs`, `generic.rs`, `textsms.rs` — no changes to
//! this file or to the registry keys are needed.

use std::{collections::HashMap, sync::Arc, time::Duration};

use crate::models::{OutboundMessage, SmsBridgeWithConfigs};

pub mod dummy;
pub mod generic;
pub mod routemobile;
pub mod textsms;

/// Outcome of one provider send, persisted back onto the outbound row.
///
/// Python quirk (mirrored here): providers report their status/error by
/// RETURNING normally (like Python `send_message` setting
/// `delivery_status`/`delivery_error_message` on the row object and
/// returning `None`). The dispatch layer (`sms_service`) then forces
/// `delivery_status = 200` on every `Ok` — exactly like
/// `sms_message_service._send` — so `Err` is reserved for cases where
/// Python RAISES (missing bridge config; unresolvable bridge/provider is
/// handled by the dispatch layer itself, not the provider).
///
/// Wave-2 logging obligation: log the provider URL via
/// `crate::masking::mask_sensitive` (never log credentials/query secrets),
/// the HTTP response code, and one line per message with the resulting
/// delivery status — mirroring `sms_message_service.py`.
#[derive(Debug, Clone)]
pub struct ProviderSendResult {
    /// Provider-side message id / receipt, stored on the row.
    pub external_id: Option<String>,
    /// Raw provider response body (truncated to 200 chars by the caller).
    pub response_body: Option<String>,
    /// Delivery receipt date reported by the provider, if any.
    pub delivered_on: Option<chrono::DateTime<chrono::Utc>>,
    /// Provider-reported gateway status (200 delivered, 100 queued,
    /// 150 sent, 400 failed) — mirrors the `delivery_status` the Python
    /// provider sets on the row. The dispatch layer forces 200 on `Ok`
    /// (Python quirk); this field exists so tests can assert the
    /// provider-reported value, like Python's `test_providers.py` does.
    pub delivery_status: i32,
    /// Provider-reported error text — mirrors `delivery_error_message`.
    /// Persisted by the dispatch layer even when the status is forced
    /// to 200 (Python keeps it too).
    pub delivery_error_message: Option<String>,
}

/// Outcome of a delivery-status poll.
#[derive(Debug, Clone)]
pub struct ProviderStatusResult {
    /// Gateway delivery status code (e.g. 100 queued, 150 sent, 200
    /// delivered, 400 failed).
    pub delivery_status: i32,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("Provider {0} not defined")]
    NotDefined(String),
    #[error("Provider request failed: {0}")]
    Transport(String),
    #[error("Provider rejected request: {0}")]
    Rejected(String),
}

#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    fn key(&self) -> &'static str;

    async fn send_message(
        &self,
        bridge: &SmsBridgeWithConfigs,
        message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError>;

    async fn send_email(
        &self,
        bridge: &SmsBridgeWithConfigs,
        message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError>;

    async fn update_status_by_message_id(
        &self,
        bridge: &SmsBridgeWithConfigs,
        external_id: &str,
        orchestrator: Option<&str>,
    ) -> Result<Option<i32>, ProviderError>;
}

/// Per-provider HTTP client bundle handed out by the registry.
#[derive(Debug, Clone)]
pub struct ProviderContext {
    pub http: reqwest::Client,
    pub timeout: Duration,
}

impl ProviderContext {
    pub fn new(timeout_secs: f64) -> Self {
        let timeout = Duration::from_secs_f64(timeout_secs.max(0.1));
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .expect("reqwest client builds");
        Self { http, timeout }
    }

    pub fn config_value<'a>(&self, bridge: &'a SmsBridgeWithConfigs, name: &str) -> Option<&'a str> {
        bridge.get_config_value(name)
    }
}

pub type ProviderHandle = Arc<dyn Provider>;

/// Registry keyed by `provider_key` — mirrors `SMSProviderFactory`.
#[derive(Clone, Default)]
pub struct ProviderRegistry {
    providers: HashMap<&'static str, ProviderHandle>,
}

impl ProviderRegistry {
    pub fn with_all_defaults(ctx: ProviderContext) -> Self {
        let mut reg = Self::default();
        reg.register(Arc::new(crate::providers::dummy::DummyProvider::new(ctx.clone())));
        reg.register(Arc::new(
            crate::providers::routemobile::RouteMobileProvider::new(ctx.clone()),
        ));
        // Generic multipart-form provider.
        reg.register(Arc::new(crate::providers::generic::GenericProvider::new(
            ctx.clone(),
        )));
        reg.register(Arc::new(
            crate::providers::textsms::TextSmsProvider::new(ctx.clone()),
        ));
        reg
    }

    pub fn register(&mut self, provider: ProviderHandle) {
        self.providers.insert(provider.key(), provider);
    }

    pub fn get(&self, key: &str) -> Option<ProviderHandle> {
        let p = self.providers.get(key).cloned();
        if p.is_none() {
            // Mirrors ProviderNotDefinedException path; no secrets involved.
            tracing::warn!(provider_key = %key, "provider not defined");
        }
        p
    }
}
