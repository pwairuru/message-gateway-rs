//! SMS send/report/details logic, mirroring `sms_message_service.py`.
//!
//! DB persistence + lookups are fully implemented, as is the provider
//! fan-out (semaphore 10), the 100/150 status poll, and the Python quirk of
//! forcing `delivery_status = 200` after a provider returns without throwing
//! (even when the provider set 400 by return code).

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use chrono::Utc;
use tokio::sync::Semaphore;

use crate::{
    db::DbPool,
    error::AppError,
    models::{OutboundMessage, SmsBridge, SmsBridgeWithConfigs, Tenant},
    providers::ProviderRegistry,
    schemas::{DeliveryStatusData, SmsItem},
};

pub const SEND_CONCURRENCY: usize = 10;

const OUTBOUND_COLUMNS: &str = "id, tenant_id, external_id, internal_id, submitted_on_date, \
     delivered_on_date, delivery_status, delivery_error_message, source_address, \
     mobile_number, message, email, sms_bridge_id, response, type, retry_status, \
     retry_count, last_retry_at";

const BRIDGE_COLUMNS: &str = "id, tenant_id, tenant_phone_no, provider_name, country_code, \
     provider_key, description, created_on, last_modified_on";

pub struct SmsService<'a> {
    pub pool: &'a DbPool,
    pub providers: &'a ProviderRegistry,
}

impl<'a> SmsService<'a> {
    pub fn new(pool: &'a DbPool, providers: &'a ProviderRegistry) -> Self {
        Self { pool, providers }
    }

    /// Persist the batch, then fan out to providers — mirrors
    /// `send_short_message` (insert rows with defaults, commit, resolve
    /// bridges scoped to the tenant, send with concurrency 10, commit once).
    pub async fn send_short_message(
        &self,
        tenant: &Tenant,
        messages: Vec<SmsItem>,
    ) -> Result<(), AppError> {
        for m in &messages {
            m.validate()?;
        }
        tracing::info!(
            count = messages.len(),
            tenant = %tenant.tenant_id,
            id = tenant.id,
            "processing messages",
        );
        let now = Utc::now();
        let mut ids: Vec<i64> = Vec::with_capacity(messages.len());
        for m in &messages {
            let delivered_on: Option<chrono::DateTime<Utc>> = m
                .delivered_on_date
                .as_deref()
                .and_then(|s| s.parse().ok());
            let row: (i64,) = sqlx::query_as(
                "INSERT INTO m_outbound_messages (tenant_id, external_id, internal_id, \
                 submitted_on_date, delivered_on_date, delivery_status, delivery_error_message, \
                 source_address, mobile_number, message, email, sms_bridge_id, type) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) RETURNING id",
            )
            .bind(tenant.id)
            .bind(m.external_id.as_deref())
            .bind(m.internal_id)
            .bind(now)
            .bind(delivered_on)
            .bind(m.delivery_status.unwrap_or(100))
            .bind(m.delivery_error_message.as_deref())
            .bind(m.source_address.as_deref())
            .bind(&m.mobile_number)
            .bind(m.message.as_deref())
            .bind(m.email.as_deref())
            .bind(m.bridge_id)
            .bind(m.r#type.as_deref().unwrap_or("DEFAULT_TYPE"))
            .fetch_one(self.pool)
            .await?;
            ids.push(row.0);
        }
        tracing::info!(count = ids.len(), "saved messages to DB");
        self.dispatch_to_providers(tenant, &ids).await
    }

    pub async fn send_short_message_to_provider(
        &self,
        tenant: &Tenant,
        messages: Vec<SmsItem>,
        _orchestrator: Option<String>,
    ) -> Result<(), AppError> {
        // Python: identical to send_short_message (orchestrator only logged).
        self.send_short_message(tenant, messages).await
    }

    /// Resolve bridges scoped to the tenant, send concurrently (semaphore
    /// 10), and persist 200/400 back onto each row — mirrors the
    /// `asyncio.gather` block in `send_short_message`.
    async fn dispatch_to_providers(&self, tenant: &Tenant, ids: &[i64]) -> Result<(), AppError> {
        if ids.is_empty() {
            return Ok(());
        }
        let rows = sqlx::query_as::<_, OutboundMessage>(&format!(
            "SELECT {OUTBOUND_COLUMNS} FROM m_outbound_messages WHERE id = ANY($1)"
        ))
        .bind(ids.to_vec())
        .fetch_all(self.pool)
        .await?;

        let bridge_ids: Vec<i64> = rows
            .iter()
            .map(|m| m.sms_bridge_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let bridges = if bridge_ids.is_empty() {
            vec![]
        } else {
            sqlx::query_as::<_, SmsBridge>(&format!(
                "SELECT {BRIDGE_COLUMNS} FROM m_sms_bridge WHERE id = ANY($1) AND tenant_id = $2"
            ))
            .bind(&bridge_ids)
            .bind(tenant.id)
            .fetch_all(self.pool)
            .await?
        };
        let mut bridge_map: HashMap<i64, SmsBridgeWithConfigs> =
            HashMap::with_capacity(bridges.len());
        for b in bridges {
            let bridge_id = b.id;
            let bridge_configurations =
                crate::services::load_configs(self.pool, bridge_id).await?;
            bridge_map.insert(
                bridge_id,
                SmsBridgeWithConfigs {
                    bridge: b,
                    bridge_configurations,
                },
            );
        }

        // Resolve (bridge, provider) per message. Unresolvable rows get
        // 400 + the Python exception message immediately, exactly like the
        // `try/except` around bridge/provider resolution in Python.
        let mut send_list = Vec::new();
        for m in rows {
            match bridge_map.get(&m.sms_bridge_id) {
                None => {
                    let err = format!("SMS bridge {} not found", m.sms_bridge_id);
                    tracing::error!(id = m.id, error = %err, "failed to resolve bridge/provider for message");
                    mark_failed(self.pool, m.id, &err).await?;
                }
                Some(bridge) => match self.providers.get(&bridge.bridge.provider_key) {
                    None => {
                        let err =
                            format!("Provider {} not defined", bridge.bridge.provider_key);
                        tracing::error!(id = m.id, error = %err, "failed to resolve bridge/provider for message");
                        mark_failed(self.pool, m.id, &err).await?;
                    }
                    Some(provider) => send_list.push((m, bridge.clone(), provider)),
                },
            }
        }

        let sem = Arc::new(Semaphore::new(SEND_CONCURRENCY));
        let mut handles = Vec::with_capacity(send_list.len());
        for (msg, bridge, provider) in send_list {
            let sem = sem.clone();
            let pool = self.pool.clone();
            handles.push(tokio::spawn(async move {
                let _permit = sem
                    .acquire_owned()
                    .await
                    .map_err(|e| AppError::Internal(e.into()))?;
                tracing::info!(id = msg.id, bridge_id = msg.sms_bridge_id, "sending message");
                match provider.send_message(&bridge, &msg).await {
                    Ok(res) => {
                        // Python quirk: delivery_status is forced to 200 once
                        // the provider returns without throwing, even when the
                        // provider reported 400 (the reported code travels in
                        // `res.delivery_status` for tests to assert). The
                        // provider-reported error text IS persisted (Python
                        // keeps `delivery_error_message` on the row too), as
                        // are external id, response and delivered-on.
                        let response = res
                            .response_body
                            .as_deref()
                            .map(|s| truncate_chars(s, 200));
                        sqlx::query(
                            "UPDATE m_outbound_messages SET delivery_status = 200, \
                             external_id = COALESCE($1, external_id), \
                             response = COALESCE($2, response), \
                             delivered_on_date = COALESCE($3, delivered_on_date), \
                             delivery_error_message = COALESCE($4, delivery_error_message) \
                             WHERE id = $5",
                        )
                        .bind(res.external_id.as_deref())
                        .bind(response.as_deref())
                        .bind(res.delivered_on)
                        .bind(res.delivery_error_message.as_deref())
                        .bind(msg.id)
                        .execute(&pool)
                        .await?;
                        tracing::info!(id = msg.id, status = 200, "message sent successfully");
                    }
                    Err(e) => {
                        let err = e.to_string();
                        tracing::error!(id = msg.id, error = %err, "failed to send message");
                        mark_failed(&pool, msg.id, &err).await?;
                    }
                }
                Ok::<(), AppError>(())
            }));
        }
        for h in handles {
            h.await
                .map_err(|e| AppError::Internal(e.into()))??;
        }
        tracing::info!("persisted provider responses");
        Ok(())
    }

    pub async fn get_delivery_status(
        &self,
        tenant: &Tenant,
        internal_ids: Vec<i64>,
    ) -> Result<Vec<DeliveryStatusData>, AppError> {
        tracing::info!(
            tenant = %tenant.tenant_id,
            internal_ids = ?internal_ids,
            "get_delivery_status",
        );
        if internal_ids.is_empty() {
            return Ok(vec![]);
        }
        let rows = sqlx::query_as::<_, OutboundMessage>(&format!(
            "SELECT {OUTBOUND_COLUMNS} FROM m_outbound_messages \
             WHERE tenant_id = $1 AND internal_id = ANY($2)"
        ))
        .bind(tenant.id)
        .bind(&internal_ids)
        .fetch_all(self.pool)
        .await?;
        tracing::info!(count = rows.len(), "get_delivery_status: found rows");
        Ok(rows
            .iter()
            .map(|m| DeliveryStatusData {
                id: m.internal_id.map(|i| i.to_string()).unwrap_or_default(),
                external_id: m.external_id.clone().unwrap_or_default(),
                delivered_on_date: m.delivered_on_date.map(|d| d.to_rfc3339()),
                delivery_status: m.delivery_status,
                has_error: m.delivery_status == 400,
                error_message: m.delivery_error_message.clone().unwrap_or_default(),
                bridge_id: m.sms_bridge_id,
                tenant_id: m.tenant_id,
            })
            .collect())
    }

    /// For entries still at status 100/150, poll the provider via
    /// `update_status_by_message_id` and persist a changed status — mirrors
    /// `check_provider_statuses`.
    pub async fn check_provider_statuses(
        &self,
        mut statuses: Vec<DeliveryStatusData>,
        orchestrator: Option<String>,
        tenant: &Tenant,
    ) -> Result<Vec<DeliveryStatusData>, AppError> {
        for ds in &mut statuses {
            if ds.delivery_status == 100 || ds.delivery_status == 150 {
                let bridge = sqlx::query_as::<_, SmsBridge>(&format!(
                    "SELECT {BRIDGE_COLUMNS} FROM m_sms_bridge WHERE id = $1 AND tenant_id = $2"
                ))
                .bind(ds.bridge_id)
                .bind(tenant.id)
                .fetch_optional(self.pool)
                .await?;
                if let Some(b) = bridge {
                    let bridge_configurations =
                        crate::services::load_configs(self.pool, b.id).await?;
                    let full = SmsBridgeWithConfigs {
                        bridge: b,
                        bridge_configurations,
                    };
                    if let Some(provider) = self.providers.get(&full.bridge.provider_key) {
                        let new_status = provider
                            .update_status_by_message_id(
                                &full,
                                &ds.external_id,
                                orchestrator.as_deref(),
                            )
                            .await
                            .map_err(|e| AppError::Internal(e.into()))?;
                        if let Some(new_status) = new_status {
                            tracing::info!(
                                external_id = %ds.external_id,
                                status = new_status,
                                "delivery status updated",
                            );
                            ds.delivery_status = new_status;
                            ds.has_error = new_status == 400;
                            sqlx::query(
                                "UPDATE m_outbound_messages SET delivery_status = $1 \
                                 WHERE external_id = $2 AND tenant_id = $3",
                            )
                            .bind(new_status)
                            .bind(&ds.external_id)
                            .bind(tenant.id)
                            .execute(self.pool)
                            .await?;
                        }
                    }
                }
            }
        }
        Ok(statuses)
    }

    pub async fn get_message_details(
        &self,
        tenant: &Tenant,
        internal_id: i64,
    ) -> Result<OutboundMessage, AppError> {
        let msg = sqlx::query_as::<_, OutboundMessage>(&format!(
            "SELECT {OUTBOUND_COLUMNS} FROM m_outbound_messages \
             WHERE internal_id = $1 AND tenant_id = $2"
        ))
        .bind(internal_id)
        .bind(tenant.id)
        .fetch_optional(self.pool)
        .await?;
        msg.ok_or(AppError::MessageNotFound)
    }
}

async fn mark_failed(pool: &DbPool, id: i64, err: &str) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE m_outbound_messages SET delivery_status = 400, \
         delivery_error_message = $1 WHERE id = $2",
    )
    .bind(err)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}
