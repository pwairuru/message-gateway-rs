//! Tenant + SMS-bridge CRUD, mirroring `tenant_service.py`,
//! `sms_bridge_service.py` and `security_service.py`.

use chrono::Utc;

use crate::{
    auth::generate_api_key,
    db::DbPool,
    error::AppError,
    models::{SmsBridge, SmsBridgeConfig, SmsBridgeWithConfigs, Tenant},
    schemas::{CreateBridgeRequest, UpdateBridgeRequest},
};

pub async fn create_tenant(
    pool: &DbPool,
    tenant_id: &str,
    description: Option<&str>,
) -> Result<String, AppError> {
    if tenant_id.len() > 32 {
        return Err(AppError::Validation("tenantId too long".into()));
    }
    if description.map(|d| d.len() > 500).unwrap_or(false) {
        return Err(AppError::Validation("description too long".into()));
    }
    let existing = sqlx::query_as::<_, Tenant>(
        "SELECT id, tenant_id, tenant_app_key, description FROM m_tenants WHERE tenant_id = $1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    if existing.is_some() {
        tracing::warn!(tenant_id = %tenant_id, "tenant creation failed: already exists");
        return Err(AppError::Conflict(format!(
            "Tenant {tenant_id} already exists"
        )));
    }
    tracing::info!(tenant_id = %tenant_id, "creating tenant");
    let app_key = generate_api_key();
    let row: (i64,) = sqlx::query_as(
        "INSERT INTO m_tenants (tenant_id, tenant_app_key, description) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(tenant_id)
    .bind(&app_key)
    .bind(description)
    .fetch_one(pool)
    .await?;
    tracing::info!(id = row.0, tenant_id = %tenant_id, "tenant created");
    Ok(app_key)
}

async fn find_bridge(pool: &DbPool, tenant_pk: i64, bridge_id: i64) -> Result<SmsBridge, AppError> {
    let bridge = sqlx::query_as::<_, SmsBridge>(
        "SELECT id, tenant_id, tenant_phone_no, provider_name, country_code, \
         provider_key, description, created_on, last_modified_on \
         FROM m_sms_bridge WHERE id = $1 AND tenant_id = $2",
    )
    .bind(bridge_id)
    .bind(tenant_pk)
    .fetch_optional(pool)
    .await?;
    bridge.ok_or(AppError::BridgeNotFound(bridge_id))
}

pub async fn load_configs(pool: &DbPool, bridge_id: i64) -> Result<Vec<SmsBridgeConfig>, AppError> {
    let rows = sqlx::query_as::<_, SmsBridgeConfig>(
        "SELECT id, sms_bridge_id, config_name, config_value \
         FROM m_sms_bridge_configuration WHERE sms_bridge_id = $1 ORDER BY id",
    )
    .bind(bridge_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn with_configs(pool: &DbPool, bridge: SmsBridge) -> Result<SmsBridgeWithConfigs, AppError> {
    let bridge_configurations = load_configs(pool, bridge.id).await?;
    Ok(SmsBridgeWithConfigs {
        bridge,
        bridge_configurations,
    })
}

pub async fn create_bridge(
    pool: &DbPool,
    tenant: &Tenant,
    payload: CreateBridgeRequest,
) -> Result<i64, AppError> {
    let now = Utc::now();
    let row: (i64,) = sqlx::query_as(
        "INSERT INTO m_sms_bridge (tenant_id, tenant_phone_no, provider_name, \
         country_code, provider_key, description, created_on) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(tenant.id)
    .bind(&payload.phone_no)
    .bind(&payload.provider_name)
    .bind(&payload.country_code)
    .bind(&payload.provider_key)
    .bind(&payload.provider_description)
    .bind(now)
    .fetch_one(pool)
    .await?;
    for cfg in &payload.bridge_configurations {
        sqlx::query(
            "INSERT INTO m_sms_bridge_configuration (sms_bridge_id, config_name, config_value) \
             VALUES ($1, $2, $3)",
        )
        .bind(row.0)
        .bind(&cfg.config_name)
        .bind(&cfg.config_value)
        .execute(pool)
        .await?;
    }
    tracing::info!(bridge_id = row.0, tenant = %tenant.tenant_id, "bridge created");
    Ok(row.0)
}

pub async fn update_bridge(
    pool: &DbPool,
    tenant: &Tenant,
    bridge_id: i64,
    payload: UpdateBridgeRequest,
) -> Result<(), AppError> {
    let mut bridge = find_bridge(pool, tenant.id, bridge_id).await?;
    if let Some(v) = payload.phone_no {
        bridge.tenant_phone_no = v;
    }
    if let Some(v) = payload.provider_name {
        bridge.provider_name = v;
    }
    if let Some(v) = payload.provider_key {
        bridge.provider_key = v;
    }
    if let Some(v) = payload.country_code {
        bridge.country_code = v;
    }
    if let Some(v) = payload.provider_description {
        bridge.description = v;
    }
    bridge.last_modified_on = Some(Utc::now());
    sqlx::query(
        "UPDATE m_sms_bridge SET tenant_phone_no = $1, provider_name = $2, \
         provider_key = $3, country_code = $4, description = $5, \
         last_modified_on = $6 WHERE id = $7",
    )
    .bind(&bridge.tenant_phone_no)
    .bind(&bridge.provider_name)
    .bind(&bridge.provider_key)
    .bind(&bridge.country_code)
    .bind(&bridge.description)
    .bind(bridge.last_modified_on)
    .bind(bridge_id)
    .execute(pool)
    .await?;
    if let Some(configs) = payload.bridge_configurations {
        sqlx::query("DELETE FROM m_sms_bridge_configuration WHERE sms_bridge_id = $1")
            .bind(bridge_id)
            .execute(pool)
            .await?;
        for cfg in &configs {
            sqlx::query(
                "INSERT INTO m_sms_bridge_configuration (sms_bridge_id, config_name, config_value) \
                 VALUES ($1, $2, $3)",
            )
            .bind(bridge_id)
            .bind(&cfg.config_name)
            .bind(&cfg.config_value)
            .execute(pool)
            .await?;
        }
    }
    tracing::info!(bridge_id, tenant = %tenant.tenant_id, "bridge updated");
    Ok(())
}

pub async fn delete_bridge(
    pool: &DbPool,
    tenant: &Tenant,
    bridge_id: i64,
) -> Result<(), AppError> {
    find_bridge(pool, tenant.id, bridge_id).await?;
    sqlx::query("DELETE FROM m_sms_bridge_configuration WHERE sms_bridge_id = $1")
        .bind(bridge_id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM m_sms_bridge WHERE id = $1")
        .bind(bridge_id)
        .execute(pool)
        .await?;
    tracing::info!(bridge_id, tenant = %tenant.tenant_id, "bridge deleted");
    Ok(())
}

pub async fn list_bridges(
    pool: &DbPool,
    tenant: &Tenant,
) -> Result<Vec<SmsBridgeWithConfigs>, AppError> {
    let bridges = sqlx::query_as::<_, SmsBridge>(
        "SELECT id, tenant_id, tenant_phone_no, provider_name, country_code, \
         provider_key, description, created_on, last_modified_on \
         FROM m_sms_bridge WHERE tenant_id = $1 ORDER BY id",
    )
    .bind(tenant.id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(bridges.len());
    for b in bridges {
        out.push(with_configs(pool, b).await?);
    }
    tracing::info!(count = out.len(), tenant = %tenant.tenant_id, "bridges retrieved");
    Ok(out)
}

pub async fn get_bridge(
    pool: &DbPool,
    tenant: &Tenant,
    bridge_id: i64,
) -> Result<SmsBridgeWithConfigs, AppError> {
    let bridge = find_bridge(pool, tenant.id, bridge_id).await.map_err(|_| {
        // Match Python: GET /smsbridges/{id} -> 404 `Bridge {id} not found`.
        AppError::BridgeNotFound(bridge_id)
    })?;
    with_configs(pool, bridge).await
}
