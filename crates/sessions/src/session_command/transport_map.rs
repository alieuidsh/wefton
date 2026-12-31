use std::sync::Arc;
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub fn select<'a>(
    transports: &'a [Arc<dyn TransportPort>],
    runtime: &str,
) -> Result<&'a dyn TransportPort, WeftonError> {
    let mut matching = transports
        .iter()
        .filter(|transport| !runtime.is_empty() && transport.runtime_id() == Some(runtime));
    let first = matching
        .next()
        .ok_or_else(|| error(ErrorCode::NotFound, "runtime_transport_missing", runtime))?;
    if matching.next().is_some() {
        return Err(error(
            ErrorCode::Conflict,
            "runtime_transport_ambiguous",
            runtime,
        ));
    }
    Ok(first.as_ref())
}
fn error(code: ErrorCode, reason: &str, runtime: &str) -> WeftonError {
    WeftonError {
        code,
        message: "runtime transport cannot be selected".into(),
        details: [
            ("reason".into(), JsonValue::String(reason.into())),
            ("runtime".into(), JsonValue::String(runtime.into())),
        ]
        .into_iter()
        .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_contracts::{steer, turn_contract as tc};
    use wefton_execution_ports::transport::RuntimeOpenRequest;
    struct Fake(Option<&'static str>);
    impl TransportPort for Fake {
        fn runtime_id(&self) -> Option<&str> {
            self.0
        }
        fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            panic!("selection must not open")
        }
        fn send_turn(
            &self,
            _: &tc::TurnRequest,
            _: &mut dyn FnMut(tc::TurnEvent),
        ) -> Result<tc::TurnResult, WeftonError> {
            unreachable!()
        }
        fn steer(&self, _: &steer::SteerRequest) -> Result<steer::SteerOutcome, WeftonError> {
            unreachable!()
        }
        fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
            unreachable!()
        }
        fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            unreachable!()
        }
        fn drain(&self, _: &tc::CloseRequest) -> tc::CloseResult {
            unreachable!()
        }
    }
    #[test]
    fn selects_only_one_matching_runtime() {
        let selected: Arc<dyn TransportPort> = Arc::new(Fake(Some("r1")));
        let others: Arc<dyn TransportPort> = Arc::new(Fake(None));
        let transports = vec![others, selected.clone()];
        assert!(std::ptr::eq(
            select(&transports, "r1").unwrap(),
            selected.as_ref()
        ));
        assert_eq!(
            select(&transports, "r2").err().unwrap().code,
            ErrorCode::NotFound
        );
        assert_eq!(
            select(&[selected.clone(), selected], "r1")
                .err()
                .unwrap()
                .code,
            ErrorCode::Conflict
        );
    }
}
