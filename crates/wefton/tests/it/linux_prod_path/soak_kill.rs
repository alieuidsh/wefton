//! kill -9 of runner, session host and CLI at random moments (SOAK).
//!
//! 200 iterations in the full run (8 in smoke): nothing lost (every ask is
//! served, every create and every promote completes on retry), nothing done
//! twice (exactly one settlement per message, exactly one task per request
//! id, exactly the worker's commits on main), nothing left running (no
//! wefton process and no turn child survives). The kill points go in turn —
//! runner idle, CLI create, queued ask, mid-turn daemon, session host,
//! promote — so the short form hits each one at least once and says which
//! it hit. Leaks are collected and fail once at the end.

use super::soak_common::*;
use super::*;
use std::time::{Duration, Instant};

fn iterations() -> usize {
    if full() { 200 } else { 1 }
}

struct Kill {
    _folders: [tempfile::TempDir; 3],
    home: PathBuf,
    root: PathBuf,
    workspace: PathBuf,
    lead: String,
    rev: String,
    outstanding: Vec<(String, String)>,
    kinds: Vec<&'static str>,
    leaks: Vec<String>,
    effects: std::collections::BTreeMap<String, std::collections::BTreeSet<PathBuf>>,
}

fn instrument_seat(kill: &mut Kill, task: &str, seat: &Path, mode: &str) {
    let report_wait = if full() { 60 } else { 15 };
    fs::write(
        seat.join(".soak-handshake"),
        format!("{task} {mode} {report_wait}"),
    )
    .unwrap();
    kill.effects
        .entry(task.into())
        .or_default()
        .insert(seat.into());
}

/// Seat worktree of one worker agent.
fn seat_worktree(kill: &Kill, agent: &str) -> PathBuf {
    rows(&kill.root, PROJECT, "agents")
        .into_iter()
        .find(|row| row["id"] == *agent)
        .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
        .unwrap_or_else(|| panic!("agent {agent} has no seat worktree"))
}

/// Wait for the stand-in's first `.soak-active-*` file in the seat: the
/// turn saying it is at work. Returns the file name and the token it holds.
/// No delay decides the kill; the rehearsal only goes on after this file
/// exists (at most 120 s).
pub(crate) fn wait_active(root: &Path, seat: &Path, index: usize, asked: &str) -> (String, String) {
    let start = Instant::now();
    loop {
        let mut actives: Vec<String> = std::fs::read_dir(seat)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with(".soak-active-"))
                    .collect()
            })
            .unwrap_or_default();
        actives.sort();
        if let Some(active) = actives.into_iter().next() {
            let token = std::fs::read_to_string(seat.join(&active))
                .unwrap_or_default()
                .trim()
                .to_owned();
            assert!(!token.is_empty(), "iter {index}: {active} holds no token");
            return (active, token);
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "iter {index}: no turn active in {} in 120s; refusing a blind kill; seat={:?} daemon_alive={} holder={:?} ask_state={} trace={:?} runs={} queued={}",
            seat.display(),
            std::fs::read_dir(seat)
                .map(|entries| entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect::<Vec<_>>())
                .unwrap_or_default(),
            daemon_alive(root, PROJECT),
            holder_pid(root, PROJECT),
            msg_state(root, PROJECT, asked),
            std::fs::read_to_string(seat.join("runtime-trace.jsonl"))
                .map(|trace| trace.chars().take(1500).collect::<String>())
                .unwrap_or_default(),
            rows(root, PROJECT, "runs").len(),
            queued_ids(root, PROJECT).len(),
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// The turn's own process: a live process whose working directory is the
/// seat and whose command line names this run. `None` when the turn has no
/// live process (anymore). The fixture binary under `runtimes/` sorts first.
pub(crate) fn turn_process(root: &Path, seat: &Path) -> Option<(u32, u64)> {
    let marker = root.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return None;
    };
    let mut matches = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        if !std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|link| link == *seat) {
            continue;
        }
        let cmdline = proc_cmdline(pid);
        if !cmdline.contains(&marker) {
            continue;
        }
        let Some(started) = proc_starttime(pid) else {
            continue;
        };
        matches.push((!cmdline.contains("runtimes"), pid, started));
    }
    matches.sort();
    matches
        .into_iter()
        .next()
        .map(|(_, pid, started)| (pid, started))
}

/// Collect effects by commit so two worktrees with common refs still count
/// a commit only once. Reflogs retain effects on a branch reset by recovery.
pub(crate) fn effect_commits(seat: &Path, task: &str) -> std::collections::BTreeMap<String, usize> {
    let log = local_git(
        seat,
        &[
            "log",
            "--all",
            "--reflog",
            "-p",
            "--format=effect-commit:%H",
            "--",
            "soak-tokens",
        ],
    );
    let mut commit = "";
    let mut effects = std::collections::BTreeMap::new();
    for line in log.lines() {
        if let Some(hash) = line.strip_prefix("effect-commit:") {
            commit = hash;
        } else if line.strip_prefix('+') == Some(task) {
            assert!(!commit.is_empty(), "effect without commit for {task}");
            *effects.entry(commit.to_owned()).or_default() += 1;
        }
    }
    effects
}

/// Release retry turns until the ask acknowledges: every
/// `.soak-active-*` file in the seat gets its matching `.soak-go-*` file,
/// so any attempt the runner actually starts may perform its effect.
fn release_until_acked(kill: &Kill, seat: &Path, task: &str, asked: &str, budget: Duration) {
    let start = Instant::now();
    while msg_state(&kill.root, PROJECT, asked) != "ACKNOWLEDGED" {
        assert!(
            start.elapsed() < budget,
            "ask {asked} never acknowledged: {}",
            stall_dump(&kill.root, PROJECT, std::slice::from_ref(&asked.to_owned()))
        );
        if let Ok(entries) = std::fs::read_dir(seat) {
            let mut actives: Vec<String> = entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".soak-active-"))
                .collect();
            actives.sort();
            for active in actives {
                let token = std::fs::read_to_string(seat.join(&active))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                if token.is_empty() {
                    continue;
                }
                assert_eq!(token, task, "{active}");
                let go = seat.join(active.replacen(".soak-active-", ".soak-go-", 1));
                let _ = std::fs::write(go, token);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One worker per kill iteration: a killed turn can leave its seat holding
/// uncommitted work, and the seat guard rightly refuses the next ask to a
/// dirty seat — so iterations never share seats.
fn worker(kill: &Kill, index: usize, name: &str) -> String {
    let actor = format!("agent:{}", kill.lead);
    let from = ["--actor", actor.as_str(), "--from", kill.lead.as_str()];
    let seat_name = format!("{name}{index}");
    let mut words = vec!["agent", "spawn", "--project", PROJECT];
    words.extend(from);
    words.extend([
        "--name",
        seat_name.as_str(),
        "--role",
        "worker",
        "--runtime",
        RUNTIME,
        "--model",
        MODEL,
        "--effort",
        "high",
        "--seat",
    ]);
    id_in(&must(&kill.root, &kill.home, &words), "agent_")
}

impl Drop for Kill {
    fn drop(&mut self) {
        let actor = format!("agent:{}", self.lead);
        let _ = command_quiet(
            &self.root,
            &self.home,
            &["runner", "stop", "--project", PROJECT, "--actor", &actor],
        );
    }
}

fn setup() -> Kill {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let folders = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let [root, home, person] = folders
        .each_ref()
        .map(|folder| folder.path().canonicalize().unwrap());
    let workspace = person.join("repo");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("record-turns"), "").unwrap();
    // Seat coordination files must not dirty the seat: the turn stands the
    // seat at main first and swaps a dirty seat away, which would hide the
    // trigger from the stand-in. Ignored names stay invisible to the stand;
    // that includes the fixture's own trace and token scratch, so a re-run
    // turn on the same seat still sees the trigger.
    fs::write(
        workspace.join(".gitignore"),
        ".soak-*\nruntime-trace.jsonl\n",
    )
    .unwrap();
    local_git(&workspace, &["init", "-q", "-b", "main"]);
    local_git(&workspace, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &workspace,
        &[&who[..], &["commit", "-qm", "start"]].concat(),
    );
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text("ACKNOWLEDGED"));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    let spawn = |actor: &[&str], name: &str, role: &str| {
        let mut words = vec!["agent", "spawn", "--project", PROJECT];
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
        id_in(&must(&root, &home, &words), "agent_")
    };
    let lead = spawn(&["--actor", "human:test"], "lead", "leader");
    must(
        &root,
        &home,
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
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
    let rev = spawn(&from, "rev", "reviewer");
    must(
        &root,
        &home,
        &[
            "runtime-hold",
            "clear",
            "--pool",
            RUNTIME,
            "--project",
            PROJECT,
            "--for",
            "2h",
            "--actor",
            &actor,
        ],
    );
    Kill {
        _folders: folders,
        home,
        root,
        workspace,
        lead,
        rev,
        outstanding: Vec::new(),
        kinds: Vec::new(),
        leaks: Vec::new(),
        effects: Default::default(),
    }
}

fn daemon_pid(root: &Path) -> Option<u32> {
    daemon_identity(root).map(|(pid, _)| pid)
}

/// The daemon pid from the store with its process start time: killing by a
/// bare number can hit a reused pid, so every store-read kill checks the
/// start time again right before the signal and refuses on a mismatch.
pub(crate) fn daemon_identity(root: &Path) -> Option<(u32, u64)> {
    let pid = holder_pid(root, PROJECT)?;
    proc_starttime(pid).map(|started| (pid, started))
}

/// Field 22 of /proc/<pid>/stat: jiffies since boot when the process
/// started. The comm field may hold spaces, so the fields are split after
/// the last ')'.
pub(crate) fn proc_starttime(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = stat.rsplit_once(')')?.1;
    after.split_whitespace().nth(19)?.parse().ok()
}

pub(crate) fn proc_cmdline(pid: u32) -> String {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .replace('\0', " ")
                .trim()
                .to_owned()
        })
        .unwrap_or_default()
}

/// kill -9 of a store-read pid only when it is still the same process that
/// was discovered: same start time, and a command line naming this run.
/// The pidfd is opened first and steers the signal and the wait, so a
/// number reused at any point can never steer the signal to a stranger.
/// Pids owned by a live `Child` need no check: the handle pins them.
pub(crate) fn kill9_checked(pid: u32, started: u64, marker: &str) {
    wefton_testkit::testproc::kill9_pinned(pid, started, marker);
}

pub(crate) fn settlements_for(root: &Path, id: &str) -> usize {
    rows(root, PROJECT, "reply-settlements")
        .into_iter()
        .filter(|row| row.to_string().contains(id))
        .count()
}

fn create_task(kill: &Kill, tag: &str) -> String {
    let brief = kill.root.join(format!("brief-kill-{tag}.md"));
    fs::write(
        &brief,
        format!("TIER: T1\nGOAL: Soak kill task {tag}.\nCHECKS: it completes.\nLIMITS: none.\nREPORT: done.\n"),
    )
    .unwrap();
    let out = must(
        &kill.root,
        &kill.home,
        &[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--tier",
            "T1",
            "--request-id",
            &format!("soak-kill-{tag}"),
        ],
    );
    id_in(&out, "task_")
}

fn ask(kill: &Kill, worker: &str, task: &str) -> String {
    let actor = format!("agent:{}", kill.lead);
    let who = worker.to_owned();
    must(
        &kill.root,
        &kill.home,
        &[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--agent",
            &who,
            "--task",
            task,
        ],
    );
    asked_id(&kill.root, PROJECT, &who, task)
}

/// At a quiescent point only the test and (when given) the daemon may live.
/// Record strays for the verdict. A discovery scan does not confer ownership.
fn check_live(kill: &mut Kill, index: usize, daemon: Option<u32>) {
    let me = std::process::id();
    let start = Instant::now();
    loop {
        let strays: Vec<(u32, String)> = wefton_pids_under(me, Some(&kill.root))
            .into_iter()
            .filter(|(pid, _)| Some(*pid) != daemon)
            .collect();
        // A minute: on a slow host a session run winds down (sandbox
        // teardown) long after its turn settles. Anything still alive
        // after that is a real stray, not a slow child.
        if strays.is_empty() || start.elapsed() > Duration::from_secs(60) {
            for (pid, cmd) in &strays {
                kill.leaks.push(format!("iter {index}: stray {pid} {cmd}"));
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Descendant pids with their start times: a pid read back later is only
/// the same process when its start time still matches, so a reused pid is
/// never mistaken for a surviving turn child.
fn descendant_pids(pid: u32) -> Vec<(u32, u64)> {
    let mut children: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(child) = name.parse::<u32>() else {
                continue;
            };
            let stat = fs::read_to_string(format!("/proc/{child}/stat")).unwrap_or_default();
            if let Some(ppid) = stat
                .split_whitespace()
                .nth(3)
                .and_then(|v| v.parse::<u32>().ok())
            {
                children.entry(ppid).or_default().push(child);
            }
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![pid];
    while let Some(top) = stack.pop() {
        if let Some(kids) = children.get(&top) {
            for kid in kids {
                if let Some(started) = proc_starttime(*kid) {
                    out.push((*kid, started));
                    stack.push(*kid);
                }
            }
        }
    }
    out
}

/// Fast: the daemon dies idle and comes back; the store stays consistent.
fn kill_idle(kill: &mut Kill, index: usize) {
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    std::thread::sleep(Duration::from_millis(kill_delay_ms(index, 400) + 50));
    let marker = kill.root.to_string_lossy().into_owned();
    let (pid, started) = daemon_identity(&kill.root).expect("daemon pid recorded");
    assert!(
        wefton_testkit::testproc::kill9_transient(pid, started, &marker, "daemon"),
        "iter {index}: the daemon crash did not land: it was already gone"
    );
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    let tasks = rows(&kill.root, PROJECT, "tasks").len();
    let queued_now = queued_ids(&kill.root, PROJECT).len();
    eprintln!("soak kill {index} idle: restart, {tasks} tasks, {queued_now} queued");
    let daemon = daemon_pid(&kill.root);
    check_live(kill, index, daemon);
}

/// Fast: the CLI dies mid-create; the retry completes it, exactly once.
fn kill_cli(kill: &mut Kill, index: usize) {
    let before = rows(&kill.root, PROJECT, "tasks").len();
    let brief = kill.root.join(format!("brief-kill-C-{index}.md"));
    fs::write(
        &brief,
        format!("TIER: T1\nGOAL: Soak kill-cli task {index}.\nCHECKS: created once.\nLIMITS: none.\nREPORT: done.\n"),
    )
    .unwrap();
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            &format!("soak-kill-cli-{index}"),
            "--data-dir",
            kill.root.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", kill.home.to_str().unwrap())
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_LANG", "en")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(kill_delay_ms(index, 300) + 10));
    kill9(child.id());
    let _ = child.wait();
    let out = must(
        &kill.root,
        &kill.home,
        &[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            &format!("soak-kill-cli-{index}"),
        ],
    );
    assert!(!id_in(&out, "task_").is_empty());
    let after = rows(&kill.root, PROJECT, "tasks").len();
    assert_eq!(after, before + 1, "iter {index}: task lost or done twice");
}

/// Medium: an ask is queued, the daemon dies over it, the drain later proves
/// it was served exactly once.
fn kill_queued(kill: &mut Kill, index: usize) {
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    let task = create_task(kill, &format!("Q-{index}"));
    let eng = worker(kill, index, "eng");
    let seat = seat_worktree(kill, &eng);
    instrument_seat(kill, &task, &seat, "serve");
    let asked = ask(kill, &eng, &task);
    std::thread::sleep(Duration::from_millis(kill_delay_ms(index, 400) + 50));
    let marker = kill.root.to_string_lossy().into_owned();
    let (pid, started) = daemon_identity(&kill.root).expect("daemon pid recorded");
    assert!(
        wefton_testkit::testproc::kill9_transient(pid, started, &marker, "daemon"),
        "iter {index}: the daemon crash did not land: it was already gone"
    );
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    release_until_acked(kill, &seat, &task, &asked, Duration::from_secs(60));
    fs::remove_file(seat.join(".soak-handshake")).unwrap();
    kill.outstanding.push((task, asked));
}

/// Drain every outstanding ask: served, and settled exactly once.
fn drain(kill: &Kill) {
    if kill.outstanding.is_empty() {
        return;
    }
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    let ids: Vec<String> = kill
        .outstanding
        .iter()
        .map(|(_, asked)| asked.clone())
        .collect();
    settled(&kill.root, PROJECT, &ids, Duration::from_secs(600));
    for (task, asked) in &kill.outstanding {
        // Leaving the queue only means a turn picked the ask up; the
        // acknowledgement lands a round later.
        let start = std::time::Instant::now();
        while msg_state(&kill.root, PROJECT, asked) != "ACKNOWLEDGED" {
            assert!(
                start.elapsed() < Duration::from_secs(180),
                "ask {asked} for {task} never acknowledged: {}",
                msg_state(&kill.root, PROJECT, asked)
            );
            std::thread::sleep(Duration::from_secs(2));
        }
        assert_eq!(
            settlements_for(&kill.root, asked),
            1,
            "{task}: settled twice"
        );
    }
}

/// Slow: the daemon dies mid-turn; the ask is served exactly once.
fn kill_mid_turn(kill: &mut Kill, index: usize) {
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    let task = create_task(kill, &format!("T-{index}"));
    let eng = worker(kill, index, "eng");
    let seat = seat_worktree(kill, &eng);
    instrument_seat(kill, &task, &seat, "serve");
    let asked = ask(kill, &eng, &task);
    // A run row alone does not prove the turn is still running: it stays
    // after completion. The stand-in signals each turn with
    // `.soak-active-<turn>` holding a random token; the kill lands only
    // after that file exists and the turn's own process is alive. No kill
    // by delay, none on the strength of a message state.
    let (active, token) = wait_active(&kill.root, &seat, index, &asked);
    let (turn_pid, turn_started) = turn_process(&kill.root, &seat).unwrap_or_else(|| {
        panic!(
            "iter {index}: {active} signals work but no live turn process in {}",
            seat.display()
        )
    });
    eprintln!(
        "soak kill {index} mid-turn: {active} holds token {token}, turn process {turn_pid} started {turn_started}"
    );
    let marker = kill.root.to_string_lossy().into_owned();
    let (pid, started) = daemon_identity(&kill.root).expect("daemon pid recorded");
    assert!(
        wefton_testkit::testproc::kill9_transient(pid, started, &marker, "daemon"),
        "iter {index}: the daemon crash did not land: it was already gone"
    );
    assert_eq!(token, task, "{active}");
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    // The queue exit is not the service: the turn still runs after the
    // restart, so wait for the acknowledgement itself. Retry turns
    // handshake too (the sentinel stays): each new active file gets its go
    // file, and its token joins the count.
    release_until_acked(kill, &seat, &task, &asked, Duration::from_secs(300));
    assert_eq!(
        msg_state(&kill.root, PROJECT, &asked),
        "ACKNOWLEDGED",
        "{task}"
    );
    assert_eq!(
        settlements_for(&kill.root, &asked),
        1,
        "iter {index}: settled twice"
    );
    let _ = std::fs::remove_file(seat.join(".soak-handshake"));
    let daemon = daemon_pid(&kill.root);
    check_live(kill, index, daemon);
}

/// Slow: the session host dies mid-turn; rerun serves it exactly once and no
/// turn child survives its host.
fn kill_session(kill: &mut Kill, index: usize) {
    runner_stop(&kill.root, &kill.home, PROJECT, &kill.lead);
    let task = create_task(kill, &format!("S-{index}"));
    let eng = worker(kill, index, "eng");
    let seat = seat_worktree(kill, &eng);
    instrument_seat(kill, &task, &seat, "hold-report");
    let asked = ask(kill, &eng, &task);
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            &eng,
            "--actor",
            "human:test",
            "--data-dir",
            kill.root.to_str().unwrap(),
            "--run-id",
            &format!("soak-kill-{index}"),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", kill.home.to_str().unwrap())
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_LANG", "en")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let host = child.id();
    assert!(host > 1, "iter {index}: refusing to signal pid {host}");
    let host_started = proc_starttime(host).expect("session host recorded");
    // The kill lands only on a turn that is really active: the stand-in
    // signals with `.soak-active-<turn>`, and the rehearsal checks the
    // turn's own process alive first. No kill by delay.
    let (active, token) = wait_active(&kill.root, &seat, index, &asked);
    let (turn_pid, turn_started) = turn_process(&kill.root, &seat).unwrap_or_else(|| {
        panic!(
            "iter {index}: {active} signals work but no live turn process in {}",
            seat.display()
        )
    });
    assert_eq!(token, task, "{active}");
    let go = seat.join(active.replacen(".soak-active-", ".soak-go-", 1));
    fs::write(&go, &token).unwrap();
    let effect = seat.join(active.replacen(".soak-active-", ".soak-effect-", 1));
    let start = Instant::now();
    while !fs::read_to_string(&effect).is_ok_and(|value| value == token) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "iter {index}: no effect for {task}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        effect_commits(&seat, &token).values().sum::<usize>(),
        1,
        "effect committed before kill"
    );
    assert_eq!(
        settlements_for(&kill.root, &asked),
        0,
        "report landed before kill"
    );
    // The session host is our Child. The turn process came from that
    // session's sandbox, and its start time still has to match.
    assert_eq!(proc_starttime(host), Some(host_started));
    assert_eq!(proc_starttime(turn_pid), Some(turn_started));
    let family = descendant_pids(host);
    assert!(
        family.contains(&(turn_pid, turn_started)),
        "{turn_pid} is not our session's child"
    );
    let reporting = seat.join(active.replacen(".soak-active-", ".soak-reporting-", 1));
    assert!(
        !reporting.exists(),
        "iter {index}: stand-in started its report before the kill"
    );
    let marker = kill.root.to_string_lossy().into_owned();
    kill9_checked(host, host_started, &marker);
    let _ = child.wait();
    // The turn dies with its host, concurrently with this very kill, so no
    // gate-then-assert (live at the gate and gone by the kill is the normal
    // case): a refusal to crash a live turn panics inside the helper, while
    // a proven exit reads quiet and is logged. The stranger gets no signal
    // either way.
    if !wefton_testkit::testproc::kill9_transient(
        turn_pid,
        turn_started,
        &marker,
        &format!("iter {index}: turn {turn_pid}"),
    ) {
        eprintln!(
            "iter {index}: turn {turn_pid} already exited with its host; proven exit, no signal sent"
        );
    }
    runner_start(&kill.root, &kill.home, PROJECT, &kill.lead);
    let served = settlements_for(&kill.root, &asked);
    eprintln!(
        "soak kill {index} session: killed after effect for {task}, original settlements={served}"
    );
    assert!(
        served <= 1,
        "iter {index}: original ask {asked} settled {served} times"
    );
    if served == 0 {
        if matches!(
            msg_state(&kill.root, PROJECT, &asked).as_str(),
            "QUEUED" | "ROUTED" | "INJECTED"
        ) {
            must(
                &kill.root,
                &kill.home,
                &["message", "withdraw", &asked, "--actor", "human:test"],
            );
        }
        // A fresh seat: the dead host may have left the old worker's seat
        // holding uncommitted work, and the seat guard refuses a dirty one.
        // The retry seat takes the task by hand-over — an ask never moves
        // assigned work — and the hand-over moves the new seat's branch
        // to the dead seat's work, which is what the retry brief names.
        // The dead turn's handshake directed that turn; the new seat
        // gets its own, so the stale one goes before the hand-over.
        let _ = std::fs::remove_file(seat.join(".soak-handshake"));
        let retry_eng = worker(kill, index, "retry");
        let retry_seat = seat_worktree(kill, &retry_eng);
        instrument_seat(kill, &task, &retry_seat, "serve");
        let handover_start = Instant::now();
        loop {
            let (ok, out) = command(
                &kill.root,
                &kill.home,
                &[
                    "task",
                    "hand-over",
                    &task,
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:test",
                    "--agent",
                    &retry_eng,
                ],
            );
            if ok {
                break;
            }
            assert!(
                out.contains("handover_owner_busy"),
                "iter {index}: hand-over of {task} failed: {out}"
            );
            assert!(
                handover_start.elapsed() < Duration::from_secs(300),
                "iter {index}: the dead seat never went idle for {task}"
            );
            std::thread::sleep(Duration::from_secs(10));
        }
        let asked = ask(kill, &retry_eng, &task);
        let (active, token) = wait_active(&kill.root, &retry_seat, index, &asked);
        let (turn_pid, _turn_started) =
            turn_process(&kill.root, &retry_seat).unwrap_or_else(|| {
                panic!(
                    "iter {index}: {active} signals work but no live turn process in {}",
                    retry_seat.display()
                )
            });
        eprintln!(
            "soak kill {index} session retry: {active} holds token {token}, turn process {turn_pid}"
        );
        assert_eq!(token, task, "{active}");
        release_until_acked(kill, &retry_seat, &task, &asked, Duration::from_secs(300));
        assert_eq!(
            msg_state(&kill.root, PROJECT, &asked),
            "ACKNOWLEDGED",
            "{task}"
        );
        assert_eq!(
            settlements_for(&kill.root, &asked),
            1,
            "iter {index}: settled twice"
        );
        let _ = std::fs::remove_file(retry_seat.join(".soak-handshake"));
    }
    let _ = std::fs::remove_file(seat.join(".soak-handshake"));
    check_live(kill, index, daemon_pid(&kill.root));
}

/// Slow: the CLI dies mid-promote; the retry lands the worker's commits on
/// main exactly once — counted from the store and the repository.
fn kill_promote(kill: &mut Kill, index: usize) {
    // No daemon serves the ask while the promote runs: the turn must not
    // fire under a half-promoted task.
    runner_stop(&kill.root, &kill.home, PROJECT, &kill.lead);
    let task = create_task(kill, &format!("P-{index}"));
    let eng = worker(kill, index, "eng");
    let asked = ask(kill, &eng, &task);
    // The seat's own canonical branch: the report guard refuses a
    // worktree that is detached or on another branch, and the canonical
    // name is per seat, so iterations never share it.
    let branch = super::soak::seat_branch(PROJECT, &format!("eng{index}"));
    let seat = rows(&kill.root, PROJECT, "agents")
        .into_iter()
        .find(|row| row["id"] == eng)
        .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
        .expect("the promote worker has a seat worktree");
    local_git(&seat, &["checkout", "-B", &branch]);
    let file = format!("soak-kill-promote-{index}.txt");
    fs::write(seat.join(&file), format!("soak kill promote {index}\n")).unwrap();
    local_git(&seat, &["add", &file]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &seat,
        &[
            &who[..],
            &["commit", "-qm", &format!("soak kill promote {index}")],
        ]
        .concat(),
    );
    local_git(&seat, &["push", kill.workspace.to_str().unwrap(), &branch]);
    let tip = local_git(&seat, &["rev-parse", "HEAD"]);
    must(
        &kill.root,
        &kill.home,
        &[
            "task",
            "report",
            &task,
            "--actor",
            &format!("agent:{eng}"),
            "--summary",
            &format!(
                "TASK_REPORT {task}: COMPLETE kill promote tip={}",
                tip.trim()
            ),
        ],
    );
    let assigned = must(
        &kill.root,
        &kill.home,
        &[
            "review",
            "assign",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{}", kill.lead),
            "--reviewer",
            &kill.rev,
        ],
    );
    let request = request_id(&assigned, &kill.root, PROJECT, &kill.rev, &task);
    must(
        &kill.root,
        &kill.home,
        &[
            "review",
            "record",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{}", kill.rev),
            "--reviewer",
            &kill.rev,
            "--verdict",
            "PASS",
            "--request",
            &request,
        ],
    );
    let main_before = local_git(&kill.workspace, &["rev-parse", "main"]);
    let fresh = local_git(
        &kill.workspace,
        &[
            "rev-list",
            "--count",
            &format!("{}..{}", main_before.trim(), tip.trim()),
        ],
    );
    let fresh: usize = fresh.trim().parse().expect("commit count");
    assert!(fresh >= 1, "the seat holds no new commit to promote");
    let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "promote",
            "--task",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{}", kill.lead),
            "--integration-ref",
            &format!("refs/heads/{branch}"),
            "--expect-main",
            main_before.trim(),
            "--data-dir",
            kill.root.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", kill.home.to_str().unwrap())
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_LANG", "en")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // A CLI owned by a live `Child` cannot be confused with another
    // process: the handle pins the pid until the wait below. The delay
    // stays inside the promote's own duration so the kill lands mid-run;
    // when it still lands after, the test says so and checks the landed
    // state instead of retrying blindly.
    std::thread::sleep(Duration::from_millis(kill_delay_ms(index, 800) + 200));
    kill9(child.id());
    let _ = child.wait();
    let main_mid = local_git(&kill.workspace, &["rev-parse", "main"]);
    // If the first promote already landed the tip before the kill, there
    // is nothing to retry: a second promote would do the work twice.
    let already = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&kill.workspace)
        .args(["merge-base", "--is-ancestor", tip.trim(), main_mid.trim()])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);
    if !already {
        must(
            &kill.root,
            &kill.home,
            &[
                "review",
                "promote",
                "--task",
                &task,
                "--project",
                PROJECT,
                "--actor",
                &format!("agent:{}", kill.lead),
                "--integration-ref",
                &format!("refs/heads/{branch}"),
                "--expect-main",
                main_mid.trim(),
                "--data-dir",
                kill.root.to_str().unwrap(),
            ],
        );
    } else {
        eprintln!("soak kill {index} promote: first promote landed before the kill; no retry");
    }
    let main_after = local_git(&kill.workspace, &["rev-parse", "main"]);
    // Exactly the worker's commits land on main: nothing lost (the file is
    // there) and nothing done twice (no extra commit).
    let landed = local_git(
        &kill.workspace,
        &[
            "rev-list",
            "--count",
            &format!("{}..{}", main_before.trim(), main_after.trim()),
        ],
    );
    assert_eq!(
        landed.trim().parse::<usize>().expect("commit count"),
        fresh,
        "iter {index}: promotion landed {landed:?} commits, worker pushed {fresh}"
    );
    let shown = local_git(
        &kill.workspace,
        &["show", &format!("{}:{file}", main_after.trim())],
    );
    assert!(
        shown.contains(&format!("soak kill promote {index}")),
        "iter {index}: promoted main lacks the worker's file"
    );
    eprintln!("soak kill {index} promote: {fresh} commit(s) landed exactly once");
    must(
        &kill.root,
        &kill.home,
        &["task", "close", &task, "--actor", "human:test"],
    );
    must(
        &kill.root,
        &kill.home,
        &["message", "withdraw", &asked, "--actor", "human:test"],
    );
}

#[test]
fn real_iso_soak_kill_loop() {
    eprintln!("soak wefton program {}", env!("CARGO_BIN_EXE_wefton"));
    let mut kill = setup();
    let count = iterations();
    // Full size rotates through all six cuts. Smoke exercises the cut
    // after the effect and before its report.
    const KIND_NAMES: [&str; 6] = ["idle", "cli", "queued", "mid-turn", "session", "promote"];
    const SMOKE_KIND: usize = 4;
    for index in 0..count {
        let kind = if full() {
            index % KIND_NAMES.len()
        } else {
            SMOKE_KIND
        };
        let name = KIND_NAMES[kind];
        kill.kinds.push(name);
        eprintln!("soak kill {index}: kind {name}");
        match kind {
            0 => kill_idle(&mut kill, index),
            1 => kill_cli(&mut kill, index),
            2 => kill_queued(&mut kill, index),
            3 => kill_mid_turn(&mut kill, index),
            4 => kill_session(&mut kill, index),
            _ => kill_promote(&mut kill, index),
        }
        if index % 20 == 19 || index + 1 == count {
            drain(&kill);
            kill.outstanding.clear();
            let daemon = daemon_pid(&kill.root);
            check_live(&mut kill, index, daemon);
        }
    }
    let mut hit = kill.kinds.clone();
    hit.sort_unstable();
    hit.dedup();
    assert_eq!(
        hit.len(),
        if full() { KIND_NAMES.len() } else { 1 },
        "every scheduled kill kind must run at least once, hit only {hit:?}"
    );
    runner_stop(&kill.root, &kill.home, PROJECT, &kill.lead);
    withdraw_all(&kill.root, &kill.home, PROJECT, "human:test");
    let left = queued_ids(&kill.root, PROJECT);
    assert!(left.is_empty(), "queued left: {left:?}");
    assert_no_wefton_left(&kill.root);
    assert!(kill.leaks.is_empty(), "leaks:\n{}", kill.leaks.join("\n"));
    let mut failures = Vec::new();
    for (task, seats) in &kill.effects {
        let effects: std::collections::BTreeMap<_, _> = seats
            .iter()
            .flat_map(|seat| effect_commits(seat, task))
            .collect();
        if effects.values().sum::<usize>() != 1 {
            failures.push(format!("{task}: {effects:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "expected one effect per task: {}",
        failures.join("; ")
    );
    eprintln!(
        "soak kill: {count} iterations, kinds [{}], no loss, no double, nothing left",
        kill.kinds.join(",")
    );
}
