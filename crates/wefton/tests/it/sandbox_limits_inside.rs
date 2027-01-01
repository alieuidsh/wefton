//! One real test per kind of start: each starts the real thing and reads
//! that start's own limits (cgroup plus status). A start that never
//! appears fails.
#![cfg(target_os = "linux")]

use crate::sandbox_limits_cgroup as cg;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_11111111111111111111111111111111";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}
fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}
fn put<const N: usize>(s: &dyn StorePort, c: &str, id: &str, f: [(&str, JsonValue); N]) {
    let fields = f.map(|(key, value)| (key.to_owned(), value)).into();
    s.insert(
        c,
        &InsertRecord {
            id: id.into(),
            fields,
        },
    )
    .unwrap();
}
fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}
fn close(services: &mut wefton_cli::compose::ServiceSet) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    wefton_cli::compose::close_service_set(
        services,
        &PlatformDeadline {
            operation_id: "close-fixture".into(),
            phase: "close".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    )
    .unwrap();
}
fn seed(root: &Path, workspace: &Path) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let bwrap = fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap");
    let repo = text(workspace.to_str().unwrap());
    let timeouts = object([("totalMs", number(120_000))]);
    let sandbox = object([
        ("runtime", text("bubblewrap")),
        ("executable", text(bwrap.to_str().unwrap())),
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
    // The vendor does not matter to a sandbox test: answer off so the
    // review assigns instead of asking.
    let policy = object([
        ("limits", object([("timeouts", timeouts)])),
        ("sandbox", sandbox),
        ("review", object([("diversity", text("off"))])),
    ]);
    put(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("project")),
            ("repo", repo),
            ("policyRevision", number(1)),
            ("policy", policy),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ],
    );
    let authz = state
        .store()
        .get("effect-authorization", "current")
        .unwrap();
    if authz.is_none() {
        let grants = [
            ("authorizationRevision", number(1)),
            ("roleGrants", object([])),
        ];
        put(state.store(), "effect-authorization", "current", grants);
    }
    let _ = state.store().delete("model-policy", "policy", None);
    close(&mut services);
}
fn digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn parse_json(output: &std::process::Output, what: &str) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .or_else(|_| {
            serde_json::from_slice::<serde_json::Value>(
                output
                    .stdout
                    .trim_ascii_end()
                    .rsplit(|b| *b == b'\n')
                    .next()
                    .unwrap(),
            )
        })
        .unwrap()
}

/// A project with reviewed stand-in runtimes, ready for turns.
struct Fixture {
    _temp: tempfile::TempDir,
    dir: std::path::PathBuf,
    home: std::path::PathBuf,
    data: std::path::PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let data = dir.join("data");
        let home = dir.join("home");
        let repo = dir.join("repo");
        for path in [&data, &home, &repo] {
            fs::create_dir(path).unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        let logins = data.join("logins");
        for (vendor, file) in [("xai.grok", "auth.json"), ("github.copilot", "config.json")] {
            let folder = logins.join(vendor);
            fs::create_dir_all(&folder).unwrap();
            for dir in [&data, &logins, &folder] {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let fixture = folder.join(file);
            fs::write(&fixture, "{}").unwrap();
            fs::set_permissions(fixture, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(repo.join("work.txt"), "the worker's work").unwrap();
        let ident = ["-c", "user.email=t@t", "-c", "user.name=t"];
        let mut add = ident.to_vec();
        add.extend(["add", "."]);
        let mut commit = ident.to_vec();
        commit.extend(["commit", "-m", "work"]);
        for args in [vec!["init", "-b", "main"], add, commit] {
            let ok = std::process::Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?} failed");
        }
        fs::write(
            data.join("sandbox.json"),
            r#"{"runtime":"bubblewrap","executable":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
        seed(&data, &repo);
        let runtimes = [
            (
                "github.copilot",
                "copilot",
                include_bytes!("fixtures/reviewed_acp_copilot.py").as_slice(),
            ),
            (
                "xai.grok",
                "grok",
                include_bytes!("fixtures/reviewed_acp_grok.py").as_slice(),
            ),
        ];
        let mut services = compose(&data);
        for (id, slug, bytes) in runtimes {
            fs::create_dir(home.join(format!(".{slug}"))).unwrap();
            let bin = dir.join(slug);
            fs::write(&bin, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let meta = JsonValue::Object([("id".to_owned(), JsonValue::String(id.into()))].into());
            let manifest = object([
                ("kind", JsonValue::String("AgentRuntimePlugin".into())),
                ("metadata", meta),
            ]);
            let state = &services.state_inputs().unwrap().state;
            use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};
            let runtime = ReadyRuntime {
                id,
                plugin_version: "1.0.0",
                binary_path: bin.to_str().unwrap(),
                digest: &digest(bytes),
                actor: "human:tester",
                manifest: &manifest,
                tested_at: std::time::SystemTime::now(),
                data_dir_identity: data.to_str().unwrap(),
                schema_hash: Some(&"a".repeat(64)),
                outside_sandbox: true,
                source_path: None,
            };
            mark_ready(state.filesystem(), &runtime).unwrap();
            fs::write(
                home.join(format!(".{slug}/config.json")),
                "{\"token\":\"t\"}",
            )
            .unwrap();
        }
        close(&mut services);
        Self {
            _temp: temp,
            dir,
            home,
            data,
        }
    }
    fn base(&self, args: &[&str]) -> std::process::Command {
        let cli = std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into());
        let mut cmd = wefton_testkit::wefton_command_from(cli);
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_RUNTIME_LIST", "reviewed-acp")
            .current_dir(&self.dir)
            .args(args);
        cmd
    }
    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = self.base(args);
        cmd.args(["--json", "--data-dir"]).arg(&self.data);
        if args != ["status"] && !["doctor", "index"].contains(args.first().unwrap_or(&"")) {
            cmd.args(["--actor", "human:tester"]);
        }
        cmd
    }
    /// Same environment, no appended flags: some subcommands take none.
    fn command_raw(&self, args: &[&str]) -> std::process::Command {
        let mut cmd = self.base(args);
        cmd.args(["--data-dir"]).arg(&self.data);
        cmd
    }
}
fn leader_args() -> [&'static str; 16] {
    [
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--name",
        "main",
        "--role",
        "leader",
        "--runtime",
        "github.copilot",
        "--model",
        "m-b",
        "--effort",
        "high",
        "--task-title",
        "lead",
    ]
}
fn role_args<'a>(
    role: &'a str,
    slug: &'static str,
    runtime: &'static str,
    from: &'a str,
) -> Vec<&'a str> {
    vec![
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--name",
        slug,
        "--role",
        role,
        "--runtime",
        runtime,
        "--model",
        "m-b",
        "--task-title",
        "ask",
        "--task-text",
        "reply please",
        "--from",
        from,
    ]
}
fn comm_of(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .unwrap_or_default()
        .trim()
        .to_string()
}
fn ppid_of(pid: u32) -> u32 {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .unwrap_or_default()
        .split_whitespace()
        .nth(3)
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
}
/// The start carrying `needle`: its bwrap plus the first non-bwrap below it.
fn turn_guest(needle: &str, child: &mut std::process::Child, what: &str) -> Option<(u32, u32)> {
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let mut kids: std::collections::HashMap<u32, Vec<u32>> = Default::default();
        let mut bwraps = Vec::new();
        let mut guests = Vec::new();
        if let Ok(proc) = fs::read_dir("/proc") {
            for entry in proc.flatten() {
                let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                    continue;
                };
                kids.entry(ppid_of(pid)).or_default().push(pid);
                let line = fs::read(entry.path().join("cmdline")).unwrap_or_default();
                if !String::from_utf8_lossy(&line).contains(needle) {
                    continue;
                }
                let words: Vec<&[u8]> = line.split(|b| *b == 0).collect();
                if comm_of(pid) == "bwrap" {
                    if !cg::is_host_git_bwrap(&words) && !cg::is_preflight_bwrap(&words) {
                        bwraps.push(pid);
                    }
                } else {
                    guests.push(pid);
                }
            }
        }
        for guest in guests {
            if comm_of(ppid_of(guest)) == "bwrap" {
                return Some((ppid_of(guest), guest));
            }
        }
        for bwrap in bwraps {
            let mut frontier = kids.get(&bwrap).cloned().unwrap_or_default();
            for _ in 0..5 {
                let is_bwrap = |pid: u32| comm_of(pid) == "bwrap";
                let (below, here): (Vec<u32>, Vec<u32>) =
                    frontier.into_iter().partition(|pid| is_bwrap(*pid));
                if let Some(guest) = here.into_iter().find(|pid| !is_bwrap(*pid)) {
                    return Some((bwrap, guest));
                }
                if below.is_empty() {
                    break;
                }
                frontier = below
                    .into_iter()
                    .flat_map(|pid| kids.get(&pid).cloned().unwrap_or_default())
                    .collect();
            }
        }
        if child.try_wait().unwrap().is_some() {
            return None;
        }
        if Instant::now() >= end {
            panic!("{what}: the turn start never appeared");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
/// The processor limit of the pid's own cgroup (helper budgets cap it).
fn assert_cpu(pid: u32, capped: bool, what: &str) {
    let Some((cgroup, _, _)) = cg::cgroup_limits_of(pid) else {
        panic!("{what}: pid {pid} is gone before its cgroup could be read");
    };
    let max = fs::read_to_string(format!("{cgroup}/cpu.max")).unwrap_or_default();
    let mut words = max.split_whitespace();
    let quota = words.next().unwrap_or_default();
    assert!(words.next().is_some(), "{what}: pid {pid} has no cpu.max");
    if capped {
        assert!(
            quota.parse::<u64>().is_ok_and(|n| n > 0),
            "{what}: pid {pid} cgroup {cgroup} has no cpu quota"
        );
    }
}
fn assert_start(bwrap: u32, guest: u32, cpu_capped: bool, what: &str) {
    cg::assert_own_scope(guest, what);
    cg::assert_scoped(guest, what);
    assert_cpu(guest, cpu_capped, what);
    cg::assert_seccomp_filtered(guest, what);
    let line = fs::read(format!("/proc/{bwrap}/cmdline")).unwrap_or_default();
    let args: Vec<&[u8]> = line.split(|b| *b == 0).collect();
    cg::assert_seccomp_argv(&args, what);
}
fn spawn_id(fixture: &Fixture, args: &[&str], what: &str) -> String {
    let out = fixture.command(args).output().unwrap();
    parse_json(&out, what)["agentId"]
        .as_str()
        .unwrap()
        .to_string()
}
fn spawn_agent(fixture: &Fixture, args: &[&str], what: &str) -> (String, String, String) {
    let out = fixture.command(args).output().unwrap();
    let worker = parse_json(&out, what);
    assert_eq!(worker["model"], "m-b");
    (
        worker["agentId"].as_str().unwrap().to_string(),
        worker["runId"]
            .as_str()
            .expect("runId in spawn output")
            .to_string(),
        worker["taskId"].as_str().unwrap_or_default().to_string(),
    )
}
fn turn_scoped(fixture: &Fixture, agent: &str, run: Option<&str>, write: bool, what: &str) {
    let mut args = vec![
        "session",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--agent",
        agent,
    ];
    if write {
        args.push("--write");
    }
    if let Some(run) = run {
        args.extend(["--run-id", run]);
    }
    let mut child = fixture
        .command(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    // The turn's own sandbox carries the agent's state bind; the home
    // itself is covered, never bound, so it names nothing here. The id is
    // unique to this turn, so no other seat's launch can match.
    let Some((bwrap, guest)) = turn_guest(agent, &mut child, what) else {
        let out = child.wait_with_output().unwrap();
        panic!(
            "{what}: the turn start never appeared; the run ended: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    };
    assert_start(bwrap, guest, false, what);
    parse_json(&child.wait_with_output().unwrap(), what);
}

#[test]
fn real_iso_sandbox_limits_leader_runs_no_turn() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("leader run") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    let fixture = Fixture::new();
    let leader = spawn_id(&fixture, &leader_args(), "leader spawn");
    let args = [
        "session",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--agent",
        &leader,
    ];
    let out = fixture.command(&args).output().unwrap();
    assert!(!out.status.success(), "a leader run must be refused");
    let answer: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(answer["reason"], "session_message_unavailable", "{answer}");
}

#[test]
fn real_iso_sandbox_limits_worker_turn_runs_scoped() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("worker turn") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    let fixture = Fixture::new();
    let leader = spawn_id(&fixture, &leader_args(), "leader spawn");
    let args = role_args("worker", "grok", "xai.grok", &leader);
    let (agent, run, _) = spawn_agent(&fixture, &args, "worker spawn");
    turn_scoped(&fixture, &agent, Some(&run), true, "worker turn");
}

#[test]
fn real_iso_sandbox_limits_reviewer_turn_runs_scoped() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("reviewer turn") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    let fixture = Fixture::new();
    let leader = spawn_id(&fixture, &leader_args(), "leader spawn");
    let args = role_args("worker", "copilot", "github.copilot", &leader);
    let (worker, _, task) = spawn_agent(&fixture, &args, "worker spawn");
    let args = role_args("reviewer", "reviewer", "github.copilot", &leader);
    let reviewer = spawn_id(&fixture, &args, "reviewer spawn");
    let head = commit_worker_file(&fixture, &worker);
    let summary = format!("TASK_REPORT {task}: COMPLETE tip={head} did the work.");
    let actor = format!("agent:{worker}");
    let args = [
        "task",
        "report",
        &task,
        "--summary",
        &summary,
        "--actor",
        &actor,
    ];
    let out = fixture.command_raw(&args).output().unwrap();
    parse_json(&out, "task report");
    let args = [
        "review",
        "assign",
        &task,
        "--project",
        PROJECT,
        "--reviewer",
        &reviewer,
    ];
    let out = fixture.command(&args).output().unwrap();
    let assign = parse_json(&out, "review assign");
    let run = assign["review_request"]["runId"].as_str();
    turn_scoped(&fixture, &reviewer, run, true, "reviewer turn");
}

/// Give the worker's worktree its own commit, as real work would: a
/// COMPLETE report is filed against the worktree HEAD. Returns the tip.
fn commit_worker_file(fixture: &Fixture, agent: &str) -> String {
    fn git(dir: &str, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
    }
    let mut services = compose(&fixture.data);
    let inputs = services.state_inputs().unwrap();
    let row = inputs
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("agents", agent)
        .unwrap()
        .unwrap_or_else(|| panic!("no agent row for {agent}"));
    let worktree = match row.fields.get("worktree") {
        Some(JsonValue::String(path)) => path.clone(),
        other => panic!("worker {agent} has no worktree yet: {other:?}"),
    };
    close(&mut services);
    fs::write(
        Path::new(&worktree).join("work.txt"),
        "the worker's finished work",
    )
    .unwrap();
    let mut commit = vec!["-c", "user.email=t@t", "-c", "user.name=t"];
    commit.extend(["commit", "-qm", "finish"]);
    for args in [vec!["add", "work.txt"], commit] {
        assert!(
            git(&worktree, &args).status.success(),
            "git {args:?} failed"
        );
    }
    let out = git(&worktree, &["rev-parse", "HEAD"]);
    assert!(out.status.success(), "git rev-parse HEAD failed");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
#[cfg(feature = "test-runtime")]
fn real_iso_sandbox_limits_pi_and_relay_run_scoped() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("pi") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    let path = std::env::var_os("WEFTON_PI_ARCHIVE").map(std::path::PathBuf::from);
    let Some(archive) = path.filter(|path| path.is_file()) else {
        assert!(
            std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|v| v != "1"),
            "WEFTON_REQUIRE_REAL_BWRAP=1 but the pi archive is missing: needs \
             WEFTON_PI_ARCHIVE=/path/to/pi-linux-x64.tar.gz, a file that is there"
        );
        eprintln!("SKIP: the pi phase needs WEFTON_PI_ARCHIVE=/path/to/pi-linux-x64.tar.gz");
        return;
    };
    let (_rig, mut ask) = super::pi_real_turn::pi_ask_command(&archive);
    ask.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = ask.spawn().unwrap();
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    let (bwrap, relay) = loop {
        let found = turn_guest("--wefton-relay-forward", &mut child, "pi relay")
            .expect("pi relay never appeared");
        let line = fs::read(format!("/proc/{}/cmdline", found.1)).unwrap_or_default();
        if String::from_utf8_lossy(&line).contains("--wefton-relay-forward") {
            break found;
        }
    };
    // The relay starts pi a moment after itself.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let pi = loop {
        let found = cg::pids_with_cmdline("")
            .into_iter()
            .find(|pid| ppid_of(*pid) == relay);
        if found.is_some() || std::time::Instant::now() >= deadline {
            break found.expect("pi under its relay");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_start(bwrap, relay, false, "pi relay");
    assert_start(bwrap, pi, false, "pi");
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "pi ask failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
