//! Authentication helper, mirroring `app/api/deps.py::authenticate` +
//! `SecurityService`.
//!
//! - Missing headers -> 401 "Missing authentication headers: ..."
//! - Unknown tenant/key -> 401 "Invalid credentials"

use axum::http::HeaderMap;

use crate::{
    constants::{TENANT_APPKEY_HEADER, TENANT_IDENTIFIER_HEADER},
    db::DbPool,
    error::AppError,
    models::Tenant,
};

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

pub async fn authenticate(headers: &HeaderMap, pool: &DbPool) -> Result<Tenant, AppError> {
    let tenant_id = header_value(headers, TENANT_IDENTIFIER_HEADER);
    let tenant_app_key = header_value(headers, TENANT_APPKEY_HEADER);
    let (Some(tenant_id), Some(tenant_app_key)) = (tenant_id, tenant_app_key) else {
        tracing::warn!("auth failed: missing authentication headers");
        return Err(AppError::Unauthorized(format!(
            "Missing authentication headers: {TENANT_IDENTIFIER_HEADER}, {TENANT_APPKEY_HEADER}"
        )));
    };
    if tenant_id.is_empty() || tenant_app_key.is_empty() {
        tracing::warn!("auth failed: missing authentication headers");
        return Err(AppError::Unauthorized(format!(
            "Missing authentication headers: {TENANT_IDENTIFIER_HEADER}, {TENANT_APPKEY_HEADER}"
        )));
    }
    let tenant = sqlx::query_as::<_, Tenant>(
        "SELECT id, tenant_id, tenant_app_key, description FROM m_tenants \
         WHERE tenant_id = $1 AND tenant_app_key = $2",
    )
    .bind(&tenant_id)
    .bind(&tenant_app_key)
    .fetch_optional(pool)
    .await?;
    tenant.ok_or_else(|| {
        // Never log the app key.
        tracing::warn!(tenant_id = %tenant_id, "auth failed: invalid credentials");
        AppError::TenantInvalid
    })
}

/// `uuid4().hex` API key generation, mirroring
/// `SecurityService.generate_api_key` (duplicate -> `SecurityException`).
pub fn generate_api_key() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
