use std::{io, path::PathBuf};

/// 코어 오류. API·MCP 계층이 상태 코드/오류 코드로 변환한다.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid file {path}: {message}")]
    InvalidFile { path: PathBuf, message: String },
    #[error("instance not found: {0}")]
    InstanceNotFound(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("permission denied")]
    PermissionDenied,
    #[error("network error: {0}")]
    Network(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("task not found: {0}")]
    TaskNotFound(String),
    #[error("internal error: {0}")]
    Internal(String),
    /// 현재 상태에서 할 수 없는 작업 (예: 이미 실행 중인 서버 시작)
    #[error("{0}")]
    Conflict(String),
}

impl CoreError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    /// API·MCP 응답에 쓰는 안정적인 오류 코드
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "io_error",
            Self::InvalidFile { .. } => "invalid_file",
            Self::InstanceNotFound(_) => "instance_not_found",
            Self::InvalidInput(_) => "invalid_input",
            Self::PermissionDenied => "permission_denied",
            Self::Network(_) => "network_error",
            Self::Unsupported(_) => "unsupported",
            Self::TaskNotFound(_) => "task_not_found",
            Self::Internal(_) => "internal_error",
            Self::Conflict(_) => "conflict",
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;
