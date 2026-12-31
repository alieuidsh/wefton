//! Approval consumption acceptance tests.
use super::*;

fn g_ok_req() -> wefton_policy_rules::approval_rules::ApprovalGateRequest {
    g_req("P", "human:A", "file_delete", Some("build/out"), t0())
}

fn g_consume(
    s: &ApprovalStore,
    request: &wefton_policy_rules::approval_rules::ApprovalGateRequest,
) -> Result<wefton_policy_rules::approval_rules::ApprovalRecord, WeftonError> {
    consume_approval(s, request, None, None)
}

#[test]
fn e6_consume_control() {
    let (s, _p, a) = d_seeded();
    assert_eq!(g_consume(&s, &g_ok_req()).unwrap().id, "a1");
    assert!(d_consumed(&s));
    assert_eq!(d_count(&a), 1);
}

#[test]
fn e6_consume_twice() {
    let (s, _p, a) = d_seeded();
    g_consume(&s, &g_ok_req()).unwrap();
    let error = g_consume(&s, &g_ok_req()).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        error.message,
        "an approved, unused approval is required for file_delete"
    );
    assert_eq!(d_count(&a), 1);
}

#[test]
fn e6_consume_actor_empty() {
    let (s, _p, a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "", "file_delete", Some("build/out"), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be human:<name> or agent:<id>");
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 0));
}

#[test]
fn e6_consume_actor_no_prefix() {
    let (s, _p, a) = d_seeded();
    let error =
        g_consume(&s, &g_req("P", "B", "file_delete", Some("build/out"), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be human:<name> or agent:<id>");
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 0));
}

#[test]
fn e6_consume_actor_agent() {
    // A direct consume_approval call with an agent actor and no verified
    // binding is refused by the binding check (leader_required), not the old
    // principal message; the refused forge attempt is audited.
    let (s, _p, a) = d_seeded();
    let error = g_consume(
        &s,
        &g_req("P", "agent:w1", "file_delete", Some("build/out"), t0()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.message,
        "file_delete requires the leader role; agent w1 is unknown / file_delete 需要負責人角色；agent w1 的角色為未知"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&string("leader_required"))
    );
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 1));
}

#[test]
fn e6_consume_actor_unicode() {
    let (s, _p, _a) = d_seeded();
    assert_eq!(
        g_consume(
            &s,
            &g_req("P", "human:Zoë", "file_delete", Some("build/out"), t0())
        )
        .unwrap()
        .id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_action_empty() {
    let (s, _p, a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "human:A", "", Some("build/out"), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "action must be a non-empty string");
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 0));
}

#[test]
fn e6_consume_action_normalized() {
    let (s, _p, _a) = d_seeded();
    assert_eq!(
        g_consume(
            &s,
            &g_req("P", "human:A", " File_Delete ", Some("build/out"), t0())
        )
        .unwrap()
        .id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_action_unknown() {
    let (s, _p, a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "human:A", "zzz", Some("build/out"), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        error.message,
        "an approved, unused approval is required for zzz"
    );
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 0));
}

#[test]
fn e6_consume_scope_absent() {
    let (s, _p, _a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "human:A", "file_delete", None, t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert!(matches!(error.details.get("scope"), Some(JsonValue::Null)));
    assert!(!d_consumed(&s));
}

#[test]
fn e6_consume_scope_other() {
    let (s, _p, _a) = d_seeded();
    let error = g_consume(
        &s,
        &g_req("P", "human:A", "file_delete", Some("other"), t0()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!(error.details.get("scope"), Some(&string("other")));
    assert!(!d_consumed(&s));
}

#[test]
fn e6_consume_scope_empty() {
    let (s, _p, _a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "human:A", "file_delete", Some(""), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert!(!d_consumed(&s));
}

#[test]
fn e6_consume_project_empty() {
    let (s, _p, _a) = d_seeded();
    let error = g_consume(
        &s,
        &g_req("", "human:A", "file_delete", Some("build/out"), t0()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "projectId must be a non-empty string");
    assert!(!d_consumed(&s));
}

#[test]
fn consume_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
        action: &'static str,
        scope: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e6_consume_project_unknown",
            project: "Z",
            action: "file_delete",
            scope: "build/out",
        },
        Case {
            name: "e6_consume_project_other",
            project: "Q",
            action: "file_delete",
            scope: "build/out",
        },
        Case {
            name: "e6_consume_project_unicode",
            project: "Pé",
            action: "file_delete",
            scope: "build/out",
        },
        Case {
            name: "e7_consume_action_unicode",
            project: "P",
            action: "Écrire",
            scope: "build/out",
        },
        Case {
            name: "e7_consume_scope_punctuation",
            project: "P",
            action: "file_delete",
            scope: "build/../out",
        },
        Case {
            name: "e7_consume_scope_unicode",
            project: "P",
            action: "file_delete",
            scope: "répertoire",
        },
        Case {
            name: "e7_consume_project_whitespace",
            project: "  ",
            action: "file_delete",
            scope: "build/out",
        },
        Case {
            name: "e7_consume_project_punctuation",
            project: "P/../Q",
            action: "file_delete",
            scope: "build/out",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let (s, _p, _a) = d_seeded();
        let error = g_consume(
            &s,
            &g_req(case.project, "human:A", case.action, Some(case.scope), t0()),
        )
        .unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::ApprovalRequired,
            "case {}",
            case.name
        );
        assert!(!d_consumed(&s), "case {}", case.name);
    }
}

#[test]
fn e6_consume_now_one_ms_before_expiry() {
    let (s, _p, _a) = d_seeded();
    let now = t0() + Duration::from_secs(86_400) - Duration::from_millis(1);
    assert_eq!(
        g_consume(
            &s,
            &g_req("P", "human:A", "file_delete", Some("build/out"), now)
        )
        .unwrap()
        .id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_now_at_expiry() {
    let (s, _p, _a) = d_seeded();
    let now = t0() + Duration::from_secs(86_400);
    let error = g_consume(
        &s,
        &g_req("P", "human:A", "file_delete", Some("build/out"), now),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert!(!d_consumed(&s));
}

#[test]
fn e6_consume_now_after_expiry() {
    let (s, _p, _a) = d_seeded();
    let now = t0() + Duration::from_secs(86_400) + Duration::from_millis(1);
    let error = g_consume(
        &s,
        &g_req("P", "human:A", "file_delete", Some("build/out"), now),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert!(!d_consumed(&s));
}

#[test]
fn e6_consume_now_epoch() {
    let (s, _p, _a) = d_seeded();
    assert_eq!(
        g_consume(
            &s,
            &g_req("P", "human:A", "file_delete", Some("build/out"), UNIX_EPOCH)
        )
        .unwrap()
        .id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_now_before_epoch() {
    let (s, _p, _a) = d_seeded();
    let now = UNIX_EPOCH - Duration::from_secs(1);
    assert_eq!(
        g_consume(
            &s,
            &g_req("P", "human:A", "file_delete", Some("build/out"), now)
        )
        .unwrap()
        .id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_accept_true() {
    let (s, _p, _a) = d_seeded();
    let admit = |_: &wefton_policy_rules::approval_rules::ApprovalRecord| true;
    assert_eq!(
        consume_approval(&s, &g_ok_req(), None, Some(&admit))
            .unwrap()
            .id,
        "a1"
    );
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_accept_false() {
    let (s, _p, a) = d_seeded();
    let refuse = |_: &wefton_policy_rules::approval_rules::ApprovalRecord| false;
    let error = consume_approval(&s, &g_ok_req(), None, Some(&refuse)).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 0));
}

#[test]
fn e6_consume_session_id_set() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_id = Some("s1".into());
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_session_id_empty() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_id = Some(String::new());
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_session_generation_set() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_generation = Some(5);
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e6_consume_session_generation_zero() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_generation = Some(0);
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e6_gated_project_whitespace() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("  ", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "project not found");
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e6_gated_project_punctuation() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("P/../Q", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::NotFound);
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e6_gated_project_unicode() {
    let (s, _p, _a) = d_seeded();
    let (result, calls) = d_call(
        &s,
        &d_req("Pé", "human:A", "file_delete", Some("build/out"), t0()),
        false,
    );
    assert_eq!(result.unwrap_err().code, ErrorCode::NotFound);
    assert_eq!((calls, d_consumed(&s)), (0, false));
}

#[test]
fn e6_gated_now_before_epoch() {
    let (s, _p, _a) = d_seeded();
    let now = UNIX_EPOCH - Duration::from_secs(1);
    let (result, calls) = d_call(
        &s,
        &d_req("P", "human:A", "file_delete", Some("build/out"), now),
        false,
    );
    assert_eq!(result.unwrap(), 7);
    assert_eq!((calls, d_consumed(&s)), (1, true));
}

#[test]
fn e7_consume_actor_whitespace_name() {
    let (s, _p, a) = d_seeded();
    let error = g_consume(
        &s,
        &g_req("P", "human:  ", "file_delete", Some("build/out"), t0()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be human:<name> or agent:<id>");
    assert_eq!((d_consumed(&s), d_count(&a)), (false, 0));
}

#[test]
fn e7_consume_action_whitespace() {
    let (s, _p, _a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "human:A", "   ", Some("build/out"), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "action must be a non-empty string");
    assert!(!d_consumed(&s));
}

#[test]
fn e7_consume_scope_whitespace() {
    let (s, _p, _a) = d_seeded();
    let error = g_consume(&s, &g_req("P", "human:A", "file_delete", Some("  "), t0())).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert!(!d_consumed(&s));
}

#[test]
fn e7_consume_session_id_whitespace() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_id = Some("  ".into());
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e7_consume_session_id_unicode() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_id = Some("séance".into());
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e7_consume_session_generation_max() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_generation = Some(u64::MAX);
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}

#[test]
fn e7_consume_session_generation_max_minus_one() {
    let (s, _p, _a) = d_seeded();
    let mut request = g_ok_req();
    request.session_generation = Some(u64::MAX - 1);
    assert_eq!(g_consume(&s, &request).unwrap().id, "a1");
    assert!(d_consumed(&s));
}
