//! A Windows data folder with one project, a worker and a leader agent whose
//! runtime is a fixture `codex.exe` admitted locally, driven only through the
//! installed `wefton.exe`. The fixture runtime writes `runtime-trace.jsonl` in
//! the worker's folder (one line per launch and per RPC it answers) and reads
//! `behavior.txt` there (`gated` waits for `complete-turn.txt`, `stall` never
//! answers the turn).
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::projects::ProjectService;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

pub(crate) const PROJECT: &str = "project_04040404040404040404040404040404";
pub(crate) const WORKER: &str = "agent_04040404040404040404040404040401";
pub(crate) const LEADER: &str = "agent_04040404040404040404040404040402";
pub(crate) const TASK: &str = "task_04040404040404040404040404040401";
pub(crate) const RUNTIME: &str = "openai.codex";
pub(crate) const MODEL: &str = "gpt-5.6-terra";
pub(crate) const MODEL_ALT: &str = "gpt-5.6-terra-mini";
pub(crate) const ACTOR: &str = "human:runner-owner";
const TRACE: &str = "runtime-trace.jsonl";

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(crate) fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

pub(crate) fn put<const N: usize>(
    store: &dyn StorePort,
    collection: &str,
    id: &str,
    fields: [(&str, JsonValue); N],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.map(|(key, value)| (key.to_owned(), value)).into(),
            },
        )
        .unwrap();
}

/// The fixture runtime, built once per source text and kept next to the test
/// binary so each test process does not rebuild it.
fn fixture_executable() -> &'static [u8] {
    static EXE: OnceLock<Vec<u8>> = OnceLock::new();
    EXE.get_or_init(|| {
        let messages: Vec<Value> = serde_json::from_str(include_str!(
            "../../../../transports/tests/it/fixtures/n01-two-assistant-messages.json"
        ))
        .unwrap();
        let source = format!(
            "{}\nconst TURN_FRAMES: [&str; {}] = {:?};\n",
            include_str!("../fixtures/win_prod_path_runtime.rs"),
            messages.len(),
            messages.iter().map(Value::to_string).collect::<Vec<_>>()
        );
        let key = &digest_bytes(source.as_bytes())[..16];
        let cache = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("runner-fixture-codex-{key}.exe"));
        if let Ok(bytes) = fs::read(&cache) {
            return bytes;
        }
        let build = tempfile::tempdir().unwrap();
        let path = build.path().join("runner_runtime.rs");
        let binary = build.path().join("codex.exe");
        fs::write(&path, source).unwrap();
        let output = Command::new("rustc")
            .args(["--edition=2024", "-C", "opt-level=1"])
            .arg(&path)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let bytes = fs::read(&binary).unwrap();
        let staged = cache.with_extension(format!("{}.tmp", std::process::id()));
        if fs::write(&staged, &bytes).is_ok() && fs::rename(&staged, &cache).is_err() {
            let _ = fs::remove_file(&staged);
        }
        bytes
    })
}

fn harden(path: &Path) {
    let scope = wefton_host_state::platform_scope::platform_scope(path).unwrap();
    let sid = format!("*{}", scope.user_identity.strip_prefix("sid:").unwrap());
    let grant = format!("{sid}:(F)");
    for args in [
        ["/setowner", sid.as_str()],
        ["/grant:r", grant.as_str()],
        ["/inheritance:r", ""],
    ] {
        let mut command = Command::new("icacls.exe");
        command.arg(path).arg(args[0]);
        if !args[1].is_empty() {
            command.arg(args[1]);
        }
        assert!(
            command.output().unwrap().status.success(),
            "icacls {args:?}"
        );
    }
}

#[allow(unsafe_code)]
fn create_owner_only_directory(path: &Path, sid: &str) {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows::core::PCWSTR;
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text: *const u16,
            revision: u32,
            out: *mut *mut c_void,
            bytes: *mut u32,
        ) -> i32;
    }
    assert!(
        sid.starts_with("S-1-") && sid.bytes().skip(1).all(|b| b.is_ascii_digit() || b == b'-')
    );
    let descriptor_text: Vec<u16> = format!("O:{sid}D:P(A;OICI;FA;;;{sid})")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: both UTF-16 buffers are terminated; the descriptor lives through creation.
    unsafe {
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                descriptor_text.as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            ),
            0,
        );
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            ..SECURITY_ATTRIBUTES::default()
        };
        let created = CreateDirectoryW(PCWSTR(path.as_ptr()), Some(&attributes));
        let _ = LocalFree(Some(HLOCAL(descriptor)));
        created.unwrap();
    }
}

pub(crate) fn seed_approved_login(data: &Path) {
    let home = data.join("login");
    let user = wefton_host_state::platform_scope::platform_scope(data)
        .unwrap()
        .user_identity;
    create_owner_only_directory(&home, user.strip_prefix("sid:").unwrap());
    // A placeholder, not a credential: the fixture runtime never reads it.
    fs::write(home.join("auth.json"), br#"{"test-only":true}"#).unwrap();
    let (volume_serial, file_id) =
        wefton_isolation_backends::win_mxc_plan::dir_identity_of(&home).unwrap();
    let approved = home.canonicalize().unwrap();
    let approved =
        wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(approved.to_str().unwrap());
    fs::write(
        data.join("windows-switch-codex.json"),
        json!({
            "runtimeId": RUNTIME, "approvedRoot": approved, "volumeSerial": volume_serial,
            "fileId": file_id, "allowRwRotate": true, "descendantAccessAccepted": true,
            "expiresAtUtc": wefton_isolation_backends::win_mxc_plan::host_now_utc_secs() + 3_600,
        })
        .to_string(),
    )
    .unwrap();
}

pub(crate) fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "win32".into(),
    };
    wefton_cli::compose::compose(&wefton::n01_service_factories(), &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause))
}

pub(crate) fn close(services: &mut wefton_cli::compose::ServiceSet) {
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

fn agent_fields(name: &str, role: &str, work: &Path) -> [(&'static str, JsonValue); 10] {
    [
        ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ("projectId", text(PROJECT)),
        ("name", text(name)),
        ("runtimePluginId", text(RUNTIME)),
        ("role", text(role)),
        ("status", text("IDLE")),
        ("worktree", text(work.to_str().unwrap())),
        ("modelId", text(MODEL)),
        ("effort", text("high")),
        (
            "modelSelection",
            object([("model", text("explicit")), ("effort", text("explicit"))]),
        ),
    ]
}

pub(crate) struct Fixture {
    // A real install runs `wefton sandbox setup` before any restricted launch; its entries are
    // revoked before the data folder goes (fields drop in order).
    _install: crate::win_sandbox_install::SandboxInstall,
    _temp: tempfile::TempDir,
    pub(crate) root: PathBuf,
    pub(crate) work: PathBuf,
}

/// `WEFTON_FIXTURE_OUTSIDE_ROOT=1` runs every Windows acceptance test with
/// the installed Codex outside the data root, the way a real install lays it
/// out (under the user's profile). The worker's private copy stays inside
/// the data root.
pub(crate) fn outside_layout() -> bool {
    std::env::var_os("WEFTON_FIXTURE_OUTSIDE_ROOT").is_some_and(|value| value == "1")
}

impl Fixture {
    pub(crate) fn new(behavior: &str) -> Self {
        let turn = crate::win_sandbox_install::SessionTurn::take();
        let temp = tempfile::Builder::new()
            .prefix("wefton-runner 測試-")
            .tempdir_in(std::env::var_os("LOCALAPPDATA").expect("local profile directory"))
            .unwrap();
        harden(temp.path());
        let user = wefton_host_state::platform_scope::platform_scope(temp.path())
            .unwrap()
            .user_identity;
        let root = temp.path().join("data");
        create_owner_only_directory(&root, user.strip_prefix("sid:").unwrap());
        let root = root.canonicalize().unwrap();
        let work = wefton_foundation::core_path_key::writer_worktree_path(&root, PROJECT, "worker");
        fs::create_dir_all(work.parent().unwrap()).unwrap();
        seed_approved_login(&root);
        let install = crate::win_sandbox_install::SandboxInstall::set_up(&root, turn);
        let mut fixture = Self {
            _install: install,
            _temp: temp,
            root,
            work,
        };
        fixture.seed();
        fixture.set_behavior(behavior);
        fs::write(fixture.work.join(TRACE), "").unwrap();
        fixture
    }

    pub(crate) fn set_behavior(&self, behavior: &str) {
        let path = self.work.join("behavior.txt");
        if behavior.is_empty() {
            let _ = fs::remove_file(path);
        } else {
            fs::write(path, behavior).unwrap();
        }
    }

    fn seed(&mut self) {
        let root = &self.root;
        let repo = self._temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "--quiet", "--template=", "--object-format=sha1"][..],
            &["commit", "--allow-empty", "-m", "base"],
        ] {
            let output = Command::new("git")
                .current_dir(&repo)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "fixture repository: {output:?}");
        }
        let repo = repo.canonicalize().unwrap();
        let bytes = fixture_executable();
        let binary = if outside_layout() {
            root.parent().unwrap().join("installed/codex/bin/codex.exe")
        } else {
            root.join("runtimes/codex/bin/codex.exe")
        };
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::create_dir_all(root.join("runtimes")).unwrap();
        fs::write(&binary, bytes).unwrap();
        crate::win_verified_endpoints::signed::seed(root, Some(&binary), digest_bytes(bytes));
        for path in ["locks", "budget", "projects"] {
            fs::create_dir(root.join(path)).unwrap();
        }
        let mut services = compose(root);
        let state = &services.state_inputs().unwrap().state;
        let disk_limits = object([
            ("disk_floor_gb", JsonValue::Number(JsonNumber::Float(1e-9))),
            ("disk_warn_gb", JsonValue::Number(JsonNumber::Float(2e-9))),
            (
                "disk_floor_percent",
                JsonValue::Number(JsonNumber::Float(1e-12)),
            ),
            (
                "disk_warn_percent",
                JsonValue::Number(JsonNumber::Float(2e-12)),
            ),
        ]);
        put(
            state.store(),
            "projects",
            PROJECT,
            [
                ("name", text("project")),
                ("repo", text(repo.to_str().unwrap())),
                ("policyRevision", number(1)),
                (
                    "policy",
                    object([
                        // The restricted token has no network boundary: Windows runs
                        // only with the network open (a project asking for none is refused).
                        ("sandbox", object([("network", text("full"))])),
                        (
                            "limits",
                            object([
                                ("retention", disk_limits),
                                ("timeouts", object([("totalMs", number(60_000))])),
                            ]),
                        ),
                    ]),
                ),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
        put(
            state.store(),
            "effect-authorization",
            "current",
            [
                ("authorizationRevision", number(1)),
                ("roleGrants", object([])),
            ],
        );
        let entry = |model: &str| {
            object([
                ("model", text(model)),
                ("cli", text(RUNTIME)),
                ("cliId", text(model)),
                ("efforts", JsonValue::Array(vec![text("high"), text("low")])),
            ])
        };
        let catalog = JsonValue::Array(vec![entry(MODEL), entry(MODEL_ALT)]);
        put(
            state.store(),
            "model-policy",
            "policy",
            [("catalog", catalog), ("revision", number(1))],
        );
        let allocation = services
            .handles()
            .allocate_writer_worktree(PROJECT, self.work.to_str().unwrap(), Some("worker"))
            .unwrap();
        self.work = allocation.path.into();
        let project = state.project_store(PROJECT).unwrap();
        put(
            project,
            "agents",
            WORKER,
            agent_fields("worker", "worker", &self.work),
        );
        put(
            project,
            "agents",
            LEADER,
            agent_fields("lead", "leader", &self.work),
        );
        put(
            project,
            "tasks",
            TASK,
            [
                ("projectId", text(PROJECT)),
                ("title", text("fixture task")),
                ("reportRevision", number(0)),
                ("state", text("ASSIGNED")),
                ("assignee", text(WORKER)),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
        close(&mut services);
    }

    /// Queues one message for the worker, the way the runner finds work.
    pub(crate) fn enqueue(&self, message: &str, seq: u64) {
        self.project(|store| {
            put(
                store,
                "messages",
                message,
                [
                    ("schema_version", text("1")),
                    ("message_id", text(message)),
                    ("project_id", text(PROJECT)),
                    ("task_id", text(TASK)),
                    ("from", text(ACTOR)),
                    ("to", text(WORKER)),
                    ("type", text("INFO")),
                    ("body", object([("text", text("run the fixture turn"))])),
                    ("idempotency_key", text(message)),
                    ("thread_id", JsonValue::Null),
                    ("correlation_id", JsonValue::Null),
                    ("priority", text("normal")),
                    ("response_required", JsonValue::Bool(false)),
                    ("contextPolicy", JsonValue::Null),
                    ("seq", number(seq)),
                    ("delivery_state", text("QUEUED")),
                    ("queued_at", text("2026-01-01T00:00:00.000Z")),
                    ("outcome", JsonValue::Null),
                ],
            )
        });
    }

    pub(crate) fn project<T>(&self, read: impl FnOnce(&dyn StorePort) -> T) -> T {
        let mut services = compose(&self.root);
        let state = &services.state_inputs().unwrap().state;
        let result = read(state.project_store(PROJECT).unwrap());
        close(&mut services);
        result
    }

    pub(crate) fn list(&self, collection: &str) -> Vec<StoredRecord> {
        self.project(|store| store.list(collection, &|_| true).unwrap())
    }

    pub(crate) fn get(&self, collection: &str, id: &str) -> Option<StoredRecord> {
        self.project(|store| store.get(collection, id).unwrap())
    }

    /// The command line of the installed binary for this data folder.
    pub(crate) fn wefton(&self, args: &[&str]) -> Command {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .args(args)
            .arg("--data-dir")
            .arg(&self.root)
            .env_remove("META_API_KEY")
            .stdin(Stdio::null());
        crate::win_verified_endpoints::apply_fixture_trust(&mut command, Some(&self.root));
        command
    }

    pub(crate) fn run(&self, args: &[&str]) -> Output {
        self.wefton(args).output().unwrap()
    }

    pub(crate) fn spawn(&self, args: &[&str]) -> Running {
        Running(Some(
            self.wefton(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        ))
    }

    pub(crate) fn trace(&self) -> Vec<Value> {
        fs::read_to_string(self.work.join(TRACE))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Fixture runtime launches (one trace line with a pid per launch).
    pub(crate) fn launches(&self) -> Vec<u32> {
        self.trace()
            .iter()
            .filter_map(|line| line["pid"].as_u64())
            .map(|pid| pid as u32)
            .collect()
    }

    pub(crate) fn turn_starts(&self) -> usize {
        self.trace()
            .iter()
            .filter(|line| line["method"] == "turn/start")
            .count()
    }

    pub(crate) fn wait_for_turn_start(&self, running: &mut Running) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.turn_starts() == 0 {
            assert!(
                running.child().try_wait().unwrap().is_none(),
                "the runner exited before the turn started: {:?}",
                running.take_output()
            );
            assert!(Instant::now() < deadline, "no turn/start within 60 s");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    pub(crate) fn release_gate(&self) {
        fs::write(self.work.join("complete-turn.txt"), b"continue").unwrap();
    }

    pub(crate) fn replies(&self) -> usize {
        self.list("reply-settlements").len()
    }

    pub(crate) fn message_state(&self, id: &str) -> String {
        self.get("messages", id)
            .and_then(|record| match record.fields.get("delivery_state") {
                Some(JsonValue::String(state)) => Some(state.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub(crate) fn status(&self, actor: &str) -> Value {
        let output = self.run(&[
            "runner",
            "status",
            "--json",
            "--project",
            PROJECT,
            "--actor",
            actor,
        ]);
        assert_eq!(output.status.code(), Some(0), "{}", describe(&output));
        serde_json::from_str(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap_or_else(|_| panic!("status is not JSON: {}", describe(&output)))
    }

    pub(crate) fn runner_record(&self) -> Option<StoredRecord> {
        self.get("runner-pid", PROJECT)
    }

    pub(crate) fn lock_path(&self) -> PathBuf {
        self.root
            .join("locks")
            .join(format!("runner-{PROJECT}.lock"))
    }
}

pub(crate) fn describe(output: &Output) -> String {
    format!(
        "exit={:?} stdout={} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A child process the test started; killed if the test fails first.
pub(crate) struct Running(Option<Child>);

impl Running {
    pub(crate) fn child(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }

    pub(crate) fn pid(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    pub(crate) fn output(mut self) -> Output {
        self.0.take().unwrap().wait_with_output().unwrap()
    }

    pub(crate) fn take_output(&mut self) -> Option<Output> {
        let mut child = self.0.take()?;
        let _ = child.kill();
        child.wait_with_output().ok()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut()
            && child.try_wait().is_ok_and(|status| status.is_none())
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// One refusal: non-zero exit, one `error:` line on stderr carrying the
/// reason token, with an English part and a Traditional Chinese part.
pub(crate) fn assert_bilingual_refusal(output: &Output, reason: &str) {
    assert_ne!(output.status.code(), Some(0), "{}", describe(output));
    let text = [&output.stderr, &output.stdout]
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .join("\n");
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let line = lines
        .iter()
        .find(|line| line.contains(&format!("reason={reason}")) || line.contains(reason))
        .unwrap_or_else(|| panic!("no {reason} line: {}", describe(output)));
    assert!(
        line.contains(" / ") && line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "refusal is not bilingual: {line}"
    );
}

/// Process observation by pid, for leftover checks.
pub(crate) mod observe {
    use std::ffi::c_void;

    #[allow(unsafe_code)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    }

    const SYNCHRONIZE: u32 = 0x0010_0000;
    const QUERY_LIMITED: u32 = 0x1000;
    const SNAPPROCESS: u32 = 0x2;

    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }

    pub(crate) struct Process(*mut c_void);

    impl Process {
        #[allow(unsafe_code)]
        pub(crate) fn open(pid: u32) -> Option<Self> {
            // SAFETY: plain handle open; closed in Drop.
            let handle = unsafe { OpenProcess(SYNCHRONIZE | QUERY_LIMITED, 0, pid) };
            (!handle.is_null()).then_some(Self(handle))
        }

        #[allow(unsafe_code)]
        pub(crate) fn exited(&self, milliseconds: u32) -> bool {
            // SAFETY: the handle is live until Drop.
            unsafe { WaitForSingleObject(self.0, milliseconds) == 0 }
        }
    }

    impl Drop for Process {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: the handle came from OpenProcess and is closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    /// Whether a process with this pid is running now.
    pub(crate) fn alive(pid: u32) -> bool {
        Process::open(pid).is_some_and(|process| !process.exited(0))
    }

    /// Pids and image names of every running process whose parent is `parent`.
    #[allow(unsafe_code)]
    pub(crate) fn children_of(parent: u32) -> Vec<(u32, String)> {
        let mut found = Vec::new();
        // SAFETY: the snapshot handle is closed below; entries are plain data.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(SNAPPROCESS, 0);
            if snapshot.is_null() || snapshot as isize == -1 {
                return found;
            }
            let mut entry: Entry = std::mem::zeroed();
            entry.size = std::mem::size_of::<Entry>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more {
                if entry.parent == parent {
                    let end = entry.exe.iter().position(|c| *c == 0).unwrap_or(260);
                    found.push((entry.pid, String::from_utf16_lossy(&entry.exe[..end])));
                }
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        found
    }
}

impl Fixture {
    /// Writes the project's leader lease, held by the leader agent until
    /// `expires_at` (an ISO time; one in the past makes the lease stale).
    pub(crate) fn seed_lease(&self, expires_at: &str) {
        self.upsert(
            "leases",
            PROJECT,
            [
                ("leaderId", text(LEADER)),
                ("epoch", number(1)),
                ("expiresAt", text(expires_at)),
                ("actor", text(&format!("agent:{LEADER}"))),
                ("acquiredAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
    }

    /// Inserts the record, or replaces its fields when it exists.
    pub(crate) fn upsert<const N: usize>(
        &self,
        collection: &str,
        id: &str,
        fields: [(&str, JsonValue); N],
    ) {
        let fields: std::collections::BTreeMap<String, JsonValue> =
            fields.map(|(key, value)| (key.to_owned(), value)).into();
        self.project(|store| match store.get(collection, id).unwrap() {
            Some(record) => {
                store
                    .update(collection, id, Some(record.version), &mut |row| {
                        row.fields = fields.clone();
                        Ok(Some(row.clone()))
                    })
                    .unwrap();
            }
            None => {
                store
                    .insert(
                        collection,
                        &InsertRecord {
                            id: id.into(),
                            fields: fields.clone(),
                        },
                    )
                    .unwrap();
            }
        });
    }

    /// Sets fields on a stored record, keeping the others.
    pub(crate) fn patch<const N: usize>(
        &self,
        collection: &str,
        id: &str,
        fields: [(&str, JsonValue); N],
    ) {
        self.project(|store| {
            let record = store.get(collection, id).unwrap().expect("record to patch");
            store
                .update(collection, id, Some(record.version), &mut |row| {
                    for (key, value) in fields.clone() {
                        row.fields.insert(key.to_owned(), value);
                    }
                    Ok(Some(row.clone()))
                })
                .unwrap();
        });
    }

    /// Every record id and version of the collections an agent command could
    /// change; equal footprints mean nothing was written.
    pub(crate) fn footprint(&self) -> Vec<(String, String, u64)> {
        let mut rows = Vec::new();
        for name in [
            "agents",
            "messages",
            "runs",
            "reply-settlements",
            "leases",
            "tasks",
        ] {
            for record in self.list(name) {
                rows.push((name.to_owned(), record.id, record.version));
            }
        }
        rows
    }
}

impl Fixture {
    /// What a failed round left behind: the command output, the runtime trace,
    /// and every message, run and runner record of the project.
    pub(crate) fn diagnose(&self, output: &Output) -> String {
        let mut text = format!("{}\ntrace={:?}\n", describe(output), self.trace());
        for name in [
            "messages",
            "runs",
            "runner-pid",
            "runner-child",
            "runner-running",
            "runner-waiting",
            "runner-audit",
        ] {
            for record in self.list(name) {
                text.push_str(&format!("{name}/{}: {:?}\n", record.id, record.fields));
            }
        }
        text
    }
}
