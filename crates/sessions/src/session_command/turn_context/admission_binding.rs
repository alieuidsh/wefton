use super::{TurnContextRecord, identity_matches};
use crate::turn_admission::{AdmittedTurn, TurnAdmissionKey};
use std::collections::BTreeMap;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Clone, Copy)]
pub(super) struct Invocation<'a> {
    pub(super) session: &'a str,
    pub(super) turn: &'a str,
    pub(super) message: &'a str,
    pub(super) prompt: &'a [String],
}

fn mismatch(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Turn effect binding is inconsistent".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub(super) fn validate_binding(
    context: &TurnContextRecord,
    work: &WorkIdentity,
    invocation: &Invocation<'_>,
    key: &TurnAdmissionKey,
    admitted: &AdmittedTurn,
) -> Result<(), WeftonError> {
    if context.record_revision == 0 || context.attempt == 0 {
        return Err(mismatch("turn_effect_context_invalid"));
    }
    if context.session_id != invocation.session
        || context.turn_id != invocation.turn
        || context.message_id != invocation.message
        || context.prompt_message_ids != invocation.prompt
    {
        return Err(mismatch("turn_effect_invocation_mismatch"));
    }
    if !identity_matches(work, context) || work.attempt_id != context.work_attempt_id {
        return Err(mismatch("turn_effect_work_mismatch"));
    }
    if key.project_id != context.project_id
        || key.runtime_plugin_id != context.runtime
        || key.agent_id != context.agent_id
        || key.attempt != context.attempt
    {
        return Err(mismatch("turn_effect_admission_key_mismatch"));
    }
    if key.actor.is_empty()
        || key.model != context.pinned_model
        || key.ignore_quota != context.ignore_quota
        || !admitted.matches_policy(key)
    {
        return Err(mismatch("turn_effect_policy_mismatch"));
    }
    let reservation = admitted.reservation();
    if admitted.reservation_id().is_empty()
        || reservation.project_id != context.project_id
        || reservation.runtime_plugin_id != context.runtime
        || reservation.agent_id != context.agent_id
        || reservation.message_id != context.message_id
        || reservation.attempt != context.attempt
    {
        return Err(mismatch("turn_effect_reservation_mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_admission::AdmittedTurn;
    use std::time::{Duration, UNIX_EPOCH};
    use wefton_feature_ports::usage::TurnReservationRequest;

    fn key() -> TurnAdmissionKey {
        TurnAdmissionKey {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            actor: "agent:a1".into(),
            model: None,
            attempt: 1,
            ignore_quota: false,
        }
    }
    fn reservation() -> TurnReservationRequest {
        TurnReservationRequest {
            project_id: "p1".into(),
            runtime_plugin_id: "runtime.r".into(),
            agent_id: "a1".into(),
            message_id: "m1".into(),
            attempt: 1,
            now: UNIX_EPOCH + Duration::from_secs(1_794_873_600),
        }
    }
    fn reason(error: WeftonError) -> String {
        match error.details.get("reason") {
            Some(JsonValue::String(v)) => v.clone(),
            _ => panic!("missing reason"),
        }
    }
    #[test]
    fn compares_full_identity_and_policy_before_any_effect_handoff() {
        let mut context = super::super::validate(super::super::tests::input()).unwrap();
        context.record_revision = 1;
        let work = super::super::tests::work("w1", None);
        let prompt = vec!["m1".into(), "m2".into()];
        let invocation = Invocation {
            session: "s1",
            turn: "t1",
            message: "m1",
            prompt: &prompt,
        };
        let admitted = AdmittedTurn::fixture(reservation(), "r1", &key());
        assert_eq!(
            validate_binding(&context, &work, &invocation, &key(), &admitted),
            Ok(())
        );
        for invocation in [
            Invocation {
                session: "wrong",
                ..invocation
            },
            Invocation {
                turn: "wrong",
                ..invocation
            },
            Invocation {
                message: "wrong",
                ..invocation
            },
            Invocation {
                prompt: &[],
                ..invocation
            },
        ] {
            assert_eq!(
                reason(
                    validate_binding(&context, &work, &invocation, &key(), &admitted).unwrap_err()
                ),
                "turn_effect_invocation_mismatch"
            );
        }
        let invocation = Invocation {
            session: "s1",
            turn: "t1",
            message: "m1",
            prompt: &prompt,
        };
        let mut wrong_work = work.clone();
        wrong_work.attempt_id = "other".into();
        let mut wrong_project = work.clone();
        wrong_project.project_id = "other".into();
        let mut wrong_scope = work.clone();
        wrong_scope.scope.project_id = Some("other".into());
        let mut wrong_agent = work.clone();
        wrong_agent.agent_id = "other".into();
        let mut wrong_session = work.clone();
        wrong_session.session_id = "other".into();
        let mut wrong_turn = work.clone();
        wrong_turn.turn_id = Some("other".into());
        let mut wrong_runtime = work.clone();
        wrong_runtime.runtime_id = "other".into();
        let mut wrong_message = work.clone();
        wrong_message.request_message_ids.clear();
        for wrong in [
            wrong_work,
            wrong_project,
            wrong_scope,
            wrong_agent,
            wrong_session,
            wrong_turn,
            wrong_runtime,
            wrong_message,
        ] {
            assert_eq!(
                reason(
                    validate_binding(&context, &wrong, &invocation, &key(), &admitted).unwrap_err()
                ),
                "turn_effect_work_mismatch"
            );
        }
        for altered in [
            TurnAdmissionKey {
                project_id: "other".into(),
                ..key()
            },
            TurnAdmissionKey {
                runtime_plugin_id: "other".into(),
                ..key()
            },
            TurnAdmissionKey {
                agent_id: "other".into(),
                ..key()
            },
            TurnAdmissionKey {
                attempt: 2,
                ..key()
            },
        ] {
            assert_eq!(
                reason(
                    validate_binding(&context, &work, &invocation, &altered, &admitted)
                        .unwrap_err()
                ),
                "turn_effect_admission_key_mismatch"
            );
        }
        for altered in [
            TurnAdmissionKey {
                actor: "agent:other".into(),
                ..key()
            },
            TurnAdmissionKey {
                model: Some("other".into()),
                ..key()
            },
            TurnAdmissionKey {
                ignore_quota: true,
                ..key()
            },
        ] {
            assert_eq!(
                reason(
                    validate_binding(&context, &work, &invocation, &altered, &admitted)
                        .unwrap_err()
                ),
                "turn_effect_policy_mismatch"
            );
        }
        for altered in [
            AdmittedTurn::fixture(reservation(), "", &key()),
            AdmittedTurn::fixture(
                TurnReservationRequest {
                    project_id: "other".into(),
                    ..reservation()
                },
                "r1",
                &key(),
            ),
            AdmittedTurn::fixture(
                TurnReservationRequest {
                    runtime_plugin_id: "other".into(),
                    ..reservation()
                },
                "r1",
                &key(),
            ),
            AdmittedTurn::fixture(
                TurnReservationRequest {
                    agent_id: "other".into(),
                    ..reservation()
                },
                "r1",
                &key(),
            ),
            AdmittedTurn::fixture(
                TurnReservationRequest {
                    message_id: "other".into(),
                    ..reservation()
                },
                "r1",
                &key(),
            ),
            AdmittedTurn::fixture(
                TurnReservationRequest {
                    attempt: 2,
                    ..reservation()
                },
                "r1",
                &key(),
            ),
        ] {
            assert_eq!(
                reason(
                    validate_binding(&context, &work, &invocation, &key(), &altered).unwrap_err()
                ),
                "turn_effect_reservation_mismatch"
            );
        }
    }
}
