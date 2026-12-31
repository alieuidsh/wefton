use serde::{Deserialize, Serialize};
use wefton_foundation::core_error::WeftonError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    Turn,
    Settlement,
    Cleanup,
    Flush,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenWork {
    pub kind: WorkKind,
    pub id: String,
    pub since_unix_ms: u64,
}

/// A synchronous operation stays registered until its guard is dropped.
pub trait WorkGuard {}

/// Holds admission closed while the existing operations finish.
pub trait WorkDrain {
    fn pending(&self) -> Result<Vec<OpenWork>, WeftonError>;
}
