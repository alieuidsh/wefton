//! Shared helpers for the soak suite (SOAK): low-priority CLI spawns that
//! never auto-start the runner, store reads, settle waits, and the
//! nothing-left-running scan.

use super::*;
use std::time::{Duration, Instant};

/// Full soak sizes (hundreds of tasks, 200 kills): `--features soak-full`.
/// The default gates run the smoke sizes; the environment is a local
/// override for runs that cannot pass features.
pub fn full() -> bool {
    cfg!(feature = "soak-full") || std::env::var("WEFTON_SOAK_FULL").as_deref() == Ok("1")
}

pub struct AgentSet {
    pub lead: String,
    pub disp: String,
    pub eng: String,
    pub rev: String,
}

/// One command of the installed program at low priority, never auto-starting
/// the runner. Never panics: timeouts fold into `ok == false`.
pub fn command_quiet(root: &Path, home: &Path, words: &[&str]) -> (bool, String) {
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    let mut args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    args.extend(["--data-dir".to_owned(), root.to_string_lossy().into_owned()]);
    let outcome = run_bounded(BoundedSpec {
        program: "/usr/bin/nice".into(),
        args: [
            "-n".to_owned(),
            "10".to_owned(),
            env!("CARGO_BIN_EXE_wefton").to_owned(),
        ]
        .into_iter()
        .chain(args)
        .collect(),
        env: [
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), home.to_string_lossy().into_owned()),
            ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
            ("WEFTON_LANG".into(), "en".into()),
        ]
        .into(),
        cwd: root.into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(120),
        cleanup: Duration::from_secs(5),
        max_output: 1 << 20,
        stdout_cap: 1 << 20,
        stderr_cap: 256 << 10,
        appcontainer_sid: None,
    });
    let mut out = String::from_utf8_lossy(&outcome.stdout).into_owned();
    out.push_str(&String::from_utf8_lossy(&outcome.stderr));
    let ok = !outcome.timed_out && outcome.exit.is_some_and(|status| status.success());
    if !ok {
        out.push_str(&format!(
            "\n[soak-outcome exit={:?} timed_out={} cleanup={:?}]",
            outcome.exit, outcome.timed_out, outcome.cleanup
        ));
    }
    (ok, out)
}

pub fn command(root: &Path, home: &Path, words: &[&str]) -> (bool, String) {
    // A timeout folds into `ok == false`: every caller asserts with output.
    command_quiet(root, home, words)
}

pub fn must(root: &Path, home: &Path, words: &[&str]) -> String {
    let (ok, out) = command(root, home, words);
    assert!(ok, "{words:?}: {out}");
    out
}

/// Run a review subcommand, retrying ledger-chain collisions: while the
/// runner serves turns, a verdict settling between our sequence read and
/// our insert fails the command with `already exists`, and a task update
/// landing between our read and our write fails it with `version
/// mismatch` (see the report's SHARED line). Both rejections apply
/// nothing, so the command is atomic and a retry only ever applies once.
pub fn review_retry(root: &Path, home: &Path, words: &[&str]) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (ok, out) = command(root, home, words);
        if ok {
            return out;
        }
        if (!out.contains("already exists") && !out.contains("version mismatch"))
            || Instant::now() >= deadline
        {
            panic!("{words:?}: {out}");
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

pub fn rows(root: &Path, project: &str, collection: &str) -> Vec<serde_json::Value> {
    let mut services = compose(root);
    let rows = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap()
        .list(collection, &|_| true)
        .unwrap()
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "id": row.id,
                "fields": row.fields.iter().map(|(key, value)| {
                    let text = match value {
                        JsonValue::String(value) => value.clone(),
                        JsonValue::Number(number) => match number {
                            wefton_foundation::core_error::JsonNumber::Unsigned(n) => n.to_string(),
                            wefton_foundation::core_error::JsonNumber::Signed(n) => n.to_string(),
                            wefton_foundation::core_error::JsonNumber::Float(n) => n.to_string(),
                        },
                        JsonValue::Bool(flag) => flag.to_string(),
                        JsonValue::Null => String::new(),
                        other => format!("{other:?}").chars().take(200).collect(),
                    };
                    (key.clone(), text)
                }).collect::<std::collections::BTreeMap<_, _>>(),
            })
        })
        .collect();
    close(&mut services);
    rows
}

pub fn queued_ids(root: &Path, project: &str) -> Vec<String> {
    rows(root, project, "messages")
        .into_iter()
        .filter(|row| row["fields"]["delivery_state"] == "QUEUED")
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect()
}

pub fn msg_state(root: &Path, project: &str, id: &str) -> String {
    rows(root, project, "messages")
        .into_iter()
        .find(|row| row["id"] == id)
        .and_then(|row| row["fields"]["delivery_state"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub fn task_state(root: &Path, project: &str, id: &str) -> String {
    rows(root, project, "tasks")
        .into_iter()
        .find(|row| row["id"] == id)
        .and_then(|row| row["fields"]["state"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The id of the newest message to `agent` about `task`: `agent ask` prints
/// no message id, so the run reads it back from the store.
pub fn asked_id(root: &Path, project: &str, agent: &str, task: &str) -> String {
    let start = Instant::now();
    loop {
        let mut found = String::new();
        for row in rows(root, project, "messages") {
            let to = row["fields"]["to"].as_str().unwrap_or("");
            let tagged = row["fields"]["task_id"].as_str().unwrap_or("");
            let to_agent = to == agent || to.strip_prefix("agent:") == Some(agent);
            if to_agent
                && tagged == task
                && let Some(id) = row["id"].as_str()
            {
                found = id.to_owned();
            }
        }
        if !found.is_empty() || start.elapsed() > Duration::from_secs(60) {
            assert!(!found.is_empty(), "no message to {agent} for {task}");
            return found;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Withdraw every queued message: the stand-in files no parseable report,
/// so each of its turns leaves an unregistered-report notice behind. Real
/// runtimes report, so these are fixture artifacts, dismissed like a lead
/// would dismiss them.
pub fn withdraw_all(root: &Path, home: &Path, project: &str, actor: &str) {
    for _ in 0..10 {
        let waiting = queued_ids(root, project);
        if waiting.is_empty() {
            return;
        }
        for id in waiting {
            must(root, home, &["message", "withdraw", &id, "--actor", actor]);
        }
    }
    assert!(queued_ids(root, project).is_empty(), "queue never drains");
}

/// A `msg_` id from command output when it carries one, else from the store.
pub fn request_id(output: &str, root: &Path, project: &str, agent: &str, task: &str) -> String {
    if output.contains("msg_") {
        return id_in(output, "msg_");
    }
    asked_id(root, project, agent, task)
}

/// Wait until none of `ids` is QUEUED, while records keep moving.
pub fn settled(root: &Path, project: &str, ids: &[String], timeout: Duration) {
    let start = Instant::now();
    let mut still = Instant::now();
    let mut seen = 0;
    loop {
        let waiting: Vec<String> = queued_ids(root, project)
            .into_iter()
            .filter(|id| ids.contains(id))
            .collect();
        if waiting.is_empty() {
            return;
        }
        let moved = rows(root, project, "messages").len()
            + rows(root, project, "host-run-records").len()
            + rows(root, project, "runs").len();
        if moved != seen {
            seen = moved;
            still = Instant::now();
        }
        assert!(
            still.elapsed() < Duration::from_secs(120) && start.elapsed() < timeout,
            "still waiting on {waiting:?} in {project}: {}",
            stall_dump(root, project, &waiting)
        );
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// A FAILED projection can have an automatic retry. Only the request
/// itself tells us this. Use a keyed read even in the volume rehearsal.
pub fn request_row(root: &Path, project: &str, id: &str) -> Option<wefton_contracts::request::Row> {
    let mut services = compose(root);
    let row = wefton_feature_ports::request::load(
        services
            .state_inputs()
            .unwrap()
            .state
            .project_store(project)
            .unwrap(),
        id,
    )
    .unwrap();
    close(&mut services);
    row
}

pub fn terminal_failure(root: &Path, project: &str, id: &str, state: &str) -> bool {
    if state != "FAILED" {
        return matches!(state, "WITHDRAWN" | "EXPIRED");
    }
    request_row(root, project, id).is_none_or(|row| {
        matches!(
            row.state,
            wefton_contracts::request::State::Stopped | wefton_contracts::request::State::Unwanted
        )
    })
}

pub fn settled_ack(root: &Path, project: &str, asked: &str, timeout: Duration) {
    settled(
        root,
        project,
        std::slice::from_ref(&asked.to_owned()),
        timeout,
    );
    let start = Instant::now();
    loop {
        let state = msg_state(root, project, asked);
        if state == "ACKNOWLEDGED" {
            return;
        }
        if terminal_failure(root, project, asked, &state) {
            panic!(
                "ask {asked} ended as {state} in {project} (terminal: no round will acknowledge it): {}\n{}",
                stall_dump(root, project, std::slice::from_ref(&asked.to_owned())),
                stuck_diagnostic(root, project),
            );
        }
        if start.elapsed() >= Duration::from_secs(180) {
            panic!(
                "ask {asked} never acknowledged in {project}: {}\n{}",
                stall_dump(root, project, std::slice::from_ref(&asked.to_owned())),
                stuck_diagnostic(root, project),
            );
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Wait until the ask reaches a terminal delivery state and return it: the
/// terminal event, not the clock. QUEUED drains first (bounded by `queue`),
/// then the in-flight turn settles (bounded by `terminal`). Callers that can
/// recover from a dead turn (a fresh ask, like a person would send) branch
/// on the returned state instead of failing inside `settled_ack`.
pub fn terminal_delivery(
    root: &Path,
    project: &str,
    asked: &str,
    queue: Duration,
    terminal: Duration,
) -> String {
    settled(
        root,
        project,
        std::slice::from_ref(&asked.to_owned()),
        queue,
    );
    let start = Instant::now();
    loop {
        let state = msg_state(root, project, asked);
        if state == "ACKNOWLEDGED" || terminal_failure(root, project, asked, &state) {
            return state;
        }
        assert!(
            start.elapsed() < terminal,
            "ask {asked} never settled in {project}: {}\n{}",
            stall_dump(root, project, std::slice::from_ref(&asked.to_owned())),
            stuck_diagnostic(root, project),
        );
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// The condition that keeps one waited message, in words. Pure over the
/// store rows so the red path is unit-testable without a cluster.
pub fn verdict_line(
    id: &str,
    message: Option<&serde_json::Value>,
    pause: Option<&serde_json::Value>,
    failure: Option<&serde_json::Value>,
    running: bool,
    request: Option<&serde_json::Value>,
) -> String {
    let field = |row: Option<&&serde_json::Value>, name: &str| {
        row.and_then(|row| row["fields"][name].as_str())
            .unwrap_or("")
            .to_owned()
    };
    let Some(message) = message else {
        return format!("{id}: gone from the store");
    };
    let state = field(Some(&message), "delivery_state");
    let outcome = field(Some(&message), "outcome");
    match state.as_str() {
        "ACKNOWLEDGED" => format!(
            "{id}: ACKNOWLEDGED at {} (served)",
            field(Some(&message), "acknowledged_at"),
        ),
        "FAILED" if let Some(row) = request => format!(
            "{id}: {state} request={} tries={} cause={} next_ms={}",
            field(Some(&row), "state"),
            field(Some(&row), "tries"),
            field(Some(&row), "cause"),
            field(Some(&row), "next_ms")
        ),
        "FAILED" | "WITHDRAWN" | "EXPIRED" => format!(
            "{id}: {state} outcome={outcome} queued_at={} routed_at={} failed_at={} (terminal: no pending request)",
            field(Some(&message), "queued_at"),
            field(Some(&message), "routed_at"),
            field(Some(&message), "failed_at"),
        ),
        "ROUTED" | "INJECTED" => {
            let turn = field(Some(&message), "route_turn_id");
            let run = field(Some(&message), "route_run_id");
            let at = field(Some(&message), "routed_at");
            if running {
                format!("{id}: {state} turn={turn} run={run} routed_at={at} (a live turn owns it)")
            } else {
                format!(
                    "{id}: {state} turn={turn} run={run} routed_at={at} with no running row (orphaned route: recovery requeues it next round)"
                )
            }
        }
        "QUEUED" => {
            if let Some(pause) = pause {
                format!(
                    "{id}: QUEUED held by pause cause={} retry_after_ms={} tries={} (the product's own backpressure; the next try waits for it)",
                    field(Some(&pause), "cause"),
                    field(Some(&pause), "retry_after_ms"),
                    field(Some(&pause), "tries"),
                )
            } else if let Some(failure) = failure {
                format!(
                    "{id}: QUEUED with wake failures count={} error={} refused={} (counted toward the failure limit)",
                    field(Some(&failure), "count"),
                    field(Some(&failure), "error"),
                    field(Some(&failure), "refused"),
                )
            } else {
                format!("{id}: QUEUED with no pause and no failure (waiting for the next round)")
            }
        }
        _ => format!("{id}: state={state} outcome={outcome} (unknown)"),
    }
}

/// One verdict line per waited message: which condition kept it.
pub fn keep_verdict(root: &Path, project: &str, waiting: &[String]) -> String {
    let messages = rows(root, project, "messages");
    let requests = rows(root, project, wefton_contracts::request::COLLECTION);
    let pauses = rows(root, project, "runner-wake-pauses");
    let failures = rows(root, project, "runner-wake-failures");
    let running = rows(root, project, "runner-running");
    waiting
        .iter()
        .map(|id| {
            let message = messages.iter().find(|row| row["id"] == *id);
            let pause = pauses.iter().find(|row| row["id"] == *id);
            let failure = failures.iter().find(|row| row["id"] == *id);
            let live = running.iter().any(|row| row["fields"]["message_id"] == *id);
            verdict_line(
                id,
                message,
                pause,
                failure,
                live,
                requests.iter().find(|row| row["id"] == *id),
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// What a foreground CLI says about the stuck project. `runner run --once`
/// is refused while the daemon holds the project (runner_already_running),
/// so with a live daemon it would only repeat that refusal: `runner status`
/// reads the live board instead. With no daemon the round really runs and
/// names the refusal the daemon would keep hitting.
pub fn stuck_diagnostic(root: &Path, project: &str) -> String {
    if daemon_alive(root, project) {
        let (_, status) = command_quiet(
            root,
            root,
            &[
                "runner",
                "status",
                "--project",
                project,
                "--actor",
                "human:test",
            ],
        );
        format!(
            "diagnostic: the daemon holds the project, so no foreground round runs (run --once would only say runner_already_running); status: {}",
            status.chars().take(2000).collect::<String>(),
        )
    } else {
        let (_, round) = command_quiet(
            root,
            root,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                project,
                "--actor",
                "human:test",
            ],
        );
        format!(
            "diagnostic: no daemon holds the project, so a foreground round ran: {}",
            round.chars().take(2000).collect::<String>(),
        )
    }
}

/// What the runner looks like when an ask never leaves the queue.
pub fn stall_dump(root: &Path, project: &str, waiting: &[String]) -> String {
    let pids: Vec<String> = rows(root, project, "runner-control")
        .iter()
        .map(ToString::to_string)
        .collect();
    let stuck: Vec<String> = rows(root, project, "messages")
        .into_iter()
        .filter(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| waiting.contains(&id.to_owned()))
        })
        .map(|row| row.to_string())
        .collect();
    let runs: Vec<String> = rows(root, project, "runs")
        .iter()
        .map(|row| row.to_string().chars().take(300).collect())
        .collect();
    let pauses: Vec<String> = rows(root, project, "runner-wake-pauses")
        .iter()
        .map(|row| row.to_string().chars().take(800).collect())
        .collect();
    let paused_ids: Vec<String> = rows(root, project, "runner-wake-pauses")
        .iter()
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect();
    let paused_msgs: Vec<String> = rows(root, project, "messages")
        .into_iter()
        .filter(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| paused_ids.contains(&id.to_owned()))
        })
        .map(|row| row.to_string().chars().take(1000).collect())
        .collect();
    let failures: Vec<String> = rows(root, project, "runner-wake-failures")
        .iter()
        .map(|row| row.to_string().chars().take(800).collect())
        .collect();
    format!(
        "verdict=[{}] daemon_alive={} pid_rows={pids:?} stuck={stuck:?} live={:?} pauses={pauses:?} paused_msgs={paused_msgs:?} failures={failures:?} runs={} host_runs={}",
        keep_verdict(root, project, waiting),
        daemon_alive(root, project),
        wefton_pids_under(std::process::id(), Some(root)),
        runs.len(),
        rows(root, project, "host-run-records").len(),
    )
}

/// Give the project a full retention policy: maintenance skips its
/// project parts without one. Values mirror the catalog defaults. This goes
/// through the real CLI so the project's policy revision stays confirmed:
/// a direct store write would bump the row version past policyRevision and
/// the runner would refuse every turn as unconfirmed.
pub fn seed_retention(root: &Path, home: &Path, project: &str) {
    must(
        root,
        home,
        &[
            "project",
            "limits",
            "set",
            "retention.run_log_days=14",
            "retention.temp_days=7",
            "retention.reports_days=90",
            "retention.reports_max_mb=200",
            "retention.review_copies_retained_days=14",
            "retention.review_copies_retained_max_mb=2048",
            "--project",
            project,
            "--actor",
            "human:test",
        ],
    );
}

/// Spawn lead, dispatcher, worker and reviewer seats and acquire the lead.
pub fn spawn_agents(root: &Path, home: &Path, project: &str) -> AgentSet {
    let spawn = |actor: &[&str], name: &str, role: &str| {
        let mut words = vec!["agent", "spawn", "--project", project];
        words.extend(actor.iter().copied());
        words.extend([
            "--name",
            name,
            "--role",
            role,
            "--runtime",
            RUNTIME,
            "--model",
            MODEL,
            "--effort",
            "high",
            "--seat",
        ]);
        id_in(&must(root, home, &words), "agent_")
    };
    let lead = spawn(&["--actor", "human:test"], "lead", "leader");
    must(
        root,
        home,
        &[
            "leader",
            "acquire",
            "--project",
            project,
            "--actor",
            "human:test",
            "--agent",
            &lead,
            "--ttl",
            "7200",
        ],
    );
    let actor = format!("agent:{lead}");
    let from = ["--actor", &actor, "--from", &lead];
    let disp = spawn(&from, "disp", "dispatcher");
    let eng = spawn(&from, "eng", "worker");
    let rev = spawn(&from, "rev", "reviewer");
    let agents = AgentSet {
        lead,
        disp,
        eng,
        rev,
    };
    // Four distinct seats: a duplicated id would collapse the design.
    let seats = [&agents.lead, &agents.disp, &agents.eng, &agents.rev];
    for (index, first) in seats.iter().enumerate() {
        for second in &seats[index + 1..] {
            assert_ne!(first, second, "agent seats are not distinct");
        }
    }
    must(
        root,
        home,
        &[
            "runtime-hold",
            "clear",
            "--pool",
            RUNTIME,
            "--project",
            project,
            "--for",
            "2h",
            "--actor",
            &format!("agent:{}", agents.lead),
        ],
    );
    agents
}

/// The daemon pid from the control record the Linux daemon writes when it
/// becomes the holder. The old runner-pid collection is Windows-only now,
/// so liveness must read the holder, or a running daemon looks dead.
pub fn holder_pid(root: &Path, project: &str) -> Option<u32> {
    use wefton_foundation::core_error::JsonNumber;
    let mut services = compose(root);
    let record = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(project)
        .unwrap()
        .get("runner-control", project)
        .unwrap()?;
    close(&mut services);
    match record.fields.get("holder_pid") {
        Some(JsonValue::Number(JsonNumber::Unsigned(pid))) => u32::try_from(*pid).ok(),
        _ => None,
    }
}

/// True when the recorded daemon pid is a live wefton process.
pub fn daemon_alive(root: &Path, project: &str) -> bool {
    holder_pid(root, project).is_some_and(|pid| {
        std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|cmd| cmd.contains("wefton"))
    })
}

/// Start the runner daemon with a plain spawn and wait for the spawner to
/// return (bounded); liveness comes from the pid row. Plain `start`
/// detaches (`--daemon` would run the loop in the caller). Starting twice
/// is fine: the second start is refused and the daemon is already up. The
/// daemon idle-exits after ten minutes without work, so callers re-ensure
/// it before every batch of asks.
pub fn runner_start(root: &Path, home: &Path, project: &str, lead: &str) {
    runner_start_with(root, home, project, lead, "1", "");
}

pub fn runner_start_with(
    root: &Path,
    home: &Path,
    project: &str,
    lead: &str,
    interval: &str,
    leak: &str,
) {
    let actor = format!("agent:{lead}");
    // Spawner output goes to a file: pipes would hang the wait, and on
    // failure the file says why.
    let log = tempfile::NamedTempFile::new_in(home).unwrap();
    let out = log.reopen().unwrap();
    let mut child = std::process::Command::new("/usr/bin/nice")
        .args([
            "-n",
            "10",
            env!("CARGO_BIN_EXE_wefton"),
            "runner",
            "start",
            "--project",
            project,
            "--actor",
            &actor,
            "--interval",
            interval,
            "--data-dir",
            root.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home.to_str().unwrap())
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("LC_WEFTON_SOAK_RUN", root)
        .env("WEFTON_TEST_SOAK_LEAK", leak)
        .env("WEFTON_LANG", "en")
        .stdin(std::process::Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .current_dir(root)
        .spawn()
        .unwrap();
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "runner start spawner hangs for {project}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let start = Instant::now();
    while !daemon_alive(root, project) {
        // Shared hosts boot the daemon slowly (nice 10 under load): a hung
        // daemon still fails here, only later.
        if start.elapsed() > Duration::from_secs(180) {
            let logged = std::fs::read_to_string(log.path()).unwrap_or_default();
            let pid_row = rows(root, project, "runner-control")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(";");
            let live = wefton_pids_under(std::process::id(), Some(root));
            panic!(
                "runner daemon never came up for {project}: spawner {status}, out: {logged}, pid row: {pid_row}, live: {live:?}"
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn runner_stop(root: &Path, home: &Path, project: &str, lead: &str) {
    let actor = format!("agent:{lead}");
    must(
        root,
        home,
        &["runner", "stop", "--project", project, "--actor", &actor],
    );
}

/// (pid, command line) of every live wefton process except `skip`, scoped
/// to one data directory: other tests' daemons run beside this
/// one in the shared gates, so end-of-run scans must not see them. Every
/// wefton child of this run carries the data dir (or a path under it) in its
/// command line: daemons and CLIs via --data-dir, stand-ins via their path
/// under runtimes/, sandboxes via their seat bind.
pub fn wefton_pids_under(skip: u32, root: Option<&Path>) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    let root = root.map(|root| root.to_string_lossy().into_owned());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == skip {
            continue;
        }
        let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&cmdline).into_owned();
        let ours = match root.as_deref() {
            None => cmdline
                .split(|byte| *byte == 0)
                .any(|arg| arg.windows(6).any(|w| w == b"wefton")),
            // Every child of the run carries the data dir in its command
            // line; anything else belongs to another test.
            Some(root) => text.contains(root),
        };
        if ours {
            out.push((pid, text));
        }
    }
    out
}

/// No process of this run may survive except this test binary itself. Stopped
/// daemons get a few seconds to exit.
pub fn assert_no_wefton_left(root: &Path) {
    let me = std::process::id();
    let start = Instant::now();
    loop {
        let left = wefton_pids_under(me, Some(root));
        if left.is_empty() || start.elapsed() > Duration::from_secs(60) {
            assert!(left.is_empty(), "wefton processes left running: {left:?}");
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Sum of cpu milliseconds over the live processes of this run: the hosts
/// are shared, so anything outside the data directory is someone else's.
pub fn wefton_cpu_ms(root: &Path) -> u64 {
    let me = std::process::id();
    let mut total = 0;
    for (pid, _) in wefton_pids_under(me, Some(root)) {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let fields: Vec<&str> = stat.split_whitespace().collect();
        total += fields
            .get(13)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_add(
                fields
                    .get(14)
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0),
            )
            .saturating_mul(10);
    }
    total
}

/// kill -9 of a `Child`-owned pid, then wait through the pidfd until it is
/// gone (a zombie reads as gone: it is dead, only its reaper is behind).
/// The handle (not a table) pins the number: only call while the handle is
/// alive and unwaited. Never 0 or 1.
pub fn kill9(pid: u32) {
    assert!(pid > 1, "refusing to kill pid {pid}");
    wefton_testkit::testproc::kill9_child(pid);
}

/// Deterministic spread of kill moments across iterations.
pub fn kill_delay_ms(index: usize, span_ms: u64) -> u64 {
    ((index as u64).wrapping_mul(37).wrapping_add(11)) % span_ms
}

#[test]
fn hang_verdict_names_which_condition_kept_the_message() {
    // The stalled turn died and the ask went FAILED/process_exited;
    // the verdict must say it is terminal, not that it is still waited on.
    let dead = serde_json::json!({
        "id": "msg_dead",
        "fields": {
            "delivery_state": "FAILED",
            "outcome": "process_exited",
            "queued_at": "2026-12-29T03:11:02.777Z",
            "routed_at": "2026-12-29T03:11:12.183Z",
            "failed_at": "2026-12-29T03:12:13.697Z",
        },
    });
    let line = verdict_line("msg_dead", Some(&dead), None, None, false, None);
    assert!(
        line.contains("FAILED") && line.contains("process_exited") && line.contains("terminal"),
        "a dead turn reads as terminal: {line}",
    );
    let request = serde_json::json!({"fields":{"state":"waits","tries":"1","cause":"process_exited","next_ms":"12345"}});
    let line = verdict_line("msg_dead", Some(&dead), None, None, false, Some(&request));
    assert!(
        line.contains("request=waits tries=1 cause=process_exited next_ms=12345")
            && !line.contains("terminal")
    );
    // A held message names its hold: cause and retry time.
    let held = serde_json::json!({
        "id": "msg_held",
        "fields": {"delivery_state": "QUEUED"},
    });
    let pause = serde_json::json!({
        "id": "msg_held",
        "fields": {
            "cause": "quota lost",
            "retry_after_ms": "1798514106134",
            "tries": "2",
        },
    });
    let line = verdict_line("msg_held", Some(&held), Some(&pause), None, false, None);
    assert!(
        line.contains("QUEUED") && line.contains("quota lost") && line.contains("1798514106134"),
        "a held message names its hold: {line}",
    );
    // A routed message with no running row is orphaned, not stuck.
    let routed = serde_json::json!({
        "id": "msg_route",
        "fields": {
            "delivery_state": "ROUTED",
            "route_turn_id": "turn_1",
            "route_run_id": "run_1",
            "routed_at": "2026-12-29T03:11:12.183Z",
        },
    });
    let line = verdict_line("msg_route", Some(&routed), None, None, false, None);
    assert!(
        line.contains("orphaned") && line.contains("requeues"),
        "an orphaned route reads as requeued: {line}",
    );
    let line = verdict_line("msg_route", Some(&routed), None, None, true, None);
    assert!(
        line.contains("live turn owns it"),
        "a live turn reads as owned: {line}",
    );
}
