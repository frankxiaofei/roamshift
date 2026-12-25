use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, ProtocolError>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    Unauthenticated,
    Forbidden,
    NotFound,
    Conflict,
    PreconditionFailed,
    Gone,
    TooManyRequests,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub field: Option<String>,
    pub public_reason: String,
    pub recovery: Option<String>,
}

impl ProtocolError {
    pub fn invalid(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::InvalidRequest,
            field: Some(field.into()),
            public_reason: reason.into(),
            recovery: Some("correct the request and retry".into()),
        }
    }

    pub fn conflict(reason: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Conflict,
            field: None,
            public_reason: reason.into(),
            recovery: Some("reload state and decide again".into()),
        }
    }
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", format_code(&self.code), self.public_reason)
    }
}

impl std::error::Error for ProtocolError {}

fn format_code(code: &ErrorCode) -> &'static str {
    match code {
        ErrorCode::InvalidRequest => "invalid_request",
        ErrorCode::Unauthenticated => "unauthenticated",
        ErrorCode::Forbidden => "forbidden",
        ErrorCode::NotFound => "not_found",
        ErrorCode::Conflict => "conflict",
        ErrorCode::PreconditionFailed => "precondition_failed",
        ErrorCode::Gone => "gone",
        ErrorCode::TooManyRequests => "too_many_requests",
        ErrorCode::Unavailable => "unavailable",
    }
}
