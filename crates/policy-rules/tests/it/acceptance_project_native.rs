use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_policy_rules::approval_rules::{
    ApprovalOutcome, ApprovalRecord, ApprovalStatus, is_human_decided,
};
use wefton_policy_rules::final_deny::{
    FinalDenyContext, GuardDecision, apply_after_allow, evaluate_file_write_guard,
    evaluate_final_deny,
};
use wefton_policy_rules::native_policy::{
    NativePolicyActor, NativePolicyOperation, ResolvedSavedPolicy, SavedPolicyInput,
    SavedPolicySource, UpdateChannelPolicy, actor_eligible, billing_default_only_unset,
    human_actor_eligible, resolve_saved_policy,
};
use wefton_policy_rules::project_policy::{
    ProjectPolicyChange, ProjectPolicyDecision, SandboxFileSource, human_actor_required,
    sandbox_human_gate_waived, validate_project_policy_change,
};

use NativePolicyActor as A;
use NativePolicyOperation as Op;
use UpdateChannelPolicy as P;

fn with<T>(mut value: T, edit: impl FnOnce(&mut T)) -> T {
    edit(&mut value);
    value
}

fn saved(explicit: Option<P>, project: Option<P>, subscription_billed: bool) -> SavedPolicyInput {
    SavedPolicyInput {
        explicit_choice: explicit,
        project_choice: project,
        subscription_billed,
        actor: "human:alice".to_string(),
        actor_bound_to_session: true,
    }
}

fn shown(r: ResolvedSavedPolicy) -> (&'static str, &'static str) {
    let choice = match r.choice {
        P::Auto => "auto",
        P::Notify => "notify",
        P::Manual => "manual",
    };
    let source = match r.source {
        SavedPolicySource::ExplicitChannel => "explicit",
        SavedPolicySource::ProjectLimit => "project",
        SavedPolicySource::BillingDefault => "billing",
    };
    (choice, source)
}

fn name(p: Option<P>) -> &'static str {
    match p {
        Some(P::Auto) => "auto",
        Some(P::Notify) => "notify",
        Some(P::Manual) => "manual",
        None => "none",
    }
}

fn change(checks: bool, sandbox: bool, actor: Option<&str>) -> ProjectPolicyChange {
    ProjectPolicyChange {
        checks_supplied: checks,
        sandbox_supplied: sandbox,
        actor: actor.map(str::to_string),
        sandbox_source: None,
        recorded_data_dir: None,
        effective_data_dir: "D:/data".to_string(),
        leader_id: None,
    }
}

fn change_led(
    checks: bool,
    sandbox: bool,
    actor: Option<&str>,
    leader: Option<&str>,
) -> ProjectPolicyChange {
    let mut change = change(checks, sandbox, actor);
    change.leader_id = leader.map(str::to_string);
    change
}

fn sourced(
    source: Option<SandboxFileSource>,
    recorded: Option<&str>,
    effective: &str,
) -> ProjectPolicyChange {
    ProjectPolicyChange {
        checks_supplied: false,
        sandbox_supplied: true,
        actor: None,
        sandbox_source: source,
        recorded_data_dir: recorded.map(str::to_string),
        effective_data_dir: effective.to_string(),
        leader_id: None,
    }
}

fn decision(c: &ProjectPolicyChange) -> &'static str {
    match validate_project_policy_change(c) {
        ProjectPolicyDecision::Allowed => "allowed",
        ProjectPolicyDecision::HumanRequired => "human_required",
        ProjectPolicyDecision::Forbidden => "forbidden",
    }
}

fn op(i: usize) -> Op {
    match i {
        0 => Op::Check,
        1 => Op::Update,
        2 => Op::Verify,
        3 => Op::Switch,
        _ => Op::PolicySet,
    }
}

fn actor(i: usize) -> A {
    match i {
        0 => A::Human,
        1 => A::CurrentLeader,
        2 => A::OtherAgent,
        _ => A::InternalAuto,
    }
}

fn policy(i: usize) -> P {
    match i {
        0 => P::Auto,
        1 => P::Notify,
        _ => P::Manual,
    }
}

#[test]
fn a2b_default_subscription_is_auto() {
    assert_eq!(
        shown(resolve_saved_policy(&saved(None, None, true))),
        ("auto", "billing")
    );
}

#[test]
fn a2b_default_non_subscription_is_notify() {
    assert_eq!(
        shown(resolve_saved_policy(&saved(None, None, false))),
        ("notify", "billing")
    );
}

#[test]
fn a2b_saved_policy_precedence_explicit_manual() {
    let got = resolve_saved_policy(&saved(Some(P::Manual), None, true));
    assert_eq!(shown(got), ("manual", "explicit"));
}

#[test]
fn a2b_saved_policy_precedence_explicit_over_project() {
    let got = resolve_saved_policy(&saved(Some(P::Notify), Some(P::Auto), true));
    assert_eq!(shown(got), ("notify", "explicit"));
}

#[test]
fn a2b_saved_policy_precedence_project_over_billing() {
    let got = resolve_saved_policy(&saved(None, Some(P::Notify), true));
    assert_eq!(shown(got), ("notify", "project"));
}

#[test]
fn a2b_explicit_notify_kept_for_subscription() {
    let got = resolve_saved_policy(&saved(Some(P::Notify), None, true));
    assert_eq!(shown(got), ("notify", "explicit"));
}

#[test]
fn a2b_billing_default_only_unset_auto() {
    assert_eq!(name(billing_default_only_unset(None, None, true)), "auto");
}

#[test]
fn a2b_billing_default_only_unset_notify() {
    assert_eq!(
        name(billing_default_only_unset(None, None, false)),
        "notify"
    );
}

#[test]
fn a2b_billing_default_none_when_explicit_saved() {
    assert_eq!(
        name(billing_default_only_unset(Some(P::Manual), None, true)),
        "none"
    );
}

#[test]
fn a2b_billing_default_none_when_project_saved() {
    assert_eq!(
        name(billing_default_only_unset(None, Some(P::Notify), true)),
        "none"
    );
}

#[test]
fn a2b_update_verify_human_and_leader_eligible() {
    for o in [1, 2] {
        assert!(actor_eligible(op(o), A::Human, P::Manual, true, false));
        assert!(actor_eligible(
            op(o),
            A::CurrentLeader,
            P::Manual,
            true,
            false
        ));
    }
}

#[test]
fn a2b_update_verify_other_agent_refused() {
    for o in [1, 2] {
        for p in 0..3 {
            assert!(!actor_eligible(
                op(o),
                A::OtherAgent,
                policy(p),
                true,
                false
            ));
            assert!(!actor_eligible(
                op(o),
                A::OtherAgent,
                policy(p),
                false,
                false
            ));
        }
    }
}

#[test]
fn a2b_update_verify_internal_auto_chain_step() {
    assert!(actor_eligible(
        Op::Update,
        A::InternalAuto,
        P::Auto,
        false,
        false
    ));
    assert!(actor_eligible(
        Op::Verify,
        A::InternalAuto,
        P::Auto,
        false,
        false
    ));
}

#[test]
fn a2b_check_readers_eligible() {
    assert!(actor_eligible(Op::Check, A::Human, P::Notify, true, false));
    assert!(actor_eligible(
        Op::Check,
        A::CurrentLeader,
        P::Notify,
        true,
        false
    ));
}

#[test]
fn a2b_switch_notify_human_only() {
    let want = [true, false, false, false];
    for (i, w) in want.into_iter().enumerate() {
        assert_eq!(
            actor_eligible(Op::Switch, actor(i), P::Notify, true, false),
            w,
            "actor {i}"
        );
    }
}

#[test]
fn a2b_switch_manual_leader_too() {
    let want = [true, true, false, false];
    for (i, w) in want.into_iter().enumerate() {
        assert_eq!(
            actor_eligible(Op::Switch, actor(i), P::Manual, true, false),
            w,
            "actor {i}"
        );
    }
}

#[test]
fn a2b_switch_auto_internal_needs_idle() {
    assert!(actor_eligible(
        Op::Switch,
        A::InternalAuto,
        P::Auto,
        false,
        false
    ));
    assert!(!actor_eligible(
        Op::Switch,
        A::InternalAuto,
        P::Auto,
        false,
        true
    ));
}

#[test]
fn a2b_switch_auto_human_and_leader() {
    assert!(actor_eligible(Op::Switch, A::Human, P::Auto, true, true));
    assert!(actor_eligible(
        Op::Switch,
        A::CurrentLeader,
        P::Auto,
        true,
        true
    ));
    assert!(!actor_eligible(
        Op::Switch,
        A::OtherAgent,
        P::Auto,
        true,
        true
    ));
}

#[test]
fn a2b_policy_set_bound_human_only() {
    let want = [true, false, false, false];
    for (i, w) in want.into_iter().enumerate() {
        assert_eq!(
            actor_eligible(Op::PolicySet, actor(i), P::Notify, true, false),
            w,
            "actor {i}"
        );
    }
}

#[test]
fn a2b_policy_set_unbound_human_refused() {
    assert!(!actor_eligible(
        Op::PolicySet,
        A::Human,
        P::Manual,
        false,
        false
    ));
}

#[test]
fn a2b_human_actor_fence_bound() {
    assert!(human_actor_eligible("human:alice", true));
}

#[test]
fn a2b_human_actor_fence_unbound() {
    assert!(!human_actor_eligible("human:alice", false));
}

#[test]
fn a2b_human_actor_fence_non_human_forms() {
    for a in ["agent:x", "human:", "human:   ", "mallory"] {
        assert!(!human_actor_eligible(a, true), "{a:?}");
    }
}

#[test]
fn p_open_checks_without_actor_needs_human() {
    assert_eq!(decision(&change(true, false, None)), "human_required");
}

#[test]
fn p_open_sandbox_without_actor_needs_human() {
    let mut c = change(false, true, None);
    c.sandbox_source = Some(SandboxFileSource::ExplicitFile);
    assert_eq!(decision(&c), "human_required");
}

#[test]
fn p_open_policy_with_human_actor_allowed() {
    let mut c = change(true, true, Some("human:alice"));
    c.sandbox_source = Some(SandboxFileSource::ExplicitFile);
    assert_eq!(decision(&c), "allowed");
}

#[test]
fn p_open_agent_actor_with_policy_needs_the_live_leader() {
    // A non-leader agent is refused; the live holder passes like a person.
    assert_eq!(
        decision(&change(true, false, Some("agent:worker-1"))),
        "forbidden"
    );
    assert_eq!(
        decision(&change_led(true, false, Some("agent:lead1"), Some("lead1"))),
        "allowed"
    );
    assert_eq!(
        decision(&change_led(true, false, Some("agent:old"), Some("lead1"))),
        "forbidden"
    );
    assert_eq!(decision(&change(true, true, Some("agent:"))), "forbidden");
}

#[test]
fn p_open_malformed_actor_with_policy_forbidden() {
    assert_eq!(decision(&change(false, true, Some("mallory"))), "forbidden");
    assert_eq!(decision(&change(false, true, Some("human:"))), "forbidden");
}

#[test]
fn p_open_no_policy_files_allowed_for_any_actor() {
    assert_eq!(decision(&change(false, false, None)), "allowed");
    assert_eq!(
        decision(&change(false, false, Some("agent:worker-1"))),
        "allowed"
    );
}

#[test]
fn p_open_human_actor_required_checks() {
    assert!(human_actor_required(&change(true, false, None)));
}

#[test]
fn p_open_human_actor_required_sandbox() {
    assert!(human_actor_required(&change(false, true, None)));
}

#[test]
fn p_open_human_actor_not_required_without_policy() {
    assert!(!human_actor_required(&change(false, false, None)));
}

#[test]
fn b8_working_folder_file_with_human_actor_allowed() {
    let mut c = sourced(Some(SandboxFileSource::WorkingFolder), None, "D:/data");
    c.actor = Some("human:alice".to_string());
    assert_eq!(decision(&c), "allowed");
}

#[test]
fn b8_setup_record_same_data_dir_waives_gate() {
    let c = sourced(
        Some(SandboxFileSource::SetupRecord),
        Some("D:/data"),
        "D:/data",
    );
    assert!(sandbox_human_gate_waived(&c));
    assert_eq!(decision(&c), "allowed");
}

#[test]
fn b8_explicit_file_equal_dir_not_waived() {
    let c = sourced(
        Some(SandboxFileSource::ExplicitFile),
        Some("D:/data"),
        "D:/data",
    );
    assert!(!sandbox_human_gate_waived(&c));
}

#[test]
fn b8_no_source_not_waived() {
    assert!(!sandbox_human_gate_waived(&sourced(
        None,
        Some("D:/data"),
        "D:/data"
    )));
}

#[test]
fn b8_waiver_does_not_cover_checks() {
    let mut c = sourced(
        Some(SandboxFileSource::SetupRecord),
        Some("D:/data"),
        "D:/data",
    );
    c.checks_supplied = true;
    assert_eq!(decision(&c), "human_required");
}

#[test]
fn b8_keep_working_folder_waived_l13() {
    let c = sourced(
        Some(SandboxFileSource::WorkingFolder),
        Some("D:/data"),
        "D:/data",
    );
    assert!(sandbox_human_gate_waived(&c));
    let open = sourced(Some(SandboxFileSource::WorkingFolder), None, "D:/data");
    assert_eq!(decision(&open), "allowed");
}

#[test]
fn b8_keep_setup_record_any_data_dir_waived_l13() {
    let other = sourced(
        Some(SandboxFileSource::SetupRecord),
        Some("D:/dataA"),
        "D:/dataB",
    );
    assert!(sandbox_human_gate_waived(&other));
    let unrecorded = sourced(Some(SandboxFileSource::SetupRecord), None, "D:/data");
    assert!(sandbox_human_gate_waived(&unrecorded));
    assert_eq!(decision(&other), "allowed");
}

#[test]
fn edge_saved_policy_ignores_actor_text() {
    for (actor, bound) in [
        ("", true),
        ("   ", false),
        ("mallory", true),
        ("human:李", true),
    ] {
        let mut input = saved(None, Some(P::Manual), true);
        input.actor = actor.to_string();
        input.actor_bound_to_session = bound;
        assert_eq!(
            shown(resolve_saved_policy(&input)),
            ("manual", "project"),
            "{actor:?}"
        );
    }
    let same = resolve_saved_policy(&saved(Some(P::Auto), Some(P::Auto), false));
    assert_eq!(shown(same), ("auto", "explicit"));
}

#[test]
fn edge_billing_default_project_none_explicit_some() {
    assert_eq!(
        name(billing_default_only_unset(Some(P::Auto), None, false)),
        "none"
    );
    assert_eq!(
        name(billing_default_only_unset(
            Some(P::Notify),
            Some(P::Notify),
            true
        )),
        "none"
    );
}

#[test]
fn edge_actor_eligible_matrix() {
    for o in 0..5 {
        for p in 0..3 {
            assert!(
                !actor_eligible(op(o), A::Human, policy(p), false, false),
                "unbound human {o} {p}"
            );
            assert!(
                actor_eligible(op(o), A::Human, policy(p), true, true),
                "bound human {o} {p}"
            );
            assert!(!actor_eligible(
                op(4),
                actor(1 + o % 3),
                policy(p),
                true,
                false
            ));
        }
    }
    assert!(!actor_eligible(
        Op::Update,
        A::InternalAuto,
        P::Notify,
        false,
        false
    ));
    assert!(!actor_eligible(
        Op::Verify,
        A::InternalAuto,
        P::Manual,
        false,
        false
    ));
    assert!(!actor_eligible(
        Op::Switch,
        A::InternalAuto,
        P::Manual,
        false,
        false
    ));
    assert!(actor_eligible(
        Op::Check,
        A::OtherAgent,
        P::Manual,
        false,
        false
    ));
    assert!(actor_eligible(
        Op::Check,
        A::InternalAuto,
        P::Auto,
        false,
        true
    ));
}

#[test]
fn edge_human_actor_fence_text_cases() {
    for (a, want) in [
        ("", false),
        ("robot:x", false),
        ("human:nobody", true),
        ("human:李", true),
        ("human:human:a", true),
        ("human:  ", false),
    ] {
        assert_eq!(human_actor_eligible(a, true), want, "{a:?}");
    }
}

#[test]
fn edge_project_policy_change_cases() {
    for (actor, want) in [
        (Some(""), "forbidden"),
        (Some("   "), "forbidden"),
        (Some("robot:x"), "forbidden"),
        (Some("human:李"), "allowed"),
        (Some("agent:w"), "forbidden"),
        (Some("model:atlas"), "forbidden"),
        (Some("model:"), "forbidden"),
        (Some("model:  "), "forbidden"),
        (Some("agent:  "), "forbidden"),
    ] {
        let mut c = sourced(
            Some(SandboxFileSource::SetupRecord),
            Some("D:/data"),
            "D:/data",
        );
        c.actor = actor.map(str::to_string);
        assert_eq!(decision(&c), want, "{actor:?}");
    }
    for (recorded, effective) in [
        (Some(""), ""),
        (Some("  "), "  "),
        (Some("D:/資料"), "D:/資料"),
    ] {
        let c = sourced(Some(SandboxFileSource::SetupRecord), recorded, effective);
        assert!(sandbox_human_gate_waived(&c));
        assert_eq!(decision(&c), "allowed");
        let explicit = sourced(Some(SandboxFileSource::ExplicitFile), recorded, effective);
        assert!(!sandbox_human_gate_waived(&explicit));
        assert_eq!(decision(&explicit), "human_required");
        assert!(human_actor_required(&explicit));
    }
    let other_dir = sourced(
        Some(SandboxFileSource::SetupRecord),
        Some("D:/dataA"),
        "D:/dataB",
    );
    assert!(human_actor_required(&other_dir));
    let mut quiet = sourced(Some(SandboxFileSource::ExplicitFile), Some(""), "");
    quiet.sandbox_supplied = false;
    quiet.actor = Some(String::new());
    assert!(!human_actor_required(&quiet));
    assert_eq!(decision(&quiet), "allowed");
    let mut both = change(true, true, None);
    both.sandbox_source = Some(SandboxFileSource::SetupRecord);
    assert!(human_actor_required(&both));
    assert!(sandbox_human_gate_waived(&both));
    assert_eq!(decision(&both), "human_required");
}

fn before_epoch() -> SystemTime {
    match UNIX_EPOCH.checked_sub(Duration::from_secs(1)) {
        Some(t) => t,
        None => panic!("this platform cannot hold a time before 1970"),
    }
}

fn rec(id: &str) -> ApprovalRecord {
    let t0 = UNIX_EPOCH + Duration::from_secs(1_792_195_200);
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
        decided_at: Some(t0),
        created_at: t0,
        expires_at: t0 + Duration::from_millis(86_400_000),
        consumed_at: None,
        revoked_by: None,
        revoked_at: None,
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
fn edge_project_native_human_decided_cases() {
    for (decider, want) in [
        ("", false),
        ("system:x", false),
        ("human:李", true),
        ("human:human:bob", true),
    ] {
        let r = with(rec("a1"), |r| r.decided_by = Some(decider.to_string()));
        assert_eq!(is_human_decided(&r), want, "{decider:?}");
    }
    for t in [UNIX_EPOCH, before_epoch()] {
        let mut r = rec("a1");
        (r.created_at, r.expires_at, r.decided_at) = (t, t, Some(t));
        assert!(is_human_decided(&r));
    }
}

fn edge_contexts() -> Vec<FinalDenyContext> {
    let mut out = Vec::new();
    for (action, scope, session_id, generation) in [
        ("", None, None, None),
        ("   ", Some(""), Some("s9"), Some(0)),
        ("寫入", Some("建置"), Some("會話"), Some(u64::MAX)),
    ] {
        let mut c = ctx();
        c.action = action.to_string();
        c.scope = scope.map(str::to_string);
        c.session_id = session_id.map(str::to_string);
        c.session_generation = generation;
        out.push(c);
    }
    out
}

#[test]
fn edge_final_deny_context_cases() {
    for c in edge_contexts() {
        assert!(apply_after_allow(true, &c));
        assert!(!evaluate_final_deny(&c, &[]).refused);
        assert_eq!(evaluate_file_write_guard(&c, &[]), Ok(()));
    }
    let mut both = ctx();
    both.latched_denial = true;
    both.session_denial = true;
    assert!(!apply_after_allow(true, &both));
    assert!(evaluate_final_deny(&both, &[]).refused);
    assert_eq!(evaluate_file_write_guard(&both, &[]), Ok(()));
}

#[test]
fn edge_final_deny_guard_cases() {
    let twice = [
        guard(Some(ApprovalOutcome::Deny)),
        guard(Some(ApprovalOutcome::Deny)),
    ];
    assert!(evaluate_final_deny(&ctx(), &twice).latched);
    assert_eq!(evaluate_file_write_guard(&ctx(), &twice), Ok(()));
    assert_eq!(evaluate_file_write_guard(&ctx(), &[]), Ok(()));
    let session = [guard(Some(ApprovalOutcome::DenySession))];
    assert_eq!(evaluate_file_write_guard(&ctx(), &session), Ok(()));
}
