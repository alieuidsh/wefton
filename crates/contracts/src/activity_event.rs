#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessActivitySample {
    pub has_children: bool,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessActivityState {
    pub active: bool,
    pub names: Option<Vec<String>>,
    pub used: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityEvent {
    ToolStart { activity_id: String },
    ToolEnd { activity_id: String },
}

pub fn activity_poll_interval(idle_ms: Option<u64>) -> std::time::Duration {
    let idle = idle_ms.unwrap_or(10000);
    let quarter = idle / 4;
    let clamped = quarter.clamp(10, 5000);
    std::time::Duration::from_millis(clamped)
}
