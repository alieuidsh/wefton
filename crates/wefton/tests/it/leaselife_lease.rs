//! The leader does not lose its place. The default
//! lease lasts 15 minutes, every command and every wait of the leader keeps
//! it alive with the full time again, only the command's own project is
//! renewed, and an ended lease is never taken up again: only a fresh
//! acquire seats again. Real entries: `leader acquire`, `leader status`,
//! `wait`.

#![cfg(target_os = "linux")]

use crate::harness::{
    Prod,
    ext::run_wefton,
    review_loop::{AUTHOR, LEADER, PROJECT, text},
};
fn rig() -> Prod {
    let h = Prod::new_with_scripted_runtime();
    h.seed_project(PROJECT);
    h.seed_message_agents(PROJECT, LEADER, AUTHOR);
    for id in [LEADER, AUTHOR] {
        h.state_inputs()
            .state
            .project_store(PROJECT)
            .unwrap()
            .update("agents", id, None, &mut |record| {
                record.fields.insert("role".into(), text("leader"));
                record.fields.insert("name".into(), text("lead"));
                Ok(Some(record.clone()))
            })
            .unwrap();
    }
    h
}

fn holder_actor(id: &str) -> String {
    format!("agent:{id}")
}

fn acquire(
    h: &Prod,
    agent: &str,
    actor: &str,
    ttl: Option<&str>,
) -> crate::harness::ext::CliOutput {
    let mut args = vec![
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        agent,
        "--actor",
        actor,
    ];
    if let Some(ttl) = ttl {
        args.extend(["--ttl", ttl]);
    }
    run_wefton(h.data_dir(), &args)
}

fn status_json(h: &Prod, actor: &str) -> serde_json::Value {
    let out = run_wefton(
        h.data_dir(),
        &["leader", "status", "--project", PROJECT, "--actor", actor],
    );
    assert!(
        out.status.success(),
        "leader status failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn lease(h: &Prod) -> wefton_state_ports::store::StoredRecord {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("leases", PROJECT)
        .unwrap()
        .unwrap()
}

#[test]
fn explicit_leader_commands_write_only_the_grant_they_print() {
    let h = rig();
    let actor = holder_actor(LEADER);
    for action in ["acquire", "renew"] {
        let out = run_wefton(
            h.data_dir(),
            &[
                "leader",
                action,
                "--agent",
                LEADER,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--ttl",
                "180",
            ],
        );
        assert!(out.status.success(), "{}", out.stderr_str());
        let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let row = lease(&h);
        assert_eq!(
            row.fields["expiresAt"],
            text(answer["expiresAt"].as_str().unwrap()),
            "{action}"
        );
        let renewed = h
            .state_inputs()
            .state
            .audit()
            .read_tail(20, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "leader.renewed")
            .count();
        assert_eq!(renewed, usize::from(action == "renew"), "{action}");
    }
}

#[test]
fn mail_reads_refresh_only_the_live_holders_lease() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::InsertRecord;
    let h = rig();
    let actor = holder_actor(LEADER);
    assert!(acquire(&h, LEADER, &actor, Some("180")).status.success());
    let message = "msg_0000000000000000000000000000aa01";
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "messages",
            &InsertRecord {
                id: message.into(),
                fields: [
                    ("project_id".into(), text(PROJECT)),
                    ("to".into(), text(LEADER)),
                    ("from".into(), text(AUTHOR)),
                    ("delivery_state".into(), text("ACKNOWLEDGED")),
                    ("seq".into(), crate::harness::review_loop::number(1)),
                    ("queued_at".into(), text("2026-12-31T00:00:00.000Z")),
                    (
                        "body".into(),
                        JsonValue::Object([("text".into(), text("hello"))].into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    for command in [
        &["inbox"][..],
        &["message", "show", message],
        &["runner", "status"],
    ] {
        for reader in ["human:observer", actor.as_str()] {
            let before = lease(&h);
            let mut args = command.to_vec();
            args.extend(["--project", PROJECT, "--actor", reader]);
            let out = run_wefton(h.data_dir(), &args);
            assert!(out.status.success(), "{args:?}: {}", out.stderr_str());
            let after = lease(&h);
            assert_eq!(
                after.version,
                before.version + u64::from(reader == actor),
                "{args:?}"
            );
            assert_eq!(after.fields["ttlMs"], before.fields["ttlMs"]);
        }
    }
}

#[test]
fn bound_holder_refreshes_without_an_actor_flag() {
    let h = rig();
    assert!(
        acquire(&h, LEADER, &holder_actor(LEADER), None)
            .status
            .success()
    );
    for id in [AUTHOR, LEADER] {
        let before = lease(&h);
        let mut command = crate::harness::mcp_cmd::isolated_command(h.data_dir(), h.data_dir());
        command
            .env("WEFTON_AGENT_ID", id)
            .args(["task", "list", "--project", PROJECT]);
        let result = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(30),
        )
        .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(lease(&h).version > before.version, id == LEADER);
    }
}

#[test]
fn mcp_renews_once_for_success_and_never_for_refusals() {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    let h = rig();
    let actor = holder_actor(LEADER);
    assert!(acquire(&h, LEADER, &actor, None).status.success());
    let call = |name: &str, args: &[&str], refused: bool| {
        let before = lease(&h);
        let mut args = args.to_vec();
        args.extend(["--actor", &actor, "--project", PROJECT]);
        let request = serde_json::json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":name,"arguments":{"args":args}}
        });
        let root = h.data_dir().to_str().unwrap();
        let result = run_bounded(BoundedSpec {
            program: env!("CARGO_BIN_EXE_wefton").into(),
            args: ["mcp", "--mcp-surface", "legacy", "--data-dir", root]
                .map(String::from)
                .into(),
            env: [
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("HOME".into(), root.into()),
                (
                    crate::harness::ext::RUNNER_AUTO_START_ENV.into(),
                    "0".into(),
                ),
            ]
            .into(),
            cwd: h.data_dir().into(),
            stdin: BoundedStdin::Bytes(format!("{request}\n").into_bytes()),
            timeout: Duration::from_secs(30),
            cleanup: Duration::from_secs(5),
            max_output: 65536,
            stdout_cap: 32768,
            stderr_cap: 32768,
            appcontainer_sid: None,
        });
        assert_eq!(result.exit_code(), Some(0), "{result:?}");
        let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(reply["result"]["isError"], refused, "{reply}");
        assert_eq!(
            lease(&h).version,
            before.version + u64::from(!refused),
            "{request}"
        );
    };
    call("wait", &["--since", "m1.a2", "--timeout", "1"], true);
    call("task", &["list", "--bogus"], true);
    call("task", &["list"], false);
    call("leader", &["renew", "--agent", LEADER], false);
}

#[test]
fn project_help_does_not_extend_a_lease() {
    let h = rig();
    let actor = holder_actor(LEADER);
    assert!(acquire(&h, LEADER, &actor, None).status.success());
    let before = lease(&h);
    let out = run_wefton(
        h.data_dir(),
        &[
            "task",
            "list",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--help",
        ],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    assert_eq!(lease(&h).version, before.version);
}

#[test]
fn refused_wait_does_not_extend_the_holders_lease() {
    let h = rig();
    let actor = holder_actor(LEADER);
    assert!(acquire(&h, LEADER, &actor, None).status.success());
    let before = lease(&h);
    let out = run_wefton(
        h.data_dir(),
        &[
            "wait",
            "--actor",
            &actor,
            "--project",
            PROJECT,
            "--since",
            "m1.a2",
            "--timeout",
            "1",
        ],
    );
    assert!(!out.status.success());
    assert!(
        out.stderr_str().contains("wait_cursor_invalid"),
        "{}",
        out.stderr_str()
    );
    assert_eq!(lease(&h).version, before.version);
}

#[test]
fn leaselife_default_lease_lasts_fifteen_minutes() {
    let h = rig();
    let actor = holder_actor(LEADER);
    let out = acquire(&h, LEADER, &actor, None);
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        answer.get("expiresAt").and_then(|v| v.as_str()).is_some(),
        "acquire names the expiry: {answer}"
    );
    // Another principal reads the lease: no renewal hides its length.
    let seen = status_json(&h, "human:observer");
    let remaining = seen
        .get("remainingSeconds")
        .and_then(|v| v.as_u64())
        .unwrap();
    assert!(
        (890..=900).contains(&remaining),
        "default lease is 15 minutes, saw {remaining}s: {seen}"
    );
    let help = run_wefton(h.data_dir(), &["leader", "acquire", "--help"]);
    assert!(
        help.stdout_str().contains("default 900"),
        "help names the default: {}",
        help.stdout_str()
    );
}

#[test]
fn leaselife_wait_holds_the_waiters_lease() {
    let h = rig();
    let actor = holder_actor(LEADER);
    // A 3-second lease and a 7-second wait: without renewal the lease ends
    // mid-wait and the next command pays a refusal plus a new acquire.
    let out = acquire(&h, LEADER, &actor, Some("3"));
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    let waited = run_wefton(
        h.data_dir(),
        &[
            "wait",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--timeout",
            "7",
        ],
    );
    assert_eq!(
        waited.status.code(),
        Some(3),
        "the wait times out with no events: {} {}",
        waited.stderr_str(),
        waited.stdout_str()
    );
    let seen = status_json(&h, "human:observer");
    assert_eq!(seen.get("state").and_then(|v| v.as_str()), Some("live"));
    assert!(
        seen.get("remainingSeconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0,
        "the wait kept the lease alive: {seen}"
    );
}

#[test]
fn leaselife_ended_lease_is_never_taken_up_again() {
    let h = rig();
    let actor = holder_actor(LEADER);
    let out = acquire(&h, LEADER, &actor, Some("2"));
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    std::thread::sleep(std::time::Duration::from_secs(4));
    let again = run_wefton(
        h.data_dir(),
        &["leader", "status", "--project", PROJECT, "--actor", &actor],
    );
    assert!(
        again.status.success(),
        "status failed: {} {}",
        again.stderr_str(),
        again.stdout_str()
    );
    let seen: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(
        seen.get("state").and_then(|v| v.as_str()),
        Some("expired"),
        "an ended lease stays ended: {seen}"
    );
    assert!(
        !again.stderr_str().contains("had ended and is renewed"),
        "no resume line any more: {}",
        again.stderr_str()
    );
    // Only a fresh acquire seats again: the takeover bumps the epoch.
    let take = acquire(&h, LEADER, &actor, None);
    assert!(
        take.status.success(),
        "re-acquire failed: {} {}",
        take.stderr_str(),
        take.stdout_str()
    );
    let seen = status_json(&h, &actor);
    assert_eq!(seen.get("state").and_then(|v| v.as_str()), Some("live"));
    assert_eq!(
        seen.get("epoch").and_then(|v| v.as_u64()),
        Some(2),
        "a fresh acquire takes over at the next epoch: {seen}"
    );
}

#[test]
fn leaselife_acting_and_wait_renewal_keep_the_asked_ttl() {
    // The asked TTL must survive acting renewal and wait renewal
    // through the real CLI entries. A 4-second lease is renewed twice;
    // shorten-to-default would show ~900 s remaining instead of ~4 s.
    let h = rig();
    let actor = holder_actor(LEADER);
    let out = acquire(&h, LEADER, &actor, Some("4"));
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    // The holder's next command gives the full time again with the
    // asked 4 s, not back up to the default.
    std::thread::sleep(std::time::Duration::from_secs(3));
    let again = run_wefton(
        h.data_dir(),
        &["leader", "status", "--project", PROJECT, "--actor", &actor],
    );
    assert!(
        again.status.success(),
        "status failed: {} {}",
        again.stderr_str(),
        again.stdout_str()
    );
    let seen = status_json(&h, "human:observer");
    let remaining = seen
        .get("remainingSeconds")
        .and_then(|v| v.as_u64())
        .unwrap();
    assert!(
        (1..=10).contains(&remaining),
        "acting renewal keeps the asked 4 s TTL, saw {remaining}s: {seen}"
    );
    // The wait renews slice by slice with the same asked TTL.
    let waited = run_wefton(
        h.data_dir(),
        &[
            "wait",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--timeout",
            "5",
        ],
    );
    assert_eq!(
        waited.status.code(),
        Some(3),
        "the wait times out with no events: {} {}",
        waited.stderr_str(),
        waited.stdout_str()
    );
    let seen = status_json(&h, "human:observer");
    let remaining = seen
        .get("remainingSeconds")
        .and_then(|v| v.as_u64())
        .unwrap();
    assert!(
        (1..=10).contains(&remaining),
        "wait renewal keeps the asked 4 s TTL, saw {remaining}s: {seen}"
    );
}

#[test]
fn leaselife_lease_taken_by_another_is_not_resumed() {
    let h = rig();
    let first = holder_actor(LEADER);
    let out = acquire(&h, LEADER, &first, Some("2"));
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    std::thread::sleep(std::time::Duration::from_secs(3));
    let second = holder_actor(AUTHOR);
    let take = acquire(&h, AUTHOR, &second, None);
    assert!(
        take.status.success(),
        "takeover failed: {} {}",
        take.stderr_str(),
        take.stdout_str()
    );
    let again = run_wefton(
        h.data_dir(),
        &["leader", "status", "--project", PROJECT, "--actor", &first],
    );
    assert!(
        again.status.success(),
        "status failed: {} {}",
        again.stderr_str(),
        again.stdout_str()
    );
    let seen: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(
        seen.get("holderAgentId").and_then(|v| v.as_str()),
        Some(AUTHOR),
        "the seat stays with the new holder: {seen}"
    );
    assert!(
        !again.stderr_str().contains("had ended and is renewed"),
        "no resume line for a lease another holds: {}",
        again.stderr_str()
    );
}

#[test]
fn leaselife_short_lease_blocks_takeover_during_wait() {
    let h = rig();
    let actor = holder_actor(LEADER);
    let out = acquire(&h, LEADER, &actor, Some("2"));
    assert!(out.status.success());
    let data = h.data_dir().to_owned();
    let t = std::thread::spawn(move || {
        run_wefton(
            &data,
            &[
                "wait",
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--timeout",
                "6",
            ],
        )
    });
    std::thread::sleep(std::time::Duration::from_millis(2450));
    let take = acquire(&h, AUTHOR, &holder_actor(AUTHOR), None);
    let waited = t.join().unwrap();
    assert_eq!(waited.status.code(), Some(3));
    assert!(
        !take.status.success() && take.stderr_str().contains("lease_held"),
        "expected a lease conflict during wait: {} {} {}",
        take.stderr_str(),
        take.stdout_str(),
        status_json(&h, "human:observer")
    );
}

#[test]
fn leaselife_holder_command_renews_only_its_project() {
    const OTHER: &str = "project_0000000000000000000000000000bb02";
    const OTHER_LEAD: &str = "agent_0000000000000000000000000000bb03";
    const OTHER_AUTH: &str = "agent_0000000000000000000000000000bb04";
    let h = rig();
    // Agents belong to one project, but a person holds seats in many: the
    // same human principal holds a lease in both projects, which is the
    // regression shape (one holder, two leases).
    h.seed_project(OTHER);
    h.seed_message_agents(OTHER, OTHER_LEAD, OTHER_AUTH);
    for id in [OTHER_LEAD, OTHER_AUTH] {
        h.state_inputs()
            .state
            .project_store(OTHER)
            .unwrap()
            .update("agents", id, None, &mut |record| {
                record.fields.insert("role".into(), text("leader"));
                record.fields.insert("name".into(), text("lead"));
                Ok(Some(record.clone()))
            })
            .unwrap();
    }
    let actor = "human:op".to_string();
    let out = acquire(&h, LEADER, &actor, Some("10"));
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    let other = run_wefton(
        h.data_dir(),
        &[
            "leader",
            "acquire",
            "--project",
            OTHER,
            "--agent",
            OTHER_LEAD,
            "--actor",
            &actor,
            "--ttl",
            "2",
        ],
    );
    assert!(
        other.status.success(),
        "other acquire failed: {} {}",
        other.stderr_str(),
        other.stdout_str()
    );
    std::thread::sleep(std::time::Duration::from_secs(3));
    // A command on PROJECT renews PROJECT only: its remaining time jumps
    // back to the full 10 s, while OTHER's ended lease stays ended.
    let again = run_wefton(
        h.data_dir(),
        &["leader", "status", "--project", PROJECT, "--actor", &actor],
    );
    assert!(
        again.status.success(),
        "status failed: {} {}",
        again.stderr_str(),
        again.stdout_str()
    );
    let seen: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    let remaining = seen
        .get("remainingSeconds")
        .and_then(|v| v.as_u64())
        .unwrap();
    assert!(
        (9..=10).contains(&remaining),
        "the command's project is renewed to the full time, saw {remaining}s: {seen}"
    );
    let other_seen = run_wefton(
        h.data_dir(),
        &["leader", "status", "--project", OTHER, "--actor", &actor],
    );
    assert!(
        other_seen.status.success(),
        "other status failed: {} {}",
        other_seen.stderr_str(),
        other_seen.stdout_str()
    );
    let other_seen: serde_json::Value = serde_json::from_slice(&other_seen.stdout).unwrap();
    assert_eq!(
        other_seen.get("state").and_then(|v| v.as_str()),
        Some("expired"),
        "the other project's lease is never touched: {other_seen}"
    );
}

#[test]
fn leaselife_lease_held_refusal_names_the_transfer_command() {
    let h = rig();
    let actor = holder_actor(LEADER);
    let out = acquire(&h, LEADER, &actor, None);
    assert!(
        out.status.success(),
        "acquire failed: {} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    // A human operator's takeover attempt is refused with the exact
    // transfer command, force included.
    let take = run_wefton(
        h.data_dir(),
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            AUTHOR,
            "--actor",
            "human:operator",
        ],
    );
    assert!(
        !take.status.success() && take.stderr_str().contains("lease_held"),
        "expected a lease conflict: {} {}",
        take.stderr_str(),
        take.stdout_str()
    );
    let command = format!(
        "wefton leader transfer --project {PROJECT} --to {AUTHOR} --actor human:operator --force"
    );
    assert!(
        take.stderr_str().contains(&command),
        "the refusal names the exact transfer command: {}",
        take.stderr_str()
    );
    // Another agent's own attempt names the plain transfer.
    let agent_take = acquire(&h, AUTHOR, &holder_actor(AUTHOR), None);
    assert!(
        !agent_take.status.success() && agent_take.stderr_str().contains("lease_held"),
        "expected a lease conflict: {} {}",
        agent_take.stderr_str(),
        agent_take.stdout_str()
    );
    let plain = format!(
        "wefton leader transfer --project {PROJECT} --to {AUTHOR} --actor {}",
        holder_actor(AUTHOR)
    );
    assert!(
        agent_take.stderr_str().contains(&plain) && !agent_take.stderr_str().contains("--force"),
        "the agent's refusal names the plain transfer: {}",
        agent_take.stderr_str()
    );
}
#[test]
fn rv3_human_takeover() {
    let h = rig();
    let actor = "human:operator";
    let out = acquire(&h, LEADER, actor, Some("2"));
    assert!(out.status.success(), "{}", out.stdout_str());
    std::thread::sleep(std::time::Duration::from_secs(3));
    let take = acquire(&h, AUTHOR, actor, None);
    assert!(
        take.status.success(),
        "takeover after expiry: {} {}",
        take.stdout_str(),
        take.stderr_str()
    );
}
