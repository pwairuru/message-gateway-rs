//! HTTP handlers: 1:1 routes + status codes from the Python API.
//!
//! - POST /tenants -> 201, raw app-key body (JSON content type)
//! - POST /smsbridges -> 201 id
//! - PUT /smsbridges/:id -> 200 id
//! - DELETE /smsbridges/:id -> 200 id
//! - GET /smsbridges -> 200 list
//! - GET /smsbridges/:id -> 200 or 404 `Bridge {id} not found`
//! - POST /sms -> 202 empty; POST /sms/send -> 202 empty
//! - POST /sms/report -> 200 list
//! - GET /sms/details/:internalId -> 200 or 404
//! - POST /sms/retry/mark -> 200 {"marked":n}
//! - POST /sms/retry/execute -> 200 {"total","succeeded","failed"}
//! - GET /health -> 200 {"status":"ok"}

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::json;

use crate::{
    AppState,
    auth::authenticate,
    error::AppError,
    schemas::{
        CreateBridgeRequest, CreateTenantRequest, RetryMarkRequest, SmsItem,
        UpdateBridgeRequest, MAX_REPORT_BATCH, MAX_RETRY_IDS, MAX_SMS_BATCH,
    },
    services,
    sms_service::SmsService,
};

fn json_with_status(status: StatusCode, value: serde_json::Value) -> Response {
    (status, Json(value)).into_response()
}

// --- tenants ---

pub async fn create_tenant(
    State(state): State<AppState>,
    Json(payload): Json<CreateTenantRequest>,
) -> Result<Response, AppError> {
    tracing::info!(tenant_id = %payload.tenant_id, "creating tenant");
    if payload.tenant_id.is_empty() || payload.tenant_id.len() > 32 {
        return Err(AppError::Validation("invalid tenantId".into()));
    }
    let app_key = services::create_tenant(&state.pool, &payload.tenant_id, payload.description.as_deref()).await?;
    tracing::info!(tenant_id = %payload.tenant_id, "tenant created");
    Ok(Response::builder()
        .status(StatusCode::CREATED)
        .header("content-type", "application/json")
        .body(app_key.into())
        .expect("response builds"))
}

// --- bridges ---

pub async fn create_bridge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<CreateBridgeRequest>,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    tracing::info!(
        tenant = %tenant.tenant_id,
        provider = %payload.provider_name,
        key = %payload.provider_key,
        "creating bridge",
    );
    let id = services::create_bridge(&state.pool, &tenant, payload).await?;
    tracing::info!(bridge_id = id, "bridge created");
    Ok(json_with_status(StatusCode::CREATED, json!(id)))
}

pub async fn update_bridge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bridge_id): Path<i64>,
    Json(payload): Json<UpdateBridgeRequest>,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    tracing::info!(bridge_id, tenant = %tenant.tenant_id, "updating bridge");
    // Python parity: update/delete of a missing bridge surface the
    // SMSBridgeNotFoundException text (`SMS bridge {id} not found`), while
    // GET /smsbridges/{id} maps to `Bridge {id} not found`.
    match services::update_bridge(&state.pool, &tenant, bridge_id, payload).await {
        Ok(()) => {}
        Err(AppError::BridgeNotFound(id)) => {
            return Ok((
                StatusCode::NOT_FOUND,
                Json(json!({ "detail": format!("SMS bridge {id} not found") })),
            )
                .into_response());
        }
        Err(e) => return Err(e),
    }
    tracing::info!(bridge_id, "bridge updated");
    Ok(json_with_status(StatusCode::OK, json!(bridge_id)))
}

pub async fn delete_bridge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bridge_id): Path<i64>,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    tracing::info!(bridge_id, tenant = %tenant.tenant_id, "deleting bridge");
    match services::delete_bridge(&state.pool, &tenant, bridge_id).await {
        Ok(()) => {}
        Err(AppError::BridgeNotFound(id)) => {
            return Ok((
                StatusCode::NOT_FOUND,
                Json(json!({ "detail": format!("SMS bridge {id} not found") })),
            )
                .into_response());
        }
        Err(e) => return Err(e),
    }
    tracing::info!(bridge_id, "bridge deleted");
    Ok(json_with_status(StatusCode::OK, json!(bridge_id)))
}

pub async fn list_bridges(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    let bridges = services::list_bridges(&state.pool, &tenant).await?;
    tracing::info!(count = bridges.len(), tenant = %tenant.tenant_id, "bridges listed");
    Ok(json_with_status(StatusCode::OK, json!(bridges)))
}

pub async fn get_bridge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(bridge_id): Path<i64>,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    match services::get_bridge(&state.pool, &tenant, bridge_id).await {
        Ok(b) => Ok(json_with_status(StatusCode::OK, json!(b))),
        Err(AppError::BridgeNotFound(id)) => Ok((
            StatusCode::NOT_FOUND,
            Json(json!({ "detail": format!("Bridge {id} not found") })),
        )
            .into_response()),
        Err(e) => Err(e),
    }
}

// --- sms ---

fn check_sms_batch(items: &[SmsItem]) -> Result<(), AppError> {
    if items.len() > MAX_SMS_BATCH {
        return Err(AppError::Validation(format!(
            "batch too large (max {MAX_SMS_BATCH})"
        )));
    }
    Ok(())
}

pub async fn send_sms(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Vec<SmsItem>>,
) -> Result<Response, AppError> {
    check_sms_batch(&payload)?;
    let tenant = authenticate(&headers, &state.pool).await?;
    tracing::info!(tenant = %tenant.tenant_id, count = payload.len(), "SMS send");
    SmsService::new(&state.pool, &state.providers)
        .send_short_message(&tenant, payload)
        .await?;
    tracing::info!(tenant = %tenant.tenant_id, "SMS send queued");
    Ok(StatusCode::ACCEPTED.into_response())
}

pub async fn send_sms_orchestrated(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Vec<SmsItem>>,
) -> Result<Response, AppError> {
    check_sms_batch(&payload)?;
    let tenant = authenticate(&headers, &state.pool).await?;
    let orchestrator = headers
        .get(crate::constants::X_ORCHESTRATOR)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    SmsService::new(&state.pool, &state.providers)
        .send_short_message_to_provider(&tenant, payload, orchestrator)
        .await?;
    Ok(StatusCode::ACCEPTED.into_response())
}

pub async fn delivery_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Vec<i64>>,
) -> Result<Response, AppError> {
    if payload.len() > MAX_REPORT_BATCH {
        return Err(AppError::Validation(format!(
            "batch too large (max {MAX_REPORT_BATCH})"
        )));
    }
    let tenant = authenticate(&headers, &state.pool).await?;
    tracing::info!(tenant = %tenant.tenant_id, count = payload.len(), "delivery status request");
    let orchestrator = headers
        .get(crate::constants::X_ORCHESTRATOR)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let svc = SmsService::new(&state.pool, &state.providers);
    let statuses = svc.get_delivery_status(&tenant, payload).await?;
    tracing::info!(count = statuses.len(), "delivery status results");
    let statuses = svc
        .check_provider_statuses(statuses, orchestrator, &tenant)
        .await?;
    Ok(json_with_status(StatusCode::OK, json!(statuses)))
}

pub async fn message_details(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(internal_id): Path<i64>,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    tracing::info!(tenant = %tenant.tenant_id, internal_id, "message details");
    let msg = SmsService::new(&state.pool, &state.providers)
        .get_message_details(&tenant, internal_id)
        .await?;
    Ok(json_with_status(StatusCode::OK, json!(msg)))
}

// --- retry ---

pub async fn retry_mark(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<RetryMarkRequest>>,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    let payload = body.map(|b| b.0).unwrap_or(RetryMarkRequest {
        all_failed: None,
        message_ids: None,
    });
    let svc = crate::retry::RetryService::new(&state.pool, state.config.max_retry_count);
    if payload.all_failed.unwrap_or(false) {
        let n = svc.mark_all_failed(tenant.id).await?;
        return Ok(json_with_status(StatusCode::OK, json!({ "marked": n })));
    }
    if let Some(ids) = payload.message_ids {
        if ids.len() > MAX_RETRY_IDS {
            return Err(AppError::Validation(format!(
                "batch too large (max {MAX_RETRY_IDS})"
            )));
        }
        let n = svc.mark_for_retry(tenant.id, &ids).await?;
        return Ok(json_with_status(StatusCode::OK, json!({ "marked": n })));
    }
    Err(AppError::Validation(
        "Provide 'message_ids' or 'all_failed'".into(),
    ))
}

pub async fn retry_execute(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let tenant = authenticate(&headers, &state.pool).await?;
    let svc = crate::retry::RetryService::new(&state.pool, state.config.max_retry_count);
    let result = svc.execute_retry(tenant.id).await?;
    Ok(json_with_status(StatusCode::OK, result))
}

// --- health ---

pub async fn health() -> Response {
    json_with_status(StatusCode::OK, json!({ "status": "ok" }))
}
