//! Message Gateway (Rust port of `py-message-gateway`).
//!
//! Axum router with 1:1 routes/status codes, trailing-slash 307 middleware,
//! request logging with secret masking, and CORS deny-by-default.

mod auth;
mod config;
mod constants;
mod db;
mod error;
mod handlers;
mod logging;
mod masking;
mod models;
mod phone;
mod providers;
mod retry;
mod schemas;
mod services;
mod sms_service;

use std::{sync::Arc, time::Instant};

use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use tower_http::cors::CorsLayer;

use config::Config;
use db::DbPool;
use masking::mask_sensitive;
use providers::{ProviderContext, ProviderRegistry};

#[derive(Clone)]
pub struct AppState {
    pub pool: DbPool,
    pub config: Arc<Config>,
    pub providers: ProviderRegistry,
}

/// Strip trailing slash (len>1) with a 307 redirect — mirrors
/// `StripTrailingSlashMiddleware`.
async fn strip_trailing_slash(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if path.len() > 1 && path.ends_with('/') {
        let new_path = path.trim_end_matches('/').to_string();
        let new_url = match req.uri().query() {
            Some(q) => format!("{new_path}?{q}"),
            None => new_path,
        };
        return Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header("location", new_url)
            .body(Body::from(""))
            .expect("redirect builds")
            .into_response();
    }
    next.run(req).await
}

/// Request log with secret masking — mirrors `RequestLogMiddleware`.
/// Emits method, masked path, status and elapsed ms.
async fn request_log(req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().clone();
    let url = mask_sensitive(&req.uri().to_string());
    let res = next.run(req).await;
    tracing::info!(
        method = %method,
        path = %url,
        status = %res.status(),
        elapsed_ms = format!("{:.1}", start.elapsed().as_secs_f64() * 1000.0),
        "request",
    );
    res
}

fn cors_layer(config: &Config) -> CorsLayer {
    if config.cors_allowed_origins.is_empty() {
        // Deny by default: reflect no origin (no CORS headers emitted).
        return CorsLayer::new();
    }
    let origins: Vec<header::HeaderValue> = config
        .cors_allowed_origins
        .iter()
        .filter_map(|o| o.parse().ok())
        .collect();
    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::HeaderName::from_static("fineract-platform-tenantid"),
            header::HeaderName::from_static("fineract-tenant-app-key"),
            header::HeaderName::from_static("x-orchestrator"),
        ])
        .allow_credentials(false)
}

pub fn build_router(state: AppState, config: &Config) -> Router {
    Router::new()
        .route("/tenants", post(handlers::create_tenant))
        .route("/smsbridges", post(handlers::create_bridge).get(handlers::list_bridges))
        .route(
            "/smsbridges/{bridge_id}",
            put(handlers::update_bridge)
                .delete(handlers::delete_bridge)
                .get(handlers::get_bridge),
        )
        .route("/sms", post(handlers::send_sms))
        .route("/sms/send", post(handlers::send_sms_orchestrated))
        .route("/sms/report", post(handlers::delivery_report))
        .route("/sms/details/{internal_id}", get(handlers::message_details))
        .route("/sms/retry/mark", post(handlers::retry_mark))
        .route("/sms/retry/execute", post(handlers::retry_execute))
        .route("/health", get(handlers::health))
        // NOTE: fallback must precede the layers: in axum a fallback added
        // after `.layer()` escapes the middleware stack, which would hide
        // 404s from the request log and — worse — bypass the trailing-slash
        // 307 redirect for exactly the paths it exists to handle.
        .fallback(|| async { (StatusCode::NOT_FOUND, "Not Found") })
        .layer(middleware::from_fn(strip_trailing_slash))
        .layer(middleware::from_fn(request_log))
        .layer(cors_layer(config))
        .with_state(state)
}

/// Boxed startup banner, emitted at INFO so it lands in BOTH console and
/// file. Double-line top/bottom, centered title, aligned KEY=VALUE rows for
/// every env knob; secrets (db password, token-like values) masked.
const BANNER_WIDTH: usize = 60;
const BANNER_KEY_WIDTH: usize = 28;

fn banner_border(top: bool) -> String {
    let fill = "═".repeat(BANNER_WIDTH + 2);
    if top {
        format!("╔{fill}╗")
    } else {
        format!("╚{fill}╝")
    }
}

fn banner_mid() -> String {
    format!("╠{}╣", "═".repeat(BANNER_WIDTH + 2))
}

fn banner_row(content: &str) -> String {
    let mut c: String = content.chars().take(BANNER_WIDTH).collect();
    while c.len() < BANNER_WIDTH {
        c.push(' ');
    }
    format!("║ {c} ║")
}

fn banner_centered(content: &str) -> String {
    let c: String = content.chars().take(BANNER_WIDTH).collect();
    let len: usize = c.chars().count();
    let pad = BANNER_WIDTH.saturating_sub(len);
    let left = pad / 2;
    let right = pad - left;
    format!("║ {}{c}{} ║", " ".repeat(left), " ".repeat(right))
}

fn banner_kv(key: &str, value: &str) -> String {
    let mut row = format!("{key:<BANNER_KEY_WIDTH$} = {value}");
    if row.chars().count() > BANNER_WIDTH {
        row = row.chars().take(BANNER_WIDTH - 1).collect();
        row.push('…');
    }
    banner_row(&row)
}

fn startup_banner(config: &Config) {
    tracing::info!("{}", banner_border(true));
    tracing::info!(
        "{}",
        banner_centered(&format!(
            "Message Gateway (Rust) v{}",
            env!("CARGO_PKG_VERSION")
        ))
    );
    tracing::info!("{}", banner_mid());
    let origins = if config.cors_allowed_origins.is_empty() {
        "(deny all)".to_string()
    } else {
        config.cors_allowed_origins.join(",")
    };
    for (k, v) in [
        ("DATABASE_URL", mask_sensitive(&config.sqlx_database_url())),
        ("APP_ENV", config.app_env.clone()),
        ("DEBUG", config.debug.to_string()),
        ("HOST", config.host.clone()),
        ("PORT", config.port.to_string()),
        ("LOG_LEVEL", config.log_level.clone()),
        ("LOG_DIR", config.log_dir.clone()),
        ("CORS_ALLOWED_ORIGINS", mask_sensitive(&origins)),
        (
            "RETRY_POLL_INTERVAL_SECONDS",
            config.retry_poll_interval_seconds.to_string(),
        ),
        (
            "RETRY_WORKER_ENABLED",
            config.retry_worker_enabled.to_string(),
        ),
        ("MAX_RETRY_COUNT", config.max_retry_count.to_string()),
        (
            "PROVIDER_HTTP_TIMEOUT",
            config.provider_http_timeout.to_string(),
        ),
        ("POOL_SIZE", db::DB_POOL_MAX.to_string()),
    ] {
        tracing::info!("{}", banner_kv(k, &v));
    }
    tracing::info!("{}", banner_border(false));
}

fn shutdown_banner() {
    tracing::info!("{}", banner_border(true));
    tracing::info!(
        "{}",
        banner_centered("Message Gateway (Rust) — shutting down")
    );
    tracing::info!("{}", banner_border(false));
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("ctrl_c handler installed");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("sigterm handler installed")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

async fn run_retry_worker(pool: DbPool, config: Arc<Config>) {
    if !config.retry_worker_enabled {
        tracing::info!("retry worker disabled");
        return;
    }
    let interval = std::time::Duration::from_secs(config.retry_poll_interval_seconds);
    tracing::info!("retry worker started (every {}s)", interval.as_secs());
    loop {
        tokio::time::sleep(interval).await;
        // NOTE: execute_retry is a wave-2 stub (todo!()). Each tick runs in
        // its own task so a stub panic (JoinError) only skips that tick; the
        // server keeps serving.
        let pool = pool.clone();
        let max_retry_count = config.max_retry_count;
        let tick = tokio::spawn(async move {
            retry::RetryService::new(&pool, max_retry_count)
                .execute_retry(0)
                .await
        });
        match tick.await {
            Ok(Ok(summary)) => tracing::info!("retry tick done: {summary}"),
            Ok(Err(e)) => tracing::error!("retry tick failed: {e}"),
            Err(join_err) => tracing::warn!("retry tick panicked (stub?): {join_err}"),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Arc::new(Config::from_env());
    logging::init(&config);
    startup_banner(&config);

    let pool = db::create_pool(&config).await?;
    db::run_migrations(&pool).await?;

    let providers =
        ProviderRegistry::with_all_defaults(ProviderContext::new(config.provider_http_timeout));
    let state = AppState {
        pool: pool.clone(),
        config: config.clone(),
        providers,
    };

    // Background retry worker (mirrors RetryWorker lifespan task).
    {
        let pool = pool.clone();
        let config = config.clone();
        tokio::spawn(async move { run_retry_worker(pool, config).await });
    }

    let app = build_router(state, &config);
    let addr = format!("{}:{}", config.host, config.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on {addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    shutdown_banner();
    Ok(())
}
