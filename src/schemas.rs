//! Request schemas, mirroring `app/api/schemas.py`.
//!
//! Batch caps: MAX_SMS_BATCH=100, MAX_REPORT_BATCH=500, MAX_RETRY_IDS=500,
//! MAX_BRIDGE_CONFIGS=20.

use serde::{Deserialize, Serialize};

use crate::{error::AppError, phone::is_valid_phone};

pub const MAX_SMS_BATCH: usize = 100;
pub const MAX_REPORT_BATCH: usize = 500;
pub const MAX_RETRY_IDS: usize = 500;
pub const MAX_BRIDGE_CONFIGS: usize = 20;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmsItem {
    pub internal_id: Option<i64>,
    pub mobile_number: String,
    pub message: Option<String>,
    pub bridge_id: i64,
    pub external_id: Option<String>,
    #[serde(default)]
    pub delivered_on_date: Option<String>,
    pub delivery_status: Option<i32>,
    pub delivery_error_message: Option<String>,
    pub source_address: Option<String>,
    pub email: Option<String>,
    pub r#type: Option<String>,
}

impl SmsItem {
    pub fn validate(&self) -> Result<(), AppError> {
        if self.mobile_number.is_empty() || self.mobile_number.len() > 32 {
            return Err(AppError::Validation("invalid mobileNumber".into()));
        }
        if !is_valid_phone(&self.mobile_number) {
            return Err(AppError::Validation("invalid mobileNumber".into()));
        }
        if self.message.as_ref().map(|m| m.len() > 4096).unwrap_or(false) {
            return Err(AppError::Validation("message too long".into()));
        }
        if self.external_id.as_ref().map(|s| s.len() > 100).unwrap_or(false) {
            return Err(AppError::Validation("externalId too long".into()));
        }
        if self
            .delivery_error_message
            .as_ref()
            .map(|s| s.len() > 500)
            .unwrap_or(false)
        {
            return Err(AppError::Validation("deliveryErrorMessage too long".into()));
        }
        if self
            .source_address
            .as_ref()
            .map(|s| s.len() > 100)
            .unwrap_or(false)
        {
            return Err(AppError::Validation("sourceAddress too long".into()));
        }
        if self.email.as_ref().map(|s| s.len() > 255).unwrap_or(false) {
            return Err(AppError::Validation("email too long".into()));
        }
        if self.r#type.as_ref().map(|s| s.len() > 30).unwrap_or(false) {
            return Err(AppError::Validation("type too long".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RetryMarkRequest {
    #[serde(default, alias = "allFailed")]
    pub all_failed: Option<bool>,
    #[serde(default, alias = "messageIds")]
    pub message_ids: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeConfigItem {
    pub config_name: String,
    pub config_value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTenantRequest {
    pub tenant_id: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBridgeRequest {
    pub phone_no: String,
    pub provider_name: String,
    pub provider_description: String,
    pub provider_key: String,
    pub country_code: String,
    #[serde(default)]
    pub bridge_configurations: Vec<BridgeConfigItem>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBridgeRequest {
    pub phone_no: Option<String>,
    pub provider_name: Option<String>,
    pub provider_description: Option<String>,
    pub provider_key: Option<String>,
    pub country_code: Option<String>,
    pub bridge_configurations: Option<Vec<BridgeConfigItem>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryStatusData {
    pub id: String,
    pub external_id: String,
    pub delivered_on_date: Option<String>,
    pub delivery_status: i32,
    pub has_error: bool,
    pub error_message: String,
    pub bridge_id: i64,
    pub tenant_id: i64,
}
