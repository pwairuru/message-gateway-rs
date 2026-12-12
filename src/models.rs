//! Row structs matching the 4 tables exactly
//! (`app/models/models.py` + alembic 001/002/003).
//!
//! Column names and max lengths:
//! - m_tenants(id, tenant_id[32] UNIQUE, tenant_app_key[100], description[500?])
//! - m_sms_bridge(id, tenant_id FK, tenant_phone_no[255], provider_name[100],
//!   country_code[5], provider_key[100], description[500], created_on,
//!   last_modified_on)
//! - m_sms_bridge_configuration(id, sms_bridge_id FK, config_name[100],
//!   config_value[500])
//! - m_outbound_messages(id, tenant_id, external_id[100?], internal_id?,
//!   submitted_on_date, delivered_on_date, delivery_status,
//!   delivery_error_message[500?], source_address[100?], mobile_number[255],
//!   message[4096?], email, sms_bridge_id FK, response[200?], type[30],
//!   retry_status[20?], retry_count, last_retry_at?)

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct Tenant {
    pub id: i64,
    pub tenant_id: String,
    pub tenant_app_key: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct SmsBridge {
    pub id: i64,
    pub tenant_id: i64,
    pub tenant_phone_no: String,
    pub provider_name: String,
    pub country_code: String,
    pub provider_key: String,
    pub description: String,
    pub created_on: Option<DateTime<Utc>>,
    pub last_modified_on: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct SmsBridgeConfig {
    pub id: i64,
    pub sms_bridge_id: i64,
    pub config_name: String,
    pub config_value: String,
}

/// Bridge + its configurations (replaces the SQLModel relationship).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmsBridgeWithConfigs {
    #[serde(flatten)]
    pub bridge: SmsBridge,
    pub bridge_configurations: Vec<SmsBridgeConfig>,
}

impl SmsBridgeWithConfigs {
    pub fn get_config_value(&self, name: &str) -> Option<&str> {
        self.bridge_configurations
            .iter()
            .find(|c| c.config_name == name)
            .map(|c| c.config_value.as_str())
    }
}

#[derive(Debug, Clone, sqlx::FromRow, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub id: i64,
    pub tenant_id: i64,
    pub external_id: Option<String>,
    pub internal_id: Option<i64>,
    pub submitted_on_date: Option<DateTime<Utc>>,
    pub delivered_on_date: Option<DateTime<Utc>>,
    pub delivery_status: i32,
    pub delivery_error_message: Option<String>,
    pub source_address: Option<String>,
    pub mobile_number: String,
    pub message: Option<String>,
    pub email: Option<String>,
    pub sms_bridge_id: i64,
    pub response: Option<String>,
    pub r#type: String,
    pub retry_status: Option<String>,
    pub retry_count: i32,
    pub last_retry_at: Option<DateTime<Utc>>,
}
