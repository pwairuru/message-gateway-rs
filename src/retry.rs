//! Retry marking + retry execution, mirroring `retry_service.py`.

use std::sync::Arc;

use chrono::Utc;
use tokio::sync::Semaphore;

use crate::{
    db::DbPool,
    error::AppError,
    models::{OutboundMessage, SmsBridge, SmsBridgeWithConfigs},
    providers::{ProviderContext, ProviderRegistry},
};

pub const RETRY_BATCH_LIMIT: i64 = 100;
pub const RETRY_CONCURRENCY: usize = 5;

const OUTBOUND_COLUMNS: &str = "id, tenant_id, external_id, internal_id, submitted_on_date, \
     delivered_on_date, delivery_status, delivery_error_message, source_address, \
     mobile_number, message, email, sms_bridge_id, response, type, retry_status, \
     retry_count, last_retry_at";

const BRIDGE_COLUMNS: &str = "id, tenant_id, tenant_phone_no, provider_name, country_code, \
     provider_key, description, created_on, last_modified_on";

pub struct RetryService<'a> {
    pub pool: &'a DbPool,
    pub max_retry_count: i32,
    pub providers: Option<ProviderRegistry>,
}

impl<'a> RetryService<'a> {
    pub fn new(pool: &'a DbPool, max_retry_count: i32) -> Self {
        Self {
            pool,
            max_retry_count,
            providers: None,
        }
    }

    /// Mark explicit ids (must currently be failed) as pending.
    pub async fn mark_for_retry(
        &self,
        tenant_pk: i64,
        message_ids: &[i64],
    ) -> Result<usize, AppError> {
        if message_ids.is_empty() {
            return Ok(0);
        }
        let rows = sqlx::query_as::<_, OutboundMessage>(&format!(
            "SELECT {OUTBOUND_COLUMNS} FROM m_outbound_messages \
             WHERE id = ANY($1) AND tenant_id = $2 AND delivery_status = 400"
        ))
        .bind(message_ids.to_vec())
        .bind(tenant_pk)
        .fetch_all(self.pool)
        .await?;
        let ids: Vec<i64> = rows.iter().map(|m| m.id).collect();
        if !ids.is_empty() {
            sqlx::query("UPDATE m_outbound_messages SET retry_status = 'pending' WHERE id = ANY($1)")
                .bind(&ids)
                .execute(self.pool)
                .await?;
        }
        tracing::info!(count = ids.len(), tenant_pk, "marked messages for retry");
        Ok(ids.len())
    }

    /// Mark every failed message of the tenant as pending.
    pub async fn mark_all_failed(&self, tenant_pk: i64) -> Result<usize, AppError> {
        let res = sqlx::query(
            "UPDATE m_outbound_messages SET retry_status = 'pending' \
             WHERE tenant_id = $1 AND delivery_status = 400",
        )
        .bind(tenant_pk)
        .execute(self.pool)
        .await?;
        let n = res.rows_affected() as usize;
        tracing::info!(count = n, tenant_pk, "marked all failed messages for retry");
        Ok(n)
    }

    /// Fetch up to `RETRY_BATCH_LIMIT` pending rows
    /// (`retry_count < max_retry_count`), resend via providers with
    /// concurrency 5, update
    /// `delivery_status`/`retry_status`/`retry_count`/`last_retry_at`, return
    /// `{"total","succeeded","failed"}` — mirrors `execute_retry`.
    ///
    /// `tenant_pk == 0` means "no tenant filter" (all tenants), mirroring
    /// Python's `tenant_id=None`. No real tenant has pk 0 (BIGSERIAL starts
    /// at 1); this keeps both existing call sites working: the HTTP handler
    /// passes a real tenant id (scoped, like Python's `tenant.id`), and the
    /// background worker passes 0 (unscoped, like Python's bare
    /// `execute_retry()`).
    pub async fn execute_retry(
        &self,
        tenant_pk: i64,
    ) -> Result<serde_json::Value, AppError> {
        let providers = self.providers.clone().unwrap_or_else(|| {
            ProviderRegistry::with_all_defaults(ProviderContext::new(10.0))
        });
        let scoped = tenant_pk != 0;

        let messages: Vec<OutboundMessage> = if scoped {
            sqlx::query_as::<_, OutboundMessage>(&format!(
                "SELECT {OUTBOUND_COLUMNS} FROM m_outbound_messages \
                 WHERE retry_status = 'pending' AND retry_count < $1 AND tenant_id = $2 \
                 LIMIT $3"
            ))
            .bind(self.max_retry_count)
            .bind(tenant_pk)
            .bind(RETRY_BATCH_LIMIT)
            .fetch_all(self.pool)
            .await?
        } else {
            sqlx::query_as::<_, OutboundMessage>(&format!(
                "SELECT {OUTBOUND_COLUMNS} FROM m_outbound_messages \
                 WHERE retry_status = 'pending' AND retry_count < $1 \
                 LIMIT $2"
            ))
            .bind(self.max_retry_count)
            .bind(RETRY_BATCH_LIMIT)
            .fetch_all(self.pool)
            .await?
        };

        let sem = Arc::new(Semaphore::new(RETRY_CONCURRENCY));
        let mut handles = Vec::with_capacity(messages.len());
        for m in messages {
            let sem = sem.clone();
            let pool = self.pool.clone();
            let providers = providers.clone();
            handles.push(tokio::spawn(async move {
                let _permit = sem
                    .acquire_owned()
                    .await
                    .map_err(|e| AppError::Internal(e.into()))?;
                Ok::<bool, AppError>(
                    retry_one(&pool, &providers, &m, scoped, tenant_pk).await?,
                )
            }));
        }
        let mut succeeded = 0usize;
        let mut failed = 0usize;
        for h in handles {
            let ok: bool = h.await.map_err(|e| AppError::Internal(e.into()))??;
            if ok {
                succeeded += 1;
            } else {
                failed += 1;
            }
        }
        tracing::info!(
            total = succeeded + failed,
            succeeded,
            failed,
            "retry executed"
        );
        Ok(serde_json::json!({
            "total": succeeded + failed,
            "succeeded": succeeded,
            "failed": failed,
        }))
    }
}

/// Resend one pending message. Always bumps `retry_count` and stamps
/// `last_retry_at` (the `finally` block in Python) via a single UPDATE per
/// outcome path. Returns true on success.
async fn retry_one(
    pool: &DbPool,
    providers: &ProviderRegistry,
    m: &OutboundMessage,
    scoped: bool,
    tenant_pk: i64,
) -> Result<bool, AppError> {
    sqlx::query("UPDATE m_outbound_messages SET retry_status = 'in_progress' WHERE id = $1")
        .bind(m.id)
        .execute(pool)
        .await?;

    // Bridge scoped exactly like Python: to the passed tenant when given,
    // otherwise to the message's own tenant.
    let bridge: Option<SmsBridge> = if scoped {
        sqlx::query_as::<_, SmsBridge>(&format!(
            "SELECT {BRIDGE_COLUMNS} FROM m_sms_bridge WHERE id = $1 AND tenant_id = $2"
        ))
        .bind(m.sms_bridge_id)
        .bind(tenant_pk)
        .fetch_optional(pool)
        .await?
    } else {
        sqlx::query_as::<_, SmsBridge>(&format!(
            "SELECT {BRIDGE_COLUMNS} FROM m_sms_bridge WHERE id = $1 AND tenant_id = $2"
        ))
        .bind(m.sms_bridge_id)
        .bind(m.tenant_id)
        .fetch_optional(pool)
        .await?
    };

    let outcome: Result<Option<crate::providers::ProviderSendResult>, String> = match bridge {
        None => Err(format!("SMS bridge {} not found", m.sms_bridge_id)),
        Some(b) => match providers.get(&b.provider_key) {
            None => Err(format!("Provider {} not defined", b.provider_key)),
            Some(provider) => {
                let bridge_configurations =
                    crate::services::load_configs(pool, b.id).await?;
                let full = SmsBridgeWithConfigs {
                    bridge: b,
                    bridge_configurations,
                };
                match provider.send_message(&full, m).await {
                    Ok(res) => Ok(Some(res)),
                    Err(e) => Err(e.to_string()),
                }
            }
        },
    };

    let now = Utc::now();
    match outcome {
        Ok(res) => {
            // Python quirk (mirrors sms_service): the provider-reported
            // status is overridden to 200 — only a thrown error yields 400.
            // The error text is merged (Python keeps a provider-set message
            // but never clears a pre-existing one on paths that set none).
            let (external_id, response, delivered_on, error_message) = match res {
                Some(r) => (
                    r.external_id,
                    r.response_body.map(|s| s.chars().take(200).collect::<String>()),
                    r.delivered_on.or(Some(now)),
                    r.delivery_error_message,
                ),
                None => (None, None, Some(now), None),
            };
            sqlx::query(
                "UPDATE m_outbound_messages SET delivery_status = 200, \
                 delivered_on_date = $1, retry_status = 'completed', \
                 external_id = COALESCE($2, external_id), \
                 response = COALESCE($3, response), \
                 delivery_error_message = COALESCE($4, delivery_error_message), \
                 retry_count = retry_count + 1, last_retry_at = $5 \
                 WHERE id = $6",
            )
            .bind(delivered_on)
            .bind(external_id.as_deref())
            .bind(response.as_deref())
            .bind(error_message.as_deref())
            .bind(now)
            .bind(m.id)
            .execute(pool)
            .await?;
            tracing::info!(id = m.id, "retry succeeded");
            Ok(true)
        }
        Err(err) => {
            tracing::error!(id = m.id, error = %err, "retry failed");
            sqlx::query(
                "UPDATE m_outbound_messages SET delivery_status = 400, \
                 delivery_error_message = $1, retry_status = 'failed', \
                 retry_count = retry_count + 1, last_retry_at = $2 \
                 WHERE id = $3",
            )
            .bind(&err)
            .bind(now)
            .bind(m.id)
            .execute(pool)
            .await?;
            Ok(false)
        }
    }
}
