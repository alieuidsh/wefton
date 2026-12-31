#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerStatus {
    Accepted,
    NotActive,
    Refused,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SteerRequest {
    pub runtime_session_id: String,
    pub text: String,
    pub expected_turn_id: Option<String>,
}

impl std::fmt::Debug for SteerRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SteerRequest")
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("text", &format_args!("<redacted>"))
            .field("expected_turn_id", &self.expected_turn_id)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerOutcome {
    pub status: crate::steer::SteerStatus,
    pub turn_id: Option<String>,
}

pub fn matches_active_turn(expected_turn_id: Option<&str>, active_turn_id: Option<&str>) -> bool {
    matches!(
        (expected_turn_id, active_turn_id),
        (Some(expected), Some(active)) if expected == active
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn debug_redacts_runtime_session_ids() {
        let record = crate::steer::SteerRequest {
            runtime_session_id: "SYNTH_SESSION_SECRET".to_string(),
            text: "text".to_string(),
            expected_turn_id: None,
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("SYNTH_SESSION_SECRET"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn debug_redacts_message_body() {
        let record = crate::steer::SteerRequest {
            runtime_session_id: "session".to_string(),
            text: "SYNTH_BODY_SECRET".to_string(),
            expected_turn_id: None,
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("SYNTH_BODY_SECRET"));
        assert!(debug.contains("<redacted>"));
    }
}
