use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::approval_rules::{
    ApprovalGateRequest, ApprovalOutcome, ApprovalRecord, ApprovalStatus, SessionGrant,
    evaluate_approval_gate, evaluate_session_grant, is_human_decided, normalize_action,
    normalize_outcome, outcome_allows, usable_approvals,
};
use wefton_policy_rules::final_deny::{
    FinalDenyContext, GuardDecision, apply_after_allow, evaluate_file_write_guard,
    evaluate_final_deny,
};

const DAY: Duration = Duration::from_millis(86_400_000);

type Gate = Result<ApprovalRecord, WeftonError>;

fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_792_195_200)
}

fn before_epoch() -> SystemTime {
    match UNIX_EPOCH.checked_sub(Duration::from_secs(1)) {
        Some(t) => t,
        None => panic!("this platform cannot hold a time before 1970"),
    }
}

fn rec(id: &str) -> ApprovalRecord {
    ApprovalRecord {
        id: id.to_string(),
        project_id: "proj_1".to_string(),
        requested_by: "agent:w".to_string(),
        action: "file_delete".to_string(),
        scope: Some("build/out".to_string()),
        rationale: String::new(),
        requires_human: true,
        decision: ApprovalStatus::Approved,
        decided_by: Some("human:ops".to_string()),
        decided_at: Some(t0()),
        created_at: t0(),
        expires_at: t0() + DAY,
        consumed_at: None,
        revoked_by: None,
        revoked_at: None,
    }
}

fn req() -> ApprovalGateRequest {
    ApprovalGateRequest {
        project_id: "proj_1".to_string(),
        action: "file_delete".to_string(),
        scope: Some("build/out".to_string()),
        actor: "human:tester".to_string(),
        session_id: None,
        session_generation: None,
        now: t0(),
    }
}

fn sreq() -> ApprovalGateRequest {
    let mut q = req();
    q.session_id = Some("s1".to_string());
    q.session_generation = Some(1);
    q
}

fn sg() -> SessionGrant {
    SessionGrant {
        approval_id: "a1".to_string(),
        status: ApprovalStatus::Approved,
        outcome: ApprovalOutcome::AllowSession,
        project_id: "proj_1".to_string(),
        action: "file_delete".to_string(),
        scope: Some("build/out".to_string()),
        session_id: "s1".to_string(),
        session_generation: 1,
    }
}

fn with<T>(mut value: T, edit: impl FnOnce(&mut T)) -> T {
    edit(&mut value);
    value
}

fn gate(records: &[ApprovalRecord], q: &ApprovalGateRequest) -> Gate {
    evaluate_approval_gate(records, q, None, None)
}

fn id_of(r: Gate) -> String {
    match r {
        Ok(record) => record.id,
        Err(e) => panic!("expected a record, got {e:?}"),
    }
}

fn err_of(r: Gate) -> WeftonError {
    match r {
        Ok(record) => panic!("expected an error, got record {}", record.id),
        Err(e) => e,
    }
}

fn code(r: Gate) -> ErrorCode {
    err_of(r).code
}

fn ids(records: Vec<ApprovalRecord>) -> Vec<String> {
    records.into_iter().map(|r| r.id).collect()
}

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.to_string())
}

fn outcome_name(o: ApprovalOutcome) -> &'static str {
    match o {
        ApprovalOutcome::AllowOnce => "allow-once",
        ApprovalOutcome::AllowSession => "allow-session",
        ApprovalOutcome::Deny => "deny",
        ApprovalOutcome::DenySession => "deny-session",
    }
}

fn ctx() -> FinalDenyContext {
    FinalDenyContext {
        action: "file_write".to_string(),
        scope: Some("build/out".to_string()),
        session_id: Some("s1".to_string()),
        session_generation: Some(1),
        latched_denial: false,
        session_denial: false,
    }
}

fn guard(outcome: Option<ApprovalOutcome>) -> GuardDecision {
    GuardDecision { outcome }
}
#[test]
fn s_gate_unapproved_action_refused_with_details() {
    let e = err_of(gate(&[], &req()));
    assert_eq!(e.code, ErrorCode::ApprovalRequired);
    assert_eq!(e.details.get("action"), Some(&text("file_delete")));
    assert_eq!(e.details.get("scope"), Some(&text("build/out")));
}
#[test]
fn s_gate_null_scope_detail_is_null() {
    let q = with(req(), |q| q.scope = None);
    let e = err_of(gate(&[], &q));
    assert_eq!(e.code, ErrorCode::ApprovalRequired);
    assert_eq!(e.details.get("action"), Some(&text("file_delete")));
    assert_eq!(e.details.get("scope"), Some(&JsonValue::Null));
}
#[test]
fn s_gate_approved_record_returned() {
    let records = [rec("a1")];
    assert_eq!(id_of(gate(&records, &req())), "a1");
}
#[test]
fn s_gate_other_scope_not_authorized() {
    let q = with(req(), |q| q.scope = Some("src".to_string()));
    assert_eq!(code(gate(&[rec("a1")], &q)), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_record_scope_none_request_scope_some() {
    let r = with(rec("a1"), |r| r.scope = None);
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_record_scope_some_request_scope_none() {
    let q = with(req(), |q| q.scope = None);
    assert_eq!(code(gate(&[rec("a1")], &q)), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_both_scopes_none_match() {
    let r = with(rec("a1"), |r| r.scope = None);
    let q = with(req(), |q| q.scope = None);
    assert_eq!(id_of(gate(&[r], &q)), "a1");
}
#[test]
fn s_gate_expired_approval_refused() {
    let q = with(req(), |q| q.now = t0() + DAY + Duration::from_millis(1));
    assert_eq!(code(gate(&[rec("a1")], &q)), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_expiry_instant_not_usable() {
    let q = with(req(), |q| q.now = t0() + DAY);
    let e = err_of(gate(&[rec("a1")], &q));
    assert_eq!(e.code, ErrorCode::ApprovalRequired);
    assert_eq!(e.details.get("action"), Some(&text("file_delete")));
    assert_eq!(e.details.get("scope"), Some(&text("build/out")));
}
#[test]
fn s_gate_last_ms_before_expiry_usable() {
    let q = with(req(), |q| q.now = t0() + DAY - Duration::from_millis(1));
    assert_eq!(id_of(gate(&[rec("a1")], &q)), "a1");
}
#[test]
fn s_gate_consumed_approval_not_reusable() {
    let r = with(rec("a1"), |r| r.consumed_at = Some(t0()));
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_agent_actor_forbidden_with_approval() {
    let q = with(req(), |q| q.actor = "agent:worker-1".to_string());
    assert_eq!(code(gate(&[rec("a1")], &q)), ErrorCode::Forbidden);
}
#[test]
fn s_gate_verified_leader_argument_decides_agent() {
    // The request carries no verified authority; only the
    // `verified_leader` argument lets a matching agent through, and only an
    // entry that verified the caller binding may supply it.
    let q = with(req(), |q| q.actor = "agent:worker-1".to_string());
    assert_eq!(
        id_of(evaluate_approval_gate(
            &[rec("a1")],
            &q,
            None,
            Some("worker-1")
        )),
        "a1"
    );
    let q = with(req(), |q| q.actor = "agent:worker-1".to_string());
    assert_eq!(
        code(evaluate_approval_gate(
            &[rec("a1")],
            &q,
            None,
            Some("leader-9")
        )),
        ErrorCode::Forbidden
    );
}
#[test]
fn s_gate_pending_record_not_usable() {
    let mut r = rec("a1");
    r.decision = ApprovalStatus::Pending;
    r.decided_by = None;
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_denied_record_not_usable() {
    let r = with(rec("a1"), |r| r.decision = ApprovalStatus::Denied);
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_expired_status_not_usable() {
    let r = with(rec("a1"), |r| r.decision = ApprovalStatus::Expired);
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_other_project_record_not_usable() {
    let r = with(rec("a1"), |r| r.project_id = "proj_2".to_string());
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_other_action_record_not_usable() {
    let r = with(rec("a1"), |r| r.action = "secrets_access".to_string());
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_first_usable_record_returned() {
    assert_eq!(id_of(gate(&[rec("a1"), rec("a2")], &req())), "a1");
}
#[test]
fn s_gate_accept_predicate_selects_admitted() {
    let accept = |r: &ApprovalRecord| r.id == "a2";
    assert_eq!(
        id_of(evaluate_approval_gate(
            &[rec("a1"), rec("a2")],
            &req(),
            Some(&accept),
            None
        )),
        "a2"
    );
}
#[test]
fn w226b_accept_false_refuses_gate() {
    let accept = |_: &ApprovalRecord| false;
    assert_eq!(
        code(evaluate_approval_gate(
            &[rec("a1")],
            &req(),
            Some(&accept),
            None
        )),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226b_revoked_approval_refuses_gate() {
    let mut r = rec("a1");
    r.decision = ApprovalStatus::Revoked;
    r.revoked_by = Some("human:ops".to_string());
    r.revoked_at = Some(t0());
    assert_eq!(code(gate(&[r], &req())), ErrorCode::ApprovalRequired);
}
#[test]
fn s_gate_usable_filters_to_exactly_usable() {
    let a2 = with(rec("a2"), |a2| a2.consumed_at = Some(t0()));
    let a3 = with(rec("a3"), |a3| a3.expires_at = t0());
    let a4 = with(rec("a4"), |a4| a4.scope = Some("src".to_string()));
    let a5 = with(rec("a5"), |a5| a5.decision = ApprovalStatus::Pending);
    let a6 = with(rec("a6"), |a6| a6.project_id = "proj_2".to_string());
    let records = [rec("a1"), a2, a3, a4, a5, a6];
    assert_eq!(ids(usable_approvals(&records, &req())), ["a1"]);
}
#[test]
fn s_gate_usable_keeps_input_order() {
    assert_eq!(
        ids(usable_approvals(&[rec("a1"), rec("a7")], &req())),
        ["a1", "a7"]
    );
}
#[test]
fn s_gate_usable_empty_input() {
    assert_eq!(usable_approvals(&[], &req()).len(), 0);
}
#[test]
fn w226c_valid_session_grant_returns_record() {
    assert_eq!(
        id_of(evaluate_session_grant(&sg(), &[rec("a1")], &sreq())),
        "a1"
    );
}
#[test]
fn w226c_ended_session_generation_refused() {
    let q = with(sreq(), |q| q.session_generation = Some(2));
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[rec("a1")], &q)),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226c_missing_session_id_refused() {
    let q = with(sreq(), |q| q.session_id = None);
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[rec("a1")], &q)),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226c_missing_generation_refused() {
    let q = with(sreq(), |q| q.session_generation = None);
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[rec("a1")], &q)),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226c_other_session_id_refused() {
    let q = with(sreq(), |q| q.session_id = Some("s2".into()));
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[rec("a1")], &q)),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226b_session_grant_record_decision_revoked_refused() {
    let r = with(rec("a1"), |r| r.decision = ApprovalStatus::Revoked);
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[r], &sreq())),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226b_session_grant_revoked_record_refused() {
    let r = with(rec("a1"), |r| {
        r.decision = ApprovalStatus::Revoked;
        r.revoked_by = Some("human:ops".into());
    });
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[r], &sreq())),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226b_session_grant_status_revoked_refused() {
    let g = with(sg(), |g| g.status = ApprovalStatus::Revoked);
    assert_eq!(
        code(evaluate_session_grant(&g, &[rec("a1")], &sreq())),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226c_session_grant_action_mismatch_refused() {
    let q = with(sreq(), |q| q.action = "secrets_access".into());
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[rec("a1")], &q)),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226c_session_grant_scope_mismatch_refused() {
    let q = with(sreq(), |q| q.scope = Some("src".into()));
    assert_eq!(
        code(evaluate_session_grant(&sg(), &[rec("a1")], &q)),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226c_session_grant_unknown_approval_refused() {
    let g = with(sg(), |g| g.approval_id = "a9".into());
    assert_eq!(
        code(evaluate_session_grant(&g, &[rec("a1")], &sreq())),
        ErrorCode::ApprovalRequired
    );
}
#[test]
fn w226_four_outcome_spellings() {
    for spelling in ["allow-once", "allow-session", "deny", "deny-session"] {
        assert_eq!(outcome_name(normalize_outcome(Some(spelling))), spelling);
    }
}
#[test]
fn w226_missing_and_unknown_outcome_deny() {
    assert_eq!(outcome_name(normalize_outcome(None)), "deny");
    assert_eq!(outcome_name(normalize_outcome(Some(""))), "deny");
    assert_eq!(outcome_name(normalize_outcome(Some("maybe"))), "deny");
}
#[test]
fn w226e_prototype_names_resolve_to_deny() {
    for name in ["constructor", "toString", "__proto__"] {
        assert_eq!(outcome_name(normalize_outcome(Some(name))), "deny");
        assert!(!outcome_allows(normalize_outcome(Some(name))), "{name}");
    }
}
#[test]
fn w226_near_miss_spellings_deny() {
    for value in ["ALLOW-ONCE", "allow_once", " allow-once"] {
        assert_eq!(
            outcome_name(normalize_outcome(Some(value))),
            "deny",
            "{value:?}"
        );
    }
}
#[test]
fn w226_outcome_allows_only_allow_variants() {
    assert!(outcome_allows(ApprovalOutcome::AllowOnce));
    assert!(outcome_allows(ApprovalOutcome::AllowSession));
    assert!(!outcome_allows(ApprovalOutcome::Deny));
    assert!(!outcome_allows(ApprovalOutcome::DenySession));
}
#[test]
fn s_request_action_trimmed_and_lowercased() {
    let got = normalize_action(" File_Delete ");
    assert_eq!(got, Ok("file_delete".to_string()));
}
#[test]
fn s_request_arbitrary_action_name_kept() {
    assert_eq!(
        normalize_action("example.operation"),
        Ok("example.operation".into())
    );
}
#[test]
fn s_request_empty_action_invalid() {
    assert_eq!(
        normalize_action("").map_err(|e| e.code),
        Err(ErrorCode::InvalidInput)
    );
}
#[test]
fn s_request_blank_action_invalid() {
    assert_eq!(
        normalize_action("   ").map_err(|e| e.code),
        Err(ErrorCode::InvalidInput)
    );
}
#[test]
fn s_restore_human_decider_is_human_decided() {
    let r = with(rec("a1"), |r| r.decided_by = Some("human:bob".into()));
    assert!(is_human_decided(&r));
}
#[test]
fn s_restore_agent_decider_not_human_decided() {
    let r = with(rec("a1"), |r| r.decided_by = Some("agent:x".into()));
    assert!(!is_human_decided(&r));
}
#[test]
fn s_restore_no_decider_not_human_decided() {
    assert!(!is_human_decided(&with(rec("a1"), |r| r.decided_by = None)));
}
#[test]
fn s_restore_blank_human_name_not_human_decided() {
    for decider in ["human:", "human:   "] {
        let r = with(rec("a1"), |r| r.decided_by = Some(decider.to_string()));
        assert!(!is_human_decided(&r), "{decider:?}");
    }
}
#[test]
fn edge_is_human_decided_cases() {
    for (d, want) in [
        ("", false),
        ("system:x", false),
        ("human:李", true),
        ("human:human:bob", true),
    ] {
        let r = with(rec("a1"), |r| r.decided_by = Some(d.to_string()));
        assert_eq!(is_human_decided(&r), want, "{d}");
    }
    for t in [UNIX_EPOCH, before_epoch()] {
        let mut r = rec("a1");
        (r.created_at, r.expires_at, r.decided_at) = (t, t, Some(t));
        assert!(is_human_decided(&r));
    }
}
#[test]
fn w226a_deny_then_null_guard_refuses() {
    let r = evaluate_final_deny(&ctx(), &[guard(Some(ApprovalOutcome::Deny)), guard(None)]);
    assert_eq!((r.refused, r.latched), (true, true));
}
#[test]
fn w226a_latch_survives_later_allow() {
    let c = with(ctx(), |c| c.latched_denial = true);
    let r = evaluate_final_deny(&c, &[guard(Some(ApprovalOutcome::AllowOnce))]);
    assert_eq!((r.refused, r.latched), (true, true));
    assert!(!apply_after_allow(true, &c));
}
#[test]
fn w226a_apply_after_allow_false_stays_false() {
    assert!(!apply_after_allow(false, &ctx()));
}
#[test]
fn w226a_apply_after_allow_true_when_clear() {
    assert!(apply_after_allow(true, &ctx()));
}
#[test]
fn w226a_deny_session_terminal_over_later_allow() {
    let c = with(ctx(), |c| c.session_denial = true);
    assert!(evaluate_final_deny(&c, &[guard(Some(ApprovalOutcome::AllowSession))]).refused);
    assert!(!apply_after_allow(true, &c));
}
#[test]
fn w226a_deny_session_guard_latches() {
    let r = evaluate_final_deny(&ctx(), &[guard(Some(ApprovalOutcome::DenySession))]);
    assert_eq!((r.refused, r.latched), (true, true));
}
#[test]
fn w226a_allow_guards_alone_do_not_refuse() {
    let allows = [
        guard(Some(ApprovalOutcome::AllowOnce)),
        guard(Some(ApprovalOutcome::AllowSession)),
        guard(None),
    ];
    let got = evaluate_final_deny(&ctx(), &allows);
    assert_eq!((got.refused, got.latched), (false, false));
    let empty = evaluate_final_deny(&ctx(), &[]);
    assert_eq!((empty.refused, empty.latched), (false, false));
}
#[test]
fn w226a_deny_after_allow_guard_refuses() {
    assert!(
        evaluate_final_deny(
            &ctx(),
            &[
                guard(Some(ApprovalOutcome::AllowOnce)),
                guard(Some(ApprovalOutcome::Deny))
            ]
        )
        .refused
    );
}
#[test]
fn w226d_file_write_clear_guards_ok() {
    assert_eq!(
        evaluate_file_write_guard(
            &ctx(),
            &[guard(None), guard(Some(ApprovalOutcome::AllowOnce))]
        ),
        Ok(())
    );
}
#[test]
fn s_gate_malformed_actor_invalid_input() {
    for actor in ["mallory", "robot:x", "human:", "agent:", "system:wefton"] {
        let q = with(req(), |q| q.actor = actor.to_string());
        let got = code(gate(&[rec("a1")], &q));
        assert_eq!(got, ErrorCode::InvalidInput, "{actor}");
    }
}
#[test]
fn w226d_keep_denied_write_not_refused_l13() {
    assert_eq!(
        evaluate_file_write_guard(&ctx(), &[guard(Some(ApprovalOutcome::Deny))]),
        Ok(())
    );
    let latched = with(ctx(), |c| c.latched_denial = true);
    assert_eq!(
        evaluate_file_write_guard(&latched, &[guard(Some(ApprovalOutcome::AllowOnce))]),
        Ok(())
    );
}
