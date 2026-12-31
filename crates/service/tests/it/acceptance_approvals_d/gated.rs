//! Gated-action approval acceptance tests.
use super::*;

#[test]
fn e5_gated_control() {
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!(calls, 1);
    assert!(d_consumed(&s));
    assert_eq!(
        d_last_outcome(&a),
        ("action.execute".to_string(), Some(string("OK")))
    );
    assert_eq!(d_count(&a), 2);
}

#[test]
fn e5_gated_cases() {
    struct Case {
        name: &'static str,
        actor: &'static str,
        action: &'static str,
        message: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e5_gated_actor_empty",
            actor: "",
            action: "file_delete",
            message: "actor must be a non-empty string",
        },
        Case {
            name: "e5_gated_actor_no_prefix",
            actor: "B",
            action: "file_delete",
            message: "actor must be human:<name> or agent:<id>",
        },
        Case {
            name: "e5_gated_actor_whitespace_name",
            actor: "human:  ",
            action: "file_delete",
            message: "actor must be human:<name> or agent:<id>",
        },
        Case {
            name: "e5_gated_action_empty",
            actor: "human:A",
            action: "",
            message: "action must be a non-empty string",
        },
        Case {
            name: "e5_gated_action_whitespace",
            actor: "human:A",
            action: "   ",
            message: "action must be a non-empty string",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let (s, _p, a) = d_seeded();
        let (result, calls) = d_call(
            &s,
            &d_req("P", case.actor, case.action, Some("build/out"), t0()),
            false,
        );
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "case {}", case.name);
        assert_eq!(error.message, case.message, "case {}", case.name);
        assert_eq!(
            (calls, d_count(&a), d_consumed(&s)),
            (0, 0, false),
            "case {}",
            case.name
        );
    }
}

#[test]
fn e5_gated_actor_agent_human_action() {
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "agent:w1", "file_delete", Some("build/out"), t0()),
        false,
    );
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.message,
        "file_delete requires the leader role; agent w1 is unknown / file_delete 需要負責人角色；agent w1 的角色為未知"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&string("leader_required"))
    );
    assert_eq!((calls, d_consumed(&s)), (0, false));
    assert_eq!(
        d_last_outcome(&a),
        ("action.execute".to_string(), Some(string("REFUSED")))
    );
}

#[test]
fn e5_gated_actor_agent_plain_action() {
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(&s, &d_req("P", "agent:w1", "zzz", None, t0()), false);
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, false));
    assert_eq!(
        d_last_outcome(&a),
        ("action.execute".to_string(), Some(string("OK")))
    );
}

#[test]
fn e5_gated_actor_unicode() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:Zoë", "file_delete", Some("build/out"), t0()),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, true));
}

#[test]
fn e5_gated_action_normalized() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "  File_Delete ", Some("build/out"), t0()),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, true));
}

#[test]
fn e5_gated_action_unknown() {
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(&s, &d_req("P", "human:A", "zzz", None, t0()), false);
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, false));
    assert_eq!(d_count(&a), 1);
}

#[test]
fn e5_gated_action_unicode() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(&s, &d_req("P", "human:A", "Écrire", None, t0()), false);
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, false));
}

#[test]
fn e5_gated_scope_absent() {
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(&s, &d_req("P", "human:A", "file_delete", None, t0()), false);
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        error.message,
        "an approved, unused approval is required for file_delete"
    );
    assert_eq!((calls, d_consumed(&s)), (0, false));
    assert_eq!(
        d_last_outcome(&a),
        ("action.execute".to_string(), Some(string("REFUSED")))
    );
}

#[test]
fn gated_scope_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
        scope: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e5_gated_scope_other",
            project: "P",
            scope: "other",
        },
        Case {
            name: "e5_gated_scope_empty",
            project: "P",
            scope: "",
        },
        Case {
            name: "e5_gated_project_without_approval",
            project: "Q",
            scope: "build/out",
        },
        Case {
            name: "e8_gated_scope_whitespace",
            project: "P",
            scope: "  ",
        },
        Case {
            name: "e8_gated_scope_punctuation",
            project: "P",
            scope: "build/../out",
        },
        Case {
            name: "e8_gated_scope_unicode",
            project: "P",
            scope: "répertoire",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let (s, _p, _a) = d_seeded();
        let (result, calls) = d_call(
            &s,
            &d_req(
                case.project,
                "human:A",
                "file_delete",
                Some(case.scope),
                t0(),
            ),
            false,
        );
        assert_eq!(
            result.unwrap_err().code,
            ErrorCode::ApprovalRequired,
            "case {}",
            case.name
        );
        assert_eq!((calls, d_consumed(&s)), (0, false), "case {}", case.name);
    }
}

#[test]
fn e5_gated_project_empty() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "missing project");
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e5_gated_project_unknown() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("Z", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e5_gated_now_one_ms_before_expiry() {
    let (s, _p, _a) = d_seeded();
    let now = t0() + Duration::from_secs(86_400) - Duration::from_millis(1);
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), now),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, true));
}

#[test]
fn e5_gated_now_at_expiry() {
    let (s, _p, _a) = d_seeded();
    let now = t0() + Duration::from_secs(86_400);
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), now),
        false,
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::ApprovalRequired);
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e5_gated_now_after_expiry() {
    let (s, _p, _a) = d_seeded();
    let now = t0() + Duration::from_secs(86_400) + Duration::from_millis(1);
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), now),
        false,
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::ApprovalRequired);
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e5_gated_now_epoch() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), UNIX_EPOCH),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, true));
}

#[test]
fn e5_gated_run_fails() {
    let (s, _p, a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), t0()),
        true,
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::IoError);
    assert_eq!((calls, d_consumed(&s)), (1, true));
    assert_eq!(
        d_last_outcome(&a),
        ("action.execute".to_string(), Some(string("FAILED")))
    );
}

#[test]
fn e5_gated_audit_failure() {
    let (s, _p, a) = d_seeded();
    a.lock().unwrap().fail_next = true;
    let (result, calls) = d_call(&s, &d_req("P", "human:A", "zzz", None, t0()), false);
    assert_eq!(result.unwrap_err().code, ErrorCode::IoError);
    assert_eq!(calls, 1);
    assert_eq!(d_count(&a), 0);
}
