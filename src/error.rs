//! Error type + HTTP mapping, mirroring the exception handlers in
//! `app/main.py`:
//! - bridge-not-found -> 404, message-not-found -> 404,
//! - tenant-invalid -> 401 `{"detail": "Invalid credentials"}`,
//! - gateway-error -> 400. Plus 409 (duplicate tenant), 422 (validation),
//! - 401 (missing/bad auth), 500 (internal).

use axum::{Json, http::StatusCode, response::{IntoResponse, Response}};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Bridge {0} not found")]
    BridgeNotFound(i64),
    #[error("Message not found")]
    MessageNotFound,
    #[error("Invalid credentials")]
    TenantInvalid,
    #[error("{0}")]
    Gateway(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<sqlx::Error> for AppError {
    fn from(e: sqlx::Error) -> Self {
        Self::Internal(e.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, detail) = match &self {
            Self::BridgeNotFound(_) => (StatusCode::NOT_FOUND, self.to_string()),
            Self::MessageNotFound => (StatusCode::NOT_FOUND, self.to_string()),
            Self::TenantInvalid => (
                StatusCode::UNAUTHORIZED,
                "Invalid credentials".to_string(),
            ),
            Self::Gateway(_) => (StatusCode::BAD_REQUEST, self.to_string()),
            Self::Conflict(_) => (StatusCode::CONFLICT, self.to_string()),
            Self::Validation(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                self.to_string(),
            ),
            Self::Unauthorized(_) => (StatusCode::UNAUTHORIZED, self.to_string()),
            Self::Internal(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error".to_string(),
            ),
        };
        tracing::error!(status = %status, error = %self.to_string(), "request failed");
        (status, Json(json!({ "detail": detail }))).into_response()
    }
}
