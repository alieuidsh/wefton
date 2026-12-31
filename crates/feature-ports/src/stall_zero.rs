use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_contracts::stall_zero::{
    DispatchObservation, DispatchSelector, ProjectEventV1, ResultDisposition,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPageV1 {
    pub through: u64,
    pub events: Vec<ProjectEventV1>,
}

pub fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "This feature is not available in this build / 此建置不提供這項功能".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("feature_not_in_this_release".into()),
        )]),
    }
}

pub trait ResultConsumptionPort: Send + Sync {
    fn ack_result(
        &self,
        project: &str,
        principal: &str,
        result_id: &str,
        disposition: ResultDisposition,
        reason: &str,
    ) -> Result<(), WeftonError>;
}

pub trait DispatchEventsPort: Send + Sync {
    fn wait_dispatch(
        &self,
        project: &str,
        principal: &str,
        selector: DispatchSelector,
        deadline: SystemTime,
    ) -> Result<DispatchObservation, WeftonError>;

    fn read_dispatch_events(
        &self,
        project: &str,
        principal: &str,
        after: u64,
    ) -> Result<EventPageV1, WeftonError>;
}
