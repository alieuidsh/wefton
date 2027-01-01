//! A turn started again after an interruption never starts from
//! nothing. The loop tests stop at every place between "commit made" and
//! "report settled" — the places come from the host's own registry
//! (`retry_stop_points`), not from a list by hand — for worker turns (whose
//! report must land exactly once) and reviewer turns (whose verdict must land
//! exactly once). Leftover uncommitted files are taken over, two leftover
//! commits are both named, a handed-over worktree tells the new seat but
//! nothing to the wrong one, and a turn that ignores the brief gets its
//! second commit seen and named to the leader instead of lost.

use super::soak_common::*;
use super::soak_kill::{
    daemon_identity, effect_commits, proc_cmdline, proc_starttime, settlements_for, turn_process,
    wait_active,
};
use super::*;
use std::time::{Duration, Instant};

#[path = "revspawn.rs"]
mod revspawn;

struct Rig {
    _folders: [wefton_testkit::ForceTempDir; 3],
    home: PathBuf,
    root: PathBuf,
    workspace: PathBuf,
    lead: String,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let actor = format!("agent:{}", self.lead);
        // The stop request may return before the daemon's final store
        // write. Stop through the product and await every process that
        // still holds the data folder (by kernel state, never by name)
        // before the folders go; what stays fails this test loudly.
        let left = wefton_testkit::quiesce_data_dir(
            std::path::Path::new(env!("CARGO_BIN_EXE_wefton")),
            &self.root,
            &[(PROJECT.to_owned(), actor)],
            Duration::from_secs(60),
        );
        if !left.is_empty() {
            let message = format!(
                "TESTLEFT-LEFTOVER retry: {} holder(s) of {} survived the stop: {}",
                left.len(),
                self.root.display(),
                left.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            if std::thread::panicking() {
                eprintln!("{message}");
            } else {
                panic!("{message}");
            }
        }
    }
}

fn setup() -> Rig {
    setup_repository(false)
}

fn setup_repository(linked: bool) -> Rig {
    setup_repo(linked, |_| {})
}

fn setup_repo(linked: bool, seed_tracked: impl FnOnce(&Path)) -> Rig {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let folders = [(); 3].map(|()| wefton_testkit::ForceTempDir::named("retry").unwrap());
    let [root, home, person] = folders
        .each_ref()
        .map(|folder| folder.path().canonicalize().unwrap());
    let workspace = person.join("repo");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("record-turns"), "").unwrap();
    fs::write(
        workspace.join(".gitignore"),
        ".soak-*\nruntime-trace.jsonl\n",
    )
    .unwrap();
    seed_tracked(&workspace);
    local_git(&workspace, &["init", "-q", "-b", "main"]);
    local_git(&workspace, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &workspace,
        &[&who[..], &["commit", "-qm", "start"]].concat(),
    );
    let workspace = if linked {
        let checkout = person.join("linked");
        local_git(
            &workspace,
            &[
                "worktree",
                "add",
                "-b",
                "linked",
                checkout.to_str().unwrap(),
            ],
        );
        checkout
    } else {
        workspace
    };
    seed(&root, &workspace, &bwrap, true);
    if linked {
        let approved = root.join("sandbox/approved-roots.json");
        fs::create_dir_all(approved.parent().unwrap()).unwrap();
        fs::write(&approved, json!({"write": [&person]}).to_string()).unwrap();
        fs::set_permissions(&approved, fs::Permissions::from_mode(0o600)).unwrap();
        let reopened = must(
            &root,
            &home,
            &[
                "project",
                "open",
                "--repo",
                workspace.to_str().unwrap(),
                "--actor",
                "human:test",
            ],
        );
        assert_eq!(id_in(&reopened, "project_"), PROJECT);
    }
    let mut services = compose(&root);
    let state = &services.state_inputs().unwrap().state;
    state
        .project_store(PROJECT)
        .unwrap()
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text("ACKNOWLEDGED"));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    let mut words = vec!["agent", "spawn", "--project", PROJECT];
    words.extend(["--actor", "human:test"]);
    words.extend([
        "--name",
        "lead",
        "--role",
        "leader",
        "--runtime",
        RUNTIME,
        "--model",
        MODEL,
        "--effort",
        "high",
        "--seat",
    ]);
    let lead = id_in(&must(&root, &home, &words), "agent_");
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
            &format!("agent:{lead}"),
        ],
    );
    Rig {
        _folders: folders,
        home,
        root,
        workspace,
        lead,
    }
}

/// One seat per scenario: a killed turn can leave its seat holding work.
fn spawn_seat(rig: &Rig, name: &str, role: &str) -> String {
    let actor = format!("agent:{}", rig.lead);
    let words = [
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        actor.as_str(),
        "--from",
        rig.lead.as_str(),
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
    ];
    let output = must(&rig.root, &rig.home, &words);
    if serde_json::from_str::<Value>(&output).is_ok_and(|row| row["status"] == "copying") {
        use wefton_state_ports::store::Bounded;
        let mut services = compose(&rig.root);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let name = text(name);
        let id = loop {
            let Bounded::Complete(agents) = store
                .list_bounded(
                    "agents",
                    &|row| row.fields.get("name") == Some(&name),
                    1,
                    128,
                )
                .unwrap()
            else {
                panic!("worker copy lookup exceeded the fixture limit: {output}");
            };
            if let [agent] = agents.as_slice() {
                break agent.id.clone();
            }
            assert!(
                Instant::now() < deadline,
                "worker copy did not publish: {output}"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        close(&mut services);
        return id;
    }
    id_in(&output, "agent_")
}

fn seat_of(rig: &Rig, agent: &str) -> PathBuf {
    rows(&rig.root, PROJECT, "agents")
        .into_iter()
        .find(|row| row["id"] == *agent)
        .and_then(|row| row["fields"]["worktree"].as_str().map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| panic!("agent {agent} has no seat worktree"))
}

/// The review copy a review request points at, read unflattened.
fn review_copy_dir(root: &Path, asked: &str) -> PathBuf {
    let mut services = compose(root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let dir = store
        .get("messages", asked)
        .unwrap()
        .and_then(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("artifact") {
                Some(JsonValue::Object(artifact)) => match artifact.get("copyDir") {
                    Some(JsonValue::String(dir)) => Some(PathBuf::from(dir)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_else(|| panic!("review request {asked} has no copy dir"));
    close(&mut services);
    dir
}

/// Freeze one discovered turn process: STOP pauses it, it never ends it.
/// Only a checked id of this run's own turn, never 0 or 1; the pidfd opens
/// first and steers the signal, so a reused number freezes nobody else.
/// True when the process was frozen; a turn that ended first reads as quiet
/// false and is not marked frozen.
fn freeze(pid: u32, started: u64, marker: &str, tag: &str) -> bool {
    assert!(pid > 1, "{tag}: refusing to stop pid {pid}");
    wefton_testkit::testproc::stop_pinned(pid, started, marker)
}

/// Every live process of a turn: working directory `dir`, command line
/// naming this run. Same match as `turn_process`, but all of them.
fn turn_processes(root: &Path, dir: &Path) -> Vec<(u32, u64)> {
    let marker = root.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        if !std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|link| link == *dir) {
            continue;
        }
        if !proc_cmdline(pid).contains(&marker) {
            continue;
        }
        if let Some(started) = proc_starttime(pid) {
            out.push((pid, started));
        }
    }
    out.sort();
    out
}

/// The reviewer's turn, frozen the instant it appears: the canned review
/// turn answers within a second, so without the freeze it would reply
/// before the crash lands. Every process of the turn is stopped, and the
/// set is stable across 200 ms before returning, so no reply can land
/// between the detection and the crash; the crash below then ends only
/// these checked processes.
fn wait_review_turn(root: &Path, copy: &Path, tag: &str) -> (u32, u64) {
    let start = Instant::now();
    let mut frozen: Vec<(u32, u64)> = Vec::new();
    let mut stable_since: Option<Instant> = None;
    let marker = root.to_string_lossy().into_owned();
    loop {
        let mut fresh = false;
        for (pid, started) in turn_processes(root, copy) {
            if !frozen.contains(&(pid, started)) && freeze(pid, started, &marker, tag) {
                frozen.push((pid, started));
                fresh = true;
            }
        }
        if fresh {
            stable_since = None;
        } else if !frozen.is_empty() {
            match stable_since {
                None => stable_since = Some(Instant::now()),
                Some(since) if since.elapsed() > Duration::from_millis(200) => {
                    return frozen[0];
                }
                _ => {}
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "{tag}: no reviewer turn started"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn create_task(rig: &Rig, tag: &str) -> String {
    let brief = rig.root.join(format!("brief-retry-{tag}.md"));
    fs::write(
        &brief,
        format!("TIER: T1\nGOAL: Retry task {tag}.\nCHECKS: it completes.\nLIMITS: none.\nREPORT: done.\n"),
    )
    .unwrap();
    let out = must(
        &rig.root,
        &rig.home,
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
            &format!("retry-{tag}"),
        ],
    );
    id_in(&out, "task_")
}

fn ask(rig: &Rig, worker: &str, task: &str) -> String {
    let actor = format!("agent:{}", rig.lead);
    must(
        &rig.root,
        &rig.home,
        &[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--agent",
            worker,
            "--task",
            task,
        ],
    );
    asked_id(&rig.root, PROJECT, worker, task)
}

fn instrument(seat: &Path, task: &str, mode: &str) {
    fs::write(seat.join(".soak-handshake"), format!("{task} {mode} 15")).unwrap();
}

/// Hand a task to a new seat, then ask it: an ask never moves assigned
/// work, so the hand-over comes first. The hand-over moves the new
/// seat's branch to the old seat's work, which is what the retry brief
/// names. The old seat may still finish a follow-up turn, so a busy
/// hand-over waits and tries again.
fn ask_transfer(rig: &Rig, worker: &str, task: &str) -> String {
    let start = Instant::now();
    loop {
        let actor = format!("agent:{}", rig.lead);
        let (ok, out) = command(
            &rig.root,
            &rig.home,
            &[
                "task",
                "hand-over",
                task,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--agent",
                worker,
            ],
        );
        if ok {
            break;
        }
        assert!(
            out.contains("handover_owner_busy"),
            "hand-over of {task} failed: {out}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(300),
            "the old seat never went idle for {task}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    ask(rig, worker, task)
}

fn actives(seat: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(seat)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".soak-active-"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn trace_of(seat: &Path) -> String {
    std::fs::read_to_string(seat.join("runtime-trace.jsonl")).unwrap_or_default()
}

/// Release one active handshake file of the seat.
fn release_one(root: &Path, seat: &Path, task: &str, index: usize) {
    let (active, _) = wait_active(root, seat, index, "");
    let token = std::fs::read_to_string(seat.join(&active))
        .unwrap_or_default()
        .trim()
        .to_owned();
    assert_eq!(token, task, "{active}");
    let go = seat.join(active.replacen(".soak-active-", ".soak-go-", 1));
    std::fs::write(go, token).unwrap();
}

fn acknowledged(store: &dyn StorePort, asked: &str) -> bool {
    store
        .get("messages", asked)
        .unwrap()
        .is_some_and(|row| row.fields.get("delivery_state") == Some(&text("ACKNOWLEDGED")))
}

/// Every active file gets its go file until the ask acknowledges.
fn release_until_acked(root: &Path, seat: &Path, task: &str, asked: &str, budget: Duration) {
    let start = Instant::now();
    let store = project_reader(root);
    let _reader = store.hold_read_connection();
    while !acknowledged(&store, asked) {
        assert!(
            start.elapsed() < budget,
            "ask {asked} never acknowledged: {}",
            stall_dump(root, PROJECT, std::slice::from_ref(&asked.to_owned()))
        );
        for active in actives(seat) {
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
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_acked(root: &Path, asked: &str, budget: Duration) {
    let start = Instant::now();
    let store = project_reader(root);
    let _reader = store.hold_read_connection();
    while !acknowledged(&store, asked) {
        assert!(
            start.elapsed() < budget,
            "ask {asked} never acknowledged: {}",
            stall_dump(root, PROJECT, std::slice::from_ref(&asked.to_owned()))
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A registered report can lag the acknowledgement: a passing failure (a
/// version conflict with a concurrent turn) is registered a moment later by
/// the sweep, by design.
fn wait_reported(root: &Path, task: &str, budget: Duration) {
    let start = Instant::now();
    let store = project_reader(root);
    let _reader = store.hold_read_connection();
    while !store
        .get("tasks", task)
        .unwrap()
        .is_some_and(|row| row.fields.get("state") == Some(&text("REPORTED")))
    {
        assert!(
            start.elapsed() < budget,
            "task {task} never reported (state {})",
            task_field(root, task, "state")
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_review_records(root: &Path, count: usize, budget: Duration) {
    let start = Instant::now();
    while rows(root, PROJECT, "review-records").len() < count {
        assert!(start.elapsed() < budget, "verdicts never reached {count}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The daemon's session-host child for one agent: argv `session run ...
/// --data-dir <root>`, stable across two reads. Never the test itself.
pub(super) fn session_host_pid(root: &Path, agent: &str) -> Option<(u32, u64)> {
    let marker = root.to_string_lossy().into_owned();
    let me = std::process::id();
    let mut found = None;
    for pass in 0..2 {
        if pass == 1 {
            std::thread::sleep(Duration::from_millis(300));
        }
        let mut matches = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return None;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if pid <= 1 || pid == me {
                continue;
            }
            let cmdline = proc_cmdline(pid);
            let args: Vec<&str> = cmdline.split_whitespace().collect();
            if args.len() > 2
                && args[1] == "session"
                && args[2] == "run"
                && cmdline.contains(&marker)
                && cmdline.contains(agent)
                && let Some(started) = proc_starttime(pid)
            {
                matches.push((pid, started));
            }
        }
        if matches.len() != 1 {
            return None;
        }
        if let Some(previous) = found.replace(matches[0])
            && previous != matches[0]
        {
            return None;
        }
    }
    found
}

fn start_retry_runner(rig: &Rig) {
    // Pick up work promptly without changing retry or recovery deadlines.
    runner_start_with(&rig.root, &rig.home, PROJECT, &rig.lead, "0.2", "");
}

/// Crash wefton mid-turn the way the sheet means it: daemon, session host
/// and turn all die, then a fresh daemon restarts and the turn starts again.
/// Every pid is verified before it is ended: from the store or matched by
/// argv, cwd and marker, start time stable, never 0 or 1, never by name.
/// The daemon dies first so nothing recovers or respawns mid-crash. Every
/// process of the turn dies (a frozen sibling must not survive).
fn crash_restart(rig: &Rig, seat: &Path, agent: &str) -> (u32, u32, Vec<u32>) {
    let marker = rig.root.to_string_lossy().into_owned();
    let (daemon, daemon_started) = daemon_identity(&rig.root).expect("a live daemon");
    assert!(daemon > 1, "refusing to signal pid {daemon}");
    let daemon_cmd = proc_cmdline(daemon);
    assert!(
        daemon_cmd.contains(&marker) && daemon_cmd.contains("runner"),
        "daemon pid {daemon} is not this run: {daemon_cmd:?}"
    );
    let (host, host_started) = session_host_pid(&rig.root, agent).expect("a live session host");
    let turns = turn_processes(&rig.root, seat);
    assert!(!turns.is_empty(), "a live turn process");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        proc_starttime(daemon),
        Some(daemon_started),
        "daemon changed underfoot"
    );
    assert_eq!(
        proc_starttime(host),
        Some(host_started),
        "session host changed underfoot"
    );
    for (turn, turn_started) in &turns {
        assert_eq!(
            proc_starttime(*turn),
            Some(*turn_started),
            "turn changed underfoot"
        );
    }
    // Pinned kills: the pidfd opens first and steers each signal and wait,
    // so a number reused between the checks above and a later kill can never
    // steer that kill to a stranger. The daemon dies by our hand (it was
    // verified alive just above, so a miss is a failed test). The host and
    // the turns die with it (parent-death signal), dying concurrently with
    // these very kills — so no gate-then-assert here (live at the gate and
    // gone by the kill is the normal case, not a failure): a refusal to
    // crash a live process panics inside the helper, while a proven exit
    // reads quiet and is logged with the victim's fate. Every result is
    // consumed; the stranger gets no signal either way.
    assert!(
        wefton_testkit::testproc::kill9_transient(daemon, daemon_started, &marker, "daemon"),
        "the daemon crash did not land: it was already gone"
    );
    if !wefton_testkit::testproc::kill9_transient(host, host_started, &marker, "host") {
        eprintln!("crash: host {host} already exited with the daemon; proven exit, no signal sent");
    }
    let pids: Vec<u32> = turns
        .into_iter()
        .map(|(pid, started)| {
            if !wefton_testkit::testproc::kill9_transient(
                pid,
                started,
                &marker,
                &format!("turn {pid}"),
            ) {
                eprintln!(
                    "crash: turn {pid} already exited with the daemon; proven exit, no signal sent"
                );
            }
            pid
        })
        .collect();
    // No second wait: every pinned kill above already waited through its
    // pidfd for the exit (a second number-based wait could spin on a
    // stranger that recycled the number, now that orphans stay visible).
    start_retry_runner(rig);
    (daemon, host, pids)
}

/// Arm a crash-simulation stop: row `point` in the `retry-stop` collection
/// with `armed` true. A set trigger fires once; re-arming clears `fired`.
fn arm_stop(root: &Path, point: &str) {
    let mut services = compose(root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let fields: std::collections::BTreeMap<String, JsonValue> = [
        ("armed".to_string(), JsonValue::Bool(true)),
        ("fired".to_string(), JsonValue::Bool(false)),
    ]
    .into_iter()
    .collect();
    if store.get("retry-stop", point).unwrap().is_some() {
        store
            .update("retry-stop", point, None, &mut |row| {
                row.fields = fields.clone();
                Ok(Some(row.clone()))
            })
            .unwrap();
    } else {
        store
            .insert(
                "retry-stop",
                &InsertRecord {
                    id: point.into(),
                    fields,
                },
            )
            .unwrap();
    }
    close(&mut services);
}

/// Wait until the stop row for `point` reads `fired`: the host died there.
fn wait_fired(root: &Path, point: &str, budget: Duration) {
    let start = Instant::now();
    let store = project_reader(root);
    let _reader = store.hold_read_connection();
    loop {
        let fired = store
            .get("retry-stop", point)
            .unwrap()
            .is_some_and(|row| row.fields.get("fired") == Some(&JsonValue::Bool(true)));
        if fired {
            return;
        }
        assert!(start.elapsed() < budget, "stop {point} never fired");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn head_of(seat: &Path) -> String {
    local_git(seat, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn rev_count(seat: &Path) -> usize {
    local_git(seat, &["rev-list", "--count", "HEAD"])
        .trim()
        .parse()
        .unwrap()
}

/// Effects by commit over several seats: worktrees with common refs still
/// count a commit only once.
fn effects_over(seats: &[&Path], task: &str) -> std::collections::BTreeMap<String, usize> {
    seats
        .iter()
        .flat_map(|seat| effect_commits(seat, task))
        .collect()
}

fn task_field(root: &Path, task: &str, key: &str) -> String {
    rows(root, PROJECT, "tasks")
        .into_iter()
        .find(|row| row["id"] == *task)
        .and_then(|row| row["fields"][key].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Full text of every settled reply to `asked`, read unflattened.
fn settled_replies(root: &Path, asked: &str) -> Vec<String> {
    let mut services = compose(root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let rows = store
        .list("reply-settlements", &|row| {
            matches!(row.fields.get("message_id"), Some(JsonValue::String(id)) if id == asked)
        })
        .unwrap();
    let out: Vec<String> = rows
        .into_iter()
        .filter_map(|row| match row.fields.get("reply") {
            Some(JsonValue::String(reply)) => Some(reply.clone()),
            _ => None,
        })
        .collect();
    close(&mut services);
    out
}

/// Full bodies of leader-bound messages of one kind, newest last.
fn leader_notices(root: &Path, lead: &str, kind: &str) -> Vec<String> {
    let mut services = compose(root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let rows = store
        .list("messages", &|row| {
            matches!(row.fields.get("to"), Some(JsonValue::String(to)) if to == lead)
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                    if matches!(body.get("kind"), Some(JsonValue::String(found)) if found == kind))
        })
        .unwrap();
    let out: Vec<String> = rows
        .into_iter()
        .filter_map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    close(&mut services);
    out
}

fn stop_points() -> &'static [&'static str] {
    wefton_sessions::session_command::retry_brief::retry_stop_points()
}

/// One worker stop: the turn is interrupted at `point`; exactly one commit
/// and exactly one registered report come out. Before any reply exists the
/// turn starts again and is told; from the kept reply on, the reply is
/// settled with no new turn.
fn worker_stop(rig: &Rig, index: usize, point: &str) {
    let tag = format!("W{index}-{point}");
    let name = format!("weng{index}");
    let task = create_task(rig, &tag);
    let eng = spawn_seat(rig, &name, "worker");
    let seat = seat_of(rig, &eng);
    // The report guard wants the seat on its own branch; the stand at ask
    // time keeps a clean seat where it is.
    local_git(
        &seat,
        &[
            "checkout",
            "-q",
            "-B",
            &super::soak::seat_branch(PROJECT, &name),
        ],
    );
    let base = head_of(&seat);
    let filed_before = rows(&rig.root, PROJECT, "turn-reports").len();
    if point == "running-after-commit" {
        instrument(&seat, &task, "hold-report");
        let asked = ask(rig, &eng, &task);
        let (active, token) = wait_active(&rig.root, &seat, index, &asked);
        assert_eq!(token, task, "{active}");
        turn_process(&rig.root, &seat).expect("a live turn process");
        let go = seat.join(active.replacen(".soak-active-", ".soak-go-", 1));
        fs::write(&go, &token).unwrap();
        let effect = seat.join(active.replacen(".soak-active-", ".soak-effect-", 1));
        let start = Instant::now();
        while !fs::read_to_string(&effect).is_ok_and(|value| value == token) {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{tag}: no effect for {task}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let before: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
        assert_eq!(before.values().sum::<usize>(), 1, "{tag}: {before:?}");
        assert_eq!(settlements_for(&rig.root, &asked), 0, "{tag}");
        let reporting = seat.join(active.replacen(".soak-active-", ".soak-reporting-", 1));
        assert!(
            !reporting.exists(),
            "{tag}: the turn reported before the kill"
        );
        let crashed = crash_restart(rig, &seat, &eng);
        let killed_at = Instant::now();
        release_until_acked(&rig.root, &seat, &task, &asked, Duration::from_secs(300));
        fs::remove_file(seat.join(".soak-handshake")).unwrap();
        let replies = settled_replies(&rig.root, &asked);
        let trace = trace_of(&seat);
        eprintln!(
            "{tag} diag: crashed={crashed:?} acked_after={:?} actives={:?} state={} settlements={} intents={} trace_len={} trace_brief={} reporting={} reply0={}",
            killed_at.elapsed(),
            actives(&seat),
            msg_state(&rig.root, PROJECT, &asked),
            settlements_for(&rig.root, &asked),
            rows(&rig.root, PROJECT, "turn-intents").len(),
            trace.len(),
            trace.contains("RETRY-COMMIT:"),
            seat.join(active.replacen(".soak-active-", ".soak-reporting-", 1))
                .exists(),
            replies
                .first()
                .map(|r| r.chars().take(300).collect::<String>())
                .unwrap_or_default(),
        );
        eprintln!(
            "{tag} trace head: {}",
            trace.chars().take(1500).collect::<String>()
        );
        // The turn started again — and did not do the work twice.
        assert_eq!(actives(&seat).len(), 2, "{tag}: no retry turn started");
        let after: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
        assert_eq!(after.values().sum::<usize>(), 1, "{tag}: {after:?}");
        let commit = after.keys().next().unwrap().clone();
        let trace = trace_of(&seat);
        assert!(
            trace.contains(&format!("RETRY-COMMIT: {commit}")),
            "{tag}: the retry was not told the commit"
        );
        assert!(
            trace.contains("retry-brief-seen"),
            "{tag}: the stand-in never saw the brief"
        );
        let replies = settled_replies(&rig.root, &asked);
        assert_eq!(replies.len(), 1, "{tag}: {replies:?}");
        assert!(
            replies[0].contains(&commit) && replies[0].contains("no new commit"),
            "{tag}: the reply does not report the commit"
        );
        wait_reported(&rig.root, &task, Duration::from_secs(300));
        assert_eq!(task_field(&rig.root, &task, "reportRevision"), "1", "{tag}");
        let _ = base;
        return;
    }
    arm_stop(&rig.root, point);
    instrument(&seat, &task, "serve-report");
    let asked = ask(rig, &eng, &task);
    release_one(&rig.root, &seat, &task, index);
    wait_fired(&rig.root, point, Duration::from_secs(180));
    // What the dead host left behind, before anything recovers it.
    let intents_at_stop = rows(&rig.root, PROJECT, "turn-intents")
        .into_iter()
        .filter(|row| row["fields"]["messageId"] == asked)
        .count();
    eprintln!(
        "{tag} at-stop: intents={intents_at_stop} msg={} task={} diag={}",
        msg_state(&rig.root, PROJECT, &asked),
        task_field(&rig.root, &task, "state"),
        rows(&rig.root, PROJECT, "messages")
            .into_iter()
            .find(|row| row["id"] == asked)
            .map(|row| row["fields"]["retryDiag"].to_string())
            .unwrap_or_default(),
    );
    // The sentinel stays: any new turn would handshake, and none may.
    wait_acked(&rig.root, &asked, Duration::from_secs(300));
    fs::remove_file(seat.join(".soak-handshake")).unwrap();
    let replies_s = settled_replies(&rig.root, &asked);
    eprintln!(
        "{tag} diag: actives={:?} state={} settlements={} replies={} intents={} task_state={} reply0={}",
        actives(&seat),
        msg_state(&rig.root, PROJECT, &asked),
        settlements_for(&rig.root, &asked),
        replies_s.len(),
        rows(&rig.root, PROJECT, "turn-intents").len(),
        task_field(&rig.root, &task, "state"),
        replies_s
            .first()
            .map(|r| r.chars().take(200).collect::<String>())
            .unwrap_or_default(),
    );
    assert_eq!(actives(&seat).len(), 1, "{tag}: a new turn started");
    let after: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
    assert_eq!(after.values().sum::<usize>(), 1, "{tag}: {after:?}");
    let commit = after.keys().next().unwrap().clone();
    assert_eq!(settlements_for(&rig.root, &asked), 1, "{tag}");
    let replies = settled_replies(&rig.root, &asked);
    assert_eq!(replies.len(), 1, "{tag}: {replies:?}");
    assert!(replies[0].contains(&commit), "{tag}: reply lost the commit");
    wait_reported(&rig.root, &task, Duration::from_secs(300));
    // Revision 1 proves the report filed exactly once: a second filing
    // would refuse as a newer report or move the revision.
    assert_eq!(task_field(&rig.root, &task, "reportRevision"), "1", "{tag}");
    let _ = (base, filed_before);
}

#[test]
fn real_iso_retry_worker_stops() {
    eprintln!("retry worker program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    start_retry_runner(&rig);
    for (index, point) in stop_points().iter().enumerate() {
        eprintln!("retry worker stop {index}: {point}");
        worker_stop(&rig, index, point);
    }
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    withdraw_all(&rig.root, &rig.home, PROJECT, "human:test");
    let left = queued_ids(&rig.root, PROJECT);
    assert!(left.is_empty(), "queued left: {left:?}");
    assert_no_wefton_left(&rig.root);
}

/// Report a task from the test's own hands so a reviewer can be asked: the
/// worker is asked first (the fence wants an assignment), the seat goes to
/// its branch, one file is committed and pushed, and the report names its
/// tip. The runner is stopped throughout: no turn may fire meanwhile, and the
/// worker's own ask is withdrawn again after the report.
fn report_for_review(rig: &Rig, index: usize) -> (String, String) {
    let tag = format!("R{index}");
    let name = format!("rweng{index}");
    let task = create_task(rig, &tag);
    let eng = spawn_seat(rig, &name, "worker");
    let asked = ask(rig, &eng, &task);
    let seat = seat_of(rig, &eng);
    let branch = super::soak::seat_branch(PROJECT, &name);
    local_git(&seat, &["checkout", "-q", "-B", &branch]);
    let file = format!("retry-review-{index}.txt");
    fs::write(seat.join(&file), format!("retry review {index}\n")).unwrap();
    if index == 20 {
        for name in ["first-fifo.txt", "first-link.txt", "first-hardlink.txt"] {
            fs::write(seat.join(name), "committed\n").unwrap();
        }
    }
    local_git(&seat, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &seat,
        &[
            &who[..],
            &["commit", "-qm", &format!("retry review {index}")],
        ]
        .concat(),
    );
    local_git(
        &seat,
        &["push", "-q", rig.workspace.to_str().unwrap(), &branch],
    );
    let tip = head_of(&seat);
    must(
        &rig.root,
        &rig.home,
        &[
            "task",
            "report",
            &task,
            "--actor",
            &format!("agent:{eng}"),
            "--summary",
            &format!("TASK_REPORT {task}: COMPLETE retry review tip={tip}"),
        ],
    );
    must(
        &rig.root,
        &rig.home,
        &["message", "withdraw", &asked, "--actor", "human:test"],
    );
    (task, eng)
}

/// One reviewer stop: the reviewer's turn is interrupted at `point`; exactly
/// one recorded verdict and exactly one settlement come out. Reviewers have
/// no seat (read-only role), so there is no handshake and no commit to
/// count: the verdict is the effect. Whether a new turn starts is proven by
/// the worker loop over the same shared code; here the run's own records
/// show the retry for the crash point (its verdict arrives after the crash)
/// and the single settlement for the rest.
fn reviewer_stop(rig: &Rig, index: usize, point: &str) {
    let tag = format!("V{index}-{point}");
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    let (task, _eng) = report_for_review(rig, index);
    let name = format!("rrev{index}");
    let rev = spawn_seat(rig, &name, "reviewer");
    // Reviewers have no seat (read-only role): the turn runs in the review
    // copy, so there is no handshake and no commit to count. The verdict
    // is the effect.
    if point != "running-after-commit" {
        arm_stop(&rig.root, point);
    }
    let assigned = must(
        &rig.root,
        &rig.home,
        &[
            "review",
            "assign",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{}", rig.lead),
            "--reviewer",
            &rev,
        ],
    );
    let asked = request_id(&assigned, &rig.root, PROJECT, &rev, &task);
    let copy = review_copy_dir(&rig.root, &asked);
    // PASS verdicts end the review; FAIL would loop through rework. The
    // fixture only reads this file, so the read-only copy serves.
    fs::write(copy.join("verdict-pass"), "pass\n").unwrap();
    let scratch = copy.ancestors().nth(2).unwrap().join("scratch/files");
    let verdicts_before = rows(&rig.root, PROJECT, "review-records").len();
    if point == "running-after-commit" {
        // Hold the reviewer's open file until the crash is complete.
        let mut hold = fs::File::create_new(copy.join("review-hold")).unwrap();
        std::io::Write::write_all(&mut hold, b"until-sampled\n").unwrap();
        hold.lock().unwrap();
        let packet = scratch.join("worker-review.diff");
        let original = fs::read(&packet).unwrap();
        assert!(String::from_utf8_lossy(&original).contains("+retry review"));
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("keep"), b"outside").unwrap();
        let check = serde_json::json!({
            "outside": outside.path(),
            "digest": wefton_foundation::sha256_hex(&original),
        });
        fs::write(copy.join("review-scratch-check"), check.to_string()).unwrap();
        start_retry_runner(rig);
        let start = Instant::now();
        while !scratch.join("left-ready").is_file() || !scratch.join("hold-ready").is_file() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "{tag}: the sandbox did not write its scratch entries"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // The guest has opened the held file and cannot answer until its
        // lock is released. Its retry must record exactly one verdict.
        assert!(
            !turn_processes(&rig.root, &copy).is_empty(),
            "{tag}: no live turn"
        );
        let intents = rows(&rig.root, PROJECT, "turn-intents")
            .into_iter()
            .filter(|row| row["fields"]["messageId"] == asked)
            .count();
        assert_eq!(intents, 0, "{tag}: the turn replied before the crash");
        assert_eq!(settlements_for(&rig.root, &asked), 0, "{tag}");
        assert_live_scratch_is_held(&rig.root, &scratch, &packet);
        fs::remove_file(copy.join("review-hold")).unwrap();
        crash_restart(rig, &copy, &rev);
        drop(hold);
        wait_acked(&rig.root, &asked, Duration::from_secs(300));
        wait_review_records(&rig.root, verdicts_before + 1, Duration::from_secs(300));
        assert_eq!(
            rows(&rig.root, PROJECT, "review-records").len(),
            verdicts_before + 1,
            "{tag}: the verdict recorded twice or never"
        );
        assert_eq!(settlements_for(&rig.root, &asked), 1, "{tag}");
        let replies = settled_replies(&rig.root, &asked);
        assert_eq!(replies.len(), 1, "{tag}: {replies:?}");
        assert!(replies[0].contains("VERDICT PASS"), "{tag}");
        assert_eq!(fs::read(outside.path().join("keep")).unwrap(), b"outside");
        return;
    }
    start_retry_runner(rig);
    wait_fired(&rig.root, point, Duration::from_secs(180));
    wait_acked(&rig.root, &asked, Duration::from_secs(300));
    assert_eq!(settlements_for(&rig.root, &asked), 1, "{tag}");
    wait_review_records(&rig.root, verdicts_before + 1, Duration::from_secs(300));
    assert_eq!(
        rows(&rig.root, PROJECT, "review-records").len(),
        verdicts_before + 1,
        "{tag}: the verdict recorded twice or never"
    );
    let replies = settled_replies(&rig.root, &asked);
    assert_eq!(replies.len(), 1, "{tag}: {replies:?}");
    assert!(replies[0].contains("VERDICT PASS"), "{tag}");
}

fn assert_live_scratch_is_held(root: &Path, scratch: &Path, packet: &Path) {
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let checked = fs.checked_path(scratch, false).unwrap();
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: scratch.into(),
            authorized_identity: checked.identity().unwrap(),
        })
        .unwrap();
    let result = boundary.clear_review_scratch(Instant::now() + Duration::from_secs(2));
    let error = result.expect_err("the live sandbox holds the scratch lock");
    assert_eq!(
        error.details.get("reason"),
        Some(&text("review_scratch_busy"))
    );
    assert_eq!(fs::read(packet).unwrap(), b"overwritten");
    assert!(fs::symlink_metadata(scratch.join("left.sock")).is_ok());
}

#[test]
fn real_iso_retry_reviewer_scratch_after_kill() {
    eprintln!("retry reviewer program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    reviewer_stop(&rig, 0, "running-after-commit");
}

#[test]
fn real_iso_retry_reviewer_stops() {
    eprintln!("retry reviewer program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    for (index, point) in stop_points().iter().enumerate() {
        eprintln!("retry reviewer stop {index}: {point}");
        reviewer_stop(&rig, index, point);
    }
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    withdraw_all(&rig.root, &rig.home, PROJECT, "human:test");
    let left = queued_ids(&rig.root, PROJECT);
    assert!(left.is_empty(), "queued left: {left:?}");
    assert_no_wefton_left(&rig.root);
}

#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_nopin_rootfail_held_review_resumes_with_one_route_owner() {
    use rustix::fs::{Mode, OFlags};
    use std::io::Read as _;
    use wefton_feature_ports::launch_judge::RUN_RECORDS;
    use wefton_state_ports::store::Bounded;
    use wefton_usage::runtime_holds;

    eprintln!("held review program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    let version = run_child(&rig.root, vec!["version".into(), "--json".into()], 10);
    assert!(
        version.status.success(),
        "{}",
        String::from_utf8_lossy(&version.stderr)
    );
    eprintln!(
        "held review build {}",
        String::from_utf8_lossy(&version.stdout)
    );
    let (task, worker) = report_for_review(&rig, 20);
    let reviewer = spawn_seat(&rig, "heldrev", "reviewer");
    let actor = format!("agent:{}", rig.lead);
    let assigned = must(
        &rig.root,
        &rig.home,
        &[
            "review",
            "assign",
            &task,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reviewer",
            &reviewer,
        ],
    );
    let request = request_id(&assigned, &rig.root, PROJECT, &reviewer, &task);
    let copy = review_copy_dir(&rig.root, &request);
    let (artifact, other_name) = revspawn::worker_build_links(&seat_of(&rig, &worker));
    let scratch = copy.ancestors().nth(2).unwrap().join("scratch/files");
    let packet = scratch.join("worker-review.diff");
    let open_fixture = |path: &Path| {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = fs::File::from(rustix::fs::open(path, flags, Mode::empty()).unwrap());
        assert!(file.metadata().unwrap().is_file());
        file
    };
    let read_packet = |packet: &Path| {
        const MAX_BYTES: u64 = 64 * 1024;
        let mut bytes = Vec::new();
        open_fixture(packet)
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .unwrap();
        assert!(bytes.len() as u64 <= MAX_BYTES);
        bytes
    };
    let original = read_packet(&packet);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), b"outside").unwrap();
    fs::write(
        copy.join("review-scratch-check"),
        json!({
            "outside": outside.path(),
            "digest": wefton_foundation::sha256_hex(&original),
        })
        .to_string(),
    )
    .unwrap();
    // Leave the same scratch entries as the crash fixture, then send the
    // typed failure immediately instead of sleeping in the sandbox.
    fs::write(copy.join("review-hold"), "0\n").unwrap();
    fs::write(copy.join("reviewer-build-test"), "").unwrap();
    let failure = copy.join("rootfail-turn.json");
    fs::write(
        &failure,
        json!({
            "answer": "draft before quota",
            "windows": [],
            "error": {"message": "Provider quota exhausted", "codexErrorInfo": "usageLimitExceeded"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(copy.join("verdict-pass"), "pass\n").unwrap();

    let wait_two_rounds = || {
        let mut services = compose(&rig.root);
        let store = services
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap();
        let rounds = || {
            let row = store.get("runner-control", PROJECT).unwrap().unwrap();
            match row.fields.get("holder_rounds_done") {
                Some(JsonValue::Number(count)) => count.as_u64().unwrap(),
                _ => panic!("missing round count: {row:?}"),
            }
        };
        let before = rounds();
        let start = Instant::now();
        while rounds() < before + 2 {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "runner did not finish two more rounds"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        close(&mut services);
    };
    let observations = || {
        let mut services = compose(&rig.root);
        let state = &services.state_inputs().unwrap().state;
        let store = state.project_store(PROJECT).unwrap();
        let Bounded::Complete(turns) = store
            .list_bounded(
                RUN_RECORDS,
                &|row| {
                    matches!(row.fields.get("requestMessageIds"), Some(JsonValue::Array(ids))
                if ids.contains(&text(&request)))
                },
                3,
                1_000,
            )
            .unwrap()
        else {
            panic!("review turn lookup exceeded its fixture limit");
        };
        let Bounded::Complete(owners) = store
            .list_bounded(
                "message-route-runs",
                &|row| row.fields.get("message_id") == Some(&text(&request)),
                2,
                1_000,
            )
            .unwrap()
        else {
            panic!("multiple review route owners");
        };
        let message = store.get("messages", &request).unwrap().unwrap();
        assert!(
            store
                .get("runner-wake-failures", &request)
                .unwrap()
                .is_none()
        );
        close(&mut services);
        (turns, owners, message)
    };

    // The first runner starts a real reviewer and the vendor ends it at quota.
    runner_start(&rig.root, &rig.home, PROJECT, &rig.lead);
    let start = Instant::now();
    loop {
        let (turns, _, message) = observations();
        if turns.len() == 1 && message.fields.get("delivery_state") == Some(&text("QUEUED")) {
            assert_eq!(
                turns[0].fields.get("failure_class"),
                Some(&text("quota_exhausted"))
            );
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{turns:?} {message:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    wait_two_rounds();
    assert_eq!(observations().0.len(), 1);
    assert!(scratch.join("left-ready").is_file());
    assert_eq!(read_packet(&packet), b"overwritten");
    let lock = open_fixture(&scratch.with_file_name("turn.lock"));
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)
        .expect("a typed failure releases scratch before the runner stops");
    drop(lock);
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    let mut services = compose(&rig.root);
    let state = &services.state_inputs().unwrap().state;
    let project_store = state.project_store(PROJECT).unwrap();
    let Bounded::Complete(bindings) = project_store
        .list_bounded(
            "review_copy_bindings",
            &|row| row.fields.get("task_id") == Some(&text(&task)),
            2,
            1_000,
        )
        .unwrap()
    else {
        panic!("too many copies for the first turn");
    };
    let [binding] = bindings.as_slice() else {
        panic!("the first turn has no copy binding");
    };
    assert_eq!(
        binding.fields.get("review_copy_finished"),
        Some(&JsonValue::Bool(true)),
        "the terminated quota turn did not leave a repair boundary"
    );
    let store = state.store();
    let now = u64::try_from(std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()).unwrap();
    let holds = runtime_holds::peek_all(store, now).unwrap();
    let [hold] = holds.as_slice() else {
        panic!("expected the review quota hold: {holds:?}");
    };
    assert!(
        runtime_holds::clear_after_reading(store, &hold.key.seat_pool(), now + 1, &mut || Ok(()))
            .unwrap()
    );
    close(&mut services);
    fs::remove_file(failure).unwrap();
    fs::remove_file(copy.join("review-hold")).unwrap();

    // Run the resumed reviewer and interrupt after staging its final reply.
    // The runner's next pass must settle that owner, even across another pass.
    arm_stop(&rig.root, "after-stage");
    let staging = rig.root.join("scratch");
    fs::create_dir_all(&staging).unwrap();
    let armed = staging.join("route-recovery-staged");
    fs::write(&armed, "").unwrap();
    runner_start(&rig.root, &rig.home, PROJECT, &rig.lead);
    let marker = rig.root.join("route-recovery-point");
    let start = Instant::now();
    while !marker.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "review never staged a final reply: {:?}",
            observations()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let (_, owners, message) = observations();
    let [owner] = owners.as_slice() else {
        panic!("the resumed review must have exactly one owner: {owners:?}");
    };
    assert_eq!(message.fields.get("route_turn_id"), Some(&text(&owner.id)));
    assert_eq!(
        message.fields.get("route_run_id"),
        owner.fields.get("run_id")
    );
    let mut services = compose(&rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let held_task = store.get("tasks", &task).unwrap().unwrap();
    let JsonValue::Object(attachment) = &held_task.fields["reviewCopy"] else {
        panic!("missing review copy");
    };
    let JsonValue::String(dir) = &attachment["dir"] else {
        panic!("missing review copy directory");
    };
    let fresh = PathBuf::from(dir);
    close(&mut services);
    assert_ne!(fresh, copy);
    assert!(!copy.exists(), "previous review copy still exists");
    let new_scratch = fresh.ancestors().nth(2).unwrap().join("scratch/files");
    assert!(!new_scratch.join("left-ready").exists());
    assert_eq!(
        read_packet(&new_scratch.join("worker-review.diff")),
        original
    );
    assert_eq!(
        fs::read(fresh.join("retry-review-20.txt")).unwrap(),
        b"repair from the first turn\n"
    );
    fs::remove_file(armed).unwrap();
    fs::remove_file(marker).unwrap();
    wait_fired(&rig.root, "after-stage", Duration::from_secs(60));
    wait_acked(&rig.root, &request, Duration::from_secs(60));
    wait_two_rounds();
    let (turns, owners, message) = observations();
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    assert_no_wefton_left(&rig.root);
    assert_eq!(fs::read(artifact).unwrap(), b"worker artifact");
    assert_eq!(fs::read(other_name).unwrap(), b"worker artifact");
    assert_eq!(
        turns.len(),
        2,
        "one held turn and one resumed turn: {turns:?}"
    );
    assert!(
        owners.is_empty(),
        "settled review left a route owner: {owners:?}"
    );
    assert!(message.fields.contains_key("route_turn_id"));
    assert_eq!(settlements_for(&rig.root, &request), 1);
    assert_eq!(fs::read(outside.path().join("keep")).unwrap(), b"outside");
    let mut services = compose(&rig.root);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    assert_eq!(store.list_page("review-records", "", 2).unwrap().len(), 1);
    close(&mut services);
}

/// Uncommitted files left by a dead turn are named in the brief and taken
/// over by the retry: one commit holds the effect in the end.
fn uncommitted_files(rig: &Rig) {
    let tag = "U-dirty";
    let name = "ueng";
    let task = create_task(rig, tag);
    let eng = spawn_seat(rig, name, "worker");
    let seat = seat_of(rig, &eng);
    local_git(
        &seat,
        &[
            "checkout",
            "-q",
            "-B",
            &super::soak::seat_branch(PROJECT, name),
        ],
    );
    instrument(&seat, &task, "hold-dirty");
    let asked = ask(rig, &eng, &task);
    let (active, token) = wait_active(&rig.root, &seat, 0, &asked);
    assert_eq!(token, task, "{active}");
    turn_process(&rig.root, &seat).expect("a live turn process");
    let go = seat.join(active.replacen(".soak-active-", ".soak-go-", 1));
    fs::write(&go, &token).unwrap();
    let effect = seat.join(active.replacen(".soak-active-", ".soak-effect-", 1));
    let start = Instant::now();
    while !fs::read_to_string(&effect).is_ok_and(|value| value == token) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "uncommitted: no effect for {task}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let before: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
    assert_eq!(
        before.values().sum::<usize>(),
        0,
        "committed too early: {before:?}"
    );
    assert!(
        !local_git(&seat, &["status", "--porcelain", "--", "soak-tokens"])
            .trim()
            .is_empty(),
        "the effect is not uncommitted"
    );
    let crashed = crash_restart(rig, &seat, &eng);
    release_until_acked(&rig.root, &seat, &task, &asked, Duration::from_secs(300));
    fs::remove_file(seat.join(".soak-handshake")).unwrap();
    eprintln!(
        "uncommitted diag: crashed={crashed:?} actives={:?} state={} settlements={} trace_dirty={}",
        actives(&seat),
        msg_state(&rig.root, PROJECT, &asked),
        settlements_for(&rig.root, &asked),
        trace_of(&seat).contains("RETRY-UNCOMMITTED:"),
    );
    let after: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
    assert_eq!(
        after.values().sum::<usize>(),
        1,
        "take-over lost or doubled: {after:?}"
    );
    let commit = after.keys().next().unwrap().clone();
    let message = local_git(&seat, &["log", "-1", "--format=%s", &commit]);
    assert!(
        message.contains("take over"),
        "the retry did not take over: {message}"
    );
    let trace = trace_of(&seat);
    assert!(
        trace.contains("RETRY-UNCOMMITTED:") && trace.contains("soak-tokens"),
        "the retry was not told the uncommitted files"
    );
    let replies = settled_replies(&rig.root, &asked);
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert!(
        replies[0].contains(&commit),
        "the reply does not name the take-over commit"
    );
}

/// Two commits left by earlier work are both named; the retry adds no third.
fn two_commits(rig: &Rig) {
    let tag = "U-two";
    let name = "utwo";
    let task = create_task(rig, tag);
    let eng = spawn_seat(rig, name, "worker");
    let seat = seat_of(rig, &eng);
    instrument(&seat, &task, "hold-report");
    let asked = ask(rig, &eng, &task);
    let (active, token) = wait_active(&rig.root, &seat, 1, &asked);
    assert_eq!(token, task, "{active}");
    turn_process(&rig.root, &seat).expect("a live turn process");
    let go = seat.join(active.replacen(".soak-active-", ".soak-go-", 1));
    fs::write(&go, &token).unwrap();
    let effect = seat.join(active.replacen(".soak-active-", ".soak-effect-", 1));
    let start = Instant::now();
    while !fs::read_to_string(&effect).is_ok_and(|value| value == token) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "two: no effect for {task}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // A second commit of earlier work, as a second attempt would leave it.
    // Planted before the crash so the retry deterministically sees both.
    fs::write(seat.join("soak-tokens"), format!("{token}\n{token}\n")).unwrap();
    local_git(&seat, &["add", "soak-tokens"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &seat,
        &[&who[..], &["commit", "-qm", "planted second"]].concat(),
    );
    let planted: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
    assert_eq!(planted.values().sum::<usize>(), 2, "{planted:?}");
    crash_restart(rig, &seat, &eng);
    release_until_acked(&rig.root, &seat, &task, &asked, Duration::from_secs(300));
    fs::remove_file(seat.join(".soak-handshake")).unwrap();
    let after: std::collections::BTreeMap<_, _> = effect_commits(&seat, &task);
    assert_eq!(
        after.values().sum::<usize>(),
        2,
        "a third commit was made: {after:?}"
    );
    let trace = trace_of(&seat);
    for commit in after.keys() {
        assert!(
            trace.contains(&format!("RETRY-COMMIT: {commit}")),
            "the retry was not told {commit}"
        );
    }
    let replies = settled_replies(&rig.root, &asked);
    assert_eq!(replies.len(), 1, "{replies:?}");
    for commit in after.keys() {
        assert!(
            replies[0].contains(commit),
            "the reply does not report {commit}"
        );
    }
}

#[test]
fn real_iso_retry_leftover_work() {
    eprintln!("retry leftover program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    start_retry_runner(&rig);
    uncommitted_files(&rig);
    two_commits(&rig);
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    withdraw_all(&rig.root, &rig.home, PROJECT, "human:test");
    let left = queued_ids(&rig.root, PROJECT);
    assert!(left.is_empty(), "queued left: {left:?}");
    assert_no_wefton_left(&rig.root);
}

/// The earlier ref under which the assignment brought another worker's
/// commits into this seat.
/// A hand-over tells the new seat about the earlier work — and nothing of it
/// to the wrong seat: the old seat, set to a new task, hears nothing of the
/// handed-over work.
fn handover(rig: &Rig) {
    let name_a = "hova";
    let task1 = create_task(rig, "H-one");
    let seat_a = spawn_seat(rig, name_a, "worker");
    let folder_a = seat_of(rig, &seat_a);
    instrument(&folder_a, &task1, "serve");
    let asked_a = ask(rig, &seat_a, &task1);
    release_until_acked(
        &rig.root,
        &folder_a,
        &task1,
        &asked_a,
        Duration::from_secs(300),
    );
    fs::remove_file(folder_a.join(".soak-handshake")).unwrap();
    let first: std::collections::BTreeMap<_, _> = effect_commits(&folder_a, &task1);
    assert_eq!(first.values().sum::<usize>(), 1, "{first:?}");
    let commit_a = first.keys().next().unwrap().clone();
    assert_eq!(msg_state(&rig.root, PROJECT, &asked_a), "ACKNOWLEDGED");

    // The hand-over: the same task goes to a new seat, which is told about
    // the earlier commit and reports it instead of working again.
    let name_b = "hovb";
    let seat_b = spawn_seat(rig, name_b, "worker");
    let folder_b = seat_of(rig, &seat_b);
    instrument(&folder_b, &task1, "serve");
    let asked_b = ask_transfer(rig, &seat_b, &task1);
    let branch_before = rev_count(&folder_b);
    release_until_acked(
        &rig.root,
        &folder_b,
        &task1,
        &asked_b,
        Duration::from_secs(300),
    );
    fs::remove_file(folder_b.join(".soak-handshake")).unwrap();
    let trace_b = trace_of(&folder_b);
    let agent_b = rows(&rig.root, PROJECT, "agents")
        .into_iter()
        .find(|row| row["id"] == *seat_b)
        .map(|row| row.to_string())
        .unwrap_or_default();
    eprintln!(
        "handover diag: asked_b={asked_b} branch_before={branch_before} branch_now={} trace_len={} has_commit={} agent_b={}",
        rev_count(&folder_b),
        trace_b.len(),
        trace_b.contains("RETRY-COMMIT:"),
        agent_b.chars().take(1200).collect::<String>(),
    );
    assert!(
        trace_b.contains(&format!("RETRY-COMMIT: {commit_a}")),
        "the new seat was not told the earlier commit"
    );
    // The new seat made no commit of its own on top of the carried work,
    // and over both seats the one earlier commit is still the only effect.
    assert_eq!(
        rev_count(&folder_b),
        branch_before,
        "the new seat committed again"
    );
    let both = effects_over(&[&folder_a, &folder_b], &task1);
    assert_eq!(both.values().sum::<usize>(), 1, "{both:?}");
    assert!(both.contains_key(&commit_a), "{both:?}");
    // The earlier work is in the new seat's branch and worktree.
    local_git(
        &folder_b,
        &["merge-base", "--is-ancestor", &commit_a, "HEAD"],
    );
    let tokens = std::fs::read_to_string(folder_b.join("soak-tokens")).unwrap_or_default();
    assert!(
        tokens.lines().any(|line| line.trim() == task1),
        "the earlier work is not in the new seat's worktree"
    );
    let replies_b = settled_replies(&rig.root, &asked_b);
    assert_eq!(replies_b.len(), 1, "{replies_b:?}");
    assert!(
        replies_b[0].contains(&commit_a),
        "the new seat did not report the earlier commit"
    );

    // The old seat, set to a new task, hears nothing of the handed-over work.
    // The ask comes first: the stand swaps the seat fresh, which would move
    // a handshake written before it away. No turn can start meanwhile.
    runner_stop(&rig.root, &rig.home, PROJECT, &rig.lead);
    let task2 = create_task(rig, "H-two");
    let asked_a2 = ask(rig, &seat_a, &task2);
    instrument(&folder_a, &task2, "serve");
    start_retry_runner(rig);
    release_until_acked(
        &rig.root,
        &folder_a,
        &task2,
        &asked_a2,
        Duration::from_secs(300),
    );
    fs::remove_file(folder_a.join(".soak-handshake")).unwrap();
    let trace_a2 = trace_of(&folder_a);
    assert!(
        !trace_a2.contains("RETRY-COMMIT:") && !trace_a2.contains("RETRY-EARLIER:"),
        "the wrong seat was told about handed-over work"
    );
    let replies_a2 = settled_replies(&rig.root, &asked_a2);
    assert_eq!(replies_a2.len(), 1, "{replies_a2:?}");
    assert!(
        !replies_a2[0].contains("Already done"),
        "the wrong seat reported handed-over work"
    );
    let second: std::collections::BTreeMap<_, _> = effect_commits(&folder_a, &task2);
    assert_eq!(second.values().sum::<usize>(), 1, "{second:?}");
}

/// A turn that ignores the brief and commits again: the second commit is
/// seen as a duplicate effect, the earlier one kept in its history.
fn ignore_brief(rig: &Rig) {
    let name_c = "higc";
    let task = create_task(rig, "I-one");
    let seat_c = spawn_seat(rig, name_c, "worker");
    let folder_c = seat_of(rig, &seat_c);
    instrument(&folder_c, &task, "serve");
    let asked_c = ask(rig, &seat_c, &task);
    release_until_acked(
        &rig.root,
        &folder_c,
        &task,
        &asked_c,
        Duration::from_secs(300),
    );
    fs::remove_file(folder_c.join(".soak-handshake")).unwrap();
    let first: std::collections::BTreeMap<_, _> = effect_commits(&folder_c, &task);
    assert_eq!(first.values().sum::<usize>(), 1, "{first:?}");
    let commit_c = first.keys().next().unwrap().clone();

    let name_d = "higd";
    let seat_d = spawn_seat(rig, name_d, "worker");
    let folder_d = seat_of(rig, &seat_d);
    local_git(
        &folder_d,
        &[
            "checkout",
            "-q",
            "-B",
            &super::soak::seat_branch(PROJECT, name_d),
        ],
    );
    instrument(&folder_d, &task, "ignore-report");
    let asked_d = ask_transfer(rig, &seat_d, &task);
    let branch_before = rev_count(&folder_d);
    release_until_acked(
        &rig.root,
        &folder_d,
        &task,
        &asked_d,
        Duration::from_secs(300),
    );
    fs::remove_file(folder_d.join(".soak-handshake")).unwrap();
    // The brief named the earlier commit, and the turn ignored it.
    let trace_d = trace_of(&folder_d);
    assert!(
        trace_d.contains(&format!("RETRY-COMMIT: {commit_c}")),
        "the ignoring turn was never told"
    );
    assert!(
        !trace_d.contains("retry-brief-seen"),
        "the ignoring turn read the brief after all"
    );
    assert_eq!(
        rev_count(&folder_d),
        branch_before + 1,
        "the ignoring turn did not commit its redo"
    );
    let commit_d = head_of(&folder_d);
    assert_ne!(commit_c, commit_d);
    let both = effects_over(&[&folder_c, &folder_d], &task);
    assert_eq!(both.values().sum::<usize>(), 2, "{both:?}");
    assert!(
        both.contains_key(&commit_c) && both.contains_key(&commit_d),
        "{both:?}"
    );
    let replies_d = settled_replies(&rig.root, &asked_d);
    let unreg = leader_notices(&rig.root, &rig.lead, "worker_report_unregistered");
    eprintln!(
        "ignore diag: state={} revision={} replies={} unreg={} reply0={}",
        task_field(&rig.root, &task, "state"),
        task_field(&rig.root, &task, "reportRevision"),
        replies_d.len(),
        unreg.len(),
        replies_d
            .first()
            .map(|r| r.chars().take(600).collect::<String>())
            .unwrap_or_default(),
    );
    eprintln!("ignore diag task={task}");
    for (i, notice) in unreg.iter().enumerate() {
        eprintln!(
            "ignore diag unreg{i}={}",
            notice.chars().take(300).collect::<String>()
        );
    }
    let intents: Vec<_> = rows(&rig.root, PROJECT, "turn-intents")
        .into_iter()
        .filter(|row| row["fields"]["messageId"] == asked_d)
        .map(|row| row.to_string())
        .collect();
    eprintln!(
        "ignore diag intents={} assignee={} ownerEpoch={} msgEpoch={} branch={} status={} head={}",
        intents.len(),
        task_field(&rig.root, &task, "assignee"),
        task_field(&rig.root, &task, "ownerEpoch"),
        rows(&rig.root, PROJECT, "messages")
            .into_iter()
            .find(|row| row["id"] == asked_d)
            .map(|row| row["fields"]["ownerEpoch"].to_string())
            .unwrap_or_default(),
        local_git(&folder_d, &["symbolic-ref", "--quiet", "HEAD"]).trim(),
        local_git(
            &folder_d,
            &["status", "--porcelain", "--untracked-files=all"]
        )
        .chars()
        .take(300)
        .collect::<String>(),
        head_of(&folder_d),
    );
    for (i, intent) in intents.iter().enumerate() {
        eprintln!(
            "ignore diag intent{i}={}",
            intent.chars().take(800).collect::<String>()
        );
    }
    wait_reported(&rig.root, &task, Duration::from_secs(300));
    assert_eq!(task_field(&rig.root, &task, "state"), "REPORTED");
    assert_eq!(task_field(&rig.root, &task, "tip"), commit_d);
    // Not lost: both commits are still there to be kept or dropped, the
    // earlier one kept in the redo's history.
    assert_eq!(head_of(&folder_c), commit_c);
    local_git(
        &folder_d,
        &["merge-base", "--is-ancestor", &commit_c, &commit_d],
    );
}

#[test]
fn real_iso_retry_handover_and_ignore() {
    eprintln!("retry handover program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    let runner = wefton_testkit::RunnerStopGuard::new(
        env!("CARGO_BIN_EXE_wefton"),
        rig.root.clone(),
        PROJECT,
        format!("agent:{}", rig.lead),
        |dir| Box::new(crate::harness::review_loop::bind(&dir)),
    );
    start_retry_runner(&rig);
    handover(&rig);
    ignore_brief(&rig);
    // Wait for the runner even if systemd unloads its unit during stop.
    drop(runner);
    withdraw_all(&rig.root, &rig.home, PROJECT, "human:test");
    let left = queued_ids(&rig.root, PROJECT);
    assert!(left.is_empty(), "queued left: {left:?}");
    assert_no_wefton_left(&rig.root);
}

/// Only the daemon dies. Release the original vendor *after* its replacement
/// takes over. A second turn cannot answer for it, even on the same seat.
#[test]
fn real_iso_verifyfixa_runner_restart_keeps_the_original_vendor() {
    use wefton_process::runner_unit;
    if !runner_unit::is_available() {
        eprintln!("SKIP: no systemd user manager");
        return;
    }
    eprintln!("runner restart program {}", env!("CARGO_BIN_EXE_wefton"));
    let rig = setup();
    let worker = spawn_seat(&rig, "restart", "worker");
    let seat = seat_of(&rig, &worker);
    let task = create_task(&rig, "survive");
    instrument(&seat, &task, "serve-report");
    let asked = ask(&rig, &worker, &task);
    runner_start(&rig.root, &rig.home, PROJECT, &rig.lead);
    let (active, token) = wait_active(&rig.root, &seat, 0, &asked);
    assert_eq!(token, task);
    let (pid, started) = daemon_identity(&rig.root).unwrap();
    let unit = || runner_unit::query_runner_unit(&rig.root, PROJECT);
    assert!(pid > 1 && pid == unit().unwrap().main_pid && proc_cmdline(pid).contains("runner"));
    assert!(wefton_testkit::testproc::kill9_transient(
        pid,
        started,
        &rig.root.to_string_lossy(),
        "fixture daemon"
    ));
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        if let Some(next) = unit()
            && next.main_pid > 1
            && next.main_pid != pid
            && next.n_restarts > 0
            && holder_pid(&rig.root, PROJECT) == Some(next.main_pid)
        {
            break;
        }
        assert!(Instant::now() < end, "no replacement daemon");
        std::thread::sleep(Duration::from_millis(100));
    }
    fs::write(
        seat.join(active.replacen(".soak-active-", ".soak-go-", 1)),
        token,
    )
    .unwrap();
    wait_acked(&rig.root, &asked, Duration::from_secs(40));
    wait_reported(&rig.root, &task, Duration::from_secs(30));
    assert_eq!(actives(&seat), [active]);
    assert_eq!(effect_commits(&seat, &task).values().sum::<usize>(), 1);
}
