//! Phone + masking parity with `py-message-gateway`
//! (`app/core/phone.py`, `app/main.py::mask_sensitive`).
//!
//! White-box unit tests compiled directly against `src/phone.rs` and
//! `src/masking.rs` (no DB or HTTP needed).
//!
//! Run: `cargo test --test compat_phone_masking`

#[path = "../src/phone.rs"]
mod phone;
#[path = "../src/masking.rs"]
mod masking;

use masking::mask_sensitive;
use phone::{is_valid_phone, normalize_phone};

// --- normalize_phone (RouteMobile/generic style, keep_plus=false) ---------------

#[test]
fn rm_style_normalize_plus() {
    assert_eq!(normalize_phone("+254712345678", false), "254712345678");
}

#[test]
fn rm_style_normalize_leading_zero() {
    assert_eq!(normalize_phone("0712345678", false), "254712345678");
}

#[test]
fn rm_style_normalize_short_9_digit() {
    assert_eq!(normalize_phone("712345678", false), "254712345678");
}

#[test]
fn rm_style_normalize_strips_chars() {
    assert_eq!(normalize_phone("+254 (712) 345-678", false), "254712345678");
}

// --- normalize_phone (TextSMS style, keep_plus=true) --------------------------

#[test]
fn textsms_style_normalize_keeps_plus() {
    // TextSMS does NOT strip + (matches Java behavior).
    assert_eq!(normalize_phone("+254712345678", true), "+254712345678");
}

#[test]
fn textsms_style_normalize_local_still_rewrites() {
    assert_eq!(normalize_phone("0712345678", true), "254712345678");
}

#[test]
fn textsms_style_normalize_short_keeps_plus_when_present() {
    assert_eq!(normalize_phone("+712345678", true), "+254712345678");
}

// --- is_valid_phone (mirrors Python validator cases) --------------------------

#[test]
fn valid_phones_accepted() {
    assert!(is_valid_phone("+254722000000"));
    assert!(is_valid_phone("0722 000 000"));
    assert!(is_valid_phone("+254 (722) 000-000"));
}

#[test]
fn invalid_phones_rejected() {
    assert!(!is_valid_phone("")); // empty
    assert!(!is_valid_phone("abc")); // letters
    assert!(!is_valid_phone("123")); // too few digits (< 7)
    assert!(!is_valid_phone("+254-722-000-000-00000")); // > 15 digits
    assert!(!is_valid_phone(&"1".repeat(33))); // > 32 chars
    assert!(!is_valid_phone("+")); // no digits
    assert!(!is_valid_phone("12-34")); // too few digits
    assert!(!is_valid_phone("0712345678#")); // illegal char
}

// --- mask_sensitive (mirrors tests/test_masking.py + hardening) ----------------

#[test]
fn mask_hides_db_password() {
    let url = "postgresql+psycopg://messagegateway:password@db:5432/messagegateway";
    let masked = mask_sensitive(url);
    assert!(!masked.contains("password"));
    assert!(masked.contains("***"));
}

#[test]
fn mask_hides_query_apikey() {
    let url = "https://example.com/api?apikey=secret123&other=1";
    let masked = mask_sensitive(url);
    assert!(!masked.contains("secret123"));
    assert!(masked.contains("other=1"));
}

#[test]
fn mask_no_credentials_unchanged() {
    let url = "sqlite:///file::memory:?cache=shared";
    assert_eq!(mask_sensitive(url), url);
}

#[test]
fn mask_covers_password_server_domain_params() {
    let url = "https://x/?username=foo&password=bar&domain=example.com&server=s1";
    let masked = mask_sensitive(url);
    assert!(!masked.contains("foo"));
    assert!(!masked.contains("bar"));
    assert!(!masked.contains("example.com"));
    assert!(!masked.contains("s1"));
    assert!(masked.contains("username=***"));
    assert!(masked.contains("password=***"));
    assert!(masked.contains("domain=***"));
}

#[test]
fn mask_is_case_insensitive_and_keeps_others() {
    let url = "http://x/sms?APIKEY=abc&messageID=1&foo=bar";
    let masked = mask_sensitive(url);
    assert!(!masked.contains("abc"));
    assert!(!masked.contains("messageID=1"));
    assert!(masked.contains("foo=bar"));
}

#[test]
fn mask_db_userinfo_keeps_user() {
    let masked = mask_sensitive("postgresql://user:s3cret@localhost:5432/db");
    assert_eq!(masked, "postgresql://user:***@localhost:5432/db");
}
