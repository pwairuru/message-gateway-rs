//! TextSMS provider (`provider_key = "textsms"`).
//!
//! Mirrors `app/providers/impl/textsms_provider.py`: keeps the leading '+'
//! (Java-compat, via [`crate::phone`] `keep_plus`), GETs
//! `https://{domain}/api/services/sendsms/` with urlencoded
//! `message/mobile/shortcode/partnerID/apikey`, and parses
//! `responses[0]["respose-code"]` (note the exact misspelled key from the
//! Python original). DLR polls hit `getdlr/` and map `DELIVERED`
//! (case-insensitive) → 200, anything else → 400.
//!
//! Mapping onto the [`Provider`] trait: the Python provider only RAISES for
//! a missing `domain`/`apikey`/`partnerid` (→ `Err(ProviderError::Transport)`);
//! every other outcome — delivered, provider-reported failure codes, even
//! request/JSON failures (caught `(httpx.RequestError, json.JSONDecodeError,
//! OSError)` inside) — RETURNS normally carrying the provider-reported
//! status/error. The dispatch layer then forces 200 on `Ok` (the known
//! Python quirk) and persists `response` + `delivery_error_message`.
//! `update_status_by_message_id` never throws: missing config or any error
//! → `Ok(None)` with an error log, mirroring Python's `return None` paths.
//! URLs are logged only via [`crate::masking::mask_sensitive`] so `apikey`
//! / `partnerID` are never emitted raw.

use chrono::Utc;

use crate::{
    masking::mask_sensitive,
    models::{OutboundMessage, SmsBridgeWithConfigs},
    phone::normalize_phone,
    providers::{Provider, ProviderContext, ProviderError, ProviderSendResult},
};

pub struct TextSmsProvider {
    pub ctx: ProviderContext,
}

impl TextSmsProvider {
    pub fn new(ctx: ProviderContext) -> Self {
        Self { ctx }
    }
}

/// Exact `_STATUS_MESSAGES` table from `textsms_provider.py`
/// (strings copied verbatim).
fn status_message(code: &str) -> &'static str {
    match code {
        "200" => "200 : Message Submitted Successfully",
        "1001" => "1001 : Invalid sender id",
        "1002" => "1002 : Network not allowed",
        "1003" => "1003 : Invalid mobile number",
        "1004" => "1004 : Low bulk credits",
        "1005" => "1005 : Failed. System error",
        "1006" => "1006 : Invalid credentials",
        "1007" => "1007 : Failed. System error",
        "1008" => "1008 : No Delivery Report",
        "1009" => "1009 : unsupported data type",
        "1010" => "1010 : unsupported request type",
        "4090" => "4090 : Internal Error. Try again after 5 minutes",
        "4091" => "4091 : No Partner ID is Set",
        "4092" => "4092 : No API KEY Provided",
        "4093" => "4093 : Details Not Found",
        _ => "Unknown error",
    }
}

/// `quote_plus`-compatible encoder matching `urllib.parse.urlencode`.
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

/// Parse a sendsms response body: `Ok(external_id)` when delivered
/// (no `responses` array counts as delivered, per Python), `Err(message)`
/// when the provider reports failure or the body is not JSON.
fn resolve_send_outcome(body: &str) -> Result<Option<String>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| e.to_string())?;
    let first = value
        .get("responses")
        .and_then(|r| r.as_array())
        .and_then(|arr| arr.first());
    match first {
        None => Ok(None),
        Some(item) => {
            // NOTE: `respose-code` is misspelled in the Python original;
            // keep the exact key.
            let code: i64 = item
                .get("respose-code")
                .and_then(|c| {
                    c.as_i64()
                        .or_else(|| c.as_str()?.parse::<i64>().ok())
                })
                .unwrap_or(-1);
            if code == 200 {
                let message_id: i64 = item
                    .get("messageid")
                    .and_then(|m| {
                        m.as_i64()
                            .or_else(|| m.as_str()?.parse::<i64>().ok())
                    })
                    .unwrap_or(0);
                Ok(if message_id > 0 {
                    Some(message_id.to_string())
                } else {
                    None
                })
            } else {
                Err(status_message(&code.to_string()).to_string())
            }
        }
    }
}

/// Parse a getdlr response body: `DELIVERED` (case-insensitive) → 200,
/// any other present status → 400, unparseable body → `None`.
fn resolve_dlr(body: &str) -> Option<i32> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let status = value.get("status").and_then(|s| s.as_str()).unwrap_or("");
    if status.to_uppercase() == "DELIVERED" {
        Some(200)
    } else {
        Some(400)
    }
}

#[async_trait::async_trait]
impl Provider for TextSmsProvider {
    fn key(&self) -> &'static str {
        "textsms"
    }

    async fn send_message(
        &self,
        bridge: &SmsBridgeWithConfigs,
        message: &OutboundMessage,
    ) -> Result<ProviderSendResult, ProviderError> {
        let domain = bridge.get_config_value("domain").unwrap_or("");
        let apikey = bridge.get_config_value("apikey").unwrap_or("");
        let partnerid = bridge.get_config_value("partnerid").unwrap_or("");
        let shortcode = bridge.get_config_value("shortcode").unwrap_or("");
        if domain.is_empty() || apikey.is_empty() || partnerid.is_empty() {
            return Err(ProviderError::Transport(
                "TextSMS bridge missing domain/apikey/partnerid".to_string(),
            ));
        }

        let msgtext = message.message.clone().unwrap_or_default();
        // TextSMS keeps the leading '+' (Java compat).
        let destination = normalize_phone(&message.mobile_number, true);

        let query = urlencode(&[
            ("message", &msgtext),
            ("mobile", &destination),
            ("shortcode", shortcode),
            ("partnerID", partnerid),
            ("apikey", apikey),
        ]);
        let url = format!("https://{domain}/api/services/sendsms/?{query}");
        // Masked: apikey + partnerID never logged raw.
        tracing::info!("TextSMS URL: {}", mask_sensitive(&url));

        // `ctx.http` already carries PROVIDER_HTTP_TIMEOUT (see
        // `ProviderContext::new`), matching `httpx.AsyncClient(HTTP_TIMEOUT)`.
        // Python never raises on HTTP error statuses here — it reads the
        // body and parses JSON — so no `error_for_status`.
        //
        // Python catches (RequestError, JSONDecodeError, OSError) INSIDE the
        // provider and RETURNS normally (status forced 200 by the service
        // layer). A failed GET/text read leaves `response` unset (None);
        // a JSON parse failure keeps the raw body in `response`.
        // Only missing domain/apikey/partnerid RAISES (handled above).
        let failed = |response_body: Option<String>, detail: String| ProviderSendResult {
            external_id: None,
            response_body,
            delivered_on: None,
            delivery_status: 400,
            delivery_error_message: Some(detail),
        };
        let body: String = match self.ctx.http.get(&url).send().await {
            Ok(resp) => match resp.text().await {
                Ok(text) => text,
                Err(e) => return Ok(failed(None, e.to_string())),
            },
            Err(e) => return Ok(failed(None, e.to_string())),
        };

        match resolve_send_outcome(&body) {
            Ok(external_id) => {
                tracing::info!(
                    "TextSMS message sent successfully, status=200 external_id={}",
                    external_id.as_deref().unwrap_or("")
                );
                Ok(ProviderSendResult {
                    external_id,
                    response_body: Some(body),
                    delivered_on: Some(Utc::now()),
                    delivery_status: 200,
                    // Python leaves delivery_error_message unset on success.
                    delivery_error_message: None,
                })
            }
            Err(detail) => {
                tracing::info!("TextSMS message failed, status=400 ({detail})");
                Ok(failed(Some(body), detail))
            }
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
        bridge: &SmsBridgeWithConfigs,
        external_id: &str,
        _orchestrator: Option<&str>,
    ) -> Result<Option<i32>, ProviderError> {
        if external_id.is_empty() {
            return Ok(None);
        }
        let domain = bridge.get_config_value("domain").unwrap_or("");
        let apikey = bridge.get_config_value("apikey").unwrap_or("");
        let partnerid = bridge.get_config_value("partnerid").unwrap_or("");
        if domain.is_empty() || apikey.is_empty() || partnerid.is_empty() {
            tracing::error!("TextSMS DLR missing domain/apikey/partnerid");
            return Ok(None);
        }

        let query = urlencode(&[
            ("apikey", apikey),
            ("partnerID", partnerid),
            ("messageID", external_id),
        ]);
        let url = format!("https://{domain}/api/services/getdlr/?{query}");
        tracing::info!("TextSMS DLR URL: {}", mask_sensitive(&url));

        let body = match self.ctx.http.get(&url).send().await {
            Ok(resp) => match resp.text().await {
                Ok(text) => text,
                Err(e) => {
                    tracing::error!(
                        "Error fetching delivery report for message {external_id}: {e}"
                    );
                    return Ok(None);
                }
            },
            Err(e) => {
                tracing::error!(
                    "Error fetching delivery report for message {external_id}: {e}"
                );
                return Ok(None);
            }
        };

        match resolve_dlr(&body) {
            Some(code) => {
                tracing::info!(
                    "Delivery report for message {external_id}: status={code}"
                );
                Ok(Some(code))
            }
            None => {
                tracing::error!(
                    "Error fetching delivery report for message {external_id}: invalid JSON"
                );
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_table_strings_verbatim() {
        assert_eq!(
            status_message("200"),
            "200 : Message Submitted Successfully"
        );
        assert_eq!(status_message("1001"), "1001 : Invalid sender id");
        assert_eq!(status_message("1002"), "1002 : Network not allowed");
        assert_eq!(status_message("1003"), "1003 : Invalid mobile number");
        assert_eq!(status_message("1004"), "1004 : Low bulk credits");
        assert_eq!(status_message("1005"), "1005 : Failed. System error");
        assert_eq!(status_message("1006"), "1006 : Invalid credentials");
        assert_eq!(status_message("1007"), "1007 : Failed. System error");
        assert_eq!(status_message("1008"), "1008 : No Delivery Report");
        assert_eq!(status_message("1009"), "1009 : unsupported data type");
        assert_eq!(status_message("1010"), "1010 : unsupported request type");
        assert_eq!(
            status_message("4090"),
            "4090 : Internal Error. Try again after 5 minutes"
        );
        assert_eq!(status_message("4091"), "4091 : No Partner ID is Set");
        assert_eq!(status_message("4092"), "4092 : No API KEY Provided");
        assert_eq!(status_message("4093"), "4093 : Details Not Found");
        assert_eq!(status_message("1234"), "Unknown error");
    }

    #[test]
    fn send_outcome_delivered_with_messageid() {
        let body = r#"{"responses":[{"respose-code":200,"messageid":987}]}"#;
        assert_eq!(
            resolve_send_outcome(body),
            Ok(Some("987".to_string()))
        );
    }

    #[test]
    fn send_outcome_delivered_without_messageid() {
        let body = r#"{"responses":[{"respose-code":200,"messageid":0}]}"#;
        assert_eq!(resolve_send_outcome(body), Ok(None));
    }

    #[test]
    fn send_outcome_rejected_maps_table() {
        let body = r#"{"responses":[{"respose-code":1006,"messageid":0}]}"#;
        assert_eq!(
            resolve_send_outcome(body),
            Err("1006 : Invalid credentials".to_string())
        );
    }

    #[test]
    fn send_outcome_unknown_code() {
        let body = r#"{"responses":[{"respose-code":7777}]}"#;
        assert_eq!(
            resolve_send_outcome(body),
            Err("Unknown error".to_string())
        );
    }

    #[test]
    fn send_outcome_no_responses_counts_as_delivered() {
        assert_eq!(resolve_send_outcome(r#"{"responses":[]}"#), Ok(None));
        assert_eq!(resolve_send_outcome(r#"{}"#), Ok(None));
    }

    #[test]
    fn send_outcome_bad_json_is_error() {
        assert!(resolve_send_outcome("not json").is_err());
    }

    #[test]
    fn dlr_delivered_case_insensitive() {
        assert_eq!(resolve_dlr(r#"{"status":"DELIVERED"}"#), Some(200));
        assert_eq!(resolve_dlr(r#"{"status":"delivered"}"#), Some(200));
        assert_eq!(resolve_dlr(r#"{"status":"FAILED"}"#), Some(400));
        assert_eq!(resolve_dlr(r#"{}"#), Some(400));
        assert_eq!(resolve_dlr("not json"), None);
    }

    #[test]
    fn masked_sendsms_url_hides_secrets() {
        let url = "https://example.com/api/services/sendsms/?message=hi&mobile=%2B254722000000&shortcode=123&partnerID=PART&apikey=KEY";
        let masked = mask_sensitive(url);
        assert!(!masked.contains("PART"));
        assert!(!masked.contains("KEY"));
        assert!(masked.contains("partnerID=***"));
        assert!(masked.contains("apikey=***"));
        assert!(masked.contains("mobile="));
    }
}
