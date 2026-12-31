//! ACCEPTANCE:
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton_contracts::runtime_list::admissions::{LocalAdmission, LocalKind, VendorEvidence};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

use super::win_sandbox_install::{ABSENT_KEY, SandboxInstall, SessionTurn};

const PROJECT: &str = "project_11111111111111111111111111111111";
const AGENT: &str = "agent_11111111111111111111111111111111";
const MESSAGE: &str = "msg_11111111111111111111111111111111";
const RUNTIME: &str = "openai.codex";
const VERSION: &str = "0.171.0";
const MODEL: &str = "gpt-5.6-terra";
const TRACE: &str = "runtime-trace.jsonl";

fn digest_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn object<const N: usize>(fields: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(fields.map(|(key, value)| (key.to_owned(), value)).into())
}

fn put<const N: usize>(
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

fn seed(root: &Path, workspace: &Path, runtime: &str, budget: u64, bytes: &[u8]) -> String {
    let binary = root.join("runtimes/codex/bin/codex.exe");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, bytes).unwrap();
    let digest = digest_bytes(bytes);
    fs::write(
        root.join("runtimes/registry.json"),
        json!({"version": 1, "runtimes": [{
            "id": RUNTIME, "state": "READY", "path": binary,
            "plugin_version": VERSION, "digest": digest,
        }]})
        .to_string(),
    )
    .unwrap();
    let protocol = "openai.codex.app-server.v2";
    let machine_id = machine_guid();
    let admission = LocalAdmission {
        runtime_id: RUNTIME.into(),
        version: VERSION.into(),
        os: "windows".into(),
        arch: std::env::consts::ARCH.into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: digest.clone(),
        helpers: Vec::new(),
        protocol_id: protocol.into(),
        contract_digest: digest_bytes(protocol.as_bytes()),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: format!("{VERSION}-win32-x64"),
            integrity: "sha512-fixture".into(),
            keyid: "fixture".into(),
            signature: "fixture".into(),
        }),
        data_dir_identity: root.to_str().unwrap().into(),
        machine_id: Some(machine_id),
        actor: "human:test".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-01-01T00:00:00Z".into(),
    };
    fs::write(
        root.join("runtimes/local-admissions.json"),
        wefton_contracts::runtime_list::admissions::render_admissions(&[admission]),
    )
    .unwrap();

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
    // The Windows restricted token has no network boundary: full is the only network policy
    // a launch can honour.
    let sandbox = object([("network", text("full"))]);
    put(
        state.store(),
        "projects",
        PROJECT,
        [
            ("name", text("project")),
            ("repo", text(workspace.to_str().unwrap())),
            ("policyRevision", number(1)),
            (
                "policy",
                object([
                    ("sandbox", sandbox),
                    (
                        "limits",
                        object([
                            ("retention", disk_limits),
                            ("timeouts", object([("totalMs", number(budget))])),
                            // No background runner: a settled turn notifies
                            // the queued hook, which must not start a
                            // detached runner that outlives the temp dir.
                            ("runner", object([("auto_start", JsonValue::Bool(false))])),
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
    let catalog = JsonValue::Array(vec![object([
        ("model", text(MODEL)),
        ("cli", text(RUNTIME)),
        ("cliId", text(MODEL)),
        ("efforts", JsonValue::Array(vec![text("high")])),
    ])]);
    put(
        state.store(),
        "model-policy",
        "policy",
        [("catalog", catalog)],
    );
    let project = state.project_store(PROJECT).unwrap();
    put(
        project,
        "agents",
        AGENT,
        [
            ("projectId", text(PROJECT)),
            ("name", text("worker")),
            ("runtimePluginId", text(runtime)),
            ("role", text("worker")),
            ("status", text("IDLE")),
            ("worktree", text(workspace.to_str().unwrap())),
            ("modelId", text(MODEL)),
            ("effort", text("high")),
        ],
    );
    enqueue(project, MESSAGE, 1);
    close(&mut services);
    digest
}

fn enqueue(store: &dyn StorePort, message: &str, seq: u64) {
    put(
        store,
        "messages",
        message,
        [
            ("schema_version", text("1")),
            ("message_id", text(message)),
            ("project_id", text(PROJECT)),
            ("from", text("human:test")),
            ("to", text(AGENT)),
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
    );
}

fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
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

fn installed(root: &Path, run_id: &str) -> Command {
    let mut command = crate::harness::ext::wefton_command();
    command
        .args([
            "session",
            "run",
            "--once",
            "--write",
            "--project",
            PROJECT,
            "--agent",
            AGENT,
            "--actor",
            "human:test",
            "--run-id",
            run_id,
            "--data-dir",
        ])
        .arg(root);
    super::win_verified_endpoints::apply_fixture_trust(&mut command, Some(root));
    command
}

/// A later run of the same agent that continues its conversation under a new run id.
fn continued(root: &Path, run_id: &str) -> Output {
    installed(root, run_id)
        .args(["--context", "continue"])
        .output()
        .unwrap()
}

fn machine_guid() -> String {
    let output = Command::new("reg.exe")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
            "/reg:64",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == "MachineGuid")
                .then(|| fields.nth(1))
                .flatten()
                .map(str::to_ascii_lowercase)
        })
        .expect("MachineGuid in the native registry view")
}

fn fixture_executable() -> &'static [u8] {
    static EXE: OnceLock<Vec<u8>> = OnceLock::new();
    EXE.get_or_init(|| {
        let build = tempfile::tempdir().unwrap();
        let source = build.path().join("win_prod_path_runtime.rs");
        let binary = build.path().join("codex.exe");
        let messages: Vec<Value> = serde_json::from_str(include_str!(
            "../../../transports/tests/it/fixtures/n01-two-assistant-messages.json"
        ))
        .unwrap();
        let const_frames = format!(
            "const TURN_FRAMES: [&str; {}] = {:?};",
            messages.len(),
            messages.iter().map(Value::to_string).collect::<Vec<_>>()
        );
        fs::write(
            &source,
            format!(
                "{}\n{}\n",
                include_str!("fixtures/win_prod_path_runtime.rs"),
                const_frames
            ),
        )
        .unwrap();
        let output = Command::new("rustc")
            .args(["--edition=2024", "-C", "opt-level=1"])
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        fs::read(binary).unwrap()
    })
}

struct Fixture {
    // Dropped first: revokes this install's entries before the data folder goes.
    _install: SandboxInstall,
    _temp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    outside: PathBuf,
    digest: String,
}

fn harden_fixture(path: &Path) {
    let scope = wefton_host_state::platform_scope::platform_scope(path).unwrap();
    let sid = format!("*{}", scope.user_identity.strip_prefix("sid:").unwrap());
    let grant = format!("{sid}:(F)");
    // Full control first: taking ownership needs it where the drive grants only modify.
    for args in [
        ["/grant:r", grant.as_str()],
        ["/setowner", sid.as_str()],
        ["/inheritance:r", ""],
    ] {
        let mut command = Command::new("icacls.exe");
        command.arg(path).arg(args[0]);
        if !args[1].is_empty() {
            command.arg(args[1]);
        }
        assert!(
            command.output().unwrap().status.success(),
            "fixture ACL {} failed",
            args[0]
        );
    }
}

fn seed_approved_login(data: &Path) {
    let home = data.join("login");
    let user = wefton_host_state::platform_scope::platform_scope(data)
        .unwrap()
        .user_identity;
    create_owner_only_directory(&home, user.strip_prefix("sid:").unwrap());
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
            "expiresAtUtc": wefton_isolation_backends::win_mxc_plan::host_now_utc_secs() + 90,
        })
        .to_string(),
    )
    .unwrap();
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
    // SAFETY: Both UTF-16 arguments are terminated and the descriptor stays live through creation.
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

fn set_fixture_acl(path: &Path, args: &[&str]) {
    use wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix;
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    let text = strip_verbatim_prefix(path.to_str().unwrap());
    let path = Path::new(text.as_str());
    let system = wefton_process::win_process::windows_system_root().unwrap();
    let program = Path::new(&system).join("System32/icacls.exe");
    let result = run_bounded(BoundedSpec {
        program: program.to_str().unwrap().to_owned(),
        cwd: path.parent().unwrap().to_owned(),
        args: std::iter::once(path.to_str().unwrap())
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect(),
        env: [("SystemRoot".into(), system)].into_iter().collect(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(8),
        cleanup: Duration::from_secs(2),
        max_output: 8192,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    assert_eq!(result.cleanup, BoundedCleanup::VerifiedDead);
    assert_eq!(result.exit_code(), Some(0), "fixture login ACL: {result:?}");
}

impl Fixture {
    fn new(runtime: &str, behavior: &str, budget: u64) -> Self {
        Self::new_with_endpoints(runtime, behavior, budget, true)
    }

    fn new_with_endpoints(runtime: &str, behavior: &str, budget: u64, verified: bool) -> Self {
        let turn = SessionTurn::take();
        let temp = tempfile::Builder::new()
            .prefix("wefton-win-prod-")
            .tempdir_in(std::env::var_os("LOCALAPPDATA").expect("local profile directory"))
            .unwrap();
        harden_fixture(temp.path());
        let root = temp.path().join("data");
        let work = root.join("work space 測試");
        let outside = temp.path().join("outside");
        // Files created by Codex must retain the host owner's access when the Job SID
        // is revoked. An owner-only but non-inheritable parent ACL does not model that.
        let user = wefton_host_state::platform_scope::platform_scope(temp.path())
            .unwrap()
            .user_identity;
        create_owner_only_directory(&root, user.strip_prefix("sid:").unwrap());
        fs::create_dir(&work).unwrap();
        fs::create_dir(&outside).unwrap();
        let root = root.canonicalize().unwrap();
        let work = work.canonicalize().unwrap();
        seed_approved_login(&root);
        if !behavior.is_empty() {
            fs::write(work.join("behavior.txt"), behavior).unwrap();
        }
        fs::write(work.join(TRACE), "").unwrap();
        let mut bytes = fixture_executable().to_vec();
        if behavior == "invalid-image" {
            bytes[0] = 0;
        }
        let digest = seed(&root, &work, runtime, budget, &bytes);
        if verified {
            super::win_verified_endpoints::signed::seed(
                &root,
                Some(&root.join("runtimes/codex/bin/codex.exe")),
                digest.clone(),
            );
        }
        let install = SandboxInstall::set_up(&root, turn);
        Self {
            _install: install,
            _temp: temp,
            root,
            work,
            outside,
            digest,
        }
    }

    fn standard(runtime: &str) -> Self {
        Self::new(runtime, "", 60_000)
    }

    fn run(&self) -> Output {
        installed(&self.root, "fixture-run").output().unwrap()
    }

    fn trace(&self) -> Vec<Value> {
        fs::read_to_string(self.work.join(TRACE))
            .unwrap_or_else(|e| panic!("cannot read runtime trace {e}"))
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn no_launch(&self) {
        assert!(self.trace().is_empty(), "unexpected runtime launch");
    }

    fn project<T>(&self, read: impl FnOnce(&dyn StorePort) -> T) -> T {
        let mut services = compose(&self.root);
        let state = &services.state_inputs().unwrap().state;
        let result = read(state.project_store(PROJECT).unwrap());
        close(&mut services);
        result
    }

    fn record(&self, kind: &str) -> StoredRecord {
        self.project(|store| {
            let mut records = store
                .list("host-run-records", &|record| {
                    record.fields.get("kind") == Some(&text(kind))
                })
                .unwrap();
            assert_eq!(records.len(), 1, "{kind}: {records:?}");
            records.pop().unwrap()
        })
    }

    fn check_owned_tree(&self, pid: u64) -> StoredRecord {
        let owned = self.record("owned-process-tree");
        assert_eq!(owned.fields.get("rootPid"), Some(&number(pid)));
        assert_eq!(owned.fields.get("result"), Some(&text("owned")));
        assert_eq!(owned.fields.get("supervisionMechanism"), Some(&text("job")));
        assert_eq!(
            owned.fields.get("assignmentStatus"),
            Some(&text("verified"))
        );
        owned
    }

    fn check_reply(&self) {
        self.project(|store| {
            let records = store.list("reply-settlements", &|_| true).unwrap();
            assert_eq!(records.len(), 1, "expected one completed reply");
            assert_eq!(
                records[0].fields.get("reply"),
                Some(&text("msg1\n\nVERDICT FAIL: msg2"))
            );
        });
    }

    fn check_no_reply(&self) {
        self.project(|store| {
            assert!(
                store
                    .list("reply-settlements", &|_| true)
                    .unwrap()
                    .is_empty(),
                "failed runtime unexpectedly settled a completed reply"
            );
        });
    }
}

fn assert_success(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let outcome: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(
        outcome,
        json!({"command":"session","subcommand":"run","ok":true,"exit_code":0})
    );
}

fn assert_refused(output: &Output, reason: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "unexpected success: {output:?}");
    assert!(stderr.contains(reason), "{stderr}");
}

#[test]
fn windows_session_run_routes_codex_through_n01() {
    let fixture = Fixture::standard(RUNTIME);
    assert_success(&fixture.run());
    assert_eq!(fixture.trace()[1]["method"], "thread/start");
    fixture.check_reply();
}

#[test]
fn windows_session_run_local_admission_grants_no_signed_egress() {
    let fixture = Fixture::new_with_endpoints(RUNTIME, "", 60_000, false);
    let mut services = compose(&fixture.root);
    services
        .state_inputs()
        .unwrap()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |project| {
            let Some(JsonValue::Object(policy)) = project.fields.get_mut("policy") else {
                panic!("missing fixture project policy");
            };
            policy.insert("sandbox".into(), object([("network", text("full"))]));
            project.fields.insert("policyRevision".into(), number(2));
            Ok(Some(project.clone()))
        })
        .unwrap();
    close(&mut services);
    assert_refused(&fixture.run(), "verified_endpoints_missing");
    fixture.no_launch();
}

#[test]
fn windows_session_run_refuses_a_network_policy_it_cannot_enforce() {
    for network in ["none", "allowlist"] {
        let fixture = Fixture::standard(RUNTIME);
        let mut services = compose(&fixture.root);
        services
            .state_inputs()
            .unwrap()
            .state
            .store()
            .update("projects", PROJECT, None, &mut |project| {
                let Some(JsonValue::Object(policy)) = project.fields.get_mut("policy") else {
                    panic!("missing fixture project policy");
                };
                policy.insert("sandbox".into(), object([("network", text(network))]));
                project.fields.insert("policyRevision".into(), number(2));
                Ok(Some(project.clone()))
            })
            .unwrap();
        close(&mut services);
        assert_refused(&fixture.run(), "network_enforcement_unavailable");
        fixture.no_launch();
    }
}

#[test]
fn windows_session_run_refuses_unknown_runtime() {
    let fixture = Fixture::standard("example.unknown");
    assert_refused(&fixture.run(), "runtime_transport_missing");
    fixture.no_launch();
}

#[test]
fn windows_session_run_propagates_failed_admission_read() {
    let healthy = Fixture::standard(RUNTIME);
    assert_success(&healthy.run());
    drop(healthy);
    let fixture = Fixture::standard(RUNTIME);
    fixture.project(|store| put(store, "runtime-sessions", AGENT, [("agentId", text(AGENT))]));
    let db = rusqlite::Connection::open(
        fixture
            .root
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    assert_eq!(
        db.execute(
            "UPDATE records SET body = '{' WHERE collection = 'runtime-sessions' AND id = ?",
            [AGENT],
        )
        .unwrap(),
        1
    );
    drop(db);
    assert_refused(&fixture.run(), "invalid stored record");
    fixture.project(|store| {
        let input = store.get("messages", MESSAGE).unwrap().unwrap();
        assert_eq!(input.fields.get("delivery_state"), Some(&text("QUEUED")));
    });
    fixture.no_launch();
}

#[test]
fn windows_session_run_spawns_catalog_argv_in_owned_mxc_tree() {
    let fixture = Fixture::standard(RUNTIME);
    assert_success(&fixture.run());
    let trace = fixture.trace();
    assert_eq!(
        trace.len(),
        3,
        "one app-server, one open, one turn: {trace:?}"
    );
    assert_eq!(
        trace[0]["argv"],
        json!(["-c", "cli_auth_credentials_store=file", "app-server"])
    );
    // A restricted, low-integrity token in a job: no AppContainer.
    assert_eq!(trace[0]["app_container"], false);
    assert_eq!(trace[0]["restricted"], true);
    assert_eq!(trace[0]["integrity"], 0x1000);
    assert_eq!(trace[0]["in_job"], true);
    assert_eq!(trace[0]["work_write"], true);
    assert_eq!(trace[0]["temp_write"], true);
    assert_eq!(trace[0]["outside_write"], false);
    fixture.check_owned_tree(trace[0]["pid"].as_u64().unwrap());
    assert!(!fixture.outside.join("denied.txt").exists());
    let cwd = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(
        fixture.work.to_str().unwrap(),
    );
    assert_eq!(trace[0]["cwd"], cwd);
    assert_eq!(trace[1]["params"]["cwd"], cwd);
    assert_eq!(trace[1]["params"]["sandbox"], "danger-full-access");
    assert_eq!(trace[1]["params"]["approvalPolicy"], "never");
    fixture.check_reply();
    eprintln!(
        "one verified launch: {} and {}",
        trace[0], trace[1]["params"]
    );
}

#[test]
fn windows_session_run_resumes_with_verified_mxc_cwd_and_wire_policy() {
    let fixture = Fixture::standard(RUNTIME);
    assert_success(&fixture.run());
    fixture.project(|store| enqueue(store, "msg_22222222222222222222222222222222", 2));
    // A run under a different run id is a new task, and a new task starts a fresh conversation
    // by default. This run continues the same conversation, so it asks for that explicitly.
    let output = installed(&fixture.root, "fixture-resume")
        .args(["--context", "continue"])
        .output()
        .unwrap();
    assert_success(&output);
    let trace = fixture.trace();
    assert_eq!(trace.len(), 6, "two launches, each serving one turn");
    let native_cwd = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(
        fixture.work.to_str().unwrap(),
    );
    assert_eq!(trace[3]["cwd"], native_cwd);
    assert_eq!(trace[4]["method"], "thread/resume");
    assert_eq!(trace[4]["params"]["threadId"], "runtime-thread");
    assert_eq!(trace[4]["params"]["cwd"], native_cwd);
    assert_eq!(trace[4]["params"]["sandbox"], "danger-full-access");
    assert_eq!(trace[4]["params"]["approvalPolicy"], "never");
    fixture.project(|store| {
        assert_eq!(store.list("reply-settlements", &|_| true).unwrap().len(), 2);
    });
}

#[test]
fn windows_session_run_refused_after_launch_leaves_no_space_behind() {
    let fixture = Fixture::new(RUNTIME, "duplicate-thread", 60_000);
    assert_success(&fixture.run());
    let held = |fixture: &Fixture| -> Vec<std::ffi::OsString> {
        ["red-list-acl", "window-acl"]
            .iter()
            .filter_map(|dir| fs::read_dir(fixture.root.join(dir)).ok())
            .flatten()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".json"))
            .collect()
    };
    let assert_released = |launches| {
        use wefton_isolation_backends::win_red_list::{LedgerAudit, audit};
        assert!(fixture.root.join("window-acl").is_dir());
        let left = held(&fixture);
        assert!(left.is_empty(), "launch records left behind: {left:?}");
        let trace = fixture.trace();
        let pids: Vec<_> = trace.iter().filter_map(|row| row["pid"].as_u64()).collect();
        assert_eq!(
            pids.len(),
            launches,
            "expected each run to reach the runtime"
        );
        for pid in pids {
            assert!(!process_alive(pid as u32), "runtime {pid} survived its run");
        }
        assert_eq!(
            audit(&fixture.root).unwrap(),
            LedgerAudit {
                present: true,
                ..LedgerAudit::default()
            }
        );
    };
    assert_released(1);
    fixture.project(|store| enqueue(store, "msg_33333333333333333333333333333333", 2));
    // A new run id is a new task, so this run opens a fresh conversation in a new work session.
    // The fixture runtime answers every new thread with the same id, so binding it to the new
    // work session is refused after the runtime has already started in its space.
    let output = installed(&fixture.root, "fixture-refused")
        .output()
        .unwrap();
    assert_refused(&output, "session_binding_mismatch");
    assert_released(2);
}

fn assert_run_leases(fixture: &Fixture, expected: usize) {
    fixture.project(|store| {
        let row = store.get("native-leases", &format!("{RUNTIME}--host-{}", fixture.digest)).unwrap().unwrap();
        assert!(matches!(row.fields.get("leases"), Some(JsonValue::Array(leases)) if leases.len() == expected));
    });
}

#[test]
fn windows_session_run_refuses_os_launch_failure() {
    let healthy = Fixture::standard(RUNTIME);
    assert_success(&healthy.run());
    drop(healthy);
    let fixture = Fixture::new(RUNTIME, "invalid-image", 60_000);
    let output = fixture.run();
    assert_refused(&output, "retained_spawn_refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("machine_code=spawn_failed"), "{stderr}");
    assert_run_leases(&fixture, 0);
    fixture.no_launch();
    fixture.check_no_reply();
}

#[test]
fn windows_session_run_rejects_unverified_binding() {
    for remove in [false, true] {
        let fixture = Fixture::standard(RUNTIME);
        let barrier = observe::GrantBarrier::hold(&fixture.work);
        let mut host = launch_host(&fixture);
        let database = rusqlite::Connection::open(
            fixture
                .root
                .join("projects")
                .join(PROJECT)
                .join("wefton.db"),
        )
        .unwrap();
        wait_for(&mut host, "an audited run-use lease", || {
            database
                .query_row(
                    "SELECT EXISTS (SELECT id FROM records WHERE collection = 'native-leases')",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        });
        drop(database);
        let binary = fixture.root.join("runtimes/codex/bin/codex.exe");
        wait_for(&mut host, "a pinned executable", || {
            matches!(
                fs::OpenOptions::new().write(true).open(&binary),
                Err(error) if error.raw_os_error() == Some(32)
            )
        });
        fixture.project(|store| {
            let rows = store.list("runtime-probes", &|_| true).unwrap();
            assert_eq!(rows.len(), 1, "{rows:?}");
            let probe = &rows[0];
            if remove {
                store
                    .delete("runtime-probes", &probe.id, Some(probe.version))
                    .unwrap();
            } else {
                store
                    .update(
                        "runtime-probes",
                        &probe.id,
                        Some(probe.version),
                        &mut |row| {
                            for field in ["observedAtNanos", "expiresAtNanos"] {
                                let Some(JsonValue::String(value)) = row.fields.get_mut(field)
                                else {
                                    panic!("unexpected probe clock evidence");
                                };
                                *value =
                                    (value.parse::<u128>().unwrap() - 1_000_000_000).to_string();
                            }
                            Ok(None)
                        },
                    )
                    .unwrap();
            }
        });
        drop(barrier);
        let output = host.output();
        if remove {
            assert_refused(&output, "selected_launch_unverified");
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "unexpected success: {output:?}");
            assert!(
                stderr.contains("machine_code=current_policy_changed")
                    || stderr.contains("machine_code=version_binding_changed"),
                "{stderr}"
            );
        }
        fixture.no_launch();
        fixture.project(|store| {
            let trees = store
                .list("host-run-records", &|row| {
                    row.fields.get("kind") == Some(&text("owned-process-tree"))
                })
                .unwrap();
            assert!(
                trees.is_empty(),
                "refused launch published a tree: {trees:?}"
            );
        });
        fixture.check_no_reply();
    }
}

#[test]
fn windows_session_run_closes_owned_tree_after_turn() {
    let fixture = Fixture::standard(RUNTIME);
    assert_success(&fixture.run());
    fixture.check_reply();
    let trace = fixture.trace();
    assert_eq!(trace.len(), 3, "a single runtime generation: {trace:?}");
    let pid = trace[0]["pid"].as_u64().unwrap();
    assert!(!process_alive(pid as u32));
    let owned = fixture.check_owned_tree(pid);
    let close = fixture.record("cleanup");
    assert_eq!(close.fields.get("treeId"), owned.fields.get("treeId"));
    assert_eq!(close.fields.get("result"), Some(&text("verified_stopped")));
    fixture.project(|store| {
        let lease = store
            .get(
                "native-leases",
                &format!("{RUNTIME}--host-{}", fixture.digest),
            )
            .unwrap()
            .expect("a run-use lease was issued for the app-server tree");
        assert_eq!(lease.fields.get("leases"), Some(&JsonValue::Array(vec![])));
    });
}

#[test]
fn windows_session_run_times_out_and_cleans_up() {
    let budget = wefton_isolation_backends::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS;
    let fixture = Fixture::new(RUNTIME, "stall", budget);
    let start = Instant::now();
    let output = fixture.run();
    assert!(!output.status.success(), "{output:?}");
    let elapsed = start.elapsed();
    assert!(
        (Duration::from_millis(budget - 1_000)..Duration::from_millis(budget + 37_000))
            .contains(&elapsed),
        "the configured deadline did not bound the stalled turn: {elapsed:?} {output:?}"
    );
    let trace = fixture.trace();
    assert_eq!(trace.len(), 3, "{output:?} {trace:?}");
    assert_eq!(trace[2]["method"], "turn/start");
    assert!(!process_alive(trace[0]["pid"].as_u64().unwrap() as u32));
    fixture.check_no_reply();
    let runtime = fixture.record("native-rpc");
    assert_ne!(runtime.fields.get("result"), Some(&text("completed")));
    fixture.project(|store| {
        let lease = store
            .get(
                "native-leases",
                &format!("{RUNTIME}--host-{}", fixture.digest),
            )
            .unwrap()
            .expect("the stalled runtime used an audited lease");
        assert_eq!(
            lease.fields.get("leases"),
            Some(&JsonValue::Array(vec![])),
            "the deadline path did not verify closure and release the lease: {output:?}"
        );
    });
    eprintln!("bounded expiry after {elapsed:?}: {output:?}");
}

#[test]
fn windows_session_run_reports_child_crash() {
    let fixture = Fixture::new(RUNTIME, "crash", 20_000);
    let output = fixture.run();
    assert_refused(&output, "process_exited");
    let trace = fixture.trace();
    assert_eq!(trace.len(), 3, "{output:?} {trace:?}");
    assert_eq!(trace[2]["method"], "turn/start");
    assert!(!process_alive(trace[0]["pid"].as_u64().unwrap() as u32));
    fixture.check_no_reply();
    let runtime = fixture.record("native-rpc");
    assert_eq!(runtime.fields.get("reason"), Some(&text("process_exited")));
    eprintln!("crash observed: {output:?}");
}

#[test]
fn windows_session_run_refuses_pi_without_launch() {
    let fixture = Fixture::standard("pi.pi");
    assert_refused(&fixture.run(), "runtime_transport_missing");
    fixture.no_launch();
}

#[test]
fn windows_session_run_refuses_agy_without_launch() {
    let fixture = Fixture::standard("agy");
    assert_refused(&fixture.run(), "runtime_transport_missing");
    fixture.no_launch();
}

#[test]
fn windows_session_run_authorizes_audited_lease_before_native_launch() {
    let fixture = Fixture::standard(RUNTIME);
    let barrier = observe::GrantBarrier::hold(&fixture.work);
    let mut host = launch_host(&fixture);
    let database = rusqlite::Connection::open(
        fixture
            .root
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    let key = format!("{RUNTIME}--host-{}", fixture.digest);
    let query = concat!(
        "SELECT EXISTS (SELECT id FROM records ",
        "WHERE collection = 'native-leases' AND id = ?1)"
    );
    wait_for(&mut host, "an audited run-use lease", || {
        database
            .query_row(query, [&key], |row| row.get::<_, bool>(0))
            .unwrap()
    });
    fixture.no_launch();
    drop(database);
    drop(barrier);
    assert_success(&host.output());
}

#[test]
fn windows_session_run_refuses_untrusted_credential_state() {
    let fixture = Fixture::standard(RUNTIME);
    let path = fixture.root.join("login/auth.json");
    set_fixture_acl(&path, &["/grant", "*S-1-1-0:(R)"]);
    let output = fixture.run();
    assert_refused(&output, "login_acl_unsafe");
    fixture.no_launch();
    assert!(path.is_file());
}

struct RunningHost(Option<Child>);

impl RunningHost {
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }

    fn output(mut self) -> Output {
        self.0.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for RunningHost {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut()
            && child.try_wait().is_ok_and(|status| status.is_none())
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn launch_host(fixture: &Fixture) -> RunningHost {
    RunningHost(Some(
        installed(&fixture.root, "fixture-run")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    ))
}

fn wait_for(host: &mut RunningHost, expected: &str, mut observed: impl FnMut() -> bool) {
    let deadline = Instant::now()
        + Duration::from_millis(wefton_isolation_backends::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS);
    while !observed() {
        assert!(
            host.child().try_wait().unwrap().is_none(),
            "host exited before {expected}"
        );
        assert!(Instant::now() < deadline, "host did not reach {expected}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wait_for_turn(host: &mut RunningHost, fixture: &Fixture) {
    wait_for(host, "turn/start", || {
        fs::read_to_string(fixture.work.join(TRACE))
            .is_ok_and(|trace| trace.contains(r#""method":"turn/start""#))
    });
}

#[test]
fn windows_session_run_kills_owned_job_on_abrupt_host_exit() {
    let fixture = Fixture::new(RUNTIME, "host-exit", 60_000);
    let mut host = launch_host(&fixture);
    wait_for_turn(&mut host, &fixture);
    let trace = fixture.trace();
    let pid = trace[0]["pid"].as_u64().unwrap();
    let descendant = trace[1]["descendant"].as_u64().unwrap();
    fixture.check_owned_tree(pid);
    let root = observe::Process::open(pid as u32).expect("live app-server");
    let child = observe::Process::open(descendant as u32).expect("live descendant");
    assert!(!root.exited(0));
    assert!(!child.exited(0));
    host.child().kill().unwrap();
    assert!(!host.child().wait().unwrap().success());
    assert!(root.exited(5_000), "app-server survived the installed host");
    assert!(
        child.exited(5_000),
        "descendant survived the installed host"
    );
    fixture.check_no_reply();
    recover_spaces(&fixture.root);
}

#[test]
fn windows_session_run_preserves_unconfirmed_cleanup() {
    let fixture = Fixture::new(RUNTIME, "gated", 60_000);
    let mut host = launch_host(&fixture);
    wait_for_turn(&mut host, &fixture);
    // The red list is held for the job's life; a hold whose ledger record is gone cannot be
    // released, so the close after the turn cannot be confirmed.
    let ledger = fixture
        .root
        .join(wefton_isolation_backends::win_red_list::LEDGER_DIR);
    let records: Vec<PathBuf> = fs::read_dir(&ledger)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    assert_eq!(records.len(), 1, "{records:?}");
    let displaced = records[0].with_extension("held");
    fs::rename(&records[0], &displaced).unwrap();
    fs::write(fixture.work.join("complete-turn.txt"), b"continue").unwrap();
    let start = Instant::now();
    let output = host.output();
    assert!(start.elapsed() < Duration::from_secs(60), "{output:?}");
    let cleanup = fixture.record("cleanup");
    assert_eq!(
        cleanup.fields.get("result"),
        Some(&text("cleanup_unconfirmed")),
        "{output:?}"
    );
    fixture.project(|store| {
        let lease = store
            .get("native-leases", &format!("{RUNTIME}--host-{}", fixture.digest))
            .unwrap()
            .expect("matching run-use lease");
        assert!(
            matches!(lease.fields.get("leases"), Some(JsonValue::Array(leases)) if leases.len() == 1),
            "unconfirmed cleanup must retain the run-use lease: {lease:?}"
        );
    });
    // Put the record back: the host has ended, so reconcile removes the entries it held.
    fs::rename(&displaced, &records[0]).unwrap();
    let repaired = wefton_isolation_backends::win_red_list::reconcile(&fixture.root).unwrap();
    assert_eq!(repaired.repaired, 1, "{repaired:?}");
    recover_spaces(&fixture.root);
}

/// The host of this run is gone. Recover its space the way the next run in the same data folder
/// would, so the test does not leave the space's profile behind when its folder is removed.
fn recover_spaces(root: &Path) {
    let _ = wefton_isolation_backends::win_mxc_os::reconcile(root);
}

#[cfg(feature = "test-runtime")]
#[test]
#[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
fn windows_session_run_rejects_partial_pipe_handoff() {
    let fixture = Fixture::new(RUNTIME, "missing-stderr", 60_000);
    let start = Instant::now();
    let output = installed(&fixture.root, "fixture-run")
        .env("WEFTON_TEST_MXC_OS_CASE", "missing-stderr")
        .output()
        .unwrap();
    assert_refused(&output, "spawn_failed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr
            .matches("test MXC boundary: original stderr lost")
            .count(),
        1,
        "{stderr}"
    );
    assert!(start.elapsed() < Duration::from_secs(60), "{output:?}");
    if !fixture.trace().is_empty() {
        assert_eq!(
            fixture.trace().len(),
            1,
            "RPC initialized without all three pipes"
        );
    }
    let tree = fixture.record("owned-process-tree");
    let Some(JsonValue::Number(JsonNumber::Unsigned(pid))) = tree.fields.get("rootPid") else {
        panic!("the refusal must retain its started tree identity: {tree:?}");
    };
    assert!(
        !process_alive(*pid as u32),
        "partial handoff left an owned child alive"
    );
    fixture.check_no_reply();
}

#[cfg(feature = "test-runtime")]
fn check_job_fault(case: &str, native_failure: &str) {
    let fixture = Fixture::standard(RUNTIME);
    let started = Instant::now();
    let output = installed(&fixture.root, "fixture-run")
        .env("WEFTON_TEST_MXC_OS_CASE", case)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(native_failure), "{stderr}");
    assert!(started.elapsed() < Duration::from_secs(60), "{output:?}");
    let trace = fixture.trace();
    assert_eq!(trace.len(), 3, "only one runtime generation: {trace:?}");
    let pid = trace[0]["pid"].as_u64().unwrap();
    fixture.check_owned_tree(pid);
    assert_eq!(
        fixture.record("cleanup").fields.get("result"),
        Some(&text("cleanup_unconfirmed")),
        "a failed Job call must not produce verified closure: {output:?}"
    );
    fixture.project(|store| {
        let lease = store
            .get("native-leases", &format!("{RUNTIME}--host-{}", fixture.digest))
            .unwrap()
            .expect("matching run-use lease");
        assert!(
            matches!(lease.fields.get("leases"), Some(JsonValue::Array(leases)) if leases.len() == 1),
            "unconfirmed Job closure must retain the lease: {lease:?}"
        );
    });
    assert!(
        !process_alive(pid as u32),
        "the final owning handle did not close"
    );
}

#[cfg(feature = "test-runtime")]
#[test]
#[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
fn windows_session_run_keeps_lease_after_job_query_failure() {
    check_job_fault("job-query", "test MXC boundary: kernel Job query failed");
}

#[cfg(feature = "test-runtime")]
#[test]
#[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
fn windows_session_run_keeps_lease_after_job_termination_failure() {
    check_job_fault(
        "job-terminate",
        "test MXC boundary: kernel Job termination failed",
    );
}

#[cfg(feature = "test-runtime")]
#[test]
#[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
fn windows_session_run_keeps_lease_after_job_query_deadline() {
    check_job_fault(
        "job-deadline",
        "test MXC boundary: Job query still unconfirmed at deadline",
    );
}

#[cfg(feature = "test-runtime")]
#[test]
#[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
fn windows_session_run_reports_pending_when_spawn_termination_unconfirmed() {
    let fixture = Fixture::standard(RUNTIME);
    let started = Instant::now();
    let output = installed(&fixture.root, "fixture-run")
        .env("WEFTON_TEST_MXC_OS_CASE", "spawn-unconfirmed")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("retained_spawn_pending"), "{stderr}");
    assert_run_leases(&fixture, 1);
    assert!(started.elapsed() < Duration::from_secs(60), "{output:?}");
    fixture.no_launch();
}

#[cfg(feature = "test-runtime")]
#[test]
#[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
fn windows_session_run_retains_created_child_when_termination_unconfirmed() {
    let fixture = Fixture::new(RUNTIME, "spawn-hang", 60_000);
    let started = Instant::now();
    let output = installed(&fixture.root, "fixture-run")
        .env("WEFTON_TEST_MXC_OS_CASE", "spawn-child-unconfirmed")
        .env("WEFTON_TEST_MXC_CHILD_READY", fixture.work.join(TRACE))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("retained_spawn_pending"), "{stderr}");
    assert_run_leases(&fixture, 1);
    assert!(started.elapsed() < Duration::from_secs(60), "{output:?}");
    let trace = fixture.trace();
    assert_eq!(trace.len(), 1, "a real child must have started: {trace:?}");
    assert_eq!(trace[0]["restricted"], true, "{trace:?}");
    let pid = trace[0]["pid"].as_u64().unwrap();
    assert!(
        !process_alive(pid as u32),
        "the retained child was not reconciled: {pid}"
    );
    fixture.check_no_reply();
}

fn process_alive(pid: u32) -> bool {
    observe::Process::open(pid).is_some_and(|process| !process.exited(0))
}

#[allow(unsafe_code)]
mod observe {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use wefton_state_ports::filesystem::PinnedEntry;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CreateMutexW(attributes: *mut c_void, initial: i32, name: *const u16) -> *mut c_void;
        fn ReleaseMutex(handle: *mut c_void) -> i32;
    }

    pub(super) struct GrantBarrier(OwnedHandle);

    impl GrantBarrier {
        pub(super) fn hold(path: &Path) -> Self {
            let identity = wefton_host_state::fs_identity::checked_path(path, false)
                .unwrap()
                .identity()
                .unwrap();
            let name: Vec<_> = format!(
                "Local\\wefton-mxc-grant-{:08x}-{:016x}",
                identity.device, identity.inode,
            )
            .encode_utf16()
            .chain([0])
            .collect();
            // SAFETY: the name is NUL terminated and live and we own the returned handle.
            let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
            assert!(!handle.is_null(), "opening the native grant mutex failed");
            // SAFETY: only this OwnedHandle will close the mutex handle.
            let owner = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
            // SAFETY: the mutex handle remains live for this call and the guard is never moved
            let status = unsafe { WaitForSingleObject(owner.0.as_raw_handle(), 2_000) };
            assert_eq!(status, 0, "unable to hold the native grant mutex");
            owner
        }
    }

    impl Drop for GrantBarrier {
        fn drop(&mut self) {
            // SAFETY: the acquiring thread owns this live handle.
            unsafe { ReleaseMutex(self.0.as_raw_handle()) };
        }
    }

    pub(super) struct Process(OwnedHandle);

    impl Process {
        pub(super) fn open(pid: u32) -> Option<Self> {
            const SYNCHRONIZE: u32 = 0x0010_0000;
            // SAFETY: a successful open returns an unaliased owned handle for the pid.
            let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
            if handle.is_null() {
                let error = std::io::Error::last_os_error();
                assert_eq!(
                    error.raw_os_error(),
                    Some(87),
                    "cannot query process {pid}: {error}"
                );
                return None;
            }
            // SAFETY: the handle is non-null and only this OwnedHandle will close it.
            Some(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
        }

        pub(super) fn exited(&self, milliseconds: u32) -> bool {
            // SAFETY: the observe-only process handle is kept live across the call.
            let result = unsafe { WaitForSingleObject(self.0.as_raw_handle(), milliseconds) };
            match result {
                0 => true,
                258 => false,
                _ => panic!(
                    "could not wait for process: {}",
                    std::io::Error::last_os_error()
                ),
            }
        }
    }
}

/// The owner, group, access list and integrity label of `path`, as stored.
#[allow(unsafe_code)]
fn security_bytes(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetFileSecurityW,
        LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let info = (OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | LABEL_SECURITY_INFORMATION)
        .0;
    let mut needed = 0u32;
    // SAFETY: the name is NUL-terminated; the first call only reports the size.
    let _ = unsafe { GetFileSecurityW(PCWSTR(wide.as_ptr()), info, None, 0, &mut needed) };
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: the buffer holds `needed` bytes.
    unsafe {
        GetFileSecurityW(
            PCWSTR(wide.as_ptr()),
            info,
            Some(PSECURITY_DESCRIPTOR(buffer.as_mut_ptr().cast())),
            needed,
            &mut needed,
        )
    }
    .ok()
    .unwrap_or_else(|e| panic!("security of {}: {e}", path.display()));
    buffer
}

fn snapshot(paths: &[PathBuf]) -> Vec<Vec<u8>> {
    paths.iter().map(|path| security_bytes(path)).collect()
}

#[test]
fn windows_restricted_launch_hides_red_entries_and_leaves_no_trace() {
    let fixture = Fixture::standard(RUNTIME);
    // Secrets in a folder anyone signed in can read (the default access list of a data drive):
    // the agent reads such a folder through the Users group unless the red list hides it.
    let readable = tempfile::Builder::new()
        .prefix("wefton-red-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let base = readable.path().canonicalize().unwrap();
    // Explicitly enable automatic inheritance even on volumes where it starts off.
    set_fixture_acl(&base, &["/inheritance:e"]);
    let gnupg = base.join("gnupg");
    fs::create_dir(&gnupg).unwrap();
    fs::write(gnupg.join("private-keys.txt"), b"test-only").unwrap();
    let netrc = base.join("netrc");
    fs::write(&netrc, b"test-only").unwrap();
    let public = base.join("public.txt");
    fs::write(&public, b"anyone").unwrap();
    let service_env = fixture.work.join("service.env");
    fs::write(&service_env, b"TOKEN=test-only").unwrap();
    let other_login = fixture.root.join("logins").join("other");
    fs::create_dir_all(&other_login).unwrap();
    fs::write(other_login.join("auth.json"), b"{}").unwrap();
    let state_file = fixture.root.join("windows-switch-codex.json");
    let probes = [
        public.clone(),                               // readable control
        gnupg.clone(),                                // $GNUPGHOME
        gnupg.join("private-keys.txt"),               // inside it
        netrc.clone(),                                // $NETRC
        service_env.clone(),                          // **/*.env in the work folder
        other_login.join("auth.json"),                // @data/logins
        state_file.clone(),                           // the data folder
        fixture.root.join("login").join("auth.json"), // the agent's own login
    ];
    let probe_list: String = probes
        .iter()
        .map(|path| {
            wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(path.to_str().unwrap())
                + "\n"
        })
        .collect();
    fs::write(fixture.work.join("probe-paths.txt"), probe_list).unwrap();
    // Objects no grant of the agent covers: byte-identical before and after every run.
    let held = [
        base.clone(),
        gnupg.clone(),
        gnupg.join("private-keys.txt"),
        netrc.clone(),
        public.clone(),
        other_login.clone(),
        other_login.join("auth.json"),
    ];
    let before = snapshot(&held);
    let run = |run_id: &str| {
        installed(&fixture.root, run_id)
            .env("GNUPGHOME", &gnupg)
            .env("NETRC", &netrc)
            .output()
            .unwrap()
    };

    assert_success(&run("fixture-run"));
    let trace = fixture.trace();
    let launch = &trace[0];
    assert_eq!(launch["restricted"], true, "{launch}");
    assert_eq!(launch["integrity"], 0x1000, "{launch}");
    assert_eq!(launch["app_container"], false, "{launch}");
    assert_eq!(launch["work_write"], true, "{launch}");
    assert_eq!(launch["temp_write"], true, "{launch}");
    let cwd = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(
        fixture.work.to_str().unwrap(),
    );
    assert_eq!(launch["cwd"], cwd, "a drive-letter working folder");
    assert_eq!(
        launch["probes"],
        json!([true, false, false, false, false, false, false, true]),
        "read access per probe path: {probes:?} {launch}"
    );
    let pid = launch["pid"].as_u64().unwrap() as u32;
    assert!(!process_alive(pid), "the agent outlived its run: {pid}");
    assert_eq!(
        snapshot(&held),
        before,
        "the red-list hold left an entry behind"
    );
    let ledger = wefton_isolation_backends::win_red_list::audit(&fixture.root).unwrap();
    assert_eq!((ledger.running, ledger.ended), (0, 0), "{ledger:?}");
    assert!(
        ledger.damaged.is_empty() && ledger.untrusted.is_none(),
        "{ledger:?}"
    );

    // The first launch granted the agent its folders (the work folder's grant reaches the
    // `.env` file inside it); a second launch writes no access entry anywhere, and the `.env`
    // file it hid again is back to exactly that state.
    let settled = [
        fixture.root.clone(),
        fixture.work.clone(),
        service_env.clone(),
        fixture.root.join("spaces"),
        fixture.root.join("login"),
        fixture.root.join("login").join("auth.json"),
    ];
    let first = snapshot(&settled);
    fixture.project(|store| {
        // The second launch opens a new conversation: resuming one on Windows is refused
        // (`session_binding_mismatch`) for a reason that is not about isolation.
        for collection in ["runtime-sessions", "runtime-session-bindings"] {
            for row in store.list(collection, &|_| true).unwrap() {
                store
                    .delete(collection, &row.id, Some(row.version))
                    .unwrap();
            }
        }
        enqueue(store, "msg_22222222222222222222222222222222", 2);
    });
    assert_success(&run("fixture-second"));
    let trace = fixture.trace();
    assert_eq!(trace[3]["probes"], launch["probes"], "{trace:?}");
    assert!(!process_alive(trace[3]["pid"].as_u64().unwrap() as u32));
    assert_eq!(
        snapshot(&settled),
        first,
        "a later launch changed an access list"
    );
    assert_eq!(
        snapshot(&held),
        before,
        "the red-list hold left an entry behind"
    );
    eprintln!("restricted launch: {}", trace[3]);
}

#[test]
fn windows_doctor_reports_an_untrusted_red_list_ledger_and_launches_refuse() {
    let fixture = Fixture::standard(RUNTIME);
    let doctor = || {
        let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["doctor", "--registry-key", ABSENT_KEY, "--data-dir"])
            .arg(&fixture.root)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let report: Value = serde_json::from_str(stdout.lines().last().unwrap_or("null"))
            .unwrap_or_else(|_| panic!("doctor output: {output:?}"));
        (output.status.success(), report)
    };
    let (ok, report) = doctor();
    assert!(ok, "{report}");
    assert_eq!(report["redList"]["damaged"], json!([]), "{report}");

    // A ledger folder wefton did not create (it inherits the data folder's access list instead
    // of carrying exactly the owner-only one) is never trusted.
    let ledger = fixture.root.join("red-list-acl");
    fs::create_dir(&ledger).unwrap();
    let (ok, report) = doctor();
    assert!(!ok, "{report}");
    let named = report["redList"]["untrusted"].as_str().unwrap_or_default();
    assert!(named.ends_with("red-list-acl"), "{report}");
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .contains("red-list ledger folder"),
        "{report}"
    );
    assert_refused(&fixture.run(), "red_list_ledger_untrusted");
    fixture.no_launch();
    fs::remove_dir(&ledger).unwrap();
    assert_success(&fixture.run());
}

/// A wefton started from inside an agent space is never the leader. Every command, including a
/// leader command that claims a human actor, is refused with `caller_in_space` in one bilingual
/// line before any data folder, store or lock is opened; the host side keeps working.
#[test]
fn windows_wefton_inside_a_space_is_refused_before_any_state() {
    let fixture = Fixture::standard(RUNTIME);
    let exe = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(env!(
        "CARGO_BIN_EXE_wefton"
    ));
    let data = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(
        fixture.root.to_str().unwrap(),
    );
    let commands: [&[&str]; 3] = [
        &["status", "--data-dir", &data],
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--data-dir",
            &data,
        ],
        &[
            "agent",
            "spawn",
            "--name",
            "intruder",
            "--task-title",
            "t",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--data-dir",
            &data,
        ],
    ];
    // Without the turn's worker channel in its environment: a second wefton in the space.
    let list: String = commands
        .iter()
        .map(|args| format!("notoken\t{exe}\t{}\n", args.join("\t")))
        .collect();
    fs::write(fixture.work.join("commands.txt"), list).unwrap();
    // The leader key under the control folder: the owner reads it, the agent cannot.
    let leader_key = fixture.root.join("control").join("leader.key");
    assert!(fs::read(&leader_key).is_ok(), "setup wrote the leader key");
    let probe = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(
        leader_key.to_str().unwrap(),
    );
    fs::write(fixture.work.join("probe-paths.txt"), probe + "\n").unwrap();
    let agents =
        |fixture: &Fixture| fixture.project(|store| store.list("agents", &|_| true).unwrap().len());
    let before = agents(&fixture);

    assert_success(&fixture.run());
    let launch = &fixture.trace()[0];
    assert_eq!(launch["restricted"], true, "{launch}");
    assert_eq!(
        launch["probes"],
        json!([false]),
        "the agent read the leader key"
    );
    for index in 0..commands.len() {
        let out = fs::read_to_string(fixture.work.join(format!("command-{index}.txt"))).unwrap();
        let (exit, stderr) = out.split_once('\n').unwrap();
        assert_eq!(exit, "exit=1", "{index}: {out}");
        assert_eq!(stderr.trim_end().lines().count(), 1, "one line: {out}");
        assert!(stderr.contains("(reason=caller_in_space)"), "{out}");
        assert!(
            stderr.contains(" / ") && stderr.contains("代理空間"),
            "bilingual: {out}"
        );
    }
    assert_eq!(agents(&fixture), before, "a refused command wrote a record");
    // The leader side is not affected.
    let status = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["status", "--data-dir"])
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// Executable files (`.exe`, `.dll`) under `root`, by path.
fn executables_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("dll")
            }) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Two launches of one runtime create no executable file under the data folder: the first
/// records the runtime image identity next to the other owner-only state, the second reuses it
/// unchanged. The runtime image changed afterwards is refused by name, and nothing starts.
#[test]
fn windows_launches_reuse_the_recorded_image_and_refuse_a_changed_one() {
    let fixture = Fixture::standard(RUNTIME);
    let before = executables_under(&fixture.root);
    assert_success(&fixture.run());
    let records_file = fixture.root.join("control").join("image-identities");
    let records = fs::read_to_string(&records_file).expect("image identities recorded");
    assert!(
        records
            .lines()
            .any(|line| line.starts_with(&fixture.digest) && line.ends_with("codex.exe")),
        "{records}"
    );
    // Each run delivers one queued message and claims its run id once: a later run queues
    // its own message and continues the same conversation under a new run id.
    fixture.project(|store| enqueue(store, "msg_22222222222222222222222222222222", 2));
    assert_success(&continued(&fixture.root, "fixture-run-2"));
    assert_eq!(executables_under(&fixture.root), before);
    assert_eq!(
        fs::read_to_string(&records_file).unwrap(),
        records,
        "a warm launch records nothing new"
    );

    let launches = fixture.trace().len();
    let image = fixture.root.join("runtimes/codex/bin/codex.exe");
    let mut bytes = fs::read(&image).unwrap();
    bytes.extend_from_slice(b"changed after admission");
    fs::write(&image, bytes).unwrap();
    fixture.project(|store| enqueue(store, "msg_33333333333333333333333333333333", 3));
    let output = continued(&fixture.root, "fixture-run-3");
    assert_refused(&output, "runtime_identity_changed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("field=codex.exe"), "{stderr}");
    assert_eq!(fixture.trace().len(), launches, "a changed image started");
    assert_eq!(executables_under(&fixture.root), before);
}

/// A login file held open by a writer that shares it (a sign-in refresh) does not fail the
/// launch with a sharing error.
#[test]
fn windows_login_held_open_by_a_refresh_does_not_block_the_launch() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::standard(RUNTIME);
    // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    let refresh = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0x7)
        .open(fixture.root.join("login").join("auth.json"))
        .expect("hold the login as a refresh does");
    let output = fixture.run();
    drop(refresh);
    assert_success(&output);
    fixture.check_reply();
}

/// A worker reaches wefton from its space only through its turn's channel. With the turn token
/// a worker command runs on the host for that agent; a leader command with the same token is
/// refused with `worker_token_scope` in one line and writes nothing; in the next turn the first
/// turn's token is refused (`worker_token_invalid`) while the new one works.
#[test]
fn windows_worker_channel_admits_worker_commands_for_its_turn_only() {
    let fixture = Fixture::standard(RUNTIME);
    let exe = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(env!(
        "CARGO_BIN_EXE_wefton"
    ));
    let read = |index: usize| {
        fs::read_to_string(fixture.work.join(format!("command-{index}.txt"))).unwrap()
    };
    let agents =
        |fixture: &Fixture| fixture.project(|store| store.list("agents", &|_| true).unwrap().len());
    let before = agents(&fixture);
    // The last line reaches wefton by name, through the agent's PATH.
    fs::write(
        fixture.work.join("commands.txt"),
        format!(
            "{exe}\tproject\tmemory\tlist\n{exe}\tleader\tacquire\t--project\t{PROJECT}\nwefton\tproject\tmemory\tlist\n"
        ),
    )
    .unwrap();
    assert_success(&fixture.run());
    let listed = read(0);
    assert!(listed.starts_with("exit=0\n"), "worker command: {listed}");
    let by_name = read(2);
    assert!(by_name.starts_with("exit=0\n"), "wefton by name: {by_name}");
    let refused = read(1);
    assert!(refused.starts_with("exit=1\n"), "leader command: {refused}");
    let line = refused.trim_end().lines().nth(1).unwrap_or_default();
    assert!(line.starts_with("worker_token_scope"), "{refused}");
    assert!(line.contains(" / "), "bilingual: {refused}");
    assert_eq!(refused.trim_end().lines().count(), 2, "one line: {refused}");
    assert_eq!(agents(&fixture), before, "a refused command wrote a record");

    fs::write(
        fixture.work.join("commands.txt"),
        format!("oldtoken\t{exe}\tproject\tmemory\tlist\n{exe}\tproject\tmemory\tlist\n"),
    )
    .unwrap();
    // Each run delivers one queued message and claims its run id once.
    fixture.project(|store| enqueue(store, "msg_22222222222222222222222222222222", 2));
    assert_success(&continued(&fixture.root, "fixture-run-2"));
    let old = read(0);
    assert!(
        old.starts_with("exit=1\n") && old.contains("worker_token_invalid"),
        "an ended turn's token: {old}"
    );
    let fresh = read(1);
    assert!(fresh.starts_with("exit=0\n"), "this turn's token: {fresh}");
}
