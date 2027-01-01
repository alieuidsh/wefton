//! The soak rehearsal (SOAK): two projects, eight agents, hundreds of tasks.
//!
//! What really runs here: real `wefton` processes for every command, a real
//! runner daemon per project, real session turns through sandboxes with the
//! fixture runtime as the stand-in (answer, fail, hang, flood, quota-lost),
//! and real maintenance passes. Volume tasks go through the full review
//! lifecycle on the CLI (assign, record, rework, close); turn tasks add real
//! runtime turns; dispatch tasks add the full dispatch-to-promote loop.
//!
//! Scale: `WEFTON_SOAK_FULL=1` runs the full rehearsal (about half an hour);
//! without it a smoke rehearsal runs (a few minutes) so the shared gates
//! stay fast. One line per minute lands in `soak-metrics.jsonl` either way.

use super::soak_common::*;
use super::soak_sampler as sampler;

use super::*;
use std::time::Duration;

const PROJECT_A: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PROJECT_B: &str = "project_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const AGENT_A: &str = "agent_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const AGENT_B: &str = "agent_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const MESSAGE_A: &str = "msg_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MESSAGE_B: &str = "msg_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn volume_tasks() -> usize {
    if full() { 100 } else { 1 }
}

fn turn_tasks() -> usize {
    if full() { 6 } else { 1 }
}

fn dispatch_tasks() -> usize {
    1
}

fn idle_secs() -> u64 {
    // Smoke samples every 5s. Allow a minute to warm up and a full
    // minute of default-cadence rounds, plus two sample boundaries.
    if full() { 360 } else { 130 }
}

fn turn_interval() -> &'static str {
    // Only the active phase of smoke needs a quicker pickup. Restart
    // with the default interval before measuring either idle runner.
    if full() { "10" } else { "1" }
}

struct Soak {
    _folders: [tempfile::TempDir; 3],
    home: PathBuf,
    root: PathBuf,
    person: PathBuf,
    metrics: PathBuf,
    agents_a: AgentSet,
    agents_b: AgentSet,
    // One seat, one branch: commits, reports and promotes of a project run
    // in tip order, so main only ever moves forward.
    seat_a: std::sync::Mutex<()>,
    seat_b: std::sync::Mutex<()>,
}

/// The worker branch of a seat, as the report guard derives it.
pub(crate) fn seat_branch(project: &str, name: &str) -> String {
    let branch: String = project
        .chars()
        .take(16)
        .collect::<String>()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
        .collect();
    format!("wefton/{branch}/{name}")
}

impl Drop for Soak {
    fn drop(&mut self) {
        for (project, agents) in [("a", &self.agents_a), ("b", &self.agents_b)] {
            let id = if project == "a" { PROJECT_A } else { PROJECT_B };
            let actor = format!("agent:{}", agents.lead);
            let _ = command_quiet(
                &self.root,
                &self.home,
                &["runner", "stop", "--project", id, "--actor", &actor],
            );
        }
    }
}

fn setup() -> Soak {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let folders = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let [root, home, person] = folders
        .each_ref()
        .map(|folder| folder.path().canonicalize().unwrap());
    for project in ["proj-a", "proj-b"] {
        let sample = person.join(project);
        fs::create_dir_all(sample.join("textkit")).unwrap();
        fs::write(sample.join("textkit/__init__.py"), "").unwrap();
        fs::write(sample.join("record-turns"), "").unwrap();
        local_git(&sample, &["init", "-q", "-b", "main"]);
        local_git(&sample, &["add", "-A"]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        local_git(&sample, &[&who[..], &["commit", "-qm", "start"]].concat());
    }
    fs::create_dir_all(root.join("runtimes")).unwrap();
    seed_global(&root, &bwrap, true);
    seed_project(
        &root,
        &person.join("proj-a"),
        &bwrap,
        PROJECT_A,
        AGENT_A,
        MESSAGE_A,
        "worker-a",
    );
    seed_project(
        &root,
        &person.join("proj-b"),
        &bwrap,
        PROJECT_B,
        AGENT_B,
        MESSAGE_B,
        "worker-b",
    );
    // The fixture messages are not part of this run.
    for (project, message) in [(PROJECT_A, MESSAGE_A), (PROJECT_B, MESSAGE_B)] {
        let mut services = compose(&root);
        services
            .state_inputs()
            .unwrap()
            .state
            .project_store(project)
            .unwrap()
            .update("messages", message, None, &mut |row| {
                row.fields
                    .insert("delivery_state".into(), text("ACKNOWLEDGED"));
                Ok(None)
            })
            .unwrap();
        close(&mut services);
    }
    seed_retention(&root, &home, PROJECT_A);
    seed_retention(&root, &home, PROJECT_B);
    let agents_a = spawn_agents(&root, &home, PROJECT_A);
    let agents_b = spawn_agents(&root, &home, PROJECT_B);
    // Reports name the seat tip on its worker branch; turn launch normally
    // prepares it, and the volume phase runs before any turn dirties a seat.
    let mut seats = Vec::new();
    for (project, agents) in [("a", &agents_a), ("b", &agents_b)] {
        let id = if project == "a" { PROJECT_A } else { PROJECT_B };
        let seat = rows(&root, id, "agents")
            .into_iter()
            .find(|row| row["id"] == agents.eng)
            .and_then(|row| row["fields"]["worktree"].as_str().map(str::to_owned))
            .expect("eng has a seat worktree");
        seats.push(seat.clone());
        local_git(
            Path::new(&seat),
            &["checkout", "-B", &seat_branch(id, "eng")],
        );
    }
    assert_ne!(seats[0], seats[1], "both projects share one seat");
    Soak {
        _folders: folders,
        home,
        root,
        person,
        metrics: PathBuf::new(),
        agents_a,
        agents_b,
        seat_a: std::sync::Mutex::new(()),
        seat_b: std::sync::Mutex::new(()),
    }
}

/// One volume task on the CLI only: create, ask, commit the work to the
/// seat branch, report the tip, review (every seventh fails once, then
/// passes on rework), promote, close. The runner stays off, so no turn
/// fires for the question; it is withdrawn at the end.
fn volume_task(soak: &Soak, project: &str, agents: &AgentSet, index: usize) {
    let tag = format!("{project}-{index}");
    let brief = soak.person.join(format!("brief-{tag}.md"));
    fs::write(
        &brief,
        format!(
            "TIER: T1\nGOAL: Soak volume task {tag}.\nCHECKS: the task closes.\nLIMITS: none.\nREPORT: done.\n"
        ),
    )
    .unwrap();
    let out = must(
        &soak.root,
        &soak.home,
        &[
            "task",
            "create",
            "--project",
            project,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T1",
            "--request-id",
            &format!("soak-{tag}"),
        ],
    );
    let task = id_in(&out, "task_");
    let seat_lock = if project == PROJECT_A {
        &soak.seat_a
    } else {
        &soak.seat_b
    };
    // A sibling's panic must not mask this thread's own failure behind a
    // poisoned lock; the scope already fails the test for the first panic.
    let _held = seat_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // The question opens the assignment, asked only once the seat is held:
    // an asked-but-never-run sibling has no base for its tip, and the
    // integrate gate holds every promote while one exists. The runner stays
    // off, so no turn fires for it. The worker reports, the task is reviewed
    // and closed, and the then-stale question is withdrawn.
    must(
        &soak.root,
        &soak.home,
        &[
            "agent",
            "ask",
            "--project",
            project,
            "--actor",
            &format!("agent:{}", agents.lead),
            "--agent",
            &agents.eng,
            "--task",
            &task,
        ],
    );
    let asked = asked_id(&soak.root, project, &agents.eng, &task);
    // The worker's commit, as a turn would leave it: main advances one
    // task at a time, in tip order.
    let seat = rows(&soak.root, project, "agents")
        .into_iter()
        .find(|row| row["id"] == agents.eng)
        .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
        .expect("eng has a seat worktree");
    let file = format!("soak-vol-{tag}.txt");
    fs::write(seat.join(&file), format!("soak volume work {tag}\n")).unwrap();
    local_git(&seat, &["add", &file]);
    local_git(
        &seat,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            &format!("soak volume {tag}"),
        ],
    );
    report_seat_tip(soak, project, &agents.eng, &task, "soak volume report");
    let assigned = must(
        &soak.root,
        &soak.home,
        &[
            "review",
            "assign",
            &task,
            "--project",
            project,
            "--actor",
            &format!("agent:{}", agents.lead),
            "--reviewer",
            &agents.rev,
        ],
    );
    let request = request_id(&assigned, &soak.root, project, &agents.rev, &task);
    let record = |verdict: &str, request: &str| {
        must(
            &soak.root,
            &soak.home,
            &[
                "review",
                "record",
                &task,
                "--project",
                project,
                "--actor",
                &format!("agent:{}", agents.rev),
                "--reviewer",
                &agents.rev,
                "--verdict",
                verdict,
                "--request",
                request,
            ],
        )
    };
    if index % 7 == 6 {
        record("FAIL", &request);
        // Rework: the fail sends the task back, so the worker commits a
        // fix and reports again before the passing review.
        let fix = format!("soak-vol-{tag}-fix.txt");
        fs::write(seat.join(&fix), format!("soak volume rework {tag}\n")).unwrap();
        local_git(&seat, &["add", &fix]);
        local_git(
            &seat,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-qm",
                &format!("soak volume rework {tag}"),
            ],
        );
        report_seat_tip(
            soak,
            project,
            &agents.eng,
            &task,
            "soak volume rework report",
        );
        let assigned = must(
            &soak.root,
            &soak.home,
            &[
                "review",
                "assign",
                &task,
                "--project",
                project,
                "--actor",
                &format!("agent:{}", agents.lead),
                "--reviewer",
                &agents.rev,
            ],
        );
        record(
            "PASS",
            &request_id(&assigned, &soak.root, project, &agents.rev, &task),
        );
    } else {
        record("PASS", &request);
    }
    let workspace = soak.person.join(if project == PROJECT_A {
        "proj-a"
    } else {
        "proj-b"
    });
    // The worker pushes its branch: promote reads the integration ref from
    // the project repo, not from the private seat clone.
    local_git(
        &seat,
        &[
            "push",
            workspace.to_str().unwrap(),
            &seat_branch(project, "eng"),
        ],
    );
    let main = local_git(&workspace, &["rev-parse", "main"]);
    let (promoted, promote_out) = command(
        &soak.root,
        &soak.home,
        &[
            "review",
            "promote",
            "--task",
            &task,
            "--project",
            project,
            "--actor",
            &format!("agent:{}", agents.lead),
            "--integration-ref",
            &format!("refs/heads/{}", seat_branch(project, "eng")),
            "--expect-main",
            main.trim(),
        ],
    );
    assert!(
        promoted,
        "promote {task}: {promote_out} task={} live={} seat={}",
        rows(&soak.root, project, "tasks")
            .into_iter()
            .find(|row| row["id"] == task)
            .map(|row| row.to_string())
            .unwrap_or_default(),
        local_git(&workspace, &["rev-parse", &seat_branch(project, "eng")]),
        local_git(&seat, &["rev-parse", "HEAD"]),
    );
    // Close under the same lock: the PASS reviews this tip, and the next
    // commit would stale it before an unlocked close runs.
    must(
        &soak.root,
        &soak.home,
        &["task", "close", &task, "--actor", "human:test"],
    );
    drop(_held);
    must(
        &soak.root,
        &soak.home,
        &["message", "withdraw", &asked, "--actor", "human:test"],
    );
}

/// All volume tasks on four worker threads: at most four threads of load.
fn volume_phase(soak: &Soak) {
    let count = volume_tasks();
    std::thread::scope(|scope| {
        for worker in 0..4 {
            scope.spawn(move || {
                for index in (0..count).filter(|index| index % 4 == worker) {
                    volume_task(soak, PROJECT_A, &soak.agents_a, index);
                    volume_task(soak, PROJECT_B, &soak.agents_b, index);
                }
            });
        }
    });
}

/// Behaviors the stand-in shows per turn task: answer, fail, hang, flood,
/// quota-lost, answer-with-a-follow-up-question.
fn turn_markers() -> Vec<&'static str> {
    vec!["ok", "fail", "hang", "flood", "quota", "question"]
}

/// File the worker report the stand-in never writes: a completed report
/// names the seat tip it checked, on the same line.
fn report_seat_tip(soak: &Soak, project: &str, worker: &str, task: &str, note: &str) {
    let seat = rows(&soak.root, project, "agents")
        .into_iter()
        .find(|row| row["id"] == worker)
        .and_then(|row| row["fields"]["worktree"].as_str().map(str::to_owned))
        .expect("worker has a seat worktree");
    // The acknowledgement lands while the turn's teardown still holds the
    // seat: wait until the runner drops the agent's running marker, then
    // scrub the fixture's own trace (real runtimes leave no such file)
    // before the report names the tip.
    let start = std::time::Instant::now();
    while rows(&soak.root, project, "runner-running")
        .iter()
        .any(|row| row["fields"]["agent_id"] == worker)
    {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "runner did not finish teardown for {worker}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let scrubbed = fs::remove_file(Path::new(&seat).join("runtime-trace.jsonl"));
    let status = local_git(Path::new(&seat), &["status", "--porcelain"]);
    if scrubbed.is_err() || !status.trim().is_empty() {
        eprintln!("soak report {task}: trace scrub {scrubbed:?}, seat status: {status}");
    }
    let tip = local_git(Path::new(&seat), &["rev-parse", "HEAD"]);
    must(
        &soak.root,
        &soak.home,
        &[
            "task",
            "report",
            task,
            "--actor",
            &format!("agent:{worker}"),
            "--summary",
            &format!("TASK_REPORT {task}: COMPLETE {note} tip={}", tip.trim()),
        ],
    );
}

/// If the injected question missed the turn it waits behind it; withdraw
/// exactly that straggler so the queue ends empty.
fn withdraw_hang_stragglers(soak: &Soak, project: &str) {
    for row in rows(&soak.root, project, "messages") {
        if row["fields"]["delivery_state"] == "QUEUED"
            && row.to_string().contains("still there?")
            && let Some(id) = row["id"].as_str()
        {
            eprintln!("soak: withdrawing straggler question {id}");
            must(
                &soak.root,
                &soak.home,
                &["message", "withdraw", id, "--actor", "human:test"],
            );
        }
    }
}

/// Crash once during a stall. A fresh ask would hide a broken recovery.
fn hang_attempt(
    soak: &Soak,
    project: &str,
    agents: &AgentSet,
    task: &str,
    actor: &str,
) -> (bool, String) {
    // Hold the fixture until the question has landed.
    struct StallFile(std::path::PathBuf);
    impl Drop for StallFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let seat_work = rows(&soak.root, project, "agents")
        .into_iter()
        .find(|row| row["id"] == agents.eng)
        .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
        .expect("eng has a seat worktree");
    let trace = || fs::read_to_string(seat_work.join("runtime-trace.jsonl")).unwrap_or_default();
    let stall = StallFile(seat_work.join("stall-enabled"));
    let cut_before = trace().matches("soak-exit-once").count();
    let ready_before = trace().matches("stall-ready").count();
    let released_before = trace().matches("stall-released").count();
    let start = std::time::Instant::now();
    must(
        &soak.root,
        &soak.home,
        &[
            "agent",
            "ask",
            "--project",
            project,
            "--actor",
            actor,
            "--agent",
            &agents.eng,
            "--task",
            task,
        ],
    );
    let asked = asked_id(&soak.root, project, &agents.eng, task);
    // The stall signal or the terminal event, whichever comes first: a turn
    // killed before it could stall is a dead attempt, not a hung start.
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    while trace().matches("stall-ready").count() <= ready_before {
        if terminal_failure(
            &soak.root,
            project,
            &asked,
            &msg_state(&soak.root, project, &asked),
        ) {
            eprintln!(
                "soak: hang ask {asked} died before stalling: {}",
                keep_verdict(&soak.root, project, std::slice::from_ref(&asked)),
            );
            return (false, asked);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stall did not start: ready={} cut={} released={} attempts={:?} {}",
            trace().matches("stall-ready").count(),
            trace().matches("soak-exit-once").count(),
            trace().matches("stall-released").count(),
            request_row(&soak.root, project, &asked),
            keep_verdict(&soak.root, project, std::slice::from_ref(&asked)),
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    must(
        &soak.root,
        &soak.home,
        &[
            "message",
            "send",
            &agents.eng,
            "still there?",
            "--project",
            project,
            "--actor",
            actor,
        ],
    );
    std::thread::sleep(Duration::from_secs(51));
    drop(stall);
    let end = terminal_delivery(
        &soak.root,
        project,
        &asked,
        Duration::from_secs(300),
        Duration::from_secs(180),
    );
    withdraw_hang_stragglers(soak, project);
    if end != "ACKNOWLEDGED" {
        eprintln!(
            "soak: hang ask {asked} ended as {end}: {}",
            keep_verdict(&soak.root, project, std::slice::from_ref(&asked)),
        );
        return (false, asked);
    }
    assert!(
        start.elapsed() > Duration::from_secs(50),
        "the hanging turn finished too fast to have hung"
    );
    let done = request_row(&soak.root, project, &asked).expect("settled request");
    let after = trace();
    assert_eq!(
        after.matches("soak-exit-once").count(),
        cut_before + 1,
        "{done:?}"
    );
    assert_eq!(
        after.matches("stall-ready").count(),
        ready_before + 1,
        "{done:?}"
    );
    assert_eq!(
        after.matches("stall-released").count(),
        released_before + 1,
        "{done:?}"
    );
    assert_eq!(
        done.starts.len(),
        2,
        "same ask did not restart once: {done:?}"
    );
    assert!(done.broken_ms.is_some(), "missing exit for {done:?}");
    assert_eq!(done.state, wefton_contracts::request::State::Done);
    (true, asked)
}

/// One turn task: ask the worker, let the runner run the turn, review, close.
fn turn_task(
    soak: &Soak,
    sampler: &sampler::Sampler,
    project: &str,
    agents: &AgentSet,
    index: usize,
    behavior: &str,
) {
    // Drain the previous turn's worker_completion follow-up first: the
    // runner serves one (oldest) message per agent per round, and an
    // unservable follow-up left queued would wedge this task's ask behind
    // it. The follow-up is stale — its report was already filed on the CLI.
    withdraw_all(&soak.root, &soak.home, project, "human:test");
    // The stand-in reads the behavior from the stored brief in its prompt.
    let seat_work = rows(&soak.root, project, "agents")
        .into_iter()
        .find(|row| row["id"] == agents.eng)
        .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
        .expect("eng has a seat worktree");
    let trace = || fs::read_to_string(seat_work.join("runtime-trace.jsonl")).unwrap_or_default();
    let brief = soak.person.join(format!("brief-turn-{project}-{index}.md"));
    let cue = match behavior {
        "fail" => "SOAK-TURN-FAILED",
        "hang" => "SOAK-STALL",
        "flood" => "SOAK-FLOOD",
        _ => "",
    };
    fs::write(
        &brief,
        format!(
            "TIER: T1\nGOAL: Soak turn task {index} ({behavior}). {cue}\nCHECKS: the turn settles.\nLIMITS: none.\nREPORT: done.\n"
        ),
    )
    .unwrap();
    let out = must(
        &soak.root,
        &soak.home,
        &[
            "task",
            "create",
            "--project",
            project,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T1",
            "--request-id",
            &format!("soak-turn-{project}-{index}"),
        ],
    );
    let mut task = id_in(&out, "task_");
    let actor = format!("agent:{}", agents.lead);
    // The daemon idle-exits after ten minutes; re-ensure it per task.
    runner_start_with(
        &soak.root,
        &soak.home,
        project,
        &agents.lead,
        turn_interval(),
        "",
    );
    let ask = |task: &str| {
        must(
            &soak.root,
            &soak.home,
            &[
                "agent",
                "ask",
                "--project",
                project,
                "--actor",
                &actor,
                "--agent",
                &agents.eng,
                "--task",
                task,
            ],
        );
        asked_id(&soak.root, project, &agents.eng, task)
    };
    match behavior {
        "fail" => {
            // A clean protocol failure, not a crash: a crashed turn is
            // consumed as done (see the report), which would hide here.
            // The turn fails, the message is consumed, the turn is
            // recorded, and the task stays servable for a retry.
            let asked = ask(&task);
            let start = std::time::Instant::now();
            while matches!(
                msg_state(&soak.root, project, &asked).as_str(),
                "QUEUED" | "ROUTED"
            ) {
                assert!(
                    start.elapsed() < Duration::from_secs(240),
                    "failing ask {asked} never settles in {project}: {}",
                    stall_dump(&soak.root, project, std::slice::from_ref(&asked)),
                );
                std::thread::sleep(Duration::from_secs(2));
            }
            assert!(
                trace().contains("soak-turn-failed"),
                "the failing turn never ran its failure"
            );
            let recorded = rows(&soak.root, project, "runs")
                .into_iter()
                .chain(rows(&soak.root, project, "host-run-records"))
                .any(|row| row.to_string().contains(&asked));
            assert!(recorded, "the failing turn left no run behind");
            sampler.record_turn();
            let failed_state = task_state(&soak.root, project, &task);
            assert!(
                matches!(failed_state.as_str(), "ASSIGNED" | "FAILED"),
                "task {task} stuck in {failed_state} after its failing turn"
            );
            // The retry runs where the failure left the task: on the same
            // task when it stayed assigned, on a new task when it failed.
            if failed_state == "FAILED" {
                let brief = soak
                    .person
                    .join(format!("brief-turn-retry-{project}-{index}.md"));
                fs::write(
                    &brief,
                    "TIER: T1\nGOAL: Soak turn retry after a failure.\nCHECKS: the turn settles.\nLIMITS: none.\nREPORT: done.\n",
                )
                .unwrap();
                let out = must(
                    &soak.root,
                    &soak.home,
                    &[
                        "task",
                        "create",
                        "--project",
                        project,
                        "--actor",
                        &actor,
                        "--brief-file",
                        brief.to_str().unwrap(),
                        "--tier",
                        "T1",
                        "--request-id",
                        &format!("soak-turn-retry-{project}-{index}"),
                    ],
                );
                task = id_in(&out, "task_");
            }
            let asked = if failed_state == "FAILED" {
                ask(&task)
            } else {
                let sent = must(
                    &soak.root,
                    &soak.home,
                    &[
                        "message",
                        "send",
                        &agents.eng,
                        "retry after the failure",
                        "--project",
                        project,
                        "--actor",
                        &actor,
                        "--task",
                        &task,
                        "--json",
                    ],
                );
                id_in(&sent, "msg_")
            };
            settled_ack(&soak.root, project, &asked, Duration::from_secs(240));
            sampler.record_turn();
        }
        "hang" => {
            let (ok, asked) = hang_attempt(soak, project, agents, &task, &actor);
            assert!(
                ok,
                "the same hung request must resume: {}",
                keep_verdict(&soak.root, project, std::slice::from_ref(&asked))
            );
            sampler.record_turn();
        }
        "flood" => {
            let asked = ask(&task);
            settled_ack(&soak.root, project, &asked, Duration::from_secs(300));
            sampler.record_turn();
            assert!(
                trace().contains("soak-flood"),
                "the fixture never ran its flood"
            );
            // The flood reached storage: the turn's settlement carries it.
            let stored = rows(&soak.root, project, "reply-settlements")
                .into_iter()
                .filter(|row| row.to_string().contains(&asked))
                .any(|row| row.to_string().contains("soak flood"));
            assert!(stored, "the talkative turn left no flood behind");
        }
        "quota" => {
            // While the limit is lost no turn may launch; once it is back
            // the same ask is served (or, if it already failed, its retry).
            let turns_before = turns_sent(&seat_work);
            fs::write(
                soak.root.join("logins/openai.codex/auth.json"),
                r#"{"expired":true}"#,
            )
            .unwrap();
            let asked = ask(&task);
            std::thread::sleep(Duration::from_secs(15));
            assert_eq!(turns_sent(&seat_work), turns_before);
            fs::write(soak.root.join("logins/openai.codex/auth.json"), "{}").unwrap();
            settled(
                &soak.root,
                project,
                std::slice::from_ref(&asked),
                Duration::from_secs(240),
            );
            // The first ask may have failed while the limit was lost, or
            // may still be mid-flight: wait for a terminal state first.
            let start = std::time::Instant::now();
            while !["ACKNOWLEDGED", "FAILED"]
                .contains(&msg_state(&soak.root, project, &asked).as_str())
            {
                assert!(
                    start.elapsed() < Duration::from_secs(180),
                    "ask {asked} never settles in {project}"
                );
                std::thread::sleep(Duration::from_secs(2));
            }
            if msg_state(&soak.root, project, &asked) != "ACKNOWLEDGED" {
                let asked = ask(&task);
                settled_ack(&soak.root, project, &asked, Duration::from_secs(240));
            }
            sampler.record_turn();
        }
        "question" => {
            let asked = ask(&task);
            settled_ack(&soak.root, project, &asked, Duration::from_secs(240));
            sampler.record_turn();
            let sent = must(
                &soak.root,
                &soak.home,
                &[
                    "message",
                    "send",
                    &agents.eng,
                    "one follow-up question on the same task",
                    "--project",
                    project,
                    "--actor",
                    &actor,
                    "--task",
                    &task,
                    "--json",
                ],
            );
            let asked = id_in(&sent, "msg_");
            settled_ack(&soak.root, project, &asked, Duration::from_secs(240));
            sampler.record_turn();
        }
        _ => {
            let asked = ask(&task);
            settled_ack(&soak.root, project, &asked, Duration::from_secs(240));
            sampler.record_turn();
        }
    }
    report_seat_tip(soak, project, &agents.eng, &task, "soak turn report");
    let assigned = review_retry(
        &soak.root,
        &soak.home,
        &[
            "review",
            "assign",
            &task,
            "--project",
            project,
            "--actor",
            &actor,
            "--reviewer",
            &agents.rev,
        ],
    );
    review_retry(
        &soak.root,
        &soak.home,
        &[
            "review",
            "record",
            &task,
            "--project",
            project,
            "--actor",
            &format!("agent:{}", agents.rev),
            "--reviewer",
            &agents.rev,
            "--verdict",
            "PASS",
            "--request",
            &request_id(&assigned, &soak.root, project, &agents.rev, &task),
        ],
    );
    must(
        &soak.root,
        &soak.home,
        &["task", "close", &task, "--actor", "human:test"],
    );
}

/// Turn tasks run one at a time: the quota window is data-directory global,
/// and sequential turns keep the behavior of each one readable.
fn turn_phase(soak: &Soak, sampler: &sampler::Sampler) {
    eprintln!(
        "soak turn_phase: daemon A alive={}, B alive={}, live={:?}",
        daemon_alive(&soak.root, PROJECT_A),
        daemon_alive(&soak.root, PROJECT_B),
        wefton_pids_under(std::process::id(), Some(&soak.root)),
    );
    let markers = turn_markers();
    for index in 0..turn_tasks() {
        let behavior = markers[index % markers.len()];
        turn_task(soak, sampler, PROJECT_A, &soak.agents_a, index, behavior);
        turn_task(soak, sampler, PROJECT_B, &soak.agents_b, index, behavior);
    }
}

/// The dispatch loop for one task per project: plan and launch through
/// the dispatch CLI, let the launched worker's turn run, then report,
/// review, promote and close like a turn task.
fn dispatch_phase(soak: &Soak, sampler: &sampler::Sampler) {
    for (project, agents) in [("a", &soak.agents_a), ("b", &soak.agents_b)] {
        let id = if project == "a" { PROJECT_A } else { PROJECT_B };
        let workspace = soak
            .person
            .join(if project == "a" { "proj-a" } else { "proj-b" });
        let actor = format!("agent:{}", agents.lead);
        let planned = must(
            &soak.root,
            &soak.home,
            &[
                "dispatch",
                "plan",
                "--project",
                id,
                "--actor",
                &actor,
                "--goal",
                "GOAL: Soak dispatch work: implement textkit/soak.py, commit it and report.\nCHECKS: textkit/soak.py exists; the task closes\nLIMITS: none",
                "--json",
            ],
        );
        // The human output labels the id (`plan_id: plan_...`), which a
        // prefix scan would mistake for the id; read the JSON field.
        let plan = serde_json::from_str::<serde_json::Value>(
            planned
                .lines()
                .find(|line| line.trim_start().starts_with('{'))
                .unwrap_or("{}"),
        )
        .unwrap()["plan_id"]
            .as_str()
            .unwrap()
            .to_owned();
        must(
            &soak.root,
            &soak.home,
            &["dispatch", "show", "--plan", &plan],
        );
        let launched = must(
            &soak.root,
            &soak.home,
            &[
                "dispatch",
                "launch",
                "--project",
                id,
                "--actor",
                &actor,
                "--plan",
                &plan,
                "--role",
                "worker",
                "--name",
                "soakw",
            ],
        );
        // Launch asks its own task of the new worker; that task is the one
        // the loop closes over.
        let worker = id_in(&launched, "agent_");
        let task = id_in(&launched, "task_");
        runner_start_with(&soak.root, &soak.home, id, &agents.lead, "10", "");
        let asked = asked_id(&soak.root, id, &worker, &task);
        settled_ack_patient(&soak.root, id, &asked, Duration::from_secs(240));
        sampler.record_turn();
        // The launched worker commits like a turn would, then the loop
        // closes over it: report, review, promote, close.
        let seat = rows(&soak.root, id, "agents")
            .into_iter()
            .find(|row| row["id"] == worker)
            .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
            .expect("launched worker has a seat worktree");
        fs::write(seat.join("soak-dispatch.txt"), "soak dispatch work\n").unwrap();
        local_git(&seat, &["add", "soak-dispatch.txt"]);
        local_git(
            &seat,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-qm",
                "soak dispatch work",
            ],
        );
        local_git(
            &seat,
            &[
                "push",
                workspace.to_str().unwrap(),
                &seat_branch(id, "soakw"),
            ],
        );
        report_seat_tip(soak, id, &worker, &task, "soak dispatch report");
        let assigned = review_retry(
            &soak.root,
            &soak.home,
            &[
                "review",
                "assign",
                &task,
                "--project",
                id,
                "--actor",
                &actor,
                "--reviewer",
                &agents.rev,
            ],
        );
        review_retry(
            &soak.root,
            &soak.home,
            &[
                "review",
                "record",
                &task,
                "--project",
                id,
                "--actor",
                &format!("agent:{}", agents.rev),
                "--reviewer",
                &agents.rev,
                "--verdict",
                "PASS",
                "--request",
                &request_id(&assigned, &soak.root, id, &agents.rev, &task),
            ],
        );
        let main = local_git(&workspace, &["rev-parse", "main"]);
        must(
            &soak.root,
            &soak.home,
            &[
                "review",
                "promote",
                "--task",
                &task,
                "--project",
                id,
                "--actor",
                &actor,
                "--integration-ref",
                &format!("refs/heads/{}", seat_branch(id, "soakw")),
                "--expect-main",
                main.trim(),
            ],
        );
        must(
            &soak.root,
            &soak.home,
            &["task", "close", &task, "--actor", "human:test"],
        );
        let tip = local_git(&seat, &["rev-parse", "HEAD"]);
        assert_eq!(
            local_git(&workspace, &["rev-parse", "main"]).trim(),
            tip.trim()
        );
    }
}

fn maintenance(soak: &Soak, project: &str) -> String {
    let out = must(
        &soak.root,
        &soak.home,
        &[
            "maintenance",
            "--project",
            project,
            "--actor",
            "human:test",
            "--json",
        ],
    );
    for line in out.lines().filter(|line| !line.trim().is_empty()) {
        serde_json::from_str::<serde_json::Value>(line)
            .unwrap_or_else(|_| panic!("maintenance prints JSON lines: {out}"));
    }
    out
}

/// Seed stale artifacts, run maintenance, and prove the soak bounds hold on
/// the live system: the old telemetry row, the stale tmp entry and the stale
/// verify log go away, the fresh ones stay.
fn aged_bounds(soak: &Soak) {
    let dir = soak.root.join("dispatcher");
    fs::create_dir_all(&dir).unwrap();
    use std::io::Write;
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("telemetry.jsonl"))
        .unwrap()
        .write_all(
            "{\"attempt_id\":\"soak-old\",\"project_id\":\"p\",\"goal_id\":\"g\",\"task_id\":\"t\",\"recorded_at_ms\":1}\n"
                .as_bytes(),
        )
        .unwrap();
    // Only names wefton itself makes are ever swept.
    let stale_tmp = soak.root.join("tmp/wefton-integrate-soak-stale");
    fs::create_dir_all(&stale_tmp).unwrap();
    fs::write(stale_tmp.join("left.img"), b"stale").unwrap();
    let stale_log = soak.root.join("logs/verify/soak-old.log");
    fs::create_dir_all(stale_log.parent().unwrap()).unwrap();
    fs::write(&stale_log, b"stale").unwrap();
    // The sweep only removes verify logs a run record names: record this
    // one as the output of an old check.
    {
        use wefton_state_ports::store::InsertRecord;
        let mut services = compose(&soak.root);
        let state = services.state_inputs().unwrap();
        let store = state.state.project_store(PROJECT_A).unwrap();
        let mut evidence = std::collections::BTreeMap::new();
        evidence.insert(
            "name".to_string(),
            wefton_foundation::core_error::JsonValue::String("soak-old".into()),
        );
        evidence.insert(
            "logPath".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                stale_log.to_string_lossy().into_owned(),
            ),
        );
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "checks".to_string(),
            wefton_foundation::core_error::JsonValue::Array(vec![
                wefton_foundation::core_error::JsonValue::Object(evidence),
            ]),
        );
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "soak-aged-log".into(),
                    fields,
                },
            )
            .unwrap();
        close(&mut services);
    }
    let fresh_tmp = soak.root.join("tmp/checkimage-soak-fresh");
    fs::create_dir_all(&fresh_tmp).unwrap();
    for path in [&stale_tmp, &stale_log] {
        let aged = std::process::Command::new("touch")
            .args(["-d", "30 days ago"])
            .arg(path)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(aged.status.success(), "touch -d ages {path:?}");
    }
    maintenance(soak, PROJECT_A);
    let telemetry = fs::read_to_string(dir.join("telemetry.jsonl")).unwrap();
    assert!(!telemetry.contains("soak-old"), "{telemetry:?}");
    assert!(!stale_tmp.exists(), "stale tmp entry survives maintenance");
    assert!(!stale_log.exists(), "stale verify log survives maintenance");
    assert!(fresh_tmp.exists(), "fresh tmp entry pruned too early");
    fs::remove_dir_all(&fresh_tmp).unwrap();
}

/// Absolute latency and idle-rate bounds hold the user-visible and the
/// must-be-near-zero sides. Resource leaks are judged separately in
/// `soak_judge` (median growth plus peak bounds over the live samples).
const SOAK_STATUS_P50_MS: u64 = 10_000;
const SOAK_CREATE_P50_MS: u64 = 60_000;
fn check_soak_bounds(status_p50: u64, create_p50: u64, probe_failures: &[String]) -> Vec<String> {
    let mut violations = Vec::new();
    if status_p50 > SOAK_STATUS_P50_MS {
        violations.push(format!(
            "status p50 {status_p50} ms over {SOAK_STATUS_P50_MS} ms"
        ));
    }
    if create_p50 > SOAK_CREATE_P50_MS {
        violations.push(format!(
            "task-create p50 {create_p50} ms over {SOAK_CREATE_P50_MS} ms"
        ));
    }
    for failure in probe_failures {
        violations.push(format!(
            "a latency probe failed; a failure is not a latency: {failure}"
        ));
    }
    violations
}

/// settled_ack that respects the product's own backpressure: a turn held
/// on budget or quota names its retry time in the wake pauses, and the
/// soak waits for it (bounded) instead of failing on correct backpressure.
/// A hold the product never lifts still fails, with settled_ack's
/// diagnostics.
fn settled_ack_patient(root: &Path, project: &str, asked: &str, timeout: Duration) {
    settled(
        root,
        project,
        std::slice::from_ref(&asked.to_owned()),
        timeout,
    );
    let start = std::time::Instant::now();
    let mut extra = Duration::ZERO;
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
        if start.elapsed() >= timeout + extra {
            if extra.is_zero()
                && let Some(wait) = documented_hold_wait(root, project, asked)
            {
                extra = wait.min(Duration::from_secs(600));
                eprintln!("soak: ask {asked} held, waiting {extra:?} more");
                continue;
            }
            panic!(
                "ask {asked} never acknowledged in {project}: {}\n{}",
                stall_dump(root, project, std::slice::from_ref(&asked.to_owned())),
                stuck_diagnostic(root, project),
            );
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// How much longer the product itself says a held ask needs: the wake
/// pauses carry the cause and the retry time for the message.
fn documented_hold_wait(root: &Path, project: &str, asked: &str) -> Option<Duration> {
    let row = rows(root, project, "runner-wake-pauses")
        .into_iter()
        .find(|row| row["id"] == asked)?;
    let cause = row["fields"]["cause"].as_str().unwrap_or("");
    if !(cause.contains("budget")
        || cause.contains("Budget")
        || cause.contains("quota")
        || cause.contains("Quota"))
    {
        return None;
    }
    let at: u64 = row["fields"]["retry_after_ms"].as_str()?.parse().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    (at > now).then(|| Duration::from_millis(at - now) + Duration::from_secs(120))
}

fn summarize(soak: &Soak, reference_work_ns: u64) {
    let lines = sampler::read_lines(&soak.metrics);
    assert!(!lines.is_empty(), "the sampler wrote no lines");
    let (status_p50, status_max, create_p50, create_max) = sampler::latency_summary(&lines);
    let probe_failures: Vec<String> = lines
        .iter()
        .filter(|line| line.get("status_ms").is_some())
        .flat_map(|line| {
            let nth = line["nth"].as_u64().unwrap_or(0);
            [
                (
                    "status",
                    line.get("status_ok").and_then(|ok| ok.as_bool()),
                    line.get("status_err").and_then(|err| err.as_str()),
                ),
                (
                    "task-create",
                    line.get("task_create_ok").and_then(|ok| ok.as_bool()),
                    line.get("task_create_err").and_then(|err| err.as_str()),
                ),
            ]
            .into_iter()
            .filter(|(_, ok, _)| *ok == Some(false))
            .map(move |(name, _, err)| {
                format!("sample {nth} {name} failed: {}", err.unwrap_or("no stderr"))
            })
        })
        .collect();
    use super::soak_judge::{IDLE_WARMUP_MS, idle_cpu_percent, idle_violation, judge};
    let idle = idle_cpu_percent(&lines, IDLE_WARMUP_MS, reference_work_ns);
    // The short form runs in the ordinary set, beside hundreds of other
    // tests: a process can end between being listed and being read, and
    // CPU time follows the load of the machine. Up to two such samples are
    // left out; the calibrated CPU bound and the growth of every
    // resource is judged as in the long form, which judges all strictly.
    let unread = |line: &serde_json::Value| {
        line["processes"]
            .as_array()
            .is_some_and(|all| all.iter().any(|one| one["fds"].is_null()))
    };
    let left_out = lines.iter().filter(|line| unread(line)).count();
    let mut violations = if full() || left_out == 0 || left_out > 2 {
        judge(&lines)
    } else {
        judge(
            &lines
                .iter()
                .filter(|line| !unread(line))
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    violations.extend(check_soak_bounds(status_p50, create_p50, &probe_failures));
    violations.extend(idle_violation(idle));
    eprintln!(
        "soak: {} samples, status p50/max {status_p50}/{status_max} ms, task-create p50/max {create_p50}/{create_max} ms, idle CPU {idle:?}% of one core",
        lines.len(),
    );
    if !violations.is_empty() {
        // Who grew: every sample with its processes, so a red run names the
        // process instead of a sum.
        for line in &lines {
            let rows: Vec<String> = line["processes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| {
                    format!(
                        "{}:{} fds={} cpu={}",
                        row["name"].as_str().unwrap_or("?"),
                        row["pid"],
                        row["fds"],
                        row["cpu_ms"]
                    )
                })
                .collect();
            eprintln!(
                "soak sample turns={} idle={} {}",
                line["turns"],
                line["idle"],
                rows.join(", ")
            );
        }
    }
    assert!(violations.is_empty(), "soak bounds red: {violations:?}");
}

#[test]
fn soak_latency_bounds_hold() {
    // The latency side keeps its own checker; the leak side moved to
    // `soak_judge` with invented lines there.
    let violations = check_soak_bounds(100, 200, &[]);
    assert!(
        violations.is_empty(),
        "a flat run stays green: {violations:?}"
    );
    let violations = check_soak_bounds(100_000, 200, &[]);
    assert!(
        violations.iter().any(|hit| hit.contains("status p50")),
        "a slow status trips: {violations:?}"
    );
}

#[test]
fn real_iso_soak_hang_holds_until_question() {
    let mut soak = setup();
    soak.metrics = soak.person.join("soak-hang-metrics.jsonl");
    runner_start_with(
        &soak.root,
        &soak.home,
        PROJECT_A,
        &soak.agents_a.lead,
        turn_interval(),
        "",
    );
    let sampler = sampler::Sampler::start(
        &soak.root,
        &soak.home,
        &soak.metrics,
        PROJECT_A,
        &[PROJECT_A],
    );
    turn_task(&soak, &sampler, PROJECT_A, &soak.agents_a, 2, "hang");
    sampler.finish();
}

#[test]
fn real_iso_soak_rehearsal() {
    let reference_work_ns = sampler::cpu_work_ns().expect("baseline CPU work");
    eprintln!("soak wefton program {}", env!("CARGO_BIN_EXE_wefton"));
    let mut soak = setup();
    soak.metrics = soak.person.join("soak-metrics.jsonl");
    // Volume on the CLI with the runners stopped. Its rework notices are
    // stale by design (the rework already happened on the CLI), so they
    // are triaged before the runners start: left queued, the runner would
    // try to serve one as a turn and wedge the agent on it.
    volume_phase(&soak);
    for id in [PROJECT_A, PROJECT_B] {
        withdraw_all(&soak.root, &soak.home, id, "human:test");
    }
    for (project, agents) in [("a", &soak.agents_a), ("b", &soak.agents_b)] {
        let id = if project == "a" { PROJECT_A } else { PROJECT_B };
        // A foreground round with nothing to do must be a quick no-op.
        must(
            &soak.root,
            &soak.home,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                id,
                "--actor",
                &format!("agent:{}", agents.lead),
            ],
        );
        let report = maintenance(&soak, id);
        assert!(report.contains("audit_segments"), "{report}");
    }
    // Turns with the runners up, then stopped and started again.
    for (project, agents) in [("a", &soak.agents_a), ("b", &soak.agents_b)] {
        runner_start_with(
            &soak.root,
            &soak.home,
            if project == "a" { PROJECT_A } else { PROJECT_B },
            &agents.lead,
            turn_interval(),
            "",
        );
    }
    // The sampler watches both runners for liveness; the rehearsal stops
    // it before stopping them, so teardown samples never judge.
    let sampler = sampler::Sampler::start(
        &soak.root,
        &soak.home,
        &soak.metrics,
        PROJECT_A,
        &[PROJECT_A, PROJECT_B],
    );
    turn_phase(&soak, &sampler);
    for (project, agents) in [("a", &soak.agents_a), ("b", &soak.agents_b)] {
        let id = if project == "a" { PROJECT_A } else { PROJECT_B };
        runner_stop(&soak.root, &soak.home, id, &agents.lead);
        runner_start_with(&soak.root, &soak.home, id, &agents.lead, "10", "");
    }
    if full() {
        for _ in 0..dispatch_tasks() {
            dispatch_phase(&soak, &sampler);
        }
    }
    for project in ["a", "b"] {
        maintenance(&soak, if project == "a" { PROJECT_A } else { PROJECT_B });
    }
    aged_bounds(&soak);
    // Idle with the runners up and nothing to do.
    sampler.set_idle(true);
    std::thread::sleep(Duration::from_secs(idle_secs()));
    sampler.set_idle(false);
    // The sampler stops before the runners: samples come from the living
    // runner only, and teardown silence is never judged.
    sampler.finish();
    for (project, agents) in [("a", &soak.agents_a), ("b", &soak.agents_b)] {
        runner_stop(
            &soak.root,
            &soak.home,
            if project == "a" { PROJECT_A } else { PROJECT_B },
            &agents.lead,
        );
    }
    // Nothing queued, nothing running, nothing unintended left.
    for id in [PROJECT_A, PROJECT_B] {
        withdraw_all(&soak.root, &soak.home, id, "human:soak");
        let left = queued_ids(&soak.root, id);
        assert!(left.is_empty(), "queued left in {id}: {left:?}");
    }
    assert_no_wefton_left(&soak.root);
    summarize(&soak, reference_work_ns);
    // Fresh sweepables are meant to stay until their window; stale ones are not.
    let now = std::time::SystemTime::now();
    let mut stale = Vec::new();
    for dir in ["tmp", "logs/verify"] {
        let Ok(entries) = fs::read_dir(soak.root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|mtime| {
                    now.duration_since(mtime).unwrap_or_default() > Duration::from_secs(15 * 86_400)
                });
            if old {
                stale.push(entry.path());
            }
        }
    }
    assert!(stale.is_empty(), "stale sweepable files left: {stale:?}");
}
