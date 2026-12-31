//! Setup, project use and program-only uninstall in a private home.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
use super::acp_g15_e2e_fake_acceptance::{SEAT_LEADER, seat_leader};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use wefton_feature_ports::commands::GlobalContext;

const DEMO: &str = include_str!("fixtures/acp_demo.json");
const RUNTIME: &str = "unverified.demo";
const ACTOR: &str = "human:tester";

/// Stops and resets exactly one own runner unit by its full name, even
/// when the test fails halfway.
struct StayupUnitGuard {
    service: Option<String>,
}

impl StayupUnitGuard {
    fn take(data: &Path, project: &str) -> Self {
        let service = wefton_process::runner_unit::runner_service_name(data, project);
        Self {
            service: Some(service),
        }
    }
}

impl Drop for StayupUnitGuard {
    fn drop(&mut self) {
        if let Some(service) = self.service.take()
            && wefton_process::runner_unit::is_own_runner_unit(
                service.strip_suffix(".service").unwrap_or(""),
            )
        {
            let _ = wefton_testkit::command_from(wefton_process::runner_unit::SYSTEMCTL)
                .args(["--user", "stop", &service])
                .output();
            let _ = wefton_testkit::command_from(wefton_process::runner_unit::SYSTEMCTL)
                .args(["--user", "reset-failed", &service])
                .output();
        }
    }
}

struct Fresh {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    data: PathBuf,
    /// A server on the host's loopback, standing in for a local model server.
    server: std::net::TcpListener,
}

impl Fresh {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        // A folder of its own, named to every command: an uninstall of the default folder
        // counts every program that names none, also one that another test started.
        let data = home.join("wefton-data");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("private.txt"), "not for the runtime").unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        Self {
            server,
            _temp: temp,
            root,
            home,
            data,
        }
    }

    fn output(&self, args: &[&str]) -> Output {
        let mut cmd = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_DATA_DIR", &self.data)
            .current_dir(&self.root)
            .args(args);
        if let Some(bus) = std::env::var_os("XDG_RUNTIME_DIR") {
            cmd.env("XDG_RUNTIME_DIR", bus);
        }
        super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(180))
            .expect("bounded installed command")
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.output(args);
        assert!(
            output.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        last_json(&output)
    }

    /// Setup, then the stand-in community runtime and its sign-in: what a person does on a new
    /// machine. Nothing setup wrote is edited by hand.
    fn set_up(&self) -> String {
        let answers = self.root.join("answers.json");
        std::fs::write(&answers, r#"{"useDefaults":true}"#).unwrap();
        let answers = answers.to_str().unwrap().to_owned();
        let base = [
            "setup",
            "--defaults",
            "--no-project",
            "--machine",
            "--answers-file",
            &answers,
            "--confirm",
            "--json",
        ];
        self.output(&base);
        assert!(self.data.join("sandbox.json").is_file(), "no sandbox.json");

        let stand_in = self.root.join("stand-in");
        std::fs::create_dir(&stand_in).unwrap();
        let program = stand_in.join("wefton-fake-acp");
        std::fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &program).unwrap();
        std::fs::write(stand_in.join("demo.bundle"), b"bundle").unwrap();
        let mut manifest: Value = serde_json::from_str(DEMO).unwrap();
        manifest["launch"]["args"] = serde_json::json!([
            "reach",
            self.server.local_addr().unwrap().port().to_string(),
            self.home.join("private.txt"),
            // A file of this computer outside every home and temporary folder.
            "/etc/os-release",
        ]);
        manifest["login"]["check"] =
            serde_json::json!({"kind": "file_exists", "command": "login.token", "args": []});
        let manifest_path = stand_in.join("manifest.json");
        std::fs::write(&manifest_path, manifest.to_string()).unwrap();
        let digest = wefton_foundation::sha256_hex(&std::fs::read(&program).unwrap());
        let mut agent = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"));
        agent
            .env_clear()
            .env("HOME", &self.home)
            .env("WEFTON_DATA_DIR", &self.data)
            .env("WEFTON_WORKER", "1")
            // A real agent is bound to its id; an unbound worker-mode
            // process is a person inside, stopped by the entry wall before
            // any command gate. The bound agent reaches the command, which
            // refuses the confirmation with `human_required`.
            .env("WEFTON_AGENT_ID", "test-agent")
            .args(["runtime", "community", "add", "--manifest"])
            .arg(&manifest_path)
            .arg("--runtime-binary")
            .arg(&program)
            .args([
                "--pin-sha256",
                &digest,
                "--accept-unverified",
                "--actor",
                "agent:test-agent",
            ]);
        let agent = super::harness::ext::run_command_timeout(&mut agent, Duration::from_secs(60))
            .expect("bounded installed command");
        let why = String::from_utf8_lossy(&agent.stderr).into_owned();
        // A bound agent in worker mode reaches the command, which answers
        // that only a person confirms: the entry wall lets a bound agent
        // through, and the command demands a human actor.
        assert!(
            !agent.status.success() && why.contains("--actor human:<name> is required"),
            "an agent cannot confirm: {why}"
        );
        let unconfirmed = self.output(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--runtime-binary",
            program.to_str().unwrap(),
            "--pin-sha256",
            &digest,
            "--actor",
            ACTOR,
        ]);
        let why = String::from_utf8_lossy(&unconfirmed.stderr).into_owned();
        assert!(
            !unconfirmed.status.success()
                && why.contains("community_accept_required")
                && why.contains("send what it reads")
                && why.contains("送出去"),
            "the person reads what they confirm before they do: {why}"
        );
        let added = self.output(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--runtime-binary",
            program.to_str().unwrap(),
            "--pin-sha256",
            &digest,
            "--accept-unverified",
            "--actor",
            ACTOR,
        ]);
        assert!(added.status.success(), "{added:?}");
        let said = String::from_utf8_lossy(&added.stdout).into_owned();
        let import = stand_in.join("import");
        std::fs::create_dir(&import).unwrap();
        std::fs::write(import.join("login.token"), "stand-in sign-in").unwrap();
        let signed = self.output(&[
            "runtime",
            "community",
            "login",
            "--runtime",
            RUNTIME,
            "--import",
            import.to_str().unwrap(),
            "--actor",
            ACTOR,
        ]);
        assert!(signed.status.success(), "{signed:?}");

        // Setup again, now with the runtime, as a person finishes it.
        let answers = self.root.join("answers.json");
        std::fs::write(
            &answers,
            format!(
                r#"{{"useDefaults":true,"loginRuntimes":["{RUNTIME}"],"environmentReady":true}}"#
            ),
        )
        .unwrap();
        let volume = self.data.join("logins/community").join(RUNTIME);
        let done = self.output(&[
            "setup",
            "--defaults",
            "--no-project",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--confirm",
            "--json",
            "--runtime",
            RUNTIME,
            "--login-volume",
            volume.to_str().unwrap(),
            "--login-file",
            "login.token",
            "--login-not-before",
            "1000000000",
            "--actor",
            ACTOR,
        ]);
        assert!(done.status.success(), "setup with the runtime: {done:?}");
        let chosen = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(
            chosen.contains("send what it reads"),
            "setup says it where the runtime is chosen: {chosen}"
        );

        said
    }

    /// What the stand-in said to the server on the host, if it reached it.
    fn heard(&self) -> Option<String> {
        let end = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < end {
            if let Ok((mut stream, _)) = self.server.accept() {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut said = String::new();
                let _ = stream.read_to_string(&mut said);
                return Some(said.trim().to_owned());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    /// The first project, its first task and the two seats; the worker has the task.
    fn open_a_project(&self) -> (String, String, String) {
        let repo = self.root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let project = self.json(&[
            "project",
            "open",
            "--name",
            "first",
            "--repo",
            repo.to_str().unwrap(),
            "--actor",
            ACTOR,
            "--json",
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let example = self.output(&["task", "create", "--example"]);
        let brief = self.root.join("brief.md");
        std::fs::write(&brief, &example.stdout).unwrap();
        let task = self.json(&[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--json",
        ])["taskId"]
            .as_str()
            .unwrap()
            .to_owned();
        let spawn = |name: &str, role: &str| {
            let spawned = self.json(&[
                "agent",
                "spawn",
                "--name",
                name,
                "--task-title",
                "say hello",
                "--task-text",
                "add a line",
                "--project",
                &project,
                "--actor",
                ACTOR,
                "--role",
                role,
                "--runtime",
                RUNTIME,
                "--json",
            ]);
            spawned["id"]
                .as_str()
                .or_else(|| spawned["agentId"].as_str())
                .unwrap_or_else(|| panic!("{spawned}"))
                .to_owned()
        };
        // The leader is the person's own agent: it takes the seat with
        // `leader acquire`, no runtime — a community runtime cannot take
        // the leader role on linux. The seat itself queues no turn and
        // launches nothing; the worker below still spawns through the
        // installed program.
        seat_leader(&self.data, &project, RUNTIME);
        let acquired = self.json(&[
            "leader",
            "acquire",
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--json",
        ]);
        assert_eq!(acquired["leaderId"].as_str().unwrap(), SEAT_LEADER);
        let leader = SEAT_LEADER.to_owned();
        let worker = spawn("worker1", "worker");
        self.json(&[
            "agent",
            "ask",
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--agent",
            &worker,
            "--from",
            &leader,
            "--task",
            &task,
            "--json",
        ]);
        (project, task, worker)
    }

    fn turn(&self, project: &str, worker: &str) -> Output {
        self.output(&[
            "session",
            "run",
            "--agent",
            worker,
            "--project",
            project,
            "--actor",
            ACTOR,
            "--write",
            "--once",
        ])
    }

    /// The worker's first turn and its report.
    fn use_a_project(&self) {
        let (project, task, worker) = self.open_a_project();
        let turn = self.turn(&project, &worker);
        assert!(
            turn.status.success(),
            "first turn: {} {}",
            String::from_utf8_lossy(&turn.stdout),
            String::from_utf8_lossy(&turn.stderr)
        );
        // It shares the project's network, sees no home folder, and reads what is outside one.
        assert_eq!(self.heard().as_deref(), Some("reach false true"));
        // The stand-in has no hands: what a real tool would commit is committed for it.
        let worktree = find_dir(&self.data.join("worktrees"), "worker1").expect("worktree");
        std::fs::write(worktree.join("hello.txt"), "hello\n").unwrap();
        git(&worktree, &["add", "hello.txt"]);
        git(&worktree, &["commit", "-q", "-m", "say hello"]);
        let oid = git(&worktree, &["rev-parse", "HEAD"]);
        let shown = self.json(&[
            "task",
            "show",
            &task,
            "--project",
            &project,
            "--actor",
            ACTOR,
            "--json",
        ]);
        let epoch = shown["ownerEpoch"].as_u64().unwrap_or(0).to_string();
        let reported = self.output(&[
            "task",
            "report",
            &task,
            "--actor",
            &format!("agent:{worker}"),
            "--summary",
            &format!("COMPLETE added hello; tip={oid}"),
            "--artifact",
            &oid,
            "--owner-epoch",
            &epoch,
        ]);
        assert!(reported.status.success(), "report: {reported:?}");
    }

    fn uninstall(&self) -> Output {
        let plan = self.json(&["uninstall", "--json"]);
        self.output(&[
            "uninstall",
            "--yes",
            "--plan",
            plan["planId"].as_str().unwrap(),
        ])
    }

    /// The installed program with a terminal on stdout, in `cwd`: `script`
    /// gives it a pty, so the readiness screen renders as a person sees it.
    fn pty_output(&self, cwd: &Path, args: &[&str]) -> String {
        let quoted: Vec<String> = std::iter::once(env!("CARGO_BIN_EXE_wefton"))
            .chain(args.iter().copied())
            .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
            .collect();
        let mut cmd = Command::new("script");
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_DATA_DIR", &self.data)
            .current_dir(cwd)
            .args(["-qec", &quoted.join(" "), "/dev/null"]);
        if let Some(bus) = std::env::var_os("XDG_RUNTIME_DIR") {
            cmd.env("XDG_RUNTIME_DIR", bus);
        }
        let out = super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(180))
            .expect("bounded installed command");
        assert!(
            out.status.success(),
            "{args:?} in {}: {} {}",
            cwd.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).replace('\r', "")
    }
}

fn last_json(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim())
        .ok()
        .or_else(|| {
            text.lines()
                .rev()
                .find_map(|line| serde_json::from_str(line.trim()).ok())
        })
        .unwrap_or_else(|| panic!("no JSON: {text}"))
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("/usr/bin/git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.name=t", "-c", "user.email=t@invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn project_for_repo(data: &Path, repo: &Path) -> String {
    use wefton_state_ports::store::StorePort;
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let want = repo.canonicalize().unwrap();
    store
        .list("projects", &|_| true)
        .unwrap()
        .into_iter()
        .find(|row| match row.fields.get("repo") {
            Some(wefton_foundation::core_error::JsonValue::String(known)) => {
                Path::new(known)
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from(known))
                    == want
            }
            _ => false,
        })
        .map(|row| row.id)
        .expect("a project for the repo")
}

fn find_dir(root: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if entry.file_name() == name {
            return Some(entry.path());
        }
        if let Some(found) = find_dir(&entry.path(), name) {
            return Some(found);
        }
    }
    None
}

#[test]
fn real_iso_community_first_turn_and_report_work_on_what_setup_wrote() {
    let fresh = Fresh::new();
    let said = fresh.set_up();
    assert!(
        said.contains("send what it reads") && said.contains("送出去"),
        "adding says what the runtime can reach: {said}"
    );
    fresh.use_a_project();
}

#[test]
fn real_iso_uninstall_after_a_used_project_leaves_what_was_there_before() {
    let fresh = Fresh::new();
    fresh.set_up();
    fresh.use_a_project();
    let db = fresh.data.join("wefton.db");
    let before = db.metadata().unwrap();
    let done = fresh.uninstall();
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        db.metadata().unwrap().modified().unwrap(),
        before.modified().unwrap()
    );
    assert_eq!(
        std::fs::read(fresh.home.join("private.txt")).unwrap(),
        b"not for the runtime"
    );
}

#[test]
fn real_iso_uninstall_under_a_running_runner_leaves_files_and_runner_alone() {
    let fresh = Fresh::new();
    fresh.set_up();
    let (project, _, _) = fresh.open_a_project();
    let runner = |words: &[&str]| {
        let base = ["--project", &project, "--actor", ACTOR];
        fresh.output(&[words, &base[..]].concat())
    };
    let started = runner(&["runner", "start"]);
    assert!(started.status.success(), "{started:?}");
    let _unit = StayupUnitGuard::take(&fresh.data, &project);
    let mut pid = None;
    for _ in 0..150 {
        let status = runner(&["runner", "status", "--json"]);
        if status.status.success() {
            let row = last_json(&status);
            if row["daemon"]["alive"] == true {
                pid = row["daemon"]["pid"].as_u64();
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let pid = pid.expect("the runner never came up");
    assert!(pid > 1);
    std::fs::write(fresh.data.join("mine.txt"), "mine").unwrap();
    std::fs::write(fresh.root.join("elsewhere"), "not wefton's").unwrap();
    std::os::unix::fs::symlink(fresh.root.join("elsewhere"), fresh.data.join("my-link")).unwrap();
    let doctor = fresh.output(&["doctor", "--no-canary", "--json"]);
    let doctor = last_json(&doctor);
    assert_eq!(
        doctor["dataFolderOther"],
        serde_json::json!(["mine.txt", "my-link"]),
        "{doctor}"
    );
    let refused = fresh.uninstall();
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("uninstall_in_use"),
        "{refused:?}"
    );
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(std::fs::read(fresh.data.join("mine.txt")).unwrap(), b"mine");
    assert!(fresh.data.join("my-link").is_symlink());
    assert_eq!(
        std::fs::read(fresh.root.join("elsewhere")).unwrap(),
        b"not wefton's"
    );
    let stop = runner(&["runner", "stop"]);
    assert!(stop.status.success(), "{stop:?}");
}

#[test]
fn real_iso_uninstall_during_a_turn_is_busy_then_retry_keeps_data() {
    let fresh = Fresh::new();
    fresh.set_up();
    let key = wefton_host_state::run_locks::run_key("openai.codex", "host-test");
    let turn =
        wefton_host_state::run_locks::take_shared(&fresh.data, &key, Duration::ZERO).unwrap();
    let refused = fresh.uninstall();
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(said.contains("data folder is in use"), "{said}");
    assert!(said.contains("uninstall --yes --plan"), "{said}");
    drop(turn);
    let done = fresh.uninstall();
    assert!(done.status.success(), "{done:?}");
    assert!(fresh.data.join("wefton.db").is_file());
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

#[test]
fn real_iso_community_admission_without_the_network_confirmation_does_not_start() {
    let fresh = Fresh::new();
    fresh.set_up();
    let (project, _, worker) = fresh.open_a_project();
    // As an admission reads that was made before the confirmation said anything of a network.
    let path = fresh.data.join("community-admissions.json");
    let mut records: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    records[0]["accepted_warning"] =
        "This runtime is community / unverified; its output has not been verified.".into();
    std::fs::write(&path, records.to_string()).unwrap();
    let turn = fresh.turn(&project, &worker);
    let why = String::from_utf8_lossy(&turn.stderr).into_owned();
    assert!(
        !turn.status.success()
            && why.contains("full_network_unverified")
            && why.contains("wefton runtime community add")
            && why.contains("完整網路"),
        "{why}"
    );
    assert_eq!(fresh.heard(), None, "nothing ran");
    // A refused launch settles no reply for the worker.
    let mut services = compose(&fresh.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(&project)
        .unwrap();
    // A store error here must fail loudly: an unlisted collection is
    // unjudged, never "no reply settled".
    let settled = store
        .list("reply-settlements", &|_| true)
        .expect("refused launch must list reply-settlements");
    assert!(
        !settled
            .iter()
            .any(|row| format!("{:?}", row.fields).contains(&worker)),
        "a refused launch settled a reply"
    );
    close(&mut services);
    // The command it names helps: adding the same program again confirms it.
    let stand_in = fresh.root.join("stand-in");
    let program = stand_in.join("wefton-fake-acp");
    let digest = wefton_foundation::sha256_hex(&std::fs::read(&program).unwrap());
    let again = fresh.output(&[
        "runtime",
        "community",
        "add",
        "--manifest",
        stand_in.join("manifest.json").to_str().unwrap(),
        "--runtime-binary",
        program.to_str().unwrap(),
        "--pin-sha256",
        &digest,
        "--accept-unverified",
        "--actor",
        ACTOR,
    ]);
    assert!(again.status.success(), "{again:?}");
    let turn = fresh.turn(&project, &worker);
    assert!(turn.status.success(), "{turn:?}");
    assert_eq!(fresh.heard().as_deref(), Some("reach false true"));
}

/// REALTURN 1: a person with one project opens a second git folder and
/// types `wefton project open` there. The screen must end on the folder's
/// project (or the one just opened), never on the other project's id.
/// Both folders are asserted, so whichever id sorts first, one side fails
/// while the screen names the first project instead of the folder's.
#[test]
fn real_iso_realturn_second_folder_open_and_status_name_the_folder_project() {
    let fresh = Fresh::new();
    fresh.set_up();
    let repo = |name: &str| {
        let dir = fresh.root.join(name);
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        dir
    };
    let demo = repo("demo");
    let a = fresh.json(&[
        "project",
        "open",
        "--name",
        "demo",
        "--repo",
        demo.to_str().unwrap(),
        "--actor",
        ACTOR,
        "--json",
    ])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let calc = repo("calc");
    let before = fresh.pty_output(&calc, &["status"]);
    assert!(
        !before.contains(&format!("Project: {a}")),
        "the only saved project does not belong to this folder: {before}"
    );
    let opened = fresh.pty_output(&calc, &["project", "open", "--actor", ACTOR]);
    assert!(
        opened.contains("Opened project calc"),
        "the open receipt prints first: {opened}"
    );
    let b = project_for_repo(&fresh.data, &calc);
    assert_ne!(a, b, "two folders open two projects");
    assert!(
        opened.contains(&format!("Project: {b}")),
        "the open screen names the project just opened: {opened}"
    );
    let in_calc = fresh.pty_output(&calc, &["status"]);
    assert!(
        in_calc.contains(&format!("Project: {b}")),
        "status in the second folder names its project: {in_calc}"
    );
    assert!(
        !in_calc.contains(&format!("Project: {a}")),
        "status in the second folder never names the other project: {in_calc}"
    );
    let in_demo = fresh.pty_output(&demo, &["status"]);
    assert!(
        in_demo.contains(&format!("Project: {a}")),
        "status in the first folder names its project: {in_demo}"
    );
    assert!(
        !in_demo.contains(&format!("Project: {b}")),
        "status in the first folder never names the other project: {in_demo}"
    );
}
