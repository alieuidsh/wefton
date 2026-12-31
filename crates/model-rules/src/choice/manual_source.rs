use wefton_feature_ports::model_choice::{TaskType, Tier};
use wefton_foundation::core_error::JsonValue;

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub(super) fn tier(value: Option<&Tier>) -> JsonValue {
    value.map_or(JsonValue::Null, |value| {
        string(match value {
            Tier::Top => "top",
            Tier::Working => "working",
            Tier::Light => "light",
            Tier::High => "high",
            Tier::Mid => "mid",
            Tier::Low => "low",
        })
    })
}

pub(super) fn task(value: Option<&TaskType>) -> JsonValue {
    value.map_or(JsonValue::Null, |value| {
        string(match value {
            TaskType::DesignDraft => "design_draft",
            TaskType::Review => "review",
            TaskType::Implementation => "implementation",
            TaskType::TestRun => "test_run",
            TaskType::CodeFix => "code_fix",
            TaskType::Build => "build",
            TaskType::MechanicalEdit => "mechanical_edit",
        })
    })
}
