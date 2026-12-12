//! Shared black-box harness for the compat API suite (`tests/compat_api.rs`).
//!
//! Spins the compiled `message-gateway-rs` binary against a throwaway
//! Postgres database (default: the `finmis116-db` cluster at
//! `127.0.0.1:5434`, database `messagegateway_test` — NEVER the
//! `messagegateway` production database) and drives it over HTTP with
//! `reqwest`. Override with `TEST_DATABASE_URL`.
//!
//! One server per test binary; tests isolate via unique tenant ids.

use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// Unique, Postgres-safe test identifier (`prefix-<pid>-<n>`).
pub fn uid(prefix: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("{prefix}-{}-{n}", std::process::id())
}

/// Database the suite runs against. Override with `TEST_DATABASE_URL`.
pub fn test_db_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| {
        "postgres://fineract:dev-only-secret-12345@127.0.0.1:5434/messagegateway_test"
            .to_string()
    })
}

/// HTTP client that never follows redirects (needed to observe 307s).
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .expect("client builds")
}

pub fn auth_headers(creds: &Creds) -> reqwest::header::HeaderMap {
    let mut h = reqwest::header::HeaderMap::new();
    h.insert("Fineract-Platform-TenantId", creds.tenant_id.parse().unwrap());
    h.insert("Fineract-Tenant-App-Key", creds.app_key.parse().unwrap());
    h
}

#[derive(Debug, Clone)]
pub struct Creds {
    pub tenant_id: String,
    pub app_key: String,
}

/// Create a tenant via `POST /tenants` (asserts 201) and return its creds.
pub async fn new_tenant(c: &reqwest::Client, base: &str, prefix: &str) -> Creds {
    let tenant_id = uid(prefix);
    let body = serde_json::json!({
        "tenantId": tenant_id,
        "description": format!("Compat {tenant_id}"),
    });
    let r = c
        .post(format!("{base}/tenants"))
        .json(&body)
        .send()
        .await
        .expect("post tenants");
    assert_eq!(r.status(), 201, "create tenant {tenant_id}");
    let app_key = r.text().await.expect("app key").trim().to_string();
    assert!(!app_key.is_empty(), "app key non-empty");
    Creds {
        tenant_id,
        app_key,
    }
}

/// Create a Dummy bridge and return its id (asserts 201).
pub async fn new_bridge(
    c: &reqwest::Client,
    base: &str,
    creds: &Creds,
    provider_key: &str,
) -> i64 {
    new_bridge_with(c, base, creds, provider_key, vec![]).await
}

pub async fn new_bridge_with(
    c: &reqwest::Client,
    base: &str,
    creds: &Creds,
    provider_key: &str,
    configs: Vec<serde_json::Value>,
) -> i64 {
    let body = serde_json::json!({
        "phoneNo": "+1234567890",
        "providerName": "Compat",
        "providerDescription": "compat test",
        "providerKey": provider_key,
        "countryCode": "+91",
        "bridgeConfigurations": configs,
    });
    let r = c
        .post(format!("{base}/smsbridges"))
        .headers(auth_headers(creds))
        .json(&body)
        .send()
        .await
        .expect("post bridge");
    assert_eq!(r.status(), 201, "create bridge");
    r.json::<i64>().await.expect("bridge id")
}

pub fn sms_item(internal_id: i64, mobile: &str, message: &str, bridge_id: i64) -> serde_json::Value {
    serde_json::json!({
        "internalId": internal_id,
        "mobileNumber": mobile,
        "message": message,
        "bridgeId": bridge_id,
    })
}

pub async fn post_sms(
    c: &reqwest::Client,
    base: &str,
    creds: &Creds,
    path: &str,
    items: serde_json::Value,
) -> reqwest::Response {
    c.post(format!("{base}{path}"))
        .headers(auth_headers(creds))
        .json(&items)
        .send()
        .await
        .expect("post sms")
}

pub async fn get_details(
    c: &reqwest::Client,
    base: &str,
    creds: &Creds,
    internal_id: i64,
) -> (reqwest::StatusCode, serde_json::Value) {
    let r = c
        .get(format!("{base}/sms/details/{internal_id}"))
        .headers(auth_headers(creds))
        .send()
        .await
        .expect("get details");
    let status = r.status();
    let v: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
    (status, v)
}

// --- server lifecycle -----------------------------------------------------

static BASE: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
static CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub async fn base_url() -> String {
    BASE.get_or_init(|| async { spawn_server().await }).await.clone()
}

fn pid_file() -> std::path::PathBuf {
    std::env::temp_dir().join("message-gateway-rs-compat.pid")
}

fn kill_previous() {
    let f = pid_file();
    if let Ok(pid) = std::fs::read_to_string(&f) {
        if let Ok(pid) = pid.trim().parse::<u32>() {
            let _ = Command::new("kill")
                .arg("-9")
                .arg(pid.to_string())
                .output();
        }
        let _ = std::fs::remove_file(&f);
    }
}

fn pick_port() -> u16 {
    for port in 19591..19611u16 {
        let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_err() {
            return port;
        }
    }
    panic!("no free port in 19591..19611");
}

fn last_lines(s: &str, n: usize) -> String {
    s.lines()
        .rev()
        .take(n)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}

async fn spawn_server() -> String {
    kill_previous();
    let port = pick_port();
    let bin = env!("CARGO_BIN_EXE_message-gateway-rs");
    let log_dir = std::env::temp_dir().join("mgw-compat-logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let err_log = log_dir.join(format!("server-{port}.log"));
    let err_file = std::fs::File::create(&err_log).expect("err log");
    let mut child = Command::new(bin)
        .env("DATABASE_URL", test_db_url())
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("RETRY_WORKER_ENABLED", "false")
        .env("LOG_LEVEL", "ERROR")
        .env("LOG_DIR", &log_dir)
        .env("CORS_ALLOWED_ORIGINS", "")
        .env("APP_ENV", "test")
        .env("PROVIDER_HTTP_TIMEOUT", "10")
        .stdout(Stdio::null())
        .stderr(err_file)
        .spawn()
        .expect("spawn server binary");
    std::fs::write(pid_file(), child.id().to_string()).ok();
    let base = format!("http://127.0.0.1:{port}");
    let c = reqwest::Client::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            let tail = std::fs::read_to_string(&err_log).unwrap_or_default();
            panic!(
                "server exited early ({status}); log tail:\n{}",
                last_lines(&tail, 30)
            );
        }
        match c.get(format!("{base}/health")).send().await {
            Ok(r) if r.status() == 200 => break,
            _ => {}
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let tail = std::fs::read_to_string(&err_log).unwrap_or_default();
            panic!("server never healthy; log tail:\n{}", last_lines(&tail, 30));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    CHILD.lock().unwrap().replace(child);
    base
}
