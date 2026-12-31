#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Language {
    En,
    ZhTw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRequest {
    pub runtime: Option<String>,
    pub lang: crate::usage_check_records::Language,
    pub step: Option<u32>,
    pub if_stale: bool,
    pub sandbox: Option<std::path::PathBuf>,
    pub project: Option<String>,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageAlert {
    pub runtime: String,
    pub pool: String,
    pub window: String,
    pub step: u32,
    pub used_percent: f64,
    pub remaining_percent: f64,
    pub resets_at: std::time::SystemTime,
    pub critical: bool,
    pub skipped: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowReset {
    pub runtime: String,
    pub pool: String,
    pub window: String,
    pub resets_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlertWindowState {
    pub resets_at: std::time::SystemTime,
    pub used_percent: f64,
    pub step: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlertState {
    pub version: u32,
    pub windows: std::collections::BTreeMap<String, crate::usage_check_records::AlertWindowState>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlertDiff {
    pub alerts: Vec<crate::usage_check_records::UsageAlert>,
    pub resets: Vec<crate::usage_check_records::WindowReset>,
    pub state: crate::usage_check_records::AlertState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckSkip {
    UsageCheckRunning,
    Fresh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageReadFailure {
    pub runtime: String,
    pub reason: String,
    pub stage: String,
    pub exit_code: Option<i32>,
    pub last_success_at: Option<std::time::SystemTime>,
    pub cached_data_shown: bool,
    pub cache_age_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeCheckState {
    pub runtime: String,
    pub last_success_at: Option<std::time::SystemTime>,
    pub last_failure_reason: Option<String>,
    pub last_failure: Option<crate::usage_records::ReadAttempt>,
    pub alerts_pending: Vec<String>,
    pub alerts_delivered: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageCheckResult {
    pub skipped: Option<crate::usage_check_records::CheckSkip>,
    pub rows: Vec<crate::usage_records::QuotaReading>,
    pub alerts: Vec<crate::usage_check_records::UsageAlert>,
    pub pending: Vec<crate::usage_check_records::UsageAlert>,
    pub resets: Vec<crate::usage_check_records::WindowReset>,
    pub failures: Vec<crate::usage_check_records::UsageReadFailure>,
    pub lines: Vec<String>,
    pub runtimes: Vec<crate::usage_check_records::RuntimeCheckState>,
}
