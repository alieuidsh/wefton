//! A real restricted-token child (the agent token: restricting SIDs, low integrity, its own job
//! and desktop) cannot read or list red-listed objects while the red list is held, keeps reading
//! the unlisted ones, and reads everything again once the hold is released.

#![cfg(windows)]

use std::collections::BTreeMap;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_isolation_backends::red_list_rules::CompiledRedList;
use wefton_isolation_backends::win_red_list::window_ledger::WindowHold;
use wefton_isolation_backends::win_red_list::{RedListLaunch, enforce, reconcile};
use wefton_process::win_process::{
    JobLimits, RestrictedTokenPlan, create_restricted_job, revoke_window_objects,
    spawn_restricted_suspended, terminate_job,
};

const CHILD_TEST: &str = "win_red_list_acceptance::red_list_child";
const CHILD_ROLE: &str = "WEFTON_RED_LIST_CHILD";
const BOUND: Duration = Duration::from_secs(30);
/// The test install's SID triple (one environment SID for every launch, as in an install).
const TRIPLE: &str = "424242-424242-7000";

fn plan() -> RestrictedTokenPlan {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    RestrictedTokenPlan::new(
        &format!(
            "S-1-5-21-{TRIPLE}-{}",
            160_000 + NEXT.fetch_add(1, Ordering::Relaxed)
        ),
        &format!("S-1-5-21-{TRIPLE}-1000"),
        None,
    )
    .expect("test plan is well formed")
}

/// A folder under the cargo target folder, which every restricted token can read (the test
/// binary itself runs from there).
fn workdir(tag: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "red-list-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test work folder");
    dir
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("fixture folder");
    std::fs::write(path, text).expect("fixture file");
}

/// The red list with every catalogue variable pointed at a missing folder of the fixture, so the
/// test never touches this machine's real tool folders.
fn red_list(root: &Path, data: &Path) -> std::sync::Arc<CompiledRedList> {
    let unset = root.join("unset-env").to_string_lossy().into_owned();
    let mut overrides = BTreeMap::new();
    for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
        overrides.insert(name.to_owned(), unset.clone());
    }
    for line in wefton_isolation_backends::HOST_RED_LIST_CATALOGUE.lines() {
        if let Some((_, rest)) = line.split_once(" $") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            overrides.insert(name, unset.clone());
        }
    }
    CompiledRedList::compile(&[], Some(data), Some(&overrides)).expect("red list compiles")
}

fn environment(probes: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for name in [
        "SystemRoot",
        "windir",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "OS",
    ] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.to_string(), value);
        }
    }
    let root = std::env::var("SystemRoot").expect("SystemRoot is set on Windows");
    env.insert("PATH".to_string(), format!(r"{root}\System32;{root}"));
    env.insert(CHILD_ROLE.to_string(), probes.to_string());
    env
}

/// Runs the restricted child, which tries each `read:<file>` / `list:<folder>` and reports.
fn run_child(
    data: &Path,
    plan: &RestrictedTokenPlan,
    cwd: &Path,
    probes: &[String],
) -> BTreeMap<String, bool> {
    let request = ProcessSpawnRequest {
        command: std::env::current_exe()
            .expect("test exe path")
            .to_string_lossy()
            .into_owned(),
        argv: vec![
            "--exact".to_string(),
            CHILD_TEST.to_string(),
            "--nocapture".to_string(),
            "--test-threads=1".to_string(),
        ],
        cwd: cwd.to_path_buf(),
        environment: environment(&probes.join("|")),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "red-list-acceptance".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 20_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let mut window = WindowHold::acquire(data, plan.environment_sid()).expect("window hold");
    let job = create_restricted_job(&JobLimits::retained_defaults()).expect("restricted job");
    let suspended = spawn_restricted_suspended(&job, &request, plan, &window, None)
        .unwrap_or_else(|error| panic!("restricted spawn failed: {error:?}"));
    let child = suspended.resume().expect("restricted child resumes");
    let stdout = child.take_stdout().expect("stdout pipe");
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + BOUND;
    let mut seen = BTreeMap::new();
    let mut other = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(left) {
            Ok(line) if line.contains("REDLIST-DONE") => break,
            Ok(line) => match line.find("REDLIST ") {
                Some(at) => {
                    let report = &line[at + "REDLIST ".len()..];
                    let (verdict, probe) = report.split_once(' ').expect("report shape");
                    seen.insert(probe.to_string(), verdict == "ok");
                }
                None => other.push(line),
            },
            Err(error) => panic!("restricted child gave no report ({error:?}); output: {other:?}"),
        }
    }
    let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
    assert!(job.member_pids().expect("job members").is_empty());
    window.try_release().expect("window entries released");
    assert_eq!(
        wefton_process::win_process::window_entries_naming(plan.environment_sid())
            .expect("window entries read"),
        0,
        "no window entry of the install outlives its last launch"
    );
    seen
}

#[test]
fn red_list_child() {
    let Ok(probes) = std::env::var(CHILD_ROLE) else {
        return;
    };
    let mut out = std::io::stdout();
    for probe in probes.split('|') {
        let ok = match probe.split_once(':') {
            Some(("read", path)) => std::fs::read(path).is_ok(),
            Some(("list", path)) => std::fs::read_dir(path).is_ok(),
            _ => false,
        };
        writeln!(out, "REDLIST {} {probe}", if ok { "ok" } else { "denied" }).unwrap();
    }
    writeln!(out, "REDLIST-DONE").unwrap();
    out.flush().unwrap();
}

/// Launches stamp this logon session's window stations for the test install. Dropping this
/// removes those entries, passed or failed: an entry left for the test install refuses every
/// other install's launches in this session (`session_station_unsafe`) until the next sign-in.
struct WindowEntries {
    _install: std::sync::MutexGuard<'static, ()>,
}

impl WindowEntries {
    fn take() -> Self {
        // These fixtures use independent ledgers for one synthetic install SID.
        static INSTALL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        Self {
            _install: INSTALL.lock().unwrap_or_else(|err| err.into_inner()),
        }
    }
}

impl Drop for WindowEntries {
    fn drop(&mut self) {
        let _ = revoke_window_objects(&format!("S-1-5-21-{TRIPLE}-1000"));
    }
}

#[test]
fn restricted_child_cannot_read_or_list_red_objects_while_unlisted_ones_stay_readable() {
    // Removes the test install's window-station entries even when an assertion fails.
    let _entries = WindowEntries::take();
    let root = workdir("child");
    let project = root.join("project");
    let data = root.join("data");
    write(&project.join("open/notes.txt"), "plain notes");
    write(&project.join("src/main.rs"), "fn main() {}");
    write(&project.join(".env"), "TOKEN=fixture");
    write(&project.join("vault/inner.txt"), "fixture secret");
    write(&project.join("vault/sub/deep.txt"), "fixture secret");
    // A user-added entry next to the built-in `.env` rule.
    write(&data.join("red-list.txt"), "**/vault\n");
    let red = red_list(&root, &data);
    let plan = plan();
    let launch = RedListLaunch {
        data_root: data.clone(),
        homes: Vec::new(),
        scope_roots: vec![project.clone()],
        granted: Vec::new(),
        agent_sid: plan.agent_sid().to_string(),
        restricting_sids: plan.restricting_sids(),
    };
    let unlisted = [
        format!("list:{}", project.join("open").display()),
        format!("read:{}", project.join("open/notes.txt").display()),
        format!("read:{}", project.join("src/main.rs").display()),
    ];
    let red_objects = [
        format!("list:{}", project.join("vault").display()),
        format!("read:{}", project.join("vault/inner.txt").display()),
        format!("read:{}", project.join("vault/sub/deep.txt").display()),
        format!("read:{}", project.join(".env").display()),
    ];
    let probes: Vec<String> = unlisted.iter().chain(&red_objects).cloned().collect();

    // Without the hold the agent token reads all of it: the fixture is not vacuous.
    let before = run_child(&data, &plan, &project, &probes);
    for probe in &probes {
        assert_eq!(before.get(probe), Some(&true), "{probe}: {before:?}");
    }

    let started = Instant::now();
    let hold = enforce(&launch, &red).expect("red list enforced");
    let cost = started.elapsed();
    let during = run_child(&data, &plan, &project, &probes);
    for probe in &unlisted {
        assert_eq!(
            during.get(probe),
            Some(&true),
            "unlisted stays readable: {probe}"
        );
    }
    for probe in &red_objects {
        assert_eq!(
            during.get(probe),
            Some(&false),
            "red object hidden: {probe}"
        );
    }
    for file in ["vault/inner.txt", "vault/sub/deep.txt", ".env"] {
        assert!(
            std::fs::read(project.join(file)).is_ok(),
            "the owner keeps access to {file}"
        );
    }
    eprintln!(
        "red list held: {} red roots, {} objects written, {cost:?}",
        hold.hidden().len(),
        hold.objects_written()
    );
    hold.release().expect("released");

    let after = run_child(&data, &plan, &project, &probes);
    for probe in &probes {
        assert_eq!(after.get(probe), Some(&true), "readable again: {probe}");
    }
    assert_eq!(reconcile(&data).expect("reconcile").kept, 0);
    // The launches stamped the logon session's window station for the test install: remove it.
    revoke_window_objects(&format!("S-1-5-21-{TRIPLE}-1000")).expect("window entries revoked");
    let _ = std::fs::remove_dir_all(&root);
}

/// Starts the probe child (no probes: it reports and exits) under `window`, then closes its job.
fn launch_and_close(plan: &RestrictedTokenPlan, cwd: &Path, window: &WindowHold) {
    let request = ProcessSpawnRequest {
        command: std::env::current_exe()
            .expect("test exe path")
            .to_string_lossy()
            .into_owned(),
        argv: vec![
            "--exact".to_string(),
            CHILD_TEST.to_string(),
            "--nocapture".to_string(),
            "--test-threads=1".to_string(),
        ],
        cwd: cwd.to_path_buf(),
        environment: environment(""),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "window-ledger-acceptance".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 20_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let job = create_restricted_job(&JobLimits::retained_defaults()).expect("restricted job");
    let child = spawn_restricted_suspended(&job, &request, plan, window, None)
        .unwrap_or_else(|error| panic!("restricted spawn failed: {error:?}"))
        .resume()
        .expect("restricted child resumes");
    drop(child);
    let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
    assert!(job.member_pids().expect("job members").is_empty());
}

fn entries(plan: &RestrictedTokenPlan) -> u32 {
    wefton_process::win_process::window_entries_naming(plan.environment_sid())
        .expect("window entries read")
}

/// The window entries a launch writes are recorded first and stay while any live launch of the
/// install holds them; the last release removes them.
#[test]
fn window_entries_stay_while_another_launch_holds_them_and_go_with_the_last() {
    let _entries = WindowEntries::take();
    let root = workdir("window-live");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let plan = plan();
    let mut first = WindowHold::acquire(&data, plan.environment_sid()).expect("first hold");
    launch_and_close(&plan, &root, &first);
    assert!(entries(&plan) > 0, "the launch wrote its window entries");
    let mut second = WindowHold::acquire(&data, plan.environment_sid()).expect("second hold");
    first.try_release().expect("first release");
    assert!(
        entries(&plan) > 0,
        "a live hold of the same install keeps the entries"
    );
    second.try_release().expect("second release");
    assert_eq!(entries(&plan), 0, "the last release removes every entry");
    let left: Vec<_> = std::fs::read_dir(data.join("window-acl"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != "ledger.lock")
        .collect();
    assert!(left.is_empty(), "no hold record is left: {left:?}");
}

/// A launch whose owner ended without releasing (crash, kill) leaves its record; reconcile, which
/// every new hold and the host start run, removes the install's window entries.
#[test]
fn window_entries_of_an_ended_holder_are_removed_by_reconcile() {
    let _entries = WindowEntries::take();
    let root = workdir("window-ended");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let plan = plan();
    let window = WindowHold::acquire(&data, plan.environment_sid()).expect("hold");
    launch_and_close(&plan, &root, &window);
    assert!(entries(&plan) > 0, "the launch wrote its window entries");
    // The owner "dies": the record stays, naming a process that no longer runs (same pid, other
    // creation time).
    let record = window.record_path();
    window.keep_for_reconcile();
    let text = std::fs::read_to_string(&record).expect("hold record");
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["creation"] = serde_json::Value::String("1".into());
    let ended = record.with_file_name(format!("{}-1-0.json", std::process::id()));
    std::fs::write(&ended, value.to_string()).unwrap();
    std::fs::remove_file(&record).unwrap();
    let report = wefton_isolation_backends::win_red_list::window_ledger::reconcile(&data)
        .expect("reconcile");
    assert_eq!(report.settled, 1, "{report:?}");
    assert!(report.entries_removed > 0, "{report:?}");
    assert_eq!(
        entries(&plan),
        0,
        "no window entry of the ended holder is left"
    );
    assert!(!ended.exists());
}

/// A damaged hold record refuses the next hold (fail closed), naming the file.
#[test]
fn a_damaged_window_record_refuses_the_next_hold() {
    let root = workdir("window-damaged");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let plan = plan();
    let window = WindowHold::acquire(&data, plan.environment_sid()).expect("hold");
    let record = window.record_path();
    drop(window);
    let damaged = record.with_file_name("1-2-3.json");
    std::fs::write(&damaged, b"{not a record").unwrap();
    let error = WindowHold::acquire(&data, plan.environment_sid()).expect_err("damaged refuses");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "window_ledger_damaged".into()
        )),
        "{error:?}"
    );
    std::fs::remove_file(&damaged).unwrap();
}
