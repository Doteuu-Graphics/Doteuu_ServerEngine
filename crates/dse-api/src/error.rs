use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use dse_core::CoreError;
use serde_json::json;

/// 코어 오류 → HTTP 응답 `{ "error": <코드>, "message": <설명> }`
pub struct ApiError(pub CoreError);

impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            CoreError::InstanceNotFound(_) | CoreError::TaskNotFound(_) => StatusCode::NOT_FOUND,
            CoreError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            CoreError::PermissionDenied => StatusCode::FORBIDDEN,
            CoreError::Network(_) => StatusCode::BAD_GATEWAY,
            CoreError::Unsupported(_) => StatusCode::NOT_IMPLEMENTED,
            CoreError::Conflict(_) => StatusCode::CONFLICT,
            CoreError::Io { .. } | CoreError::InvalidFile { .. } | CoreError::Internal(_) => {
                tracing::error!("{}", self.0);
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let body = Json(json!({ "error": self.0.code(), "message": self.0.to_string() }));
        (status, body).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
