#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticReport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleOutcome {
    NotDue,
    Ran,
    AlreadyRunning,
    HistoryIncomplete,
}

impl ScheduleOutcome {
    pub fn reason(self) -> &'static str {
        match self {
            ScheduleOutcome::NotDue => "maintenance_not_due",
            ScheduleOutcome::Ran => "maintenance_ran",
            ScheduleOutcome::AlreadyRunning => "maintenance_already_running",
            ScheduleOutcome::HistoryIncomplete => "passHistoryIncomplete",
        }
    }

    pub fn message_en(self) -> &'static str {
        match self {
            ScheduleOutcome::NotDue => "maintenance not due",
            ScheduleOutcome::Ran => "maintenance ran",
            ScheduleOutcome::AlreadyRunning => "maintenance already running",
            ScheduleOutcome::HistoryIncomplete => "maintenance history incomplete",
        }
    }

    pub fn message_zh_tw(self) -> &'static str {
        match self {
            ScheduleOutcome::NotDue => "維護尚未到期",
            ScheduleOutcome::Ran => "維護已執行",
            ScheduleOutcome::AlreadyRunning => "維護正在執行中",
            ScheduleOutcome::HistoryIncomplete => "維護歷史不完整",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledPassSummary {
    pub duration_ms: u64,
    pub models_synced: bool,
    pub warnings: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledMaintenance {
    pub outcome: crate::maintenance::ScheduleOutcome,
    pub last_pass_at: Option<std::time::SystemTime>,
    pub next_due_at: Option<std::time::SystemTime>,
    pub pass: Option<crate::maintenance::ScheduledPassSummary>,
}

pub trait MaintenanceService: Send + Sync {
    fn diagnostics(
        &self,
        _project_id: &str,
    ) -> Result<crate::maintenance::DiagnosticReport, wefton_foundation::core_error::WeftonError>;
    fn cleanup(
        &self,
        _request: &crate::maintenance::CleanupRequest,
    ) -> Result<crate::maintenance::DiagnosticReport, wefton_foundation::core_error::WeftonError>;
    fn schedule_maintenance(
        &self,
        _project_id: &str,
    ) -> Result<crate::maintenance::ScheduledMaintenance, wefton_foundation::core_error::WeftonError>;
    fn read_setup_sandbox(
        &self,
        _data_dir: Option<&std::path::Path>,
        _cwd: &std::path::Path,
        _explicit: Option<&str>,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn retention_sweep(
        &self,
        _project_id: &str,
    ) -> Result<crate::maintenance::DiagnosticReport, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Retention sweep is unsupported".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "retention_sweep_unavailable".to_string(),
                ),
            )]),
        })
    }
}

#[cfg(test)]
mod outcome_text_tests {
    use super::*;

    #[test]
    fn outcomes_carry_en_zh_tw_text_and_stable_reasons() {
        for (outcome, reason, en, zh) in [
            (
                ScheduleOutcome::NotDue,
                "maintenance_not_due",
                "maintenance not due",
                "維護尚未到期",
            ),
            (
                ScheduleOutcome::Ran,
                "maintenance_ran",
                "maintenance ran",
                "維護已執行",
            ),
            (
                ScheduleOutcome::AlreadyRunning,
                "maintenance_already_running",
                "maintenance already running",
                "維護正在執行中",
            ),
            (
                ScheduleOutcome::HistoryIncomplete,
                "passHistoryIncomplete",
                "maintenance history incomplete",
                "維護歷史不完整",
            ),
        ] {
            assert_eq!(outcome.reason(), reason);
            assert_eq!(outcome.message_en(), en);
            assert_eq!(outcome.message_zh_tw(), zh);
        }
    }
}
