//! ACCEPTANCE:

use super::Fixture;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_process::test_guard::ChildGuard as TestChild;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

mod auto_stall_fixture;
use auto_stall_fixture::*;

#[test]
fn d1_silent_child_shows_stalled_and_tasks_stalled() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(1_000), None, None);
    let store = store(&f);
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "IDLE",
        None,
    );
    let mut sleep = std::process::Command::new("sleep");
    sleep.arg("300");
    let mut child = TestChild::spawn(&mut sleep).unwrap();
    let pid = child.id();
    register_child(&store, &f, WORKER, "msg_stall_d1", "stall-test-d1", pid);
    age_running_row(&store, &f, WORKER, 3_000);
    run_once(&f);
    let json = status_json(&f);
    let running = json["running"].as_array().unwrap();
    assert_eq!(running.len(), 1, "one running session: {json}");
    assert_eq!(running[0]["agent_id"], WORKER);
    assert_eq!(
        running[0]["stalled"], false,
        "short silence is not stalled under the fixed threshold: {json}"
    );
    assert_eq!(
        json["tasks"]["stalled"], false,
        "tasks.stalled stays false under the fixed threshold: {json}"
    );
    age_running_row(&store, &f, WORKER, 122_000);
    run_once(&f);
    let json = status_json(&f);
    let running = json["running"].as_array().unwrap();
    assert_eq!(running.len(), 1, "one running session: {json}");
    assert_eq!(running[0]["agent_id"], WORKER);
    if cfg!(feature = "stall-zero-b") {
        assert_eq!(
            running[0]["stalled"], false,
            "unbound PID is not turn evidence"
        );
        assert_eq!(json["tasks"]["stalled"], false);
        assert!(stall_blockers(&store, &f).is_empty());
        return;
    }
    assert_eq!(
        running[0]["stalled"], true,
        "silent child is stalled: {json}"
    );
    assert!(
        running[0]["idle_ms"].as_u64().unwrap() >= 120_000,
        "idle past the fixed stall threshold: {json}"
    );
    assert_eq!(
        json["tasks"]["stalled"], true,
        "tasks.stalled follows the stalled session: {json}"
    );
    assert!(
        !running.iter().any(|row| row["agent_id"] == LEADER),
        "the leader session is never stalled: {json}"
    );
    assert_eq!(
        stall_blockers(&store, &f).len(),
        1,
        "the runner records the notice even before a leader is assigned"
    );
    assert!(store.get("leader-inbox", &f.project).unwrap().is_some());
    let text = f.run(&["runner", "status"]);
    assert!(text.status.success());
    let out = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(
        out.contains("STALLED") && out.contains(WORKER),
        "text status marks the stalled session: {out}"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn d2_stall_notice_sends_one_blocker_to_leader() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(1_000), Some(60), None);
    let store = store(&f);
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "IDLE",
        None,
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    lease_for(&f, &store, LEADER);
    let mut sleep = std::process::Command::new("sleep");
    sleep.arg("300");
    let mut child = TestChild::spawn(&mut sleep).unwrap();
    let pid = child.id();
    register_child(&store, &f, WORKER, "msg_stall_d2", "stall-test-d2", pid);
    age_running_row(&store, &f, WORKER, 3_000);
    run_once(&f);
    let first = stall_blockers(&store, &f);
    if cfg!(feature = "stall-zero-b") {
        assert!(first.is_empty(), "an unbound PID cannot emit a typed stall");
        assert!(child.try_wait().unwrap().is_none());
        return;
    }
    assert_eq!(first.len(), 1, "exactly one stall BLOCKER");
    let blocker = &first[0];
    let key = blocker
        .fields
        .get("key")
        .and_then(|key| match key {
            JsonValue::String(key) => Some(key.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        key.starts_with(&format!("stall:{WORKER}:{pid}:")),
        "idempotent key names agent, pid and start: {key}"
    );
    let body_text = match blocker.fields.get("text") {
        Some(JsonValue::String(text)) => text,
        _ => panic!("BLOCKER text: {blocker:?}"),
    };
    assert!(
        body_text.contains(&format!("{WORKER_NAME} ({WORKER})"))
            && body_text.contains(RUNTIME)
            && body_text.contains(&format!("wefton session stop --agent {WORKER}")),
        "BLOCKER names agent, runtime and the stop command: {body_text}"
    );
    let output = f.run(&[
        "wait",
        "--actor",
        &format!("agent:{LEADER}"),
        "--timeout",
        "1",
        "--json",
    ]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["events"][0]["record"]["id"], key);
    assert!(
        !runner_audits(&store, "runner.stall_notice").is_empty(),
        "notice is audited"
    );
    let esc_prefix = format!("{}:stall:{WORKER}:{pid}:", f.project);
    assert!(
        store
            .list("runner-escalation", &|row| row.id.starts_with(&esc_prefix))
            .unwrap()
            .len()
            == 1,
        "escalation row queued once"
    );
    run_once(&f);
    assert_eq!(
        stall_blockers(&store, &f).len(),
        1,
        "second round sends no duplicate BLOCKER"
    );
    assert!(
        !runner_audits(&store, "runner.stall_notice").is_empty(),
        "notice stays audited"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn d3_stall_kill_ends_tree_and_releases_agent() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(1_000), Some(1), Some(500));
    let store = store(&f);
    let message_id = "msg_stall_d3";
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "BUSY",
        Some(message_id),
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    lease_for(&f, &store, LEADER);
    message(&store, &f, message_id, WORKER, "TASK_ASSIGN", 1);
    let mut sleep = std::process::Command::new("sleep");
    sleep.arg("300");
    let mut child = TestChild::spawn(&mut sleep).unwrap();
    let pid = child.id();
    register_child(&store, &f, WORKER, message_id, "stall-test-d3", pid);
    age_running_row(&store, &f, WORKER, 65_000);
    run_once(&f);

    if cfg!(feature = "stall-zero-b") {
        assert!(child.try_wait().unwrap().is_none());
        assert!(runner_audits(&store, "runner.stall_killed").is_empty());
        assert!(
            store
                .get("runner-running", &format!("{}:{WORKER}", f.project))
                .unwrap()
                .is_some()
        );
        return;
    }
    let _ = child.try_wait();
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "process tree is gone"
    );
    let killed = runner_audits(&store, "runner.stall_killed");
    assert_eq!(killed.len(), 1, "kill is audited once: {killed:?}");
    assert_eq!(
        killed[0].fields.get("agent"),
        Some(&text(WORKER)),
        "kill audit names the agent"
    );
    assert_eq!(
        killed[0].fields.get("pid"),
        Some(&num(pid as u64)),
        "kill audit names the pid"
    );
    assert!(
        store.list("runner-running", &|_| true).unwrap().is_empty(),
        "row removed"
    );
    let agent_row = store.get("agents", WORKER).unwrap().unwrap();
    assert_eq!(
        agent_row.fields.get("status"),
        Some(&text("IDLE")),
        "agent released, not left busy"
    );
    assert!(
        !agent_row.fields.contains_key("currentTurn"),
        "consuming turn cleared"
    );
    assert_eq!(
        message_delivery(&store, message_id),
        "QUEUED",
        "queued message stays eligible"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn d4_stall_kill_zero_notifies_only() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(1_000), Some(0), None);
    let store = store(&f);
    let message_id = "msg_stall_d4";
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "BUSY",
        Some(message_id),
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    lease_for(&f, &store, LEADER);
    message(&store, &f, message_id, WORKER, "TASK_ASSIGN", 1);
    let mut sleep = std::process::Command::new("sleep");
    sleep.arg("300");
    let mut child = TestChild::spawn(&mut sleep).unwrap();
    let pid = child.id();
    register_child(&store, &f, WORKER, message_id, "stall-test-d4", pid);
    age_running_row(&store, &f, WORKER, 4_000);
    run_once(&f);
    run_once(&f);
    assert_eq!(
        stall_blockers(&store, &f).len(),
        usize::from(!cfg!(feature = "stall-zero-b")),
        "notice still sent with kill disabled"
    );
    assert!(
        std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "process never killed"
    );
    assert_eq!(
        store.list("runner-running", &|_| true).unwrap().len(),
        1,
        "row kept"
    );
    assert!(
        runner_audits(&store, "runner.stall_killed").is_empty(),
        "no kill audited"
    );
    let agent_row = store.get("agents", WORKER).unwrap().unwrap();
    assert_eq!(
        agent_row.fields.get("status"),
        Some(&text("BUSY")),
        "agent left alone"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn d5_status_lists_effective_stall_kill_by_runtime() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, None, Some(90), None);
    let store = store(&f);
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "IDLE",
        None,
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    let json = status_json(&f);
    let expected = if cfg!(feature = "stall-zero-b") {
        60
    } else {
        90
    };
    assert_eq!(
        json["stallKillByRuntime"],
        serde_json::json!({ RUNTIME: expected }),
        "effective minutes per runtime: {json}"
    );
    let text = f.run(&["runner", "status"]);
    assert!(text.status.success());
    let out = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(
        out.contains(&format!("stall kill {RUNTIME}: {expected} minutes")),
        "text status shows the kill minutes: {out}"
    );
    assert!(
        out.contains("任務：") && out.contains("最舊開啟任務已閒置"),
        "tasks line carries the Traditional Chinese text: {out}"
    );
}

#[test]
fn d6_printing_child_is_never_flagged() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(5_000), Some(60), None);
    let store = store(&f);
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "IDLE",
        None,
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    lease_for(&f, &store, LEADER);
    let mut tick = std::process::Command::new("sh");
    tick.args([
        "-c",
        "i=0; while true; do echo tick $i; i=$((i+1)); sleep 0.2; done",
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null());
    let mut child = TestChild::spawn(&mut tick).unwrap();
    let pid = child.id();
    let stdout = child.take_stdout().unwrap();
    register_child(&store, &f, WORKER, "msg_stall_d6", "stall-test-d6", pid);
    let row_id = format!("{}:{WORKER}", f.project);
    let data_dir = f.data.join("projects").join(&f.project);
    let reader = std::thread::spawn(move || {
        let reader_store = open_file_store(FileStoreOptions {
            dir: data_dir,
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        });
        let clock = wefton_process::clock::NativeClock;
        let mut lines = std::io::BufReader::new(stdout).lines();
        let mut noted = 0u32;
        while noted < 40 {
            match lines.next() {
                Some(Ok(_)) => {
                    wefton_agents::runner_svc::wake::note_child_activity(
                        &reader_store,
                        &row_id,
                        &clock,
                    );
                    noted += 1;
                }
                _ => break,
            }
        }
        (noted, lines)
    });

    let row_id = format!("{}:{WORKER}", f.project);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (last, started) = loop {
        let row = store
            .get("runner-running", &row_id)
            .unwrap()
            .expect("row present");
        let last = match row.fields.get("last_activity_ms") {
            Some(JsonValue::Number(JsonNumber::Unsigned(ms))) => *ms,
            _ => panic!("last_activity_ms: {row:?}"),
        };
        let started = match row.fields.get("started_ms") {
            Some(JsonValue::Number(JsonNumber::Unsigned(ms))) => *ms,
            _ => panic!("started_ms: {row:?}"),
        };
        if last > started {
            break (last, started);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "output activity never reached the store"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(last > started, "activity advanced past start");
    run_once(&f);
    let json = status_json(&f);
    assert_eq!(
        json["running"][0]["stalled"], false,
        "printing child never flagged: {json}"
    );
    run_once(&f);
    let json = status_json(&f);
    assert_eq!(
        json["running"][0]["stalled"], false,
        "printing child never flagged: {json}"
    );
    // Keep the pipe open through the final status check. Otherwise the next
    // tick can kill the child with SIGPIPE before the runner observes it.
    let (noted, _stdout) = reader.join().unwrap();
    assert!(noted >= 5, "output activity reached the store: {noted}");
    run_once(&f);
    let json = status_json(&f);
    assert_eq!(
        json["running"][0]["stalled"], false,
        "printing child never flagged: {json}"
    );
    assert_eq!(
        json["tasks"]["stalled"], false,
        "tasks.stalled stays false: {json}"
    );
    assert!(
        stall_blockers(&store, &f).is_empty(),
        "no stall BLOCKER for a live child"
    );
    assert!(
        std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "child untouched"
    );
    let _ = child.kill();
    let _ = child.wait();
}

fn descendant_of(root: u32) -> Option<u32> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == root {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(ppid) = text
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|field| field.parse::<u32>().ok())
        else {
            continue;
        };
        if ppid == root {
            return Some(pid);
        }
    }
    None
}

#[test]
fn d7_stall_kill_ends_parent_and_sleeping_child() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(1_000), Some(1), Some(500));
    let store = store(&f);
    let message_id = "msg_stall_d7";
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "BUSY",
        Some(message_id),
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    lease_for(&f, &store, LEADER);
    message(&store, &f, message_id, WORKER, "TASK_ASSIGN", 1);
    let mut trap = std::process::Command::new("sh");
    trap.arg("-c")
        .arg("sh -c \"trap '' TERM; exec sleep 300\" & wait")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = TestChild::spawn(&mut trap).unwrap();
    let pid = child.id();
    register_child(&store, &f, WORKER, message_id, "stall-test-d7", pid);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let descendant = loop {
        if let Some(descendant) = descendant_of(pid) {
            break descendant;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "sleeping descendant never appeared for pid {pid}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    age_running_row(&store, &f, WORKER, 65_000);
    run_once(&f);

    let _ = child.try_wait();
    let descendant_gone = !std::path::Path::new(&format!("/proc/{descendant}")).exists();
    let parent_gone = !std::path::Path::new(&format!("/proc/{pid}")).exists();
    if !descendant_gone {
        let _ = std::process::Command::new("kill")
            .args(["-9", &descendant.to_string()])
            .status();
    }
    if cfg!(feature = "stall-zero-b") {
        assert!(
            !parent_gone && !descendant_gone,
            "unbound process tree must not be signaled"
        );
        assert!(runner_audits(&store, "runner.stall_killed").is_empty());
        return;
    }
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "parent is gone"
    );
    assert!(
        descendant_gone,
        "sleeping descendant is gone after the tree stop"
    );
    let killed = runner_audits(&store, "runner.stall_killed");
    assert_eq!(killed.len(), 1, "kill is audited once: {killed:?}");
    assert_eq!(
        killed[0].fields.get("agent"),
        Some(&text(WORKER)),
        "kill audit names the agent"
    );
    assert!(
        store.list("runner-running", &|_| true).unwrap().is_empty(),
        "row removed"
    );
    let agent_row = store.get("agents", WORKER).unwrap().unwrap();
    assert_eq!(
        agent_row.fields.get("status"),
        Some(&text("IDLE")),
        "agent released, not left busy"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn d8_stall_kill_fires_before_notice_threshold() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, Some(3_600_000), Some(1), Some(500));
    let store = store(&f);
    let message_id = "msg_stall_d8";
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "BUSY",
        Some(message_id),
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    lease_for(&f, &store, LEADER);
    message(&store, &f, message_id, WORKER, "TASK_ASSIGN", 1);
    let mut sleep = std::process::Command::new("sleep");
    sleep.arg("300");
    let mut child = TestChild::spawn(&mut sleep).unwrap();
    let pid = child.id();
    register_child(&store, &f, WORKER, message_id, "stall-test-d8", pid);
    age_running_row(&store, &f, WORKER, 65_000);
    run_once(&f);

    if cfg!(feature = "stall-zero-b") {
        assert!(child.try_wait().unwrap().is_none());
        assert!(runner_audits(&store, "runner.stall_killed").is_empty());
        assert!(stall_blockers(&store, &f).is_empty());
        return;
    }
    let _ = child.try_wait();
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "kill fired without waiting out the notice threshold"
    );
    let killed = runner_audits(&store, "runner.stall_killed");
    assert_eq!(killed.len(), 1, "kill is audited once: {killed:?}");
    assert!(
        store.list("runner-running", &|_| true).unwrap().is_empty(),
        "row removed"
    );
    let agent_row = store.get("agents", WORKER).unwrap().unwrap();
    assert_eq!(
        agent_row.fields.get("status"),
        Some(&text("IDLE")),
        "agent released, not left busy"
    );
    assert!(
        stall_blockers(&store, &f).is_empty(),
        "no notice below the notice threshold"
    );
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn d9_policy_read_error_fails_closed_without_default_kill() {
    let Some(f) = Fixture::new() else { return };
    println!("data directory: {}", f.data.display());
    set_runner_limits(&f, None, Some(90), None);
    let store = store(&f);
    agent(
        &store,
        &f,
        WORKER,
        Some(WORKER_NAME),
        Some(RUNTIME),
        "worker",
        "IDLE",
        None,
    );
    agent(
        &store,
        &f,
        LEADER,
        Some("Main"),
        None,
        "leader",
        "IDLE",
        None,
    );
    let json = status_json(&f);
    assert_eq!(
        json["stallKillByRuntime"],
        serde_json::json!({ RUNTIME: if cfg!(feature = "stall-zero-b") { 60 } else { 90 } }),
        "effective minutes per runtime: {json}"
    );
    break_policy(&f);
    let status = f.run(&["runner", "status", "--json"]);
    assert!(
        !status.status.success(),
        "policy read error must fail status, not report default 60 minutes"
    );
    let err = String::from_utf8_lossy(&status.stderr).into_owned();
    assert!(
        err.contains("malformed"),
        "error names the malformed project record: {err}"
    );
    let once = f.run(&["runner", "run", "--once"]);
    assert!(
        !once.status.success(),
        "policy read error must fail the round, not run on guessed defaults"
    );
    assert!(
        runner_audits(&store, "runner.stall_killed").is_empty(),
        "no kill is audited on an unreadable policy"
    );
}
