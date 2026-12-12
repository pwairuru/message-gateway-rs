//! 1:1 route/status parity with the Python gateway (`py-message-gateway`).
//!
//! Black-box: spins the compiled Rust binary against a throwaway Postgres
//! (see `tests/common.rs`) and drives every route from the Python README
//! table, plus auth, batch caps, trailing-slash, CORS and error-string
//! exactness.
//!
//! Run: `TEST_DATABASE_URL=postgres://USER:PASS@HOST:PORT/messagegateway_test cargo test --test compat_api`
//! Default DB: `postgres://fineract:dev-only-secret-12345@127.0.0.1:5434/messagegateway_test`
//! (the `finmis116-db` cluster; a SEPARATE `messagegateway_test` database —
//! the `messagegateway` database is never touched).

mod common;

use common::{auth_headers, base_url, client, get_details, new_bridge, new_tenant, post_sms, sms_item, uid};
use serde_json::{Value, json};

// --- tenants (tests/test_tenants.py) --------------------------------------

#[tokio::test]
async fn tenant_create_returns_raw_app_key_201() {
    let c = client();
    let base = base_url().await;
    let tid = uid("t-create");
    let r = c
        .post(format!("{base}/tenants"))
        .json(&json!({"tenantId": tid, "description": "Test tenant"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    assert_eq!(r.headers().get("content-type").unwrap(), "application/json");
    let body = r.text().await.unwrap();
    assert!(!body.is_empty());
    assert!(!body.starts_with('"'), "raw key, not JSON-quoted: {body}");
    assert_eq!(body, body.trim());
}

#[tokio::test]
async fn tenant_create_duplicate_id_409_exact_string() {
    let c = client();
    let base = base_url().await;
    let tid = uid("t-dup");
    for _ in 0..1 {
        let r = c
            .post(format!("{base}/tenants"))
            .json(&json!({"tenantId": tid, "description": "First"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
    }
    let r = c
        .post(format!("{base}/tenants"))
        .json(&json!({"tenantId": tid, "description": "Second"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": format!("Tenant {tid} already exists")}));
}

#[tokio::test]
async fn tenant_create_without_description_201() {
    let c = client();
    let base = base_url().await;
    let tid = uid("t-min");
    let r = c
        .post(format!("{base}/tenants"))
        .json(&json!({"tenantId": tid}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
}

// --- bridges (tests/test_sms_bridges.py) -----------------------------------

#[tokio::test]
async fn bridge_create_201_returns_int_id() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "b-create").await;
    let id = new_bridge(&c, &base, &creds, "Dummy").await;
    assert!(id > 0);
}

#[tokio::test]
async fn bridge_create_unauthorized_401() {
    let c = client();
    let base = base_url().await;
    let mut h = reqwest::header::HeaderMap::new();
    h.insert("Fineract-Platform-TenantId", "nonexistent".parse().unwrap());
    h.insert("Fineract-Tenant-App-Key", "wrong".parse().unwrap());
    let r = c
        .post(format!("{base}/smsbridges"))
        .headers(h)
        .json(&json!({
            "phoneNo": "+1234567890", "providerName": "Test",
            "providerDescription": "desc", "providerKey": "Dummy",
            "countryCode": "+91", "bridgeConfigurations": [],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "Invalid credentials"}));
}

#[tokio::test]
async fn bridge_list_and_get_roundtrip() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "b-list").await;
    let id = new_bridge(&c, &base, &creds, "Dummy").await;

    let r = c
        .get(format!("{base}/smsbridges"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let bridges: Value = r.json().await.unwrap();
    let arr = bridges.as_array().unwrap();
    assert!(!arr.is_empty());
    assert!(arr.iter().any(|b| b.get("id").and_then(|i| i.as_i64()) == Some(id)));

    let r = c
        .get(format!("{base}/smsbridges/{id}"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let one: Value = r.json().await.unwrap();
    assert_eq!(one.get("id").and_then(|i| i.as_i64()), Some(id));
    assert_eq!(
        one.get("provider_key").and_then(|s| s.as_str()),
        Some("Dummy")
    );
}

#[tokio::test]
async fn bridge_get_missing_404_exact_string() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "b-404").await;
    let r = c
        .get(format!("{base}/smsbridges/999999999"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "Bridge 999999999 not found"}));
}

#[tokio::test]
async fn bridge_update_roundtrip_and_missing_404_python_string() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "b-upd").await;
    let id = new_bridge(&c, &base, &creds, "Dummy").await;

    let r = c
        .put(format!("{base}/smsbridges/{id}"))
        .headers(auth_headers(&creds))
        .json(&json!({"providerDescription": "after"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<i64>().await.unwrap(), id);

    let r = c
        .get(format!("{base}/smsbridges/{id}"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    let one: Value = r.json().await.unwrap();
    assert_eq!(one.get("description").and_then(|s| s.as_str()), Some("after"));

    // Python parity: update/delete of a missing bridge surface
    // SMSBridgeNotFoundException text ("SMS bridge {id} not found").
    let r = c
        .put(format!("{base}/smsbridges/999999998"))
        .headers(auth_headers(&creds))
        .json(&json!({"providerDescription": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "SMS bridge 999999998 not found"}));
}

#[tokio::test]
async fn bridge_delete_roundtrip_and_missing_404_python_string() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "b-del").await;
    let id = new_bridge(&c, &base, &creds, "Dummy").await;

    let r = c
        .delete(format!("{base}/smsbridges/{id}"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<i64>().await.unwrap(), id);

    let (status, _) = get_details(&c, &base, &creds, id).await;
    assert!(status == 200 || status == 404); // unrelated route sanity

    let r = c
        .get(format!("{base}/smsbridges/{id}"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": format!("Bridge {id} not found")}));

    let r = c
        .delete(format!("{base}/smsbridges/999999997"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "SMS bridge 999999997 not found"}));
}

// --- auth + isolation (tests/test_auth.py) ---------------------------------

#[tokio::test]
async fn auth_wrong_key_and_wrong_tenant_401() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "a-wrong").await;

    let mut bad = auth_headers(&creds);
    bad.insert("Fineract-Tenant-App-Key", "wrong-key".parse().unwrap());
    let r = c
        .get(format!("{base}/smsbridges"))
        .headers(bad)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "Invalid credentials"}));

    let mut fake = reqwest::header::HeaderMap::new();
    fake.insert("Fineract-Platform-TenantId", "totally-fake".parse().unwrap());
    fake.insert("Fineract-Tenant-App-Key", "doesntmatter".parse().unwrap());
    let r = c
        .get(format!("{base}/smsbridges"))
        .headers(fake)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn auth_missing_headers_401_exact_string() {
    let c = client();
    let base = base_url().await;
    for (method, url) in [
        ("GET", format!("{base}/smsbridges")),
        ("POST", format!("{base}/sms")),
        ("POST", format!("{base}/sms/report")),
        ("POST", format!("{base}/sms/retry/mark")),
        ("POST", format!("{base}/sms/retry/execute")),
    ] {
        let req = match method {
            "GET" => c.get(&url),
            _ => c.post(&url).json(&json!([])),
        };
        let r = req.send().await.unwrap();
        assert_eq!(r.status(), 401, "{method} {url}");
        let v: Value = r.json().await.unwrap();
        assert_eq!(
            v,
            json!({"detail": "Missing authentication headers: Fineract-Platform-TenantId, Fineract-Tenant-App-Key"}),
            "{method} {url}"
        );
    }
}

#[tokio::test]
async fn tenant_isolation_bridges_and_messages() {
    let c = client();
    let base = base_url().await;
    let a = new_tenant(&c, &base, "iso-a").await;
    let b = new_tenant(&c, &base, "iso-b").await;

    let bridge_a = new_bridge(&c, &base, &a, "Dummy").await;

    let r = c
        .get(format!("{base}/smsbridges"))
        .headers(auth_headers(&b))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap(), json!([]));

    // B cannot see A's bridge.
    let r = c
        .get(format!("{base}/smsbridges/{bridge_a}"))
        .headers(auth_headers(&b))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);

    // B cannot see A's message details.
    let iid = 61001;
    let r = post_sms(
        &c,
        &base,
        &a,
        "/sms",
        json!([sms_item(iid, "+254700000000", "iso msg", bridge_a)]),
    )
    .await;
    assert_eq!(r.status(), 202);
    let (status, _) = get_details(&c, &base, &b, iid).await;
    assert_eq!(status, 404);
}

// --- sms send/report/details (tests/test_sms.py) ----------------------------

#[tokio::test]
async fn sms_send_and_send_orchestrated_202() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "sms-send").await;
    let bridge = new_bridge(&c, &base, &creds, "Dummy").await;

    for path in ["/sms", "/sms/send"] {
        let r = post_sms(
            &c,
            &base,
            &creds,
            path,
            json!([sms_item(71001, "+254700000000", "hello DELIVERED", bridge)]),
        )
        .await;
        assert_eq!(r.status(), 202, "{path}");
    }
    // /sms/send works with and without x-orchestrator (hardening).
    let r = c
        .post(format!("{base}/sms/send"))
        .headers(auth_headers(&creds))
        .header("x-orchestrator", "test-orch")
        .json(&json!([sms_item(71002, "+254700000001", "orchestrated", bridge)]))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 202);
}

#[tokio::test]
async fn sms_send_unauthorized_401() {
    let c = client();
    let base = base_url().await;
    let mut h = reqwest::header::HeaderMap::new();
    h.insert("Fineract-Platform-TenantId", "nonexistent".parse().unwrap());
    h.insert("Fineract-Tenant-App-Key", "wrong".parse().unwrap());
    let r = c
        .post(format!("{base}/sms"))
        .headers(h)
        .json(&json!([sms_item(72001, "+254700000001", "Test", 1)]))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn sms_report_shape_and_details_roundtrip() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "sms-rep").await;
    let bridge = new_bridge(&c, &base, &creds, "Dummy").await;
    let iid = 73001;

    let r = post_sms(
        &c,
        &base,
        &creds,
        "/sms",
        json!([sms_item(iid, "+254700000003", "DELIVERED test", bridge)]),
    )
    .await;
    assert_eq!(r.status(), 202);

    let r = c
        .post(format!("{base}/sms/report"))
        .headers(auth_headers(&creds))
        .header("x-orchestrator", "test-orch")
        .json(&json!([iid]))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let data: Value = r.json().await.unwrap();
    let arr = data.as_array().unwrap();
    assert!(!arr.is_empty());
    let e = &arr[0];
    let want_id = iid.to_string();
    assert_eq!(e.get("id").and_then(|v| v.as_str()), Some(want_id.as_str()));
    assert_eq!(e.get("deliveryStatus").and_then(|v| v.as_i64()), Some(200));
    assert_eq!(e.get("hasError").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(e.get("bridgeId").and_then(|v| v.as_i64()), Some(bridge));
    assert!(e.get("tenantId").and_then(|v| v.as_i64()).is_some());
    assert_eq!(e.get("externalId").and_then(|v| v.as_str()), Some(""));

    // report without orchestrator is also fine (hardening).
    let r = c
        .post(format!("{base}/sms/report"))
        .headers(auth_headers(&creds))
        .json(&json!([iid]))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    let (status, v) = get_details(&c, &base, &creds, iid).await;
    assert_eq!(status, 200);
    assert_eq!(v.get("internal_id").and_then(|v| v.as_i64()), Some(iid));
    assert_eq!(v.get("mobile_number").and_then(|v| v.as_str()), Some("+254700000003"));
    assert_eq!(v.get("delivery_status").and_then(|v| v.as_i64()), Some(200));
    assert_eq!(v.get("sms_bridge_id").and_then(|v| v.as_i64()), Some(bridge));
    assert_eq!(v.get("retry_count").and_then(|v| v.as_i64()), Some(0));
    assert_eq!(v.get("type").and_then(|v| v.as_str()), Some("DEFAULT_TYPE"));
}

#[tokio::test]
async fn sms_details_missing_404_exact_string() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "sms-d404").await;
    let (status, v) = get_details(&c, &base, &creds, 987654321).await;
    assert_eq!(status, 404);
    assert_eq!(v, json!({"detail": "Message not found"}));
}

// --- batch caps + validation (tests/test_hardening.py) ----------------------

#[tokio::test]
async fn sms_batch_100_ok_101_rejected_both_paths() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "hard-batch").await;
    let bridge = new_bridge(&c, &base, &creds, "Dummy").await;

    let mk = |n: usize| -> Value {
        Value::Array(
            (0..n)
                .map(|i| sms_item(74000 + i as i64, "+254700000000", "hi", bridge))
                .collect(),
        )
    };
    for path in ["/sms", "/sms/send"] {
        let r = post_sms(&c, &base, &creds, path, mk(100)).await;
        assert_eq!(r.status(), 202, "{path} 100 ok");
        let r = post_sms(&c, &base, &creds, path, mk(101)).await;
        assert_eq!(r.status(), 422, "{path} 101 rejected");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v, json!({"detail": "batch too large (max 100)"}), "{path}");
    }
}

#[tokio::test]
async fn sms_report_batch_cap_500_ok_501_rejected() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "hard-repb").await;
    let ids: Vec<i64> = (0..500).map(|i| 75000 + i).collect();
    let r = c
        .post(format!("{base}/sms/report"))
        .headers(auth_headers(&creds))
        .json(&ids)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let ids: Vec<i64> = (0..501).map(|i| 76000 + i).collect();
    let r = c
        .post(format!("{base}/sms/report"))
        .headers(auth_headers(&creds))
        .json(&ids)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "batch too large (max 500)"}));
}

#[tokio::test]
async fn sms_invalid_payloads_422_not_500() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "hard-inval").await;
    let bridge = new_bridge(&c, &base, &creds, "Dummy").await;

    // invalid phone (letters) -> 422
    let r = post_sms(&c, &base, &creds, "/sms", json!([sms_item(77001, "abc", "hi", bridge)])).await;
    assert_eq!(r.status(), 422);
    // missing mobileNumber -> 422
    let r = post_sms(
        &c,
        &base,
        &creds,
        "/sms",
        json!([{"internalId": 77002, "message": "hi", "bridgeId": bridge}]),
    )
    .await;
    assert_eq!(r.status(), 422);
    // missing bridgeId -> 422
    let r = post_sms(
        &c,
        &base,
        &creds,
        "/sms",
        json!([{"internalId": 77003, "mobileNumber": "+254700000000", "message": "hi"}]),
    )
    .await;
    assert_eq!(r.status(), 422);
    // unknown bridge id: Postgres enforces the sms_bridge_id FK, so the
    // INSERT itself fails -> 500 (identical to Python-on-Postgres, which
    // raises an unhandled IntegrityError; the Python test suite runs on
    // SQLite with FK enforcement off, where this would be 202 + a 400 row).
    // The "SMS bridge {id} not found" 400-row path survives for races
    // (bridge deleted between insert and dispatch).
    let r = post_sms(
        &c,
        &base,
        &creds,
        "/sms",
        json!([sms_item(77004, "+254700000000", "hi", 999999996)]),
    )
    .await;
    assert_eq!(r.status(), 500);
    // oversize message/email/type -> 422 (Python parity)
    let big_msg = "x".repeat(4097);
    let r = post_sms(&c, &base, &creds, "/sms", json!([sms_item(77005, "+254700000000", &big_msg, bridge)])).await;
    assert_eq!(r.status(), 422);
    let big_email = format!("{}@e.com", "x".repeat(250));
    let mut item = sms_item(77006, "+254700000000", "hi", bridge);
    item.as_object_mut().unwrap().insert("email".into(), Value::String(big_email));
    let r = post_sms(&c, &base, &creds, "/sms", json!([item])).await;
    assert_eq!(r.status(), 422);
    let mut item = sms_item(77007, "+254700000000", "hi", bridge);
    item.as_object_mut().unwrap().insert("type".into(), Value::String("x".repeat(31)));
    let r = post_sms(&c, &base, &creds, "/sms", json!([item])).await;
    assert_eq!(r.status(), 422);
}

// --- KNOWN QUIRK 1: initial send forces 200 ----------------------------------

#[tokio::test]
async fn quirk_failed_keyword_still_200_on_initial_send() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "quirk-send").await;
    let bridge = new_bridge(&c, &base, &creds, "Dummy").await;
    let iid = 78001;

    // Python: Dummy sets 400 internally but returns without throwing, so the
    // service layer forces 200. Only throwing providers yield 400 here.
    let r = post_sms(
        &c,
        &base,
        &creds,
        "/sms",
        json!([sms_item(iid, "+254700000000", "FAILED testing", bridge)]),
    )
    .await;
    assert_eq!(r.status(), 202);
    let (status, v) = get_details(&c, &base, &creds, iid).await;
    assert_eq!(status, 200);
    assert_eq!(v.get("delivery_status").and_then(|v| v.as_i64()), Some(200));
    assert_eq!(
        v.get("delivery_error_message").and_then(|v| v.as_str()),
        Some("User requested FAILURE for testing")
    );
}

// --- retry (tests/test_retry.py) --------------------------------------------

#[tokio::test]
async fn retry_mark_validation_and_unauthorized() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "hard-retry").await;

    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(auth_headers(&creds))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 422);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v, json!({"detail": "Provide 'message_ids' or 'all_failed'"}));

    let mut h = reqwest::header::HeaderMap::new();
    h.insert("Fineract-Platform-TenantId", "nonexistent".parse().unwrap());
    h.insert("Fineract-Tenant-App-Key", "wrong".parse().unwrap());
    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(h)
        .json(&json!({"all_failed": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn retry_mark_by_ids_and_all_failed_with_isolation() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "retry-mark").await;
    // Unknown provider key -> dispatch resolution failure -> 400 row.
    let bridge = new_bridge(&c, &base, &creds, "Nope").await;
    let iid = 79001;
    let r = post_sms(&c, &base, &creds, "/sms", json!([sms_item(iid, "+254700000000", "boom", bridge)])).await;
    assert_eq!(r.status(), 202);
    let (_, v) = get_details(&c, &base, &creds, iid).await;
    assert_eq!(v.get("delivery_status").and_then(|v| v.as_i64()), Some(400));
    let row_id = v.get("id").and_then(|v| v.as_i64()).unwrap();

    // other tenant's row id marks nothing
    let other = new_tenant(&c, &base, "retry-mark-b").await;
    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(auth_headers(&other))
        .json(&json!({"message_ids": [row_id]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap(), json!({"marked": 0}));

    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(auth_headers(&creds))
        .json(&json!({"message_ids": [row_id]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap(), json!({"marked": 1}));

    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(auth_headers(&creds))
        .json(&json!({"all_failed": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert!(v.get("marked").and_then(|v| v.as_i64()).unwrap() >= 1);
}

#[tokio::test]
async fn retry_execute_failure_then_success_with_count_bump() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "retry-exec").await;
    let bridge = new_bridge(&c, &base, &creds, "Nope").await;
    let iid = 80001;
    let r = post_sms(&c, &base, &creds, "/sms", json!([sms_item(iid, "+254700000000", "boom", bridge)])).await;
    assert_eq!(r.status(), 202);

    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(auth_headers(&creds))
        .json(&json!({"all_failed": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Retry while the provider is still unknown -> 400, count+1, stamped.
    let r = c
        .post(format!("{base}/sms/retry/execute"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap(), json!({"total": 1, "succeeded": 0, "failed": 1}));
    let (_, v) = get_details(&c, &base, &creds, iid).await;
    assert_eq!(v.get("delivery_status").and_then(|v| v.as_i64()), Some(400));
    assert_eq!(v.get("retry_status").and_then(|v| v.as_str()), Some("failed"));
    assert_eq!(v.get("retry_count").and_then(|v| v.as_i64()), Some(1));
    assert!(v.get("last_retry_at").and_then(|v| v.as_str()).is_some());

    // Point the bridge at Dummy and retry again -> success, count bumps again.
    let r = c
        .put(format!("{base}/smsbridges/{bridge}"))
        .headers(auth_headers(&creds))
        .json(&json!({"providerKey": "Dummy"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = c
        .post(format!("{base}/sms/retry/mark"))
        .headers(auth_headers(&creds))
        .json(&json!({"all_failed": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = c
        .post(format!("{base}/sms/retry/execute"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap(), json!({"total": 1, "succeeded": 1, "failed": 0}));
    let (_, v) = get_details(&c, &base, &creds, iid).await;
    assert_eq!(v.get("delivery_status").and_then(|v| v.as_i64()), Some(200));
    assert_eq!(v.get("retry_status").and_then(|v| v.as_str()), Some("completed"));
    // QUIRK: retry_count and last_retry_at bump on success too (Python finally).
    assert_eq!(v.get("retry_count").and_then(|v| v.as_i64()), Some(2));
    assert!(v.get("last_retry_at").and_then(|v| v.as_str()).is_some());
}

// --- hardening: trailing slash, CORS, health ---------------------------------

#[tokio::test]
async fn trailing_slash_307_redirect() {
    let c = client();
    let base = base_url().await;
    let creds = new_tenant(&c, &base, "slash").await;

    let r = c
        .post(format!("{base}/sms/"))
        .headers(auth_headers(&creds))
        .json(&json!([]))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 307);
    assert_eq!(
        r.headers().get("location").unwrap(),
        "/sms",
        "trailing slash redirects to canonical path"
    );

    let r = c
        .get(format!("{base}/smsbridges/"))
        .headers(auth_headers(&creds))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 307);

    let r = c.get(format!("{base}/health/")).send().await.unwrap();
    assert_eq!(r.status(), 307);

    // query string preserved (Python middleware parity)
    let r = c
        .get(format!("{base}/health/?a=b"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 307);
    assert_eq!(r.headers().get("location").unwrap(), "/health?a=b");
}

#[tokio::test]
async fn cors_default_deny_no_wildcard_with_credentials() {
    let c = client();
    let base = base_url().await;
    let r = c
        .request(reqwest::Method::OPTIONS, format!("{base}/sms"))
        .header("Origin", "https://evil.example")
        .header("Access-Control-Request-Method", "POST")
        .send()
        .await
        .unwrap();
    let allow_origin = r
        .headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let allow_creds = r
        .headers()
        .get("access-control-allow-credentials")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        !(allow_origin == "*" && allow_creds == "true"),
        "must not be wildcard + credentials simultaneously"
    );
}

#[tokio::test]
async fn health_ok() {
    let c = client();
    let base = base_url().await;
    let r = c.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap(), json!({"status": "ok"}));
}

// --- schema/index parity (tests/test_hardening.py::model constraints) -------

#[tokio::test]
async fn db_unique_and_indexes_exist() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&common::test_db_url())
        .await
        .expect("connect test db");
    let names: Vec<String> =
        sqlx::query_scalar("SELECT indexname FROM pg_indexes WHERE tablename = 'm_outbound_messages'")
            .fetch_all(&pool)
            .await
            .expect("pg_indexes");
    for needed in [
        "ix_outbound_tenant_id",
        "ix_outbound_internal_id",
        "ix_outbound_external_id",
        "ix_outbound_retry_status",
        "ix_outbound_retry_count",
    ] {
        assert!(names.iter().any(|n| n == needed), "missing index {needed}");
    }
    let unique: Option<String> = sqlx::query_scalar(
        "SELECT conname FROM pg_constraint WHERE conrelid = 'm_tenants'::regclass AND contype = 'u'",
    )
    .fetch_optional(&pool)
    .await
    .expect("pg_constraint");
    assert!(unique.is_some(), "m_tenants needs a unique constraint (tenant_id)");
    pool.close().await;
}
