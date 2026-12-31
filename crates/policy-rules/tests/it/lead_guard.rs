use std::path::{Path, PathBuf};

/// Patterns that name a person. Every hit must either go through the one
/// leadership question (`may_lead`/`may_lead_any` in `lead.rs`, which
/// believes a person by shape; the command entry refuses a person inside
/// a sandbox or worker mode) or be allowlisted below by
/// (file, enclosing function, reason). A `use` line only imports the check
/// and never counts as a hit.
const PATTERNS: &[&str] = &[
    "is_human_principal",
    "starts_with(\"human:\")",
    "strip_prefix(\"human:\")",
    "Principal::Human",
];

/// Allowed (file, enclosing function, reason). Short human-only list first
/// (a person at a terminal outside every sandbox: typing a password or
/// second factor, pasting a secret, trusting an unverified program);
/// everything else is entry parsing, display, fail-closed mapping, or a
/// pre-existing gate owned by another area (marked follow-up).
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "crates/agents/src/lease_store.rs",
        "acquire_lease_with_attempt",
        "the force hint names a person but grants no lease",
    ),
    (
        "crates/cli/src/help_detail.rs",
        "community_mutation_examples_name_a_person",
        "test checks that mutation examples show a person",
    ),
    (
        "crates/wefton/src/commands/project_open.rs",
        "move_repo",
        "the person arm requires admit_person before linking a moved checkout",
    ),
    (
        "crates/wefton/src/mcp_server_command.rs",
        "mcp_server",
        "a human decision requires admit_person before approval",
    ),
    (
        "crates/wefton/src/red_list_command.rs",
        "human_claim_admitted",
        "admit_person verifies the human claim for red-list changes",
    ),
    (
        "crates/wefton/src/runtime_hold_command.rs",
        "human_arm_admitted",
        "admit_person verifies the human arm before clearing a hold",
    ),
    (
        "crates/messages/src/reader.rs",
        "load",
        "mail visibility distinguishes a person from a seat and resolves the current office holder",
    ),
    (
        "crates/projects/src/project_store.rs",
        "require_api_model_actor",
        "only a person may consent to changing per-token billing",
    ),
    // The definition, the one question, the sandbox core.
    (
        "crates/policy-rules/src/rbac.rs",
        "parse_principal",
        "defines the principal shapes",
    ),
    (
        "crates/policy-rules/src/rbac.rs",
        "is_human_principal",
        "defines the shape check (belief adds outside_sandbox at the gate)",
    ),
    (
        "crates/policy-rules/src/rbac.rs",
        "can",
        "static grant table, not a gate",
    ),
    (
        "crates/policy-rules/src/lead.rs",
        "may_lead",
        "the one leadership question, shape only; the sandbox wall lives at the command entry",
    ),
    (
        "crates/policy-rules/src/lead.rs",
        "may_lead_any",
        "the one leadership question, shape only; the sandbox wall lives at the command entry",
    ),
    (
        "crates/policy-rules/src/rbac/session_run.rs",
        "evaluate",
        "static session-run rule table",
    ),
    (
        "crates/policy-rules/src/rbac/session_run.rs",
        "rule_orders_principal_catalogue_liveness_scope_and_grants",
        "seat catalogue fixture",
    ),
    // Short list: a person at a terminal.
    (
        "crates/wefton/src/app_entry/paid_models.rs",
        "resolve_setup_paid",
        "only a person at the terminal may renew or withdraw Pi billing consent",
    ),
    (
        "crates/sign-in/src/signin_login.rs",
        "run_login",
        "short list: login types a password / second factor",
    ),
    (
        "crates/wefton/src/runtime_community_login.rs",
        "run",
        "short list: community login pastes the key, sandbox-checked",
    ),
    (
        "crates/wefton/src/runtime_community_command.rs",
        "run_add_with",
        "short list: trusting an unverified program stays with the person, sandbox-checked",
    ),
    (
        "crates/wefton/src/app_entry/host_probe.rs",
        "run_admission_entry",
        "short list: trusting an unverified program stays with the person, sandbox-checked",
    ),
    (
        "crates/plugins/src/n01_runtime.rs",
        "prepare_runtime",
        "short list inner: explicit runtime approval, caller supplies the sandbox verdict",
    ),
    (
        "crates/plugins/src/n01_runtime_ready.rs",
        "validate",
        "short list inner: ready record, caller supplies the sandbox verdict",
    ),
    (
        "crates/plugins/src/plugins_probe.rs",
        "validate_probe_request",
        "short list inner: probe request, caller supplies the sandbox verdict",
    ),
    (
        "crates/plugins/src/registry.rs",
        "record_probe",
        "short list inner: probe record, caller supplies the sandbox verdict",
    ),
    (
        "crates/wefton/src/win_check/first_run.rs",
        "actor_of",
        "short list: parses --actor human:<name> for first admission",
    ),
    (
        "crates/agents/src/runner_svc/wake.rs",
        "missing_recipient_waiting",
        "status-only recipient classification and command hint; withdrawal checks authority separately",
    ),
    // Converted gates: decide through may_lead.
    (
        "crates/review/src/review_assign/lifecycle.rs",
        "human",
        "shape helper for sender identity; authority goes through require_override_authority",
    ),
    (
        "crates/review/src/review_assign/lifecycle.rs",
        "is_person",
        "may_lead wrapper; the sandbox wall lives at the command entry",
    ),
    (
        "crates/review/src/review_assign/lifecycle.rs",
        "sender",
        "already asks the live holder; human arm is the person question",
    ),
    (
        "crates/sessions/src/session_command/actor.rs",
        "validate_with",
        "membership: agents need a live row; the sandbox wall lives at the command entry",
    ),
    (
        "crates/projects/src/project_store.rs",
        "owner_actor",
        "recorded opener shape (person or agent), never a bare word",
    ),
    // Entry parsing: shape in, binding enforced at dispatch admit.
    ("crates/cli/src/caller.rs", "binding_from", "entry parsing"),
    (
        "crates/wefton/src/app_entry/session_dispatch.rs",
        "dispatch",
        "entry wall: a person inside a sandbox never reaches the service",
    ),
    (
        "crates/cli/src/cli_context.rs",
        "is_valid_human_actor",
        "entry shape check",
    ),
    (
        "crates/plugin-rules/src/command_args.rs",
        "parse_actor",
        "plugin arg parsing",
    ),
    (
        "crates/plugin-rules/src/command_args.rs",
        "is_human_actor",
        "plugin arg shape",
    ),
    (
        "crates/wefton/src/context_defaults.rs",
        "default_actor",
        "binding-aware terminal default",
    ),
    (
        "crates/wefton/src/n01_review_refs.rs",
        "caller_identity",
        "CLI flag parsing",
    ),
    (
        "crates/task-rules/src/task_authority.rs",
        "is_human_actor",
        "message author shape",
    ),
    (
        "crates/model-rules/src/model_policy/decode.rs",
        "routing_actor",
        "route record parsing",
    ),
    (
        "crates/model-rules/src/route_rules/validate.rs",
        "actor",
        "route actor shape validation",
    ),
    (
        "crates/review/src/review_verify_cli/adhoc.rs",
        "run",
        "ad-hoc review input validation",
    ),
    (
        "crates/contracts/src/runtime_list/community.rs",
        "record_is_complete",
        "community list record validation",
    ),
    // Display and routing: names a person, grants nothing.
    (
        "crates/agents/src/stats_insights/insights.rs",
        "assert_insights_actor",
        "display/validation, grants nothing",
    ),
    (
        "crates/messages/src/msg_query/inbox.rs",
        "is_human_actor",
        "inbox display filter",
    ),
    (
        "crates/messages/src/wait_events/poll.rs",
        "read_dispatch_events",
        "event owner display",
    ),
    (
        "crates/feature-ports/src/compose/compose_auto_review.rs",
        "deliver",
        "notice routing to leaders",
    ),
    (
        "crates/feature-ports/src/compose/compose_auto_review.rs",
        "send_waiting_notice",
        "notice routing to leaders",
    ),
    (
        "crates/feature-ports/src/compose/compose_auto_review.rs",
        "assign_full",
        "notice routing to leaders",
    ),
    (
        "crates/review/src/review_assign/start_failure.rs",
        "bare_agent_id",
        "notice routing to leaders: strips human:/agent: so a prefixed sender matches its roster row; names a person, grants nothing",
    ),
    (
        "crates/feature-ports/src/compose/compose_dispatch.rs",
        "upstream_of",
        "notice routing to leaders",
    ),
    (
        "crates/feature-ports/src/notice_policy.rs",
        "owner_recipient",
        "notice routing to leaders",
    ),
    (
        "crates/review/src/review_assign/eligibility.rs",
        "history",
        "resolver-list filter",
    ),
    // Fail-closed mappings: a person maps to no agent row.
    (
        "crates/agents/src/agent_registry/records.rs",
        "authorize_refs",
        "person maps to no refs",
    ),
    (
        "crates/agents/src/agent_lifecycle/spawn.rs",
        "spawn",
        "person maps to no actor row",
    ),
    (
        "crates/wefton/src/web_fetch.rs",
        "resolve_network_mode",
        "person maps to no override",
    ),
    (
        "crates/messages/src/tasks_messages/recovery_ops.rs",
        "agent_id_of",
        "bare id extraction, fails closed",
    ),
    (
        "crates/messages/src/tasks_messages/recovery_ops.rs",
        "requeue_actor_permitted",
        "recovery fence identity check",
    ),
    (
        "crates/messages/src/task_lifecycle/codec.rs",
        "is_human",
        "envelope author shape",
    ),
    (
        "crates/messages/src/msg_send.rs",
        "is_human",
        "sender shape for envelope matching",
    ),
    (
        "crates/task-rules/src/msg_state.rs",
        "advance_delivery",
        "delivery sender shape",
    ),
    (
        "crates/task-rules/src/msg_state.rs",
        "validate_sender",
        "sender shape validation",
    ),
    (
        "crates/review/src/review_record/record_impl.rs",
        "allows",
        "pre-existing sender rule; follow-up: route through may_lead",
    ),
    // Pre-existing person arms owned by other areas; follow-ups: ask
    // outside_sandbox before the person, and route the agent arm through the
    // live lease (may_lead) instead of the bare role.
    (
        "crates/agents/src/agent_dispatch/support.rs",
        "validate_read_request",
        "pre-existing input rule; follow-up: route through may_lead",
    ),
    (
        "crates/agents/src/runner_svc/control.rs",
        "authorize_runner",
        "pre-existing person arm; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/agents/src/guidance.rs",
        "human_principal",
        "pre-existing decider rule; follow-up: route through may_lead",
    ),
    (
        "crates/messages/src/wait_events/poll.rs",
        "authorize_feed",
        "pre-existing feed rule; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/service/src/orch_service/worker_git_owner.rs",
        "resolve",
        "pre-existing effect rule; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/models/src/models_catalog.rs",
        "prune_missing",
        "pre-existing person arm; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/wefton/src/task_close.rs",
        "dispatch_inner",
        "pre-existing person arm; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/wefton/src/result_command.rs",
        "authorize",
        "pre-existing owner rule; follow-up: sandbox check",
    ),
    (
        "crates/wefton/src/dispatch_command/workers.rs",
        "workers",
        "pre-existing sender rule; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/wefton/src/dispatch_command/planning.rs",
        "plan",
        "pre-existing sender rule; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/wefton/src/app_entry/n01_ask.rs",
        "dispatch_with_ledger",
        "pre-existing sender rule; follow-up: sandbox check and lease routing",
    ),
    (
        "crates/review/src/review_verify_cli/verify_impl.rs",
        "verify_windows_candidate",
        "pre-existing role check; follow-up: route through the live lease",
    ),
    (
        "crates/messages/src/wait_events/scan.rs",
        "scan_messages",
        "leaves out the waiter's own sends; the leader and a person are treated alike, no gate",
    ),
    (
        "crates/messages/src/wait_events/scan.rs",
        "skip_senders",
        "the same own-sends rule as scan_messages, shared with notice-attached messages; no gate",
    ),
    (
        "crates/messages/src/tasks_messages/route_owner.rs",
        "start_failure_notices",
        "display: formats the recipient's actor flag in a command hint",
    ),
    (
        "crates/state-ports/src/leader_inbox.rs",
        "take",
        "a waiting person hears the leader's notices too; the leader's own agent takes them as before",
    ),
    (
        "crates/wefton/src/inbox_command.rs",
        "authorized",
        "one check for inbox and the wait open list: a person, or the leader holding the live lease",
    ),
    (
        "crates/wefton/src/n01_review_refs.rs",
        "caller_identity_for",
        "entry parsing: names who calls, decides nothing",
    ),
    (
        "crates/sign-in/src/signin_login.rs",
        "login_actor_gate",
        "short list: login types a password / second factor",
    ),
    (
        "crates/wefton/src/commands/leader_linux.rs",
        "leader",
        "display: a hint appended to the release refusal, grants nothing",
    ),
    (
        "crates/wefton/src/n01_review_refs.rs",
        "actor_forbidden_text",
        "display: the refusal names the person's take-the-lead command",
    ),
    (
        "crates/review/src/review_verify_cli/adhoc.rs",
        "adhoc_actor_ok",
        "shape: the human check extracted for the refusal unit test, same verdict as the inline one",
    ),
    (
        "crates/review/src/review_assign/eligibility.rs",
        "author_ids",
        "a person who held or reported the task is an author too; it grants nothing",
    ),
    (
        "crates/agents/src/agent_dispatch/begin.rs",
        "resolve_from",
        "display: refuses --from human:<name> with a clear hint, grants nothing",
    ),
];

fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .expect("crates/<name> layout")
        .to_path_buf()
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn enclosing_fn(lines: &[&str], before: usize) -> String {
    for line in lines[..before.min(lines.len())].iter().rev() {
        let code = line.split("//").next().unwrap_or("");
        if code.trim_start().starts_with("use ") {
            continue;
        }
        if let Some(name) = fn_name(code) {
            return name;
        }
    }
    String::new()
}

fn fn_name(code: &str) -> Option<String> {
    let mut rest = code.trim_start();
    if let Some(after_pub) = rest.strip_prefix("pub") {
        rest = after_pub.trim_start();
        if rest.starts_with('(') {
            let end = rest.find(')')?;
            rest = rest[end + 1..].trim_start();
        }
    }
    let rest = rest.strip_prefix("fn")?;
    if !rest.starts_with([' ', '\t', '(']) {
        return None;
    }
    let name: String = rest[1..]
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    Some(name)
}

#[derive(Default)]
struct CommentScan {
    block: usize,
    string: bool,
    raw: Option<usize>,
}

impl CommentScan {
    fn code(&mut self, line: &str) -> String {
        let bytes = line.as_bytes();
        let mut out = bytes.to_vec();
        let mut i = 0;
        let mut escaped = false;
        while i < bytes.len() {
            if self.block != 0 {
                if bytes.get(i..i + 2) == Some(b"/*") {
                    self.block += 1;
                    out[i..i + 2].fill(b' ');
                    i += 2;
                } else if bytes.get(i..i + 2) == Some(b"*/") {
                    self.block -= 1;
                    out[i..i + 2].fill(b' ');
                    i += 2;
                } else {
                    out[i] = b' ';
                    i += 1;
                }
                continue;
            }
            if let Some(hashes) = self.raw {
                if bytes[i] == b'"'
                    && bytes
                        .get(i + 1..i + 1 + hashes)
                        .is_some_and(|tail| tail.iter().all(|b| *b == b'#'))
                {
                    i += 1 + hashes;
                    self.raw = None;
                } else {
                    i += 1;
                }
                continue;
            }
            if self.string {
                if escaped {
                    escaped = false;
                } else if bytes[i] == b'\\' {
                    escaped = true;
                } else if bytes[i] == b'"' {
                    self.string = false;
                }
                i += 1;
                continue;
            }
            if bytes.get(i..i + 2) == Some(b"//") {
                out[i..].fill(b' ');
                break;
            }
            if bytes.get(i..i + 2) == Some(b"/*") {
                self.block = 1;
                out[i..i + 2].fill(b' ');
                i += 2;
                continue;
            }
            if bytes[i] == b'r' {
                let mut end = i + 1;
                while bytes.get(end) == Some(&b'#') {
                    end += 1;
                }
                if bytes.get(end) == Some(&b'"') {
                    self.raw = Some(end - i - 1);
                    i = end + 1;
                    continue;
                }
            }
            if bytes[i] == b'\''
                && let Some(end) = bytes[i + 1..]
                    .iter()
                    .take(14)
                    .position(|byte| *byte == b'\'')
            {
                i += end + 2;
                continue;
            }
            if bytes[i] == b'"' {
                self.string = true;
            }
            i += 1;
        }
        String::from_utf8(out).expect("masked source stays UTF-8")
    }
}

#[test]
fn leadership_guard_keeps_checks_after_a_url_literal() {
    let code = r#"let site = "https://example.invalid"; is_human_principal(actor);"#;
    assert!(
        CommentScan::default()
            .code(code)
            .contains("is_human_principal")
    );
    let comment = r#"let site = "https://example.invalid"; // is_human_principal(actor)"#;
    assert!(
        !CommentScan::default()
            .code(comment)
            .contains("is_human_principal")
    );
    let mut scan = CommentScan::default();
    scan.code("let site = r##\"https://example.invalid");
    assert!(
        scan.code("/path\"##; is_human_principal(actor);")
            .contains("is_human_principal")
    );
    assert!(
        CommentScan::default()
            .code("/* // hidden */ is_human_principal(actor);")
            .contains("is_human_principal")
    );
}

#[test]
fn s_lead_guard_no_human_check_outside_may_lead_and_short_list() {
    let root = workspace_root();
    let mut offenders = Vec::new();
    let mut scanned = 0u32;
    let crates = root.join("crates");
    let Ok(entries) = std::fs::read_dir(&crates) else {
        panic!("no crates dir under {}", root.display());
    };
    for entry in entries.flatten() {
        let src = entry.path().join("src");
        if !src.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        rs_files(&src, &mut files);
        for file in files {
            scanned += 1;
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let mut comments = CommentScan::default();
            for (number, line) in lines.iter().enumerate() {
                // A doc comment or an import that names the check is not a use of it.
                let code = comments.code(line);
                if code.trim_start().starts_with("use ") {
                    continue;
                }
                if !PATTERNS.iter().any(|pattern| code.contains(pattern)) {
                    continue;
                }
                let relative = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/");
                let function = enclosing_fn(&lines, number);
                if ALLOWED
                    .iter()
                    .any(|(path, func, _)| *path == relative && *func == function)
                {
                    continue;
                }
                offenders
                    .push(format!("{relative}:{fn} {number}", fn = function, number = number + 1));
            }
        }
    }
    assert!(scanned > 100, "scanned only {scanned} files");
    assert!(
        offenders.is_empty(),
        "person-naming check outside may_lead and the short list (convert it or extend ALLOWED with a reason):\n{}",
        offenders.join("\n")
    );
}
