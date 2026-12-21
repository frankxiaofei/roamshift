//! Versioned v1 protocol shared by callers, the control service, and executors.
pub mod error;
pub mod ids;
pub mod messages;
pub mod validate;

pub const PROTOCOL_VERSION: &str = "v1";
pub const API_PREFIX: &str = "/v1";
