//! RouteMobile provider (`provider_key = "routemobile"`).
//!
//! Mirrors `app/providers/impl/routemobile_provider.py`: strips '+' and
//! whitespace/brackets/dashes and rewrites leading 0 / 9-digit numbers to
//! the 254 prefix (via [`crate::phone`]), then POSTs a form-urlencoded body
//! to `{server}/bulksms/bulksms`.
//!
//! Mapping onto the [`Provider`] trait: the Python provider only RAISES for
//! a missing `server` config (→ `Err(ProviderError::Transport)`); every
//! other outcome — code `1701`, any other return code, even connect/timeout
//! failures (caught `httpx.RequestError` inside) — RETURNS normally carrying
//! the provider-reported status/error. The dispatch layer then forces 200 on
//! `Ok` (the known Python quirk) and persists `response` +
//! `delivery_error_message`. Python also stamps `submitted_on_date` and
//! `type = "DEFAULT_TYPE"` on the row — row persistence is the dispatch
//! layer's job, not this file's.

use chrono::Utc;

use crate::{
    models::{OutboundMessage, SmsBridgeWithConfigs},
    phone::normalize_phone,
    providers::{Provider, ProviderContext, ProviderError, ProviderSendResult},
};

pub struct RouteMobileProvider {
    pub ctx: ProviderContext,
}

impl RouteMobileProvider {
    pub fn new(ctx: ProviderContext) -> Self {
        Self { ctx }
    }
}

/// Exact `_STATUS_MESSAGES` table from `routemobile_provider.py`
/// (strings copied verbatim).
fn status_message(code: &str) -> &'static str {
    match code {
        "1701" => "1701 : Message Submitted Successfully",
        "1702" => "1702 : Invalid URL Error",
        "1703" => "1703 : Invalid value in username or password field",
        "1704" => "1704 : Invalid value in 'type' field",
        "1705" => "1705 : Invalid Message",
        "1706" => "1706 : Invalid Destination",
        "1707" => "1707 : Invalid Source (Sender)",
        "1708" => "1708 : Invalid value for 'dlr' field",
        "1709" => "1709 : User validation failed",
        "1710" => "1710 : Internal Error",
        "1025" => "1025 : Insufficient Credit",
        "0000" => "0000 : error, internet connection or configuration issue",
        "1026" => "1026 : Main Account Issue",
        _ => "Unknown error",
    }
}

/// Python `value[:4]` (character slice).
fn truncate4(value: &str) -> &str {
    match value.char_indices().nth(4) {
        Some((idx, _)) => &value[..idx],
        None => value,
    }
}

/// `quote_plus`-compatible encoder matching `urllib.parse.urlencode`:
/// alphanumerics and `_.-~` pass through, space becomes `+`, everything
/// else becomes `%XX` (uppercase hex).
fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.as_bytes() {
        match b {
            b'0'..=b'9'
            | b'A'..=b'Z'
            | b'a'..=b'z'
            | b'-'
            | b'_'
            | b'.'
            | b'~' => out.push(*b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn urlencode(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[async_trait::async_trait]
impl Provider for RouteMobileProvider {
    fn key(&self) -> &'static str {
        "routemobile"
    }

    async fn send_message(
        &self,
        bridge: &SmsBridgeWithConfigs,
        message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError> {
        let server = bridge.get_config_value("server").unwrap_or("");
        if server.is_empty() {
            return Err(ProviderError::Transport(
                "RouteMobile bridge missing 'server' config".to_string(),
            ));
        }
        // Python `urlencode` renders missing values as "None"; empty string
        // is the sane equivalent (see parity notes in the wave report).
        let username = bridge.get_config_value("username").unwrap_or("");
        let password = bridge.get_config_value("password").unwrap_or("");
        let msg_type = bridge.get_config_value("type").unwrap_or("");
        let dlr = bridge.get_config_value("dlr").unwrap_or("");
        let source = bridge.get_config_value("source").unwrap_or("");

        let msgtext = message.message.clone().unwrap_or_default();
        let destination = normalize_phone(&message.mobile_number, false);

        let url = format!("{}/bulksms/bulksms", server.trim_end_matches('/'));
        tracing::info!("RouteMobile URL: {url}");

        let body = urlencode(&[
            ("username", username),
            ("password", password),
            ("type", msg_type),
            ("dlr", dlr),
            ("destination", &destination),
            ("source", source),
            ("message", &msgtext),
        ]);

        // `ctx.http` already carries PROVIDER_HTTP_TIMEOUT (see
        // `ProviderContext::new`), matching `httpx.AsyncClient(HTTP_TIMEOUT)`.
        let respond = || async {
            let resp = self
                .ctx
                .http
                .post(&url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(body)
                .send()
                .await?;
            resp.text().await
        };
        let data: String = match respond().await {
            Ok(data) => data,
            Err(e) => {
                // Python catches httpx.RequestError INSIDE the provider and
                // returns normally (status forced 200 by the service layer),
                // so report it via Ok carrying the exact error text.
                tracing::error!("Error sending message to RouteMobile: {e}");
                return Ok(ProviderSendResult {
                    external_id: None,
                    response_body: None,
                    delivered_on: None,
                    delivery_status: 400,
                    delivery_error_message: Some(format!(
                        "Error connecting to RouteMobile: {e}"
                    )),
                });
            }
        };

        tracing::info!("RouteMobile response: {data}");
        let result = truncate4(&data).to_string();
        let detail = status_message(&result);
        if result == "1701" {
            tracing::info!("RouteMobile message sent successfully, status=200");
            Ok(ProviderSendResult {
                external_id: None,
                response_body: Some(data),
                delivered_on: Some(Utc::now()),
                delivery_status: 200,
                // Python keeps the success string in delivery_error_message.
                delivery_error_message: Some(detail.to_string()),
            })
        } else {
            tracing::info!("RouteMobile message failed, status=400 ({detail})");
            Ok(ProviderSendResult {
                external_id: None,
                response_body: Some(data),
                delivered_on: None,
                delivery_status: 400,
                delivery_error_message: Some(detail.to_string()),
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
    fn truncate_matches_python_slice() {
        assert_eq!(truncate4("1701|XYZ"), "1701");
        assert_eq!(truncate4("170"), "170");
        assert_eq!(truncate4(""), "");
        // Character (not byte) slicing, like Python.
        assert_eq!(truncate4("ééééé"), "éééé");
    }

    #[test]
    fn status_table_strings_verbatim() {
        assert_eq!(
            status_message("1701"),
            "1701 : Message Submitted Successfully"
        );
        assert_eq!(status_message("1702"), "1702 : Invalid URL Error");
        assert_eq!(
            status_message("1703"),
            "1703 : Invalid value in username or password field"
        );
        assert_eq!(
            status_message("1704"),
            "1704 : Invalid value in 'type' field"
        );
        assert_eq!(status_message("1705"), "1705 : Invalid Message");
        assert_eq!(status_message("1706"), "1706 : Invalid Destination");
        assert_eq!(status_message("1707"), "1707 : Invalid Source (Sender)");
        assert_eq!(
            status_message("1708"),
            "1708 : Invalid value for 'dlr' field"
        );
        assert_eq!(status_message("1709"), "1709 : User validation failed");
        assert_eq!(status_message("1710"), "1710 : Internal Error");
        assert_eq!(status_message("1025"), "1025 : Insufficient Credit");
        assert_eq!(
            status_message("0000"),
            "0000 : error, internet connection or configuration issue"
        );
        assert_eq!(status_message("1026"), "1026 : Main Account Issue");
        assert_eq!(status_message("9999"), "Unknown error");
    }

    #[test]
    fn urlencode_matches_urllib_quote_plus() {
        assert_eq!(
            urlencode(&[("message", "hello world"), ("destination", "254722000000")]),
            "message=hello+world&destination=254722000000"
        );
        assert_eq!(urlencode(&[("a", "x&y=z")]), "a=x%26y%3Dz");
    }
}
