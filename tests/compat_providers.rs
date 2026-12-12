//! Provider parity with `py-message-gateway` (`tests/test_providers.py`).
//!
//! White-box tests compiled directly against `src/providers/*` with mocked
//! HTTP via `wiremock` (added as a dev-dependency for this suite). Covers:
//! RouteMobile 1701->delivered + every error-code string verbatim, generic
//! multipart-form success/error/unknown + non-200, TextSMS `respose-code` (misspelled key)
//! + `messageid`->`external_id` + DLR paths, and all Dummy keywords.
//!
//! NOTE: TextSMS hardcodes `https://` (Python parity), so its send/DLR HTTP
//! round-trips cannot hit a local mock server; those paths are covered via
//! missing-config, connection-error and no-op branches here, plus the
//! in-file `resolve_*` unit tests. See `tests/README.md`.
//!
//! Run: `cargo test --test compat_providers`

#[path = "../src/models.rs"]
mod models;
#[path = "../src/phone.rs"]
mod phone;
#[path = "../src/masking.rs"]
mod masking;
#[path = "../src/providers/mod.rs"]
mod providers;

use models::{OutboundMessage, SmsBridge, SmsBridgeConfig, SmsBridgeWithConfigs};
use providers::{
    Provider, ProviderContext, ProviderRegistry, dummy::DummyProvider,
    routemobile::RouteMobileProvider, generic::GenericProvider, textsms::TextSmsProvider,
};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, method, path},
};

fn ctx() -> ProviderContext {
    ProviderContext::new(10.0)
}

fn bridge(key: &str, configs: &[(&str, &str)]) -> SmsBridgeWithConfigs {
    SmsBridgeWithConfigs {
        bridge: SmsBridge {
            id: 1,
            tenant_id: 1,
            tenant_phone_no: "+123".to_string(),
            provider_name: format!("{key} test"),
            country_code: "+1".to_string(),
            provider_key: key.to_string(),
            description: "test".to_string(),
            created_on: None,
            last_modified_on: None,
        },
        bridge_configurations: configs
            .iter()
            .enumerate()
            .map(|(i, (k, v))| SmsBridgeConfig {
                id: i as i64,
                sms_bridge_id: 1,
                config_name: k.to_string(),
                config_value: v.to_string(),
            })
            .collect(),
    }
}

fn message(mobile: &str, text: &str) -> OutboundMessage {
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
        mobile_number: mobile.to_string(),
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

fn routemobile_bridge(server: &str) -> SmsBridgeWithConfigs {
    bridge(
        "routemobile",
        &[
            ("server", server),
            ("username", "user"),
            ("password", "pass"),
            ("type", "0"),
            ("dlr", "1"),
            ("source", "TestSrc"),
        ],
    )
}

// --- Dummy ---------------------------------------------------------------

#[tokio::test]
async fn dummy_delivered_keyword() {
    let p = DummyProvider::new(ctx());
    let out = p
        .send_message(&bridge("Dummy", &[]), &message("+254700000000", "DELIVERED test"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 200);
    assert!(out.delivered_on.is_some());
    assert!(out.delivery_error_message.is_none());
}

#[tokio::test]
async fn dummy_failed_reports_400_without_throwing_quirk() {
    let p = DummyProvider::new(ctx());
    let out = p
        .send_message(&bridge("Dummy", &[]), &message("+254700000000", "FAILED test"))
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
async fn dummy_pending_waiting_report_100_150_without_date() {
    let p = DummyProvider::new(ctx());
    let b = bridge("Dummy", &[]);
    let pending = p
        .send_message(&b, &message("+254700000000", "txn PENDING"))
        .await
        .unwrap();
    assert_eq!(pending.delivery_status, 100);
    assert!(pending.delivered_on.is_none());
    let waiting = p
        .send_message(&b, &message("+254700000000", "txn WAITING"))
        .await
        .unwrap();
    assert_eq!(waiting.delivery_status, 150);
    assert!(waiting.delivered_on.is_none());
}

#[tokio::test]
async fn dummy_default_delivers_and_delivered_wins_over_failed() {
    let p = DummyProvider::new(ctx());
    let b = bridge("Dummy", &[]);
    let plain = p
        .send_message(&b, &message("+254700000000", "Normal message"))
        .await
        .unwrap();
    assert_eq!(plain.delivery_status, 200);
    assert!(plain.delivered_on.is_some());
    let both = p
        .send_message(&b, &message("+254700000000", "DELIVERED but also FAILED"))
        .await
        .unwrap();
    assert_eq!(both.delivery_status, 200);
}

#[tokio::test]
async fn dummy_email_noop_and_status_none() {
    let p = DummyProvider::new(ctx());
    let b = bridge("Dummy", &[]);
    let m = message("+254700000000", "hi");
    let out = p.send_email(&b, &m).await.unwrap();
    assert!(out.delivered_on.is_none());
    let status = p.update_status_by_message_id(&b, "ext123", None).await.unwrap();
    assert!(status.is_none());
}

// --- RouteMobile -----------------------------------------------------------

#[tokio::test]
async fn routemobile_success_1701_delivered() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/bulksms/bulksms"))
        .respond_with(ResponseTemplate::new(200).set_body_string("1701 accepted"))
        .mount(&mock)
        .await;
    let p = RouteMobileProvider::new(ctx());
    let out = p
        .send_message(&routemobile_bridge(&mock.uri()), &message("+254712345678", "Test"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 200);
    assert!(out.delivered_on.is_some());
    assert_eq!(
        out.delivery_error_message.as_deref(),
        Some("1701 : Message Submitted Successfully")
    );
    assert_eq!(out.response_body.as_deref(), Some("1701 accepted"));
}

#[tokio::test]
async fn routemobile_error_codes_verbatim() {
    // Mirrors _STATUS_MESSAGES in routemobile_provider.py exactly.
    let cases: &[(&str, &str)] = &[
        ("1701", "1701 : Message Submitted Successfully"),
        ("1702", "1702 : Invalid URL Error"),
        ("1703", "1703 : Invalid value in username or password field"),
        ("1704", "1704 : Invalid value in 'type' field"),
        ("1705", "1705 : Invalid Message"),
        ("1706", "1706 : Invalid Destination"),
        ("1707", "1707 : Invalid Source (Sender)"),
        ("1708", "1708 : Invalid value for 'dlr' field"),
        ("1709", "1709 : User validation failed"),
        ("1710", "1710 : Internal Error"),
        ("1025", "1025 : Insufficient Credit"),
        ("0000", "0000 : error, internet connection or configuration issue"),
        ("1026", "1026 : Main Account Issue"),
        ("9999", "Unknown error"),
    ];
    for (code, want) in cases {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!("{code} blah")))
            .mount(&mock)
            .await;
        let p = RouteMobileProvider::new(ctx());
        let out = p
            .send_message(&routemobile_bridge(&mock.uri()), &message("+254712345678", "x"))
            .await
            .unwrap();
        let want_status = if *code == "1701" { 200 } else { 400 };
        assert_eq!(out.delivery_status, want_status, "code {code}");
        assert_eq!(out.delivery_error_message.as_deref(), Some(*want), "code {code}");
        if want_status == 200 {
            assert!(out.delivered_on.is_some());
        } else {
            assert!(out.delivered_on.is_none());
        }
    }
}

#[tokio::test]
async fn routemobile_request_shape_and_phone_normalization() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/bulksms/bulksms"))
        .and(body_string_contains("username=user"))
        .and(body_string_contains("password=pass"))
        .and(body_string_contains("destination=254712345678"))
        .and(body_string_contains("message=hello+world"))
        .respond_with(ResponseTemplate::new(200).set_body_string("1701 ok"))
        .expect(1)
        .mount(&mock)
        .await;
    let p = RouteMobileProvider::new(ctx());
    // "+254 (712) 345-678" must be normalized like Python _normalize_phone.
    let out = p
        .send_message(
            &routemobile_bridge(&mock.uri()),
            &message("+254 (712) 345-678", "hello world"),
        )
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 200);
    mock.verify().await;
}

#[tokio::test]
async fn routemobile_leading_zero_and_short_numbers() {
    for (raw, want) in [("0712345678", "destination=254712345678"), ("712345678", "destination=254712345678")] {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(body_string_contains(want))
            .respond_with(ResponseTemplate::new(200).set_body_string("1701 ok"))
            .expect(1)
            .mount(&mock)
            .await;
        let p = RouteMobileProvider::new(ctx());
        let out = p
            .send_message(&routemobile_bridge(&mock.uri()), &message(raw, "x"))
            .await
            .unwrap();
        assert_eq!(out.delivery_status, 200, "raw {raw}");
        mock.verify().await;
    }
}

#[tokio::test]
async fn routemobile_missing_server_throws() {
    let p = RouteMobileProvider::new(ctx());
    let err = p
        .send_message(&bridge("routemobile", &[]), &message("+254712345678", "x"))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Provider request failed: RouteMobile bridge missing 'server' config");
}

#[tokio::test]
async fn routemobile_connection_error_reported_without_throwing() {
    // Python catches httpx.RequestError inside the provider and returns
    // normally (status forced 200 by the service layer).
    let p = RouteMobileProvider::new(ctx());
    let out = p
        .send_message(
            &routemobile_bridge("http://127.0.0.1:1"),
            &message("+254712345678", "x"),
        )
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 400);
    assert!(
        out.delivery_error_message
            .as_deref()
            .unwrap()
            .starts_with("Error connecting to RouteMobile: "),
        "{:?}",
        out.delivery_error_message
    );
}

// --- Generic (multipart-form) ------------------------------------------------------------------

fn generic_bridge(server: &str) -> SmsBridgeWithConfigs {
    bridge("generic", &[("server", server), ("cashflowSummary", "test_cf")])
}

#[tokio::test]
async fn generic_success() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status": "success"}"#))
        .mount(&mock)
        .await;
    let p = GenericProvider::new(ctx());
    let out = p
        .send_message(&generic_bridge(&mock.uri()), &message("+254712345678", "Generic test"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 200);
    assert!(out.delivered_on.is_some());
    assert_eq!(
        out.delivery_error_message.as_deref(),
        Some("Message submitted successfully")
    );
}

#[tokio::test]
async fn generic_http_error_and_unknown_bodies() {
    let p = GenericProvider::new(ctx());
    // non-200 with error body
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).set_body_string("error"))
        .mount(&mock)
        .await;
    let out = p
        .send_message(&generic_bridge(&mock.uri()), &message("+254712345678", "x"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 400);
    assert_eq!(out.delivery_error_message.as_deref(), Some("Error in submission: error"));
    assert!(out.delivered_on.is_none());

    // 200 with unknown body: still delivered (status rules), unknown error text
    let mock2 = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("weird"))
        .mount(&mock2)
        .await;
    let out = p
        .send_message(&generic_bridge(&mock2.uri()), &message("+254712345678", "x"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 200);
    assert_eq!(out.delivery_error_message.as_deref(), Some("Unknown response: weird"));
}

#[tokio::test]
async fn generic_multipart_shape_and_phone_normalization() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_string_contains("name=\"phone\""))
        .and(body_string_contains("254712345678"))
        .and(body_string_contains("name=\"message\""))
        .and(body_string_contains("name=\"cashflowSummary\""))
        .respond_with(ResponseTemplate::new(200).set_body_string("SUCCESS"))
        .expect(1)
        .mount(&mock)
        .await;
    let p = GenericProvider::new(ctx());
    let out = p
        .send_message(&generic_bridge(&mock.uri()), &message("0712345678", "hi"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 200);
    mock.verify().await;
}

#[tokio::test]
async fn generic_missing_server_throws() {
    let p = GenericProvider::new(ctx());
    let err = p
        .send_message(&bridge("generic", &[]), &message("+254712345678", "x"))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Provider request failed: Generic bridge missing 'server' config");
}

#[tokio::test]
async fn generic_connection_error_reported_without_throwing() {
    let p = GenericProvider::new(ctx());
    let out = p
        .send_message(&generic_bridge("http://127.0.0.1:1"), &message("+254712345678", "x"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 400);
    assert!(
        out.delivery_error_message
            .as_deref()
            .unwrap()
            .starts_with("Error connecting to Generic: ")
    );
}

// --- TextSMS (https hardcoded in Python parity: no local mock) --------------

fn textsms_bridge(domain: &str) -> SmsBridgeWithConfigs {
    bridge(
        "textsms",
        &[
            ("domain", domain),
            ("apikey", "key123"),
            ("partnerid", "pid456"),
            ("shortcode", "SHORT"),
        ],
    )
}

#[tokio::test]
async fn textsms_missing_config_throws_exact_string() {
    let p = TextSmsProvider::new(ctx());
    let err = p
        .send_message(&bridge("textsms", &[]), &message("+254712345678", "x"))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Provider request failed: TextSMS bridge missing domain/apikey/partnerid"
    );
}

#[tokio::test]
async fn textsms_request_error_reported_without_throwing() {
    // Port 1 refuses: exercises the caught-request-error branch (Python
    // catches RequestError inside the provider; response stays unset).
    let p = TextSmsProvider::new(ctx());
    let out = p
        .send_message(&textsms_bridge("127.0.0.1:1"), &message("+254712345678", "x"))
        .await
        .unwrap();
    assert_eq!(out.delivery_status, 400);
    assert!(out.delivery_error_message.as_deref().is_some_and(|s| !s.is_empty()));
    assert!(out.response_body.is_none());
    assert!(out.delivered_on.is_none());
}

#[tokio::test]
async fn textsms_dlr_noop_paths() {
    let p = TextSmsProvider::new(ctx());
    let b = textsms_bridge("example.com");
    // empty external id: no HTTP, returns None (mirrors Python).
    assert!(p.update_status_by_message_id(&b, "", None).await.unwrap().is_none());
    // missing config: logs and returns None, never throws.
    assert!(
        p.update_status_by_message_id(&bridge("textsms", &[]), "ext1", None)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn textsms_dlr_request_error_is_none() {
    let p = TextSmsProvider::new(ctx());
    let b = textsms_bridge("127.0.0.1:1");
    assert!(p.update_status_by_message_id(&b, "ext1", None).await.unwrap().is_none());
}

// --- discovery ---------------------------------------------------------------

#[test]
fn registry_discovers_all_four_providers() {
    let reg = ProviderRegistry::with_all_defaults(ctx());
    for key in ["Dummy", "routemobile", "generic", "textsms"] {
        assert!(reg.get(key).is_some(), "provider {key} registered");
        assert_eq!(reg.get(key).unwrap().key(), key);
    }
}
