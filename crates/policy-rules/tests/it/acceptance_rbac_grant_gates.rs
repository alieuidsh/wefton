use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_policy_rules::gates::{
    GateEvaluation, GateOverride, GateSeverity, GateVerdict, evaluate_gate, evaluate_gates,
    gate_override_permitted,
};
use wefton_policy_rules::grant::{
    GrantInput, grant_text, report_style_line, session_instruction_text,
};
use wefton_policy_rules::rbac::{
    AgentRole, Principal, agent_id_of, can, is_human_principal, parse_principal, permissions, roles,
};

const HEADING: &str = "Session permission (set by wefton when this session was opened):";
const READ_ONLY_LINE: &str =
    "This session is READ-ONLY: do not create, edit or delete files; answer from reading only.";
const REVIEWER_READ_LINE: &str = "Work only in your disposable review copy at /work (writable) and the private temp folder (/review-tmp, /scratch, /tmp); the worker worktree and /ref mounts stay read-only. You may install dependencies and run tests and probes in your copy (network follows the project sandbox policy); the container keeps the reviewer limits. Record one CHECK <name>: exit <code> line per command you ran; a PASS with no CHECK line is recorded as a read-only review. If a file, log or context is missing, send one QUESTION: <what you need> line to the leader instead of guessing. Name each requested check you could not run and say why; do not claim that check passed (do not FAIL solely for that).";
const WORKER_STYLE: &str = "Reply to the leader in English, whatever language the brief uses. Be terse: no greeting, no restating the brief, no narration of steps. Give only the result, the evidence (commands with exit codes, file:line), what you did not verify, and the required final line (TASK_REPORT). Do not narrate between tool calls or announce what you are about to do; work silently and write only the final reply.";
const REVIEWER_STYLE: &str = "Reply to the leader in English, whatever language the brief uses. Be terse: no greeting, no restating the brief, no narration of steps. Give only the result, the evidence (commands with exit codes, file:line), what you did not verify, and the required final line (VERDICT). List findings one per line with file:line, then the fix suggestion. Do not narrate between tool calls or announce what you are about to do; work silently and write only the final reply.";
const INSTALL_LINE: &str = "You may install the packages your work needs inside this sandbox; network access follows the project sandbox policy, and mounted source folders stay read-only.";

fn input(write: bool, worktree: Option<&str>, role: Option<AgentRole>) -> GrantInput {
    GrantInput {
        write,
        worktree: worktree.map(str::to_string),
        role,
    }
}

fn worker_read_only() -> String {
    format!("{HEADING}\n{READ_ONLY_LINE}\n{WORKER_STYLE}")
}

fn reviewer_text() -> String {
    format!("{HEADING}\n{REVIEWER_READ_LINE}\n{REVIEWER_STYLE}")
}

fn worker_write(worktree: &str) -> String {
    let line = format!(
        "You may create and edit files inside your worktree {worktree}. Reference mounts are read-only."
    );
    format!("{HEADING}\n{line}\n{INSTALL_LINE}\n{WORKER_STYLE}")
}

fn names(list: Vec<String>) -> std::collections::BTreeSet<String> {
    list.into_iter().collect()
}

fn set(items: &[&str]) -> std::collections::BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn verdict(check_id: &str, severity: GateSeverity, failed: bool, reason: &str) -> GateVerdict {
    GateVerdict {
        check_id: check_id.to_string(),
        severity,
        failed,
        reason: reason.to_string(),
    }
}

fn ovr(rationale: &str, check_id: &str) -> GateOverride {
    GateOverride {
        principal: "human:bob".to_string(),
        rationale: rationale.to_string(),
        check_id: check_id.to_string(),
    }
}

fn eval(r: Result<GateEvaluation, WeftonError>) -> (bool, bool, Vec<String>) {
    match r {
        Ok(e) => (e.blocked, e.overridden, e.warnings),
        Err(e) => panic!("expected a gate evaluation, got {e:?}"),
    }
}

fn err_code(r: Result<GateEvaluation, WeftonError>) -> ErrorCode {
    match r {
        Ok(e) => panic!(
            "expected an error, got blocked={} overridden={}",
            e.blocked, e.overridden
        ),
        Err(e) => e.code,
    }
}

fn clean() -> (bool, bool, Vec<String>) {
    (false, false, Vec::new())
}

#[test]
fn s_rbac_roles_in_contract_order() {
    let got = roles();
    assert_eq!(got.len(), 6);
    assert!(matches!(got[0], AgentRole::Leader));
    assert!(matches!(got[1], AgentRole::Worker));
    assert!(matches!(got[2], AgentRole::Reviewer));
    assert!(matches!(got[3], AgentRole::Researcher));
    assert!(matches!(got[4], AgentRole::Dispatcher));
    assert!(matches!(got[5], AgentRole::Integrator));
}

#[test]
fn s_rbac_agents_denied_by_default() {
    assert!(!can("agent:x", "task.report", None));
    assert!(!can("agent:x", "totally.unknown", Some(AgentRole::Leader)));
    assert!(!can("robot:x", "task.report", Some(AgentRole::Worker)));
}

#[test]
fn s_rbac_worker_reports_reviewer_verifies() {
    assert!(can("agent:w", "task.report", Some(AgentRole::Worker)));
    assert!(!can("agent:w", "task.verify", Some(AgentRole::Worker)));
    assert!(can("agent:r", "task.verify", Some(AgentRole::Reviewer)));
    assert!(!can("agent:r", "task.report", Some(AgentRole::Reviewer)));
}

#[test]
fn s_rbac_leader_delegates_and_transfers() {
    assert!(can("agent:l", "task.delegate", Some(AgentRole::Leader)));
    assert!(can(
        "agent:l",
        "leadership.transfer",
        Some(AgentRole::Leader)
    ));
}

#[test]
fn s_rbac_human_allowed_any_action() {
    assert!(can("human:bob", "task.report", None));
    assert!(can("human:bob", "anything.at.all", None));
    assert!(can("human:bob", "task.report", Some(AgentRole::Worker)));
    assert!(!can("human:", "task.report", None));
}

#[test]
fn s_rbac_task_create_leader_only() {
    assert!(can("agent:X", "task.create", Some(AgentRole::Leader)));
    assert!(!can("agent:X", "task.create", Some(AgentRole::Worker)));
}

#[test]
fn s_rbac_agent_without_role_denied() {
    assert!(!can("agent:X", "task.create", None));
}

#[test]
fn s_rbac_budget_reset_absent_from_agents() {
    for role in roles() {
        assert!(!permissions(role).iter().any(|a| a == "budget.reset"));
    }
    for role in roles() {
        assert!(!can("agent:X", "budget.reset", Some(role)));
    }
    assert!(can("human:A", "budget.reset", None));
}

#[test]
fn s_rbac_malformed_principal_denied() {
    for principal in ["mallory", "agent:", ""] {
        assert!(
            !can(principal, "task.create", Some(AgentRole::Leader)),
            "{principal:?}"
        );
    }
}

#[test]
fn s_rbac_parse_principal_valid_forms() {
    assert!(matches!(parse_principal("human:bob"), Principal::Human(n) if n == "bob"));
    assert!(matches!(parse_principal("agent:w1"), Principal::Agent(n) if n == "w1"));
}

#[test]
fn s_rbac_parse_principal_unknown_prefix() {
    assert!(matches!(parse_principal("mallory"), Principal::Invalid));
    assert!(matches!(parse_principal("robot:x"), Principal::Invalid));
}

#[test]
fn s_rbac_model_claim_opens_no_leader_acts() {
    assert!(
        matches!(parse_principal("model:atlas"), Principal::Invalid),
        "a bare model claim is not a known principal"
    );
    assert!(!can(
        "model:atlas",
        "task.delegate",
        Some(AgentRole::Leader)
    ));
    assert!(!can(
        "model:atlas",
        "leadership.transfer",
        Some(AgentRole::Leader)
    ));
    assert!(!can("model:atlas", "task.delegate", None));
    assert!(!can("model:", "task.delegate", Some(AgentRole::Leader)));
    assert!(!is_human_principal("model:atlas"));
    assert!(can("human:bob", "anything.at.all", None));
}

#[test]
fn s_rbac_parse_principal_blank_human() {
    assert!(matches!(parse_principal("human:"), Principal::Invalid));
    assert!(matches!(parse_principal("human:   "), Principal::Invalid));
}

#[test]
fn s_rbac_parse_principal_blank_agent() {
    for p in ["agent:", "agent:   ", ""] {
        assert!(matches!(parse_principal(p), Principal::Invalid), "{p:?}");
    }
}

#[test]
fn s_rbac_is_human_principal_true() {
    assert!(is_human_principal("human:bob"));
}

#[test]
fn s_rbac_is_human_principal_false() {
    for p in ["human:", "human:  ", "agent:bob", "bob"] {
        assert!(!is_human_principal(p), "{p:?}");
    }
}

#[test]
fn s_rbac_agent_id_of_agent() {
    assert_eq!(agent_id_of("agent:w1"), Some("w1".to_string()));
}

#[test]
fn s_rbac_agent_id_of_other_forms() {
    for p in ["agent:", "agent:   ", "human:bob", "bob"] {
        assert_eq!(agent_id_of(p), None, "{p:?}");
    }
}

#[test]
fn s_rbac_permissions_leader() {
    let want = set(&[
        "task.create",
        "task.delegate",
        "task.assign",
        "task.verify",
        "agent.spawn",
        "agent.retire",
        "agent.refs.set",
        "leadership.transfer",
        "approval.request",
        "message.send",
        "message.withdraw",
        "runner.run",
        "runner.read",
        "budget.read",
        "session.stop",
        "policy.limits.set",
        "task.close",
    ]);
    assert_eq!(names(permissions(AgentRole::Leader)), want);
    assert_eq!(permissions(AgentRole::Leader).len(), 17);
}

#[test]
fn s_rbac_permissions_worker() {
    let want = set(&[
        "task.report",
        "message.send",
        "message.withdraw",
        "approval.request",
        "budget.read",
        "session.stop",
    ]);
    assert_eq!(names(permissions(AgentRole::Worker)), want);
    assert_eq!(permissions(AgentRole::Worker).len(), 6);
}

#[test]
fn s_rbac_permissions_reviewer() {
    let want = set(&[
        "task.verify",
        "message.send",
        "message.withdraw",
        "approval.request",
        "budget.read",
        "session.stop",
    ]);
    assert_eq!(names(permissions(AgentRole::Reviewer)), want);
    assert_eq!(permissions(AgentRole::Reviewer).len(), 6);
}

#[test]
fn s_grant_worker_write_names_worktree() {
    let text = grant_text(&input(true, Some("/work"), Some(AgentRole::Worker)));
    assert!(text.contains("inside your worktree /work"));
    assert!(text.contains("You may create and edit files inside your worktree /work"));
    let worktree_at = text.find("inside your worktree /work");
    let install_at = text.find(INSTALL_LINE);
    assert!(worktree_at.is_some() && install_at.is_some() && worktree_at < install_at);
}

#[test]
fn s_grant_worker_not_writable_is_read_only() {
    let text = grant_text(&input(false, Some("/work"), Some(AgentRole::Worker)));
    assert_eq!(text, worker_read_only());
}

#[test]
fn s_grant_worker_without_worktree_is_read_only() {
    assert_eq!(
        grant_text(&input(true, None, Some(AgentRole::Worker))),
        worker_read_only()
    );
}

#[test]
fn s_grant_leader_read_only_without_report_style() {
    let text = grant_text(&input(true, Some("/work"), Some(AgentRole::Leader)));
    assert_eq!(text, format!("{HEADING}\n{READ_ONLY_LINE}"));
}

#[test]
fn s_grant_reviewer_uses_disposable_copy_text() {
    let text = grant_text(&input(true, Some("/work"), Some(AgentRole::Reviewer)));
    assert_eq!(text, reviewer_text());
    assert!(text.contains("disposable review copy"));
    assert!(text.contains(
        "Name each requested check you could not run and say why; do not claim that check passed"
    ));
}

#[test]
fn s_grant_reviewer_read_only_same_text() {
    assert_eq!(
        grant_text(&input(false, None, Some(AgentRole::Reviewer))),
        reviewer_text()
    );
}

#[test]
fn s_grant_worktree_newline_no_extra_line() {
    let text = grant_text(&input(true, Some("/work\nextra"), Some(AgentRole::Worker)));
    assert_eq!(text, worker_read_only());
    assert!(!text.contains("extra"));
}

#[test]
fn s_grant_worktree_carriage_return_read_only() {
    let text = grant_text(&input(true, Some("/work\rx"), Some(AgentRole::Worker)));
    assert_eq!(text, worker_read_only());
}

#[test]
fn s_grant_worktree_control_char_read_only() {
    let text = grant_text(&input(true, Some("/work\u{1}x"), Some(AgentRole::Worker)));
    assert_eq!(text, worker_read_only());
}

#[test]
fn s_grant_empty_worktree_read_only() {
    assert_eq!(
        grant_text(&input(true, Some(""), Some(AgentRole::Worker))),
        worker_read_only()
    );
}

#[test]
fn s_grant_no_role_read_only() {
    let text = grant_text(&input(true, Some("/work"), None));
    assert_eq!(text, format!("{HEADING}\n{READ_ONLY_LINE}"));
}

#[test]
fn s_grant_worker_text_carries_install_scope() {
    let text = grant_text(&input(true, Some("/work"), Some(AgentRole::Worker)));
    let want = format!(
        "{HEADING}\nYou may create and edit files inside your worktree /work. Reference mounts are read-only.\n{INSTALL_LINE}\n{WORKER_STYLE}"
    );
    assert_eq!(text, want);
    assert!(text.contains("install"));
}

#[test]
fn s_grant_worker_write_ends_with_report_style() {
    let text = grant_text(&input(true, Some("/work"), Some(AgentRole::Worker)));
    assert!(text.ends_with(&format!("\n{WORKER_STYLE}")));
    let worktree_at = text
        .find("inside your worktree /work")
        .unwrap_or(usize::MAX);
    assert!(worktree_at < text.len() - WORKER_STYLE.len());
}

#[test]
fn s_grant_instruction_text_with_shared() {
    let g = grant_text(&input(true, Some("/work"), Some(AgentRole::Worker)));
    let want = format!("shared\n\n---\n\nidentity\n{g}\n");
    assert_eq!(
        session_instruction_text(Some("shared"), "identity", &g),
        want
    );
}

#[test]
fn s_grant_instruction_text_without_shared() {
    let g = grant_text(&input(true, Some("/work"), Some(AgentRole::Worker)));
    assert_eq!(
        session_instruction_text(None, "identity", &g),
        format!("identity\n{g}\n")
    );
}

#[test]
fn s_grant_instruction_text_empty_shared_is_shared() {
    let got = session_instruction_text(Some(""), "identity", "g");
    assert_eq!(got, "\n\n---\n\nidentity\ng\n");
}

const COMMON_STYLE: [&str; 5] = [
    "in English, whatever language the brief uses",
    "no greeting, no restating the brief, no narration of steps",
    "file:line",
    "the required final line (",
    "Do not narrate between tool calls or announce what you are about to do; work silently and write only the final reply.",
];

#[test]
fn s_grant_report_style_worker_final_line() {
    let line = report_style_line(AgentRole::Worker).unwrap_or_default();
    for phrase in COMMON_STYLE {
        assert!(line.contains(phrase), "{phrase}");
    }
    assert!(line.contains("final line (TASK_REPORT)"));
    assert!(!line.contains("VERDICT"));
    assert_eq!(line, WORKER_STYLE);
}

#[test]
fn s_grant_report_style_reviewer_final_line() {
    let line = report_style_line(AgentRole::Reviewer).unwrap_or_default();
    for phrase in COMMON_STYLE {
        assert!(line.contains(phrase), "{phrase}");
    }
    assert!(line.contains("final line (VERDICT)"));
    assert!(line.contains("one per line with file:line, then the fix suggestion"));
    assert!(!line.contains("TASK_REPORT"));
    assert_eq!(line, REVIEWER_STYLE);
}

#[test]
fn s_grant_report_style_leader_none() {
    assert_eq!(report_style_line(AgentRole::Leader), None);
}

#[test]
fn s_grant_texts_carry_reply_rule() {
    let worker = grant_text(&input(true, Some("/work"), Some(AgentRole::Worker)));
    let reviewer = grant_text(&input(false, None, Some(AgentRole::Reviewer)));
    assert!(worker.contains("Reply to the leader in English"));
    assert!(reviewer.contains("Reply to the leader in English"));
}

#[test]
fn f4_blocking_failure_blocks() {
    let v = verdict("lint", GateSeverity::Blocking, true, "3 errors");
    assert_eq!(eval(evaluate_gate(&v, None)), (true, false, Vec::new()));
}

#[test]
fn f4_blocking_failure_rejects_override() {
    let v = verdict("lint", GateSeverity::Blocking, true, "3 errors");
    let o = ovr("known", "lint");
    assert_eq!(
        err_code(evaluate_gate(&v, Some(&o))),
        ErrorCode::InvalidInput
    );
}

#[test]
fn f4_overridable_failure_without_override_blocks() {
    let v = verdict("lint", GateSeverity::Overridable, true, "3 errors");
    assert_eq!(eval(evaluate_gate(&v, None)), (true, false, Vec::new()));
}

#[test]
fn f4_overridable_failure_with_override_proceeds() {
    let v = verdict("lint", GateSeverity::Overridable, true, "3 errors");
    let o = ovr("known flake", "lint");
    assert_eq!(eval(evaluate_gate(&v, Some(&o))), (false, true, Vec::new()));
}

#[test]
fn f4_advisory_failure_warns_and_continues() {
    let v = verdict("style", GateSeverity::Advisory, true, "long line");
    let (blocked, overridden, warnings) = eval(evaluate_gate(&v, None));
    assert_eq!((blocked, overridden, warnings.len()), (false, false, 1));
    assert!(warnings[0].contains("long line"));
}

#[test]
fn f4_passed_checks_are_clean() {
    for severity in [
        GateSeverity::Blocking,
        GateSeverity::Overridable,
        GateSeverity::Advisory,
    ] {
        let v = verdict("lint", severity, false, "");
        assert_eq!(eval(evaluate_gate(&v, None)), clean());
    }
}

#[test]
fn f4_gates_empty_list_clean() {
    assert_eq!(eval(evaluate_gates(&[], None)), clean());
}

#[test]
fn f4_gates_one_blocking_failure_blocks_all() {
    let vs = [
        verdict("a", GateSeverity::Advisory, false, ""),
        verdict("b", GateSeverity::Blocking, true, "broken"),
        verdict("o", GateSeverity::Overridable, false, ""),
    ];
    assert!(eval(evaluate_gates(&vs, None)).0);
}

#[test]
fn f4_gates_advisory_warnings_in_order() {
    let vs = [
        verdict("s1", GateSeverity::Advisory, true, "w1"),
        verdict("s2", GateSeverity::Advisory, true, "w2"),
    ];
    let (blocked, _, warnings) = eval(evaluate_gates(&vs, None));
    assert!(!blocked);
    assert_eq!(warnings.len(), 2);
    assert!(warnings[0].contains("w1") && warnings[1].contains("w2"));
}

#[test]
fn f4_gates_override_covers_overridable_with_advisory() {
    let vs = [
        verdict("lint", GateSeverity::Overridable, true, "3 errors"),
        verdict("style", GateSeverity::Advisory, true, "long line"),
    ];
    let o = ovr("known flake", "lint");
    let (blocked, overridden, warnings) = eval(evaluate_gates(&vs, Some(&o)));
    assert_eq!((blocked, overridden, warnings.len()), (false, true, 1));
    assert!(warnings[0].contains("style"));
}

#[test]
fn f4_gates_blocking_failure_rejects_override() {
    let vs = [verdict("lint", GateSeverity::Blocking, true, "3 errors")];
    let o = ovr("known", "lint");
    assert_eq!(
        err_code(evaluate_gates(&vs, Some(&o))),
        ErrorCode::InvalidInput
    );
}

#[test]
fn f4_override_permitted_overridable() {
    assert!(gate_override_permitted(GateSeverity::Overridable, false));
}

#[test]
fn f4_override_never_for_human_only_gates() {
    assert!(!gate_override_permitted(GateSeverity::Overridable, true));
}

#[test]
fn f4_override_never_for_blocking() {
    assert!(!gate_override_permitted(GateSeverity::Blocking, false));
}

#[test]
fn edge_principal_text_cases() {
    assert!(matches!(parse_principal("Human:bob"), Principal::Invalid));
    assert!(matches!(parse_principal("human:李"), Principal::Human(n) if n == "李"));
    assert!(matches!(parse_principal("human:human:bob"), Principal::Human(n) if n == "human:bob"));
    assert!(matches!(parse_principal("agent:nobody"), Principal::Agent(n) if n == "nobody"));
    for (p, human) in [
        ("", false),
        ("robot:x", false),
        ("Human:bob", false),
        ("human:nobody", true),
        ("human:李", true),
        ("human:human:bob", true),
    ] {
        assert_eq!(is_human_principal(p), human, "{p:?}");
    }
    for (p, id) in [
        ("", None),
        ("robot:x", None),
        ("Agent:w1", None),
        ("agent:nobody", Some("nobody")),
        ("agent:代理", Some("代理")),
        ("agent:agent:w1", Some("agent:w1")),
    ] {
        assert_eq!(agent_id_of(p), id.map(str::to_string), "{p:?}");
    }
}

#[test]
fn edge_can_text_cases() {
    for (principal, action, role, want) in [
        ("", "task.report", Some(AgentRole::Worker), false),
        ("human:  ", "task.report", None, false),
        ("human:李", "task.report", None, true),
        ("human:human:bob", "task.report", None, true),
        ("human:bob", "", None, true),
        ("agent:w", "", Some(AgentRole::Worker), false),
        ("agent:w", "  ", Some(AgentRole::Worker), false),
        ("agent:w", "TASK.REPORT", Some(AgentRole::Worker), false),
        ("agent:w", "task.report ", Some(AgentRole::Worker), false),
        ("agent:w", "任務.報告", Some(AgentRole::Worker), false),
        ("agent:代理", "task.report", Some(AgentRole::Worker), true),
        ("agent:w", "task.report", Some(AgentRole::Worker), true),
        (
            "agent:w",
            "task.report.task.report",
            Some(AgentRole::Worker),
            false,
        ),
        ("robot:x", "task.report", Some(AgentRole::Worker), false),
    ] {
        assert_eq!(
            can(principal, action, role),
            want,
            "{principal:?} {action:?}"
        );
    }
}

#[test]
fn edge_grant_text_cases() {
    let w = || Some(AgentRole::Worker);
    assert_eq!(
        grant_text(&input(true, Some("   "), w())),
        worker_write("   ")
    );
    assert_eq!(
        grant_text(&input(true, Some("/工作"), w())),
        worker_write("/工作")
    );
    assert_eq!(
        grant_text(&input(true, Some("/work\u{1f}"), w())),
        worker_read_only()
    );
    assert_eq!(
        grant_text(&input(true, Some("/work\u{7f}"), w())),
        worker_write("/work\u{7f}")
    );
    assert_eq!(grant_text(&input(false, None, w())), worker_read_only());
    let reviewer = grant_text(&input(
        true,
        Some("/work\nextra"),
        Some(AgentRole::Reviewer),
    ));
    assert_eq!(reviewer, reviewer_text());
}

#[test]
fn edge_instruction_text_cases() {
    assert_eq!(
        session_instruction_text(Some("  "), "id", "g"),
        "  \n\n---\n\nid\ng\n"
    );
    assert_eq!(
        session_instruction_text(Some("共用"), "身分", "授權"),
        "共用\n\n---\n\n身分\n授權\n"
    );
    assert_eq!(
        session_instruction_text(Some("a\n---"), "id", "g"),
        "a\n---\n\n---\n\nid\ng\n"
    );
    assert_eq!(session_instruction_text(None, "", "g"), "\ng\n");
    assert_eq!(session_instruction_text(None, "  ", "g"), "  \ng\n");
    assert_eq!(session_instruction_text(None, "id\nx", "g"), "id\nx\ng\n");
    assert_eq!(session_instruction_text(None, "id", ""), "id\n\n");
    assert_eq!(session_instruction_text(None, "id", "  "), "id\n  \n");
    assert_eq!(session_instruction_text(None, "id", "g\nh"), "id\ng\nh\n");
}

#[test]
fn edge_gate_verdict_cases() {
    let blank = verdict("", GateSeverity::Blocking, true, "");
    assert_eq!(eval(evaluate_gate(&blank, None)), (true, false, Vec::new()));
    for reason in ["", "   ", "三個錯誤"] {
        let v = verdict("style", GateSeverity::Advisory, true, reason);
        let (blocked, overridden, warnings) = eval(evaluate_gate(&v, None));
        assert_eq!((blocked, overridden, warnings.len()), (false, false, 1));
        assert!(warnings[0].contains(reason) && warnings[0].contains("style"));
    }
    let passed = verdict("lint", GateSeverity::Blocking, false, "");
    assert_eq!(
        eval(evaluate_gate(&passed, Some(&ovr("known", "lint")))),
        clean()
    );
}

#[test]
fn edge_gate_override_cases() {
    let v = verdict("lint", GateSeverity::Overridable, true, "3 errors");
    for o in [
        ovr("", "lint"),
        ovr("   ", "lint"),
        ovr("known", "other"),
        ovr("known", ""),
    ] {
        assert_eq!(eval(evaluate_gate(&v, Some(&o))), (true, false, Vec::new()));
    }
    assert_eq!(
        eval(evaluate_gate(&v, Some(&ovr("已知", "lint")))),
        (false, true, Vec::new())
    );
    let adv = verdict("lint", GateSeverity::Advisory, true, "long line");
    let (blocked, overridden, warnings) = eval(evaluate_gate(&adv, Some(&ovr("known", "lint"))));
    assert_eq!((blocked, overridden, warnings.len()), (false, false, 1));
}

#[test]
fn edge_gates_single_override_proceeds() {
    let vs = [verdict("lint", GateSeverity::Overridable, true, "3 errors")];
    let o = ovr("known", "lint");
    assert_eq!(
        eval(evaluate_gates(&vs, Some(&o))),
        (false, true, Vec::new())
    );
}

#[test]
fn edge_gate_known_override_proceeds() {
    let v = verdict("lint", GateSeverity::Overridable, true, "3 errors");
    let o = ovr("known", "lint");
    assert_eq!(eval(evaluate_gate(&v, Some(&o))), (false, true, Vec::new()));
}

#[test]
fn edge_gates_list_cases() {
    let twice = [
        verdict("lint", GateSeverity::Overridable, true, "a"),
        verdict("lint", GateSeverity::Overridable, true, "b"),
    ];
    assert_eq!(
        eval(evaluate_gates(&twice, Some(&ovr("known", "lint")))),
        (false, true, Vec::new())
    );
    let two_checks = [
        verdict("lint", GateSeverity::Overridable, true, "a"),
        verdict("test", GateSeverity::Overridable, true, "b"),
    ];
    let (blocked, overridden, _) = eval(evaluate_gates(&two_checks, Some(&ovr("known", "lint"))));
    assert_eq!((blocked, overridden), (true, true));
    let texts = [
        verdict("", GateSeverity::Advisory, true, ""),
        verdict("   ", GateSeverity::Advisory, true, "   "),
        verdict("風格", GateSeverity::Advisory, true, "太長"),
    ];
    let (blocked, _, warnings) = eval(evaluate_gates(&texts, None));
    assert!(!blocked);
    assert_eq!(warnings.len(), 3);
    assert!(warnings[2].contains("太長"));
    for o in [ovr("", "lint"), ovr("   ", "lint"), ovr("已知", "other")] {
        let vs = [verdict("lint", GateSeverity::Overridable, true, "a")];
        assert_eq!(
            eval(evaluate_gates(&vs, Some(&o))),
            (true, false, Vec::new())
        );
    }
    let vs = [verdict("lint", GateSeverity::Overridable, true, "a")];
    assert_eq!(eval(evaluate_gates(&vs, None)), (true, false, Vec::new()));
}

#[test]
fn edge_override_permitted_advisory() {
    assert!(!gate_override_permitted(GateSeverity::Advisory, false));
    assert!(!gate_override_permitted(GateSeverity::Blocking, true));
}

#[test]
fn auth01_top_authority_needs_bound_leader_id() {
    use wefton_policy_rules::rbac::{AuthorityContext, is_top_authority};
    let leader = AuthorityContext {
        bound_agent_id: "L".into(),
        role: Some(AgentRole::Leader),
    };
    assert!(is_top_authority(&leader, "agent:L"));
    let worker = AuthorityContext {
        bound_agent_id: "W".into(),
        role: Some(AgentRole::Worker),
    };
    assert!(!is_top_authority(&worker, "agent:W"));
    let spoof = AuthorityContext {
        bound_agent_id: "W".into(),
        role: Some(AgentRole::Worker),
    };
    assert!(!is_top_authority(&spoof, "agent:L"));
    let unregistered = AuthorityContext {
        bound_agent_id: "L".into(),
        role: None,
    };
    assert!(!is_top_authority(&unregistered, "agent:L"));
    for actor in ["human:alice", "invalid", "", "agent:"] {
        assert!(!is_top_authority(&leader, actor), "actor {actor}");
    }
    let researcher = AuthorityContext {
        bound_agent_id: "R".into(),
        role: Some(AgentRole::Reviewer),
    };
    assert!(!is_top_authority(&researcher, "agent:R"));
}
