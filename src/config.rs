//! Runtime configuration, mirroring `app/core/config.py` + `.env.example`.
//!
//! Every variable has the same default as the Python gateway.
//! `DATABASE_URL` falls back to the same dev default; set it explicitly in
//! production.

use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub app_env: String,
    pub debug: bool,
    pub host: String,
    pub port: u16,
    /// Kept for env-parity with the Python service; the Rust binary is a
    /// single process and does not fork workers.
    pub gunicorn_workers: usize,
    pub cors_allowed_origins: Vec<String>,
    pub log_level: String,
    pub log_dir: String,
    pub retry_poll_interval_seconds: u64,
    pub retry_worker_enabled: bool,
    pub max_retry_count: i32,
    pub provider_http_timeout: f64,
}

fn env_str(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_bool(key: &str, default: bool) -> bool {
    env::var(key)
        .map(|v| v.to_lowercase() == "true")
        .unwrap_or(default)
}

fn env_int<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

impl Config {
    pub fn from_env() -> Self {
        let cors_raw = env::var("CORS_ALLOWED_ORIGINS").unwrap_or_default();
        let cors_allowed_origins = cors_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        Self {
            database_url: env_str(
                "DATABASE_URL",
                "postgresql://messagegateway:password@localhost:5432/messagegateway",
            ),
            app_env: env_str("APP_ENV", "development"),
            debug: env_bool("DEBUG", false),
            host: env_str("HOST", "0.0.0.0"),
            port: env_int("PORT", 9191u16),
            gunicorn_workers: env_int("GUNICORN_WORKERS", 2usize),
            cors_allowed_origins,
            log_level: env_str("LOG_LEVEL", "INFO").to_uppercase(),
            log_dir: env_str("LOG_DIR", "/var/log/message-gateway"),
            retry_poll_interval_seconds: env_int("RETRY_POLL_INTERVAL_SECONDS", 300u64),
            retry_worker_enabled: env_bool("RETRY_WORKER_ENABLED", true),
            max_retry_count: env_int("MAX_RETRY_COUNT", 10i32),
            provider_http_timeout: env::var("PROVIDER_HTTP_TIMEOUT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(10.0),
        }
    }

    /// SQLx wants a `postgres://` URL; the Python default uses the
    /// `postgresql+psycopg://` SQLAlchemy form, so translate it.
    pub fn sqlx_database_url(&self) -> String {
        let u = self.database_url.clone();
        if let Some(rest) = u.strip_prefix("postgresql+psycopg://") {
            format!("postgres://{rest}")
        } else if let Some(rest) = u.strip_prefix("postgresql://") {
            format!("postgres://{rest}")
        } else {
            u
        }
    }
}
