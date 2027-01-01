use super::*;

const FALLBACK_RUNTIMES: [&str; 3] = ["meta.muse", "xai.grok", "pi.pi"];

#[test]
fn worker_is_told_to_wait_for_long_commands_in_the_foreground() {
    let rig = rig_for_runtime("meta.muse");
    assert!(run_next(&rig, "run1").is_ok());
    let sent = rig.sent_text(0);
    assert!(
        sent.contains("Run long commands in the foreground until they finish"),
        "{sent}"
    );
}

#[test]
fn profiles_reach_new_and_resumed_conversations() {
    for runtime in FALLBACK_RUNTIMES {
        check_profile_delivery(runtime, "worker", "worker");
    }
    for (role, profile) in [
        ("worker", "worker"),
        ("engineer", "worker"),
        ("researcher", "researcher"),
        ("dispatcher", "dispatcher"),
    ] {
        check_profile_delivery("openai.codex", role, profile);
    }
}

fn check_profile_delivery(runtime: &'static str, role: &str, profile: &str) {
    let rig = rig_for_runtime(runtime);
    rig.legacy_prompt_prefix();
    *rig.agents.role.lock().unwrap() = role.into();
    let mut request = step_request("human:test");
    request.write = !matches!(role, "dispatcher" | "reviewer" | "researcher");
    let first = rig.session.run_host(&request);
    assert!(first.is_ok(), "{runtime} {role}: {first:?}");
    let first_text = rig.sent_text(0);
    let prefix = format!(
        "Role profile: {profile}\n\n{}\n\n---\n\n",
        wefton_session_rules::role_prompts::prompt(profile).unwrap()
    );
    assert!(
        first_text.starts_with(&prefix),
        "{runtime} {role}: {first_text}"
    );
    if runtime == "meta.muse" {
        // The host resumes a muse conversation only for a valid session id
        // with the seat's own session file present. The rig's fake transport
        // adopts the host-minted id like a real launch; model the session
        // file it would have written, then the resumed turn below resumes.
        let (saved, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .unwrap();
        let sid = saved.runtime_session_id.clone();
        let dir = rig.state.data_dir.path().join(format!(
            "agent-state/a1/muse/.local/share/muse/sessions/2026/12/29/{sid}"
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("session.jsonl"),
            format!("{{\"stream\":{{\"kind\":\"session\",\"id\":\"{sid}\"}}}}\n"),
        )
        .unwrap();
    }
    rig.routed.store(false, Ordering::SeqCst);
    request.run_id = Some("run2".into());
    let second = rig.session.run_host(&request);
    assert!(second.is_ok(), "{runtime} {role}: {second:?}");
    let pointer = format!(
        "{}\n\n---\n\n",
        wefton_session_rules::role_prompts::l2_pointer_line(profile).unwrap()
    );
    let second_text = rig.sent_text(1);
    assert!(
        second_text.starts_with(&pointer),
        "{runtime} {role}: {second_text}"
    );
    // A reviewer's or researcher's first turn also carries its full role details (L2); a
    // resumed turn of the same conversation does not repeat them.
    let details = if wefton_session_rules::role_prompts::l2_in_first_turn(profile) {
        format!(
            "## {}\n\n{}\n\n---\n\n",
            wefton_session_rules::role_prompts::L2_TURN_HEADING,
            wefton_session_rules::role_prompts::l2_details(profile).unwrap()
        )
    } else {
        String::new()
    };
    assert!(
        first_text[prefix.len()..].starts_with(&details),
        "{runtime} {role}: {first_text}"
    );
    assert_eq!(
        &second_text[pointer.len()..],
        &first_text[prefix.len() + details.len()..]
    );
    assert!(!second_text.contains("Role profile:"));
}

#[test]
fn leader_has_no_profile() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "leader".into();
    let mut request = step_request("human:test");
    request.write = false;
    let result = rig.session.run_host(&request);
    assert!(result.is_ok(), "{result:?}");
    assert!(
        !rig.transport.sent.lock().unwrap()[0]
            .text
            .contains("Role profile:")
    );
    assert!(
        !rig.state
            .data_dir
            .path()
            .join("agent-state/a1/codex/.codex/AGENTS.md")
            .exists()
    );
}

#[test]
fn read_only_roles_refuse_write_before_launch() {
    for role in ["dispatcher", "leader", "researcher"] {
        let rig = rig();
        *rig.agents.role.lock().unwrap() = role.into();
        let error = rig
            .session
            .run_host(&step_request("human:test"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert!(rig.transport.opened.lock().unwrap().is_empty());
    }
    let reviewer = rig();
    *reviewer.agents.role.lock().unwrap() = "reviewer".into();
    assert!(
        reviewer
            .session
            .run_host(&step_request("human:test"))
            .is_err()
    );
    assert!(reviewer.transport.opened.lock().unwrap().is_empty());
}

#[test]
fn mixed_case_stored_roles_reach_host_turn() {
    for runtime in ["openai.codex", "pi.pi"] {
        for (role, expected) in [
            ("Worker", "worker"),
            ("ENGINEER", "worker"),
            ("Researcher", "researcher"),
            ("Dispatcher", "dispatcher"),
        ] {
            let rig = rig_for_runtime(runtime);
            *rig.agents.role.lock().unwrap() = role.into();
            let mut request = step_request("human:test");
            request.write = !role.eq_ignore_ascii_case("dispatcher")
                && !role.eq_ignore_ascii_case("researcher");
            let result = rig.session.run_host(&request);
            assert!(result.is_ok(), "{role}: {result:?}");
            assert!(
                rig.transport.sent.lock().unwrap()[0]
                    .text
                    .starts_with(&format!("Role profile: {expected}\n\n"))
            );
        }
    }
}

fn run_next(rig: &Rig, id: &str) -> Result<se::SessionHostOutcome, WeftonError> {
    let mut request = step_request("human:test");
    request.run_id = Some(id.into());
    rig.session.run_host(&request)
}

#[test]
fn retry_before_acceptance_preserves_pending_prompt() {
    for runtime in FALLBACK_RUNTIMES {
        let rig = rig_for_runtime(runtime);
        rig.transport
            .fail_before_accept
            .store(true, Ordering::SeqCst);
        assert!(run_next(&rig, "run1").is_err());
        let (record, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .unwrap();
        assert!(!record.role_prompt_sent);
        rig.routed.store(false, Ordering::SeqCst);
        assert!(run_next(&rig, "run2").is_ok());
        rig.routed.store(false, Ordering::SeqCst);
        assert!(run_next(&rig, "run3").is_ok());
        let sent = rig.transport.sent.lock().unwrap();
        assert!(sent[0].text.starts_with("Role profile: worker\n\n"));
        assert!(sent[1].text.starts_with("Role profile: worker\n\n"));
        assert!(sent[2].text.starts_with("Role profile: worker\n\n"));
    }
}

#[test]
fn accepted_turn_marks_flag_even_if_later_run_fails() {
    let rig = rig();
    rig.transport
        .lose_lock_in_turn
        .store(true, Ordering::SeqCst);
    assert!(run_next(&rig, "run1").is_err());
    let (record, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    assert!(record.role_prompt_sent);
}

#[test]
fn stored_body_and_continuity_digest_use_task_text() {
    use sha2::{Digest, Sha256};
    let rig = rig();
    assert!(run_next(&rig, "run1").is_ok());
    let sent = rig.transport.sent.lock().unwrap();
    let (_, task) = sent[0].text.rsplit_once("\n\n---\n\n").unwrap();
    let digest: String = Sha256::digest(task.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let (record, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    assert_eq!(record.instructions_digest, digest);
    let message = rig.state.project.get("messages", "m1").unwrap().unwrap();
    assert_eq!(
        message.fields.get("body"),
        Some(&JsonValue::Object(
            [("text".into(), JsonValue::String("assembled prompt".into()))].into()
        ))
    );
}

#[test]
fn explicit_instruction_file_reaches_host_turn() {
    let rig = rig();
    let instructions = rig
        .state
        .data_dir
        .path()
        .canonicalize()
        .unwrap()
        .join("rules.md");
    let marker = "Use the cobalt label for the report.";
    std::fs::write(&instructions, marker).unwrap();
    let mut request = step_request("human:test");
    request.instructions = Some(instructions);

    rig.session
        .run_host(&request)
        .expect("run with instructions");
    let sent = rig.sent_text(0);
    assert_eq!(sent.matches(marker).count(), 1, "{sent}");
    assert!(sent.contains("assembled prompt"), "{sent}");
    let start = sent.find("## Session instructions").unwrap();
    let (record, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    assert_eq!(
        record.instructions_digest,
        wefton_foundation::sha256_hex(&sent.as_bytes()[start..])
    );
}

#[test]
fn invalid_instruction_file_prevents_host_turn() {
    for (filename, reason) in [
        ("missing.md", "instructions_unreadable"),
        ("empty.md", "instructions_empty"),
    ] {
        let rig = rig();
        let root = rig.state.data_dir.path().canonicalize().unwrap();
        std::fs::write(root.join("empty.md"), " \n").unwrap();
        let mut request = step_request("human:test");
        request.instructions = Some(root.join(filename));

        let result = rig.session.run_host(&request);
        assert!(rig.opened_requests().is_empty(), "{result:?}");
        assert_eq!(
            result.unwrap_err().details.get("reason"),
            Some(&JsonValue::String(reason.into()))
        );
    }
}

struct FreshWorktree {
    _root: wefton_testkit::TempDir,
    repo: std::path::PathBuf,
    tree: std::path::PathBuf,
}

fn git_in(cwd: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|err| panic!("spawn git {}: {err}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

impl FreshWorktree {
    fn merged() -> Self {
        let root = wefton_testkit::TempDir::new("wefton role-fresh");
        let repo = root.join("repo");
        let tree = root.join("tree");
        std::fs::create_dir_all(&repo).expect("create repo dir");
        git_in(&repo, &["init"]);
        git_in(&repo, &["config", "user.email", "test@example.com"]);
        git_in(&repo, &["config", "user.name", "Test"]);
        git_in(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("initial.txt"), "sentinel-initial-content")
            .expect("write seed file");
        git_in(&repo, &["add", "initial.txt"]);
        git_in(&repo, &["commit", "-m", "initial"]);
        git_in(&repo, &["branch", "-M", "main"]);
        git_in(&repo, &["branch", "agent-branch"]);
        git_in(
            &repo,
            &["worktree", "add", tree.to_str().unwrap(), "agent-branch"],
        );
        git_in(&repo, &["merge", "--ff-only", "agent-branch"]);
        Self {
            _root: root,
            repo,
            tree,
        }
    }

    fn repo_string(&self) -> String {
        self.repo.to_str().unwrap().to_owned()
    }

    fn tree_string(&self) -> String {
        self.tree.to_str().unwrap().to_owned()
    }
}

#[test]
fn tokensave_prefix_write_failure_retries_then_reaches_session_and_leader() {
    use wefton_sessions::session_command::{dispatch_session_command, parse_session_command};
    let args = [
        "run",
        "--agent",
        "a1",
        "--project",
        "p1",
        "--actor",
        "human:test",
        "--run-id",
        "run1",
        "--once",
        "--write",
    ]
    .map(String::from);
    let cmd = parse_session_command(&args).unwrap();
    for persistent in [false, true] {
        let rig = rig();
        let store = &rig.state.project;
        if persistent {
            store.fail_insert_always("prompt-prefixes");
        } else {
            store.fail_insert_once("prompt-prefixes");
        }
        let mut warnings = Vec::new();
        dispatch_session_command(&cmd, rig.session.as_ref(), &mut |event| {
            if let JsonValue::Object(fields) =
                wefton_foundation::redact::redacted_event_value(&event)
                && fields.get("reason")
                    == Some(&JsonValue::String("prompt_prefix_unavailable".into()))
            {
                warnings.push(fields.clone());
            }
        })
        .unwrap();
        assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
        assert_eq!(
            store.get("prompt-prefixes", "a1").unwrap().is_none(),
            persistent
        );
        let (inbox, _) = wefton_state_ports::leader_inbox::peek(store, "p1");
        let notices = inbox
            .iter()
            .filter(|n| n.kind == "prompt_prefix_unavailable")
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), usize::from(persistent));
        assert_eq!(notices.len(), warnings.len());
        if persistent {
            let turn = &rig.transport.sent.lock().unwrap()[0].turn_id;
            assert_eq!(warnings[0]["turnId"], JsonValue::String(turn.clone()));
            assert_eq!(notices[0].id, format!("prompt-prefix/{turn}"));
        }
    }
}

#[test]
fn fresh_session_command_reports_the_moved_worktree_and_quoted_command() {
    use wefton_sessions::session_command::{dispatch_session_command, parse_session_command};
    for flags in [vec!["--fresh"], vec!["--context", "fresh"]] {
        let setup = FreshWorktree::merged();
        std::fs::write(setup.tree.join("unsaved"), "in progress").unwrap();
        let rig = super::rig_recovery::build_rig_with_reset(
            false,
            false,
            Some((setup.repo_string(), setup.tree_string())),
        );
        let mut args = vec![
            "run",
            "--agent",
            "a1",
            "--project",
            "p1",
            "--actor",
            "human:test",
            "--run-id",
            "run1",
            "--once",
            "--write",
        ];
        args.extend(flags);
        let cmd =
            parse_session_command(&args.into_iter().map(String::from).collect::<Vec<_>>()).unwrap();
        let mut moves = Vec::new();
        dispatch_session_command(&cmd, rig.session.as_ref(), &mut |event| {
            if let JsonValue::Object(fields) =
                wefton_foundation::redact::redacted_event_value(&event)
                && fields.get("reason") == Some(&JsonValue::String("worktree_moved".into()))
            {
                moves.push(fields.clone());
            }
        })
        .unwrap();
        assert_eq!(moves.len(), 1);
        let JsonValue::String(moved) = &moves[0]["movedTo"] else {
            panic!()
        };
        assert_eq!(
            std::fs::read_to_string(std::path::Path::new(moved).join("unsaved")).unwrap(),
            "in progress"
        );
        assert_eq!(std::path::Path::new(moved), setup.tree);
        let quoted = wefton_foundation::next_command::quote_posix(moved, false);
        assert_eq!(
            moves[0]["showCommand"],
            JsonValue::String(format!("git -C {quoted} status --short"))
        );
    }
}

#[test]
fn context_fresh_opens_new_and_unsupported_compact_resumes() {
    {
        let rig = rig();
        assert!(run_next(&rig, "run1").is_ok());
        rig.routed.store(false, Ordering::SeqCst);
        let mut request = step_request("human:test");
        request.run_id = Some("run2".into());
        request.context = Some(wefton_contracts::proto_vocab::ContextPolicy::Compact);
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let sent = rig.transport.sent.lock().unwrap();
        assert_eq!(sent[0].runtime_session_id, sent[1].runtime_session_id);
        assert!(sent[1].text.starts_with("Role profile: worker\n\n"));
        let decision =
            wefton_sessions::session_command::host_context::last_decision(&rig.state.project, "a1")
                .unwrap()
                .unwrap();
        assert_eq!(decision["state"], "continue");
        assert_eq!(decision["shortening"], "not-offered");
    }

    {
        let setup = FreshWorktree::merged();
        let rig = super::rig_recovery::build_rig_with_reset(
            false,
            false,
            Some((setup.repo_string(), setup.tree_string())),
        );
        assert!(run_next(&rig, "run1").is_ok());
        rig.routed.store(false, Ordering::SeqCst);
        let mut request = step_request("human:test");
        request.run_id = Some("run2".into());
        request.context = Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh);
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let seat = rig.state.project.get("agents", "a1").unwrap().unwrap();
        let JsonValue::String(path) = &seat.fields["worktree"] else {
            panic!()
        };
        assert_ne!(path, &setup.tree_string());
        let opened = rig.transport.opened.lock().unwrap();
        assert_eq!(opened[0].cwd, setup.tree);
        assert_eq!(opened[1].cwd, std::path::Path::new(path));
        assert!(setup.tree.join("initial.txt").is_file());
        let sent = rig.transport.sent.lock().unwrap();
        assert_ne!(sent[0].runtime_session_id, sent[1].runtime_session_id);
        assert!(sent[1].text.starts_with("Role profile: worker\n\n"));
    }
}

#[test]
fn old_record_without_flag_is_treated_as_sent() {
    let rig = rig();
    rig.legacy_prompt_prefix();
    assert!(run_next(&rig, "run1").is_ok());
    rig.routed.store(false, Ordering::SeqCst);
    rig.state
        .project
        .update("runtime-sessions", "a1", None, &mut |row| {
            row.fields.remove("rolePromptSent");
            Ok(None)
        })
        .unwrap();
    let result = run_next(&rig, "run2");
    assert!(result.is_ok(), "{result:?}");
    assert!(
        !rig.transport.sent.lock().unwrap()[1]
            .text
            .starts_with("Role profile:")
    );
}

#[test]
fn overrides_choose_id_then_name_and_only_apply_to_workers() {
    for (role, pairs, expected) in [
        ("worker", vec![("a1", "researcher")], "researcher"),
        (
            "engineer",
            vec![("fixture-name", "dispatcher")],
            "dispatcher",
        ),
        (
            "worker",
            vec![("a1", "researcher"), ("fixture-name", "dispatcher")],
            "researcher",
        ),
        ("researcher", vec![("a1", "dispatcher")], "researcher"),
    ] {
        let rig = rig();
        *rig.agents.role.lock().unwrap() = role.into();
        let overrides = pairs
            .into_iter()
            .map(|(k, v)| (k.into(), JsonValue::String(v.into())))
            .collect();
        *rig.limits.lock().unwrap() =
            JsonValue::Object([("prompt_profiles".into(), JsonValue::Object(overrides))].into());
        let mut request = step_request("human:test");
        request.run_id = Some("run1".into());
        request.write = role != "researcher";
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let sent = rig.transport.sent.lock().unwrap();
        let prefix = format!(
            "Role profile: {expected}\n\n{}\n\n---\n\n",
            wefton_session_rules::role_prompts::prompt(expected).unwrap()
        );
        assert!(sent[0].text.starts_with(&prefix));
    }
}

#[test]
fn reviewer_override_is_refused() {
    let limits = JsonValue::Object(
        [(
            "prompt_profiles".into(),
            JsonValue::Object([("a1".into(), JsonValue::String("reviewer".into()))].into()),
        )]
        .into(),
    );
    let error = wefton_policy_rules::policy_limits::validate_limits(&limits).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("prompt_profiles_invalid".into()))
    );
}

fn delivered_reviewer_reporting_ok(text: &str) -> bool {
    text.contains("say why") && text.contains("do not claim that check passed")
}

#[test]
fn reviewer_delivered_text_requires_unrun_check_reporting() {
    use wefton_policy_rules::grant::{GrantInput, grant_text, session_instruction_text};
    use wefton_policy_rules::rbac::AgentRole;
    use wefton_session_rules::runtime_identity::{SessionIdentityInput, identity_text};
    let identity = identity_text(&SessionIdentityInput {
        agent_id: Some("a1".into()),
        role: Some("reviewer".into()),
        project_name: None,
        worktree: None,
        runtime_id: None,
        purpose: None,
        in_container: false,
        data_mounts: Vec::new(),
        project_environment_ready: false,
        project_setup_dir: None,
        project_setup_python: None,
    });
    let grant = grant_text(&GrantInput {
        write: false,
        worktree: None,
        role: Some(AgentRole::Reviewer),
    });
    let profile = wefton_session_rules::role_prompts::prompt("reviewer").unwrap();
    let delivered = format!(
        "{profile}\n\n---\n\n{}",
        session_instruction_text(None, &identity, &grant)
    );
    assert!(delivered_reviewer_reporting_ok(&delivered));
}

#[test]
fn reviewer_reporting_check_rejects_partial_delivered_text() {
    assert!(!delivered_reviewer_reporting_ok(
        "Name each requested check you could not run and say why."
    ));
    assert!(!delivered_reviewer_reporting_ok(
        "do not claim that check passed."
    ));
}
