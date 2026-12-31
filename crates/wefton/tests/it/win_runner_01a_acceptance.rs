//! ACCEPTANCE:
//! On Windows `runner run --once` runs one round through the installed binary
//! and exits; one runner per project (a second start is refused with one
//! bilingual line); `runner status --json` matches the live process table
//! before, during and after a run, after a crash, and for stale records left
//! by an earlier run. Absent inputs refuse before any lock, record or turn.
#![cfg(windows)]

pub(crate) mod fixture;

use fixture::*;
use serde_json::Value;
use std::time::{Duration, Instant};

const MSG1: &str = "msg_04040404040404040404040404040401";
const MSG2: &str = "msg_04040404040404040404040404040402";

fn run_once(fx: &Fixture) -> std::process::Output {
    fx.run(&[
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ])
}

fn daemon(status: &Value) -> &Value {
    &status["daemon"]
}

fn assert_not_running(status: &Value) {
    let daemon = daemon(status);
    assert!(
        daemon.is_null() || (daemon["status"] == "stopped" && daemon["alive"] == false),
        "status shows a runner: {status}"
    );
    // With no runner, no runner turn can be running either.
    assert_eq!(
        status["running"],
        Value::Array(Vec::new()),
        "status shows a turn with no runner: {status}"
    );
}

fn wait_gone(pid: u32, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while observe::alive(pid) {
        assert!(
            Instant::now() < deadline,
            "{what} (pid {pid}) is still running"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Item 1: one turn, recorded once, and no runner process afterwards.
#[test]
fn runner_run_once_runs_one_turn_and_exits() {
    let fx = Fixture::new("");
    fx.enqueue(MSG1, 1);
    assert_not_running(&fx.status(ACTOR));
    assert_eq!((fx.replies(), fx.turn_starts()), (0, 0));

    let output = run_once(&fx);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));

    assert_eq!(fx.turn_starts(), 1, "{}", fx.diagnose(&output));
    assert_eq!(fx.replies(), 1);
    assert_eq!(fx.message_state(MSG1), "ACKNOWLEDGED");
    assert!(fx.runner_record().is_none());
    use wefton_foundation::core_error::JsonValue;
    assert!(
        fx.list("usage-read-bindings").iter().any(|row| {
            matches!(row.fields.get("attempts"), Some(JsonValue::Array(attempts))
            if matches!(attempts.first(), Some(JsonValue::Object(first))
                if first.get("status") == Some(&JsonValue::String("success".into()))))
        }),
        "the fixture must answer the turn-start usage request"
    );
    for launch in fx.launches() {
        assert!(!observe::alive(launch), "runtime pid {launch} left running");
    }
    let status = fx.status(ACTOR);
    assert!(daemon(&status).is_null(), "{status}");

    // A second run finds no work: still one turn, one reply.
    let again = run_once(&fx);
    assert_eq!(again.status.code(), Some(0), "{}", describe(&again));
    assert_eq!((fx.turn_starts(), fx.replies()), (1, 1));
}

/// Item 1: two starts at once give one runner and one clear refusal, one turn;
/// status shows running during the round and stopped after it.
#[test]
fn two_runner_starts_at_once_give_one_runner_and_one_refusal() {
    let fx = Fixture::new("hold");
    fx.enqueue(MSG1, 1);
    let full_status = || {
        let output = fx.run(&["status", "--human", "--project", PROJECT, "--actor", ACTOR]);
        assert!(output.status.success(), "{}", describe(&output));
        String::from_utf8(output.stdout).unwrap()
    };
    let stopped = full_status();
    assert!(stopped.contains("runner not running"), "{stopped}");
    assert!(stopped.contains("wefton runner run --once"), "{stopped}");
    let args = [
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ];
    let mut first = fx.spawn(&args);
    let mut second = fx.spawn(&args);
    let deadline = Instant::now() + Duration::from_secs(90);
    let (refused, mut winner) = loop {
        if second.child().try_wait().unwrap().is_some() {
            break (second.output(), first);
        }
        if first.child().try_wait().unwrap().is_some() {
            break (first.output(), second);
        }
        assert!(Instant::now() < deadline, "neither start ended");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_bilingual_refusal(&refused, "runner_already_running");
    fx.wait_for_turn_start(&mut winner);

    let during = fx.status(ACTOR);
    assert!(daemon(&during).is_null(), "{during}");
    assert!(fx.runner_record().is_none());
    assert!(observe::alive(winner.pid()));
    let active = full_status();
    assert!(!active.contains("runner not running"), "{active}");

    fx.release_gate();
    let output = winner.output();
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert_eq!(fx.turn_starts(), 1);
    assert_eq!(fx.replies(), 1);
    let after = fx.status(ACTOR);
    assert!(daemon(&after).is_null(), "{after}");
    let stopped = full_status();
    assert!(stopped.contains("runner not running"), "{stopped}");
}

/// Item 1 absent case and item 7: unknown agent, unknown project and a worker
/// actor refuse bilingually in text and JSON with the same reason, record no
/// turn, write no runner record and take no lock.
#[test]
fn absent_inputs_refuse_without_runner_lock_or_turn() {
    let fx = Fixture::new("");
    fx.enqueue(MSG1, 1);
    let ghost = "agent:agent_0404040404040404040404040404ffff";
    let worker = format!("agent:{WORKER}");
    let unknown_project = "project_0404040404040404040404040404ffff";
    for (args, reason) in [
        (
            vec!["--project", PROJECT, "--actor", ghost],
            "runner_agent_unknown",
        ),
        (
            vec!["--project", PROJECT, "--actor", worker.as_str()],
            "runner_actor_not_main",
        ),
        (
            vec!["--project", unknown_project, "--actor", ACTOR],
            "project_not_found",
        ),
        (
            vec!["--project", PROJECT, "--actor", "nobody"],
            "runner_actor_invalid",
        ),
    ] {
        for json in [false, true] {
            let mut argv = vec!["runner", "run", "--once"];
            argv.extend(args.iter().copied());
            if json {
                argv.push("--json");
            }
            let output = fx.run(&argv);
            assert_bilingual_refusal(&output, reason);
        }
    }
    let unlocked = fx.run(&["runner", "run", "--project", PROJECT, "--actor", ACTOR]);
    assert_bilingual_refusal(&unlocked, "once_required");
    assert_eq!(fx.turn_starts(), 0);
    assert!(fx.launches().is_empty());
    assert_eq!(fx.message_state(MSG1), "QUEUED");
    assert!(fx.runner_record().is_none());
    assert!(
        !fx.lock_path().exists(),
        "a refused start took the runner lock"
    );
    assert!(!fx.root.join("projects").join(unknown_project).exists());
    assert_not_running(&fx.status(ACTOR));
}

/// Self-check (crash mid-turn) and item 1 restart boundary: a runner killed
/// during a turn takes its turn tree with it, status shows no phantom runner,
/// and the next runner starts from the old state.
#[test]
fn runner_killed_mid_turn_leaves_no_process_and_no_phantom() {
    let fx = Fixture::new("stall");
    fx.enqueue(MSG1, 1);
    let mut runner = fx.spawn(&[
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    fx.wait_for_turn_start(&mut runner);
    let runner_pid = runner.pid();
    let children: Vec<u32> = observe::children_of(runner_pid)
        .into_iter()
        .map(|(pid, _)| pid)
        .collect();
    assert!(
        !children.is_empty(),
        "the turn child is not a child of the runner"
    );
    let launches = fx.launches();
    assert_eq!(launches.len(), 1);
    assert!(observe::alive(launches[0]));
    assert!(fx.runner_record().is_none());
    runner.child().kill().unwrap();
    let _ = runner.output();
    for pid in children.iter().chain(&launches) {
        wait_gone(*pid, "a turn process of the killed runner");
    }

    let status = fx.status(ACTOR);
    assert!(daemon(&status).is_null(), "{status}");
    // The killed turn is not shown as running either (no phantom turn).
    assert_not_running(&status);
    assert!(fx.runner_record().is_none());
    // The killed turn's work is not stranded: no reply was recorded, so its
    // message is back in the queue and the next round runs it, once.
    assert_eq!(
        fx.message_state(MSG1),
        "QUEUED",
        "the killed turn's message was stranded"
    );
    fx.set_behavior("");
    let restarted = run_once(&fx);
    assert_eq!(restarted.status.code(), Some(0), "{}", describe(&restarted));
    assert_not_running(&fx.status(ACTOR));
    assert_eq!(fx.turn_starts(), 2, "{}", fx.diagnose(&restarted));
    assert_eq!(
        fx.replies(),
        1,
        "the requeued work did not run exactly once"
    );
    assert_eq!(fx.message_state(MSG1), "ACKNOWLEDGED");
}

/// Self-check (stale lock, pid reuse, wrong user): a record that names a dead
/// process, a live process of ours with another creation time, or a process
/// of another account never shows as running and never blocks a start; the
/// named processes are left alone. A lock file left behind does not block.
#[test]
fn stale_records_and_locks_never_show_a_phantom_or_block_a_start() {
    let fx = Fixture::new("");
    fx.enqueue(MSG1, 1);
    let mut exited = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "exit"])
        .spawn()
        .unwrap();
    let dead = exited.id();
    exited.wait().unwrap();
    let mut sleeper = std::process::Command::new("ping.exe")
        .args(["-n", "120", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ours = sleeper.id();
    let foreign = observe::children_of(0)
        .into_iter()
        .chain(observe::children_of(4))
        .map(|(pid, _)| pid)
        .find(|pid| *pid > 4)
        .unwrap_or(4);
    std::fs::write(fx.lock_path(), b"").unwrap();
    for pid in [dead, ours, foreign, 4] {
        fx.project(|store| {
            let record = store.get("runner-pid", PROJECT).unwrap();
            let fields = [
                ("pid", number(u64::from(pid))),
                ("processStartedAt", number(1_000)),
                ("projectId", text(PROJECT)),
                ("actor", text(ACTOR)),
                ("startedAt", text("2026-01-01T00:00:00.000Z")),
                ("intervalMs", number(10_000)),
                ("status", text("running")),
            ];
            match record {
                Some(record) => {
                    store
                        .update("runner-pid", PROJECT, Some(record.version), &mut |row| {
                            row.fields = fields
                                .clone()
                                .map(|(key, value)| (key.to_owned(), value))
                                .into();
                            Ok(Some(row.clone()))
                        })
                        .unwrap();
                }
                None => put(store, "runner-pid", PROJECT, fields),
            }
        });
        let status = fx.status(ACTOR);
        assert_eq!(daemon(&status)["status"], "stopped", "pid {pid}: {status}");
        assert_eq!(daemon(&status)["alive"], false, "pid {pid}: {status}");
    }
    assert!(
        observe::alive(ours),
        "status touched a live process of ours"
    );

    let output = run_once(&fx);
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert_eq!((fx.turn_starts(), fx.replies()), (1, 1));
    assert!(
        observe::alive(ours),
        "the runner touched a live process of ours"
    );
    let _ = sleeper.kill();
    let _ = sleeper.wait();
}

/// Self-check (new work during a round): a message queued while a round runs
/// is neither dropped nor run twice; the next round runs it once.
#[test]
fn work_queued_during_a_round_runs_once_in_the_next_round() {
    let fx = Fixture::new("hold");
    fx.enqueue(MSG1, 1);
    let mut runner = fx.spawn(&[
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        ACTOR,
    ]);
    fx.wait_for_turn_start(&mut runner);
    fx.enqueue(MSG2, 2);
    fx.release_gate();
    let output = runner.output();
    assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
    assert_eq!(fx.turn_starts(), 1);
    assert_eq!(
        fx.message_state(MSG2),
        "QUEUED",
        "the new message was dropped"
    );

    let next = run_once(&fx);
    assert_eq!(next.status.code(), Some(0), "{}", describe(&next));
    assert_eq!(fx.turn_starts(), 2, "{}", fx.diagnose(&next));
    assert_eq!(fx.replies(), 2);
    assert_ne!(fx.message_state(MSG2), "QUEUED");
    let third = run_once(&fx);
    assert_eq!(third.status.code(), Some(0), "{}", describe(&third));
    assert_eq!((fx.turn_starts(), fx.replies()), (2, 2));
}

#[test]
fn empty_once_prunes_due_terminal_run_and_leaves_daemon_absent() {
    let fx = Fixture::new("");
    let runs = fx.root.join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    let expired = runs.join("expired.log");
    let old = std::fs::File::create(&expired).unwrap();
    old.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .unwrap();
    drop(old);
    std::fs::write(
        expired.with_extension("json"),
        serde_json::json!({"projectId":PROJECT,"agentId":WORKER,"state":"done"}).to_string(),
    )
    .unwrap();
    fx.project(|store| {
        put(
            store,
            "runner-maintenance",
            PROJECT,
            [("last_ok", number(1))],
        )
    });
    assert!(daemon(&fx.status(ACTOR)).is_null());
    assert!(expired.exists());
    let output = run_once(&fx);
    assert!(output.status.success(), "{}", describe(&output));
    assert!(fx.runner_record().is_none());
    assert!(daemon(&fx.status(ACTOR)).is_null());
    assert_ne!(
        fx.get("runner-maintenance", PROJECT).unwrap().fields["last_ok"],
        number(1),
        "{}",
        describe(&output)
    );
    assert!(!expired.exists(), "{}", describe(&output));
}
