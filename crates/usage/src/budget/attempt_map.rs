use std::time::SystemTime;
use wefton_contracts::platform_tree_records::WorkIdentity;

pub(super) const PROJECT_CAP: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AttemptKey {
    pub project: String,
    pub runtime: String,
    pub agent: String,
    pub message: String,
    pub attempt: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptState {
    New,
    NotSent,
    Accepted,
    Unknown,
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptEntry {
    pub key: AttemptKey,
    pub work: WorkIdentity,
    pub state: AttemptState,
    pub reconciled: bool,
    pub epoch: u64,
    pub window_end: Option<SystemTime>,
}

impl AttemptEntry {
    pub(super) fn may_remove(&self, now: SystemTime, current_epoch: u64) -> bool {
        self.reconciled
            && matches!(self.state, AttemptState::Settled | AttemptState::NotSent)
            && self.window_end.is_some_and(|end| now > end)
            && current_epoch > self.epoch
    }

    pub(super) fn permits_transition(&self, next: &Self, proof_is_reconciliation: bool) -> bool {
        if self.key != next.key
            || self.work != next.work
            || self.epoch != next.epoch
            || self.window_end != next.window_end
            || (self.reconciled && !next.reconciled)
            || (next.reconciled && !proof_is_reconciliation && !self.reconciled)
        {
            return false;
        }
        if self == next {
            return true;
        }
        match (self.state, next.state) {
            (
                AttemptState::New,
                AttemptState::NotSent | AttemptState::Accepted | AttemptState::Unknown,
            ) => true,
            (AttemptState::NotSent, AttemptState::Accepted | AttemptState::Unknown)
                if !self.reconciled =>
            {
                true
            }
            (AttemptState::Accepted, AttemptState::Unknown) => true,
            (
                AttemptState::Accepted | AttemptState::Unknown,
                AttemptState::Settled | AttemptState::NotSent,
            ) => proof_is_reconciliation && next.reconciled,
            (old, new) if old == new => proof_is_reconciliation && next.reconciled,
            _ => false,
        }
    }
}

#[cfg(test)]
pub(super) fn test_work(
    project: &str,
    runtime: &str,
    agent: &str,
    message: &str,
    attempt: &str,
) -> WorkIdentity {
    WorkIdentity {
        interface_revision: "rev".into(),
        schema_version: 7,
        request_id: "request".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "os".into(),
            user_identity: "user".into(),
            data_dir_identity: "data".into(),
            project_id: Some(project.into()),
        },
        reason_code: "reason".into(),
        project_id: project.into(),
        agent_id: agent.into(),
        run_id: "run".into(),
        session_id: "session".into(),
        turn_id: Some("turn".into()),
        attempt_id: attempt.into(),
        request_message_ids: vec![message.into(), "other".into()],
        task_ids: vec!["task".into()],
        runtime_id: runtime.into(),
        mode: "mode".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 12,
        checkpoint_ref: Some("checkpoint".into()),
        stop_intent_revision: 13,
        predecessor_attempt_id: Some("predecessor".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    fn entry(state: AttemptState) -> AttemptEntry {
        AttemptEntry {
            key: AttemptKey {
                project: "p".into(),
                runtime: "r".into(),
                agent: "a".into(),
                message: "m".into(),
                attempt: 1,
            },
            work: test_work("p", "r", "a", "m", "w"),
            state,
            reconciled: true,
            epoch: 1,
            window_end: Some(UNIX_EPOCH + Duration::from_secs(100)),
        }
    }
    #[test]
    fn only_confirmed_terminal_entries_past_both_boundaries_expire() {
        let now = UNIX_EPOCH + Duration::from_secs(101);
        for state in [
            AttemptState::New,
            AttemptState::Accepted,
            AttemptState::Unknown,
        ] {
            assert!(!entry(state).may_remove(now, 2));
        }
        for state in [AttemptState::NotSent, AttemptState::Settled] {
            let mut value = entry(state);
            assert!(value.may_remove(now, 2));
            assert!(!value.may_remove(now, 1));
            assert!(!value.may_remove(UNIX_EPOCH + Duration::from_secs(100), 2));
            value.reconciled = false;
            assert!(!value.may_remove(now, 2));
            value.reconciled = true;
            value.window_end = None;
            assert!(!value.may_remove(now, 2));
        }
    }
    #[test]
    fn identity_and_reconciliation_proof_are_required() {
        let mut old = entry(AttemptState::Unknown);
        old.reconciled = false;
        let mut next = old.clone();
        next.state = AttemptState::Settled;
        next.reconciled = true;
        assert!(!old.permits_transition(&next, false));
        assert!(old.permits_transition(&next, true));
        next.work.attempt_id = "other".into();
        assert!(!old.permits_transition(&next, true));
        assert!(old.permits_transition(&old, false));
    }
}
