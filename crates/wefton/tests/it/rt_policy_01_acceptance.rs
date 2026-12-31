#![cfg(any(target_os = "linux", windows))]
//! RT-POLICY-01 acceptance through the installed entry. Every case runs the
//! built wefton binary (agent spawn, then session run) against a temp data
//! dir and asserts the observable launch result, except
//! rt_policy_01_role_refused_through_product_launch, which drives the launch
//! function the CLI calls (RetainedLaunchPlanner::lease_request) on a planner
//! built exactly the way installed_launch_stack builds it — probes over a
//! test-built admitted registry, issuer, policy with test-built admitted
//! identities and role table — because no signed muse admission exists
//! hermetically.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wefton::app_entry::runtime_roles::RuntimeRoleTable;
use wefton_contracts::runtime_list::admissions::{
    AdmittedHelper, LocalAdmission, LocalKind, VendorEvidence,
};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_11111111111111111111111111111111";
const ACTOR: &str = "human:test";
const VERSION: &str = "0.171.0";
const CODEX_MODEL: &str = "gpt-5.6-terra";
// One function: the rigs spawn the model the installed CLI launches,
// because the pin is launch truth.
const MUSE_MODEL: &str = "muse-spark-1.3";
const GROK_MODEL: &str = "grok-model";
const EFFORT: &str = "high";
const CODEX: &str = "openai.codex";
const MUSE: &str = "meta.muse";
const GROK: &str = "xai.grok";
const TRACE: &str = "runtime-trace.jsonl";
const REASON: &str = "current_policy_agent_unconfirmed";
const IDENTITY_EN: &str = "no admitted signed identity";
const IDENTITY_ZH: &str = "已准入";
const ROLE_EN: &str = "role file does not allow";
const ROLE_ZH: &str = "角色檔";
const SETTLED_REPLY: &str = "msg1\n\nVERDICT FAIL: msg2";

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

fn compose(root: &Path) -> wefton_cli::compose::ServiceSet {
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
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

fn seed_project_state(root: &Path, workspace: &Path) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    #[cfg(target_os = "linux")]
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let sandbox = object([
        #[cfg(target_os = "linux")]
        ("runtime", text("bubblewrap")),
        #[cfg(target_os = "linux")]
        ("executable", text(bwrap.to_str().unwrap())),
        #[cfg(target_os = "linux")]
        ("image", text("name:tag")),
        ("network", text("none")),
    ]);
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
                    // Refusal assertions need a quiet runner: no auto-start.
                    (
                        "limits",
                        object([("runner", object([("auto_start", JsonValue::Bool(false))]))]),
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
    let catalog = JsonValue::Array(
        [(CODEX_MODEL, CODEX), (MUSE_MODEL, MUSE), (GROK_MODEL, GROK)]
            .into_iter()
            .map(|(model, runtime)| {
                object([
                    ("model", text(model)),
                    ("cli", text(runtime)),
                    ("cliId", text(model)),
                    ("efforts", JsonValue::Array(vec![text(EFFORT)])),
                ])
            })
            .collect(),
    );
    put(
        state.store(),
        "model-policy",
        "policy",
        [("catalog", catalog)],
    );
    close(&mut services);
}

fn write_registry(root: &Path, entries: &[(&str, Option<&Path>, &str)]) {
    let runtimes: Vec<Value> = entries
        .iter()
        .map(|(id, path, digest)| {
            let mut entry = json!({
                "id": id,
                "state": "READY",
                "plugin_version": VERSION,
                "digest": digest,
            });
            if let Some(path) = path {
                entry["path"] = json!(path.to_str().unwrap());
            }
            entry
        })
        .collect();
    fs::create_dir_all(root.join("runtimes")).unwrap();
    fs::write(
        root.join("runtimes/registry.json"),
        json!({"version": 1, "runtimes": runtimes}).to_string(),
    )
    .unwrap();
}

fn write_admissions(root: &Path, admissions: &[LocalAdmission]) {
    fs::create_dir_all(root.join("runtimes")).unwrap();
    fs::write(
        root.join("runtimes/local-admissions.json"),
        wefton_contracts::runtime_list::admissions::render_admissions(admissions),
    )
    .unwrap();
}

#[cfg(target_os = "linux")]
fn machine_id() -> String {
    fs::read_to_string("/etc/machine-id")
        .unwrap()
        .trim()
        .to_ascii_lowercase()
}

#[cfg(windows)]
fn machine_id() -> String {
    let output = std::process::Command::new("reg.exe")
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

fn codex_admission(root: &Path, digest: &str, helpers: Vec<AdmittedHelper>) -> LocalAdmission {
    let protocol = "openai.codex.app-server.v2";
    LocalAdmission {
        runtime_id: CODEX.into(),
        version: VERSION.into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: digest.into(),
        helpers,
        protocol_id: protocol.into(),
        contract_digest: digest_bytes(protocol.as_bytes()),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: if cfg!(windows) {
                format!("{VERSION}-win32-x64")
            } else {
                format!("{VERSION}-linux-fixture")
            },
            integrity: "sha512-fixture".into(),
            keyid: "fixture".into(),
            signature: "fixture".into(),
        }),
        data_dir_identity: root.to_str().unwrap().into(),
        machine_id: Some(machine_id()),
        actor: ACTOR.into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[cfg(target_os = "linux")]
fn seed_sign_in(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let logins = root.join("logins");
    fs::create_dir(&logins).unwrap();
    fs::set_permissions(&logins, fs::Permissions::from_mode(0o700)).unwrap();
    let codex = logins.join("openai.codex");
    fs::create_dir(&codex).unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    let sign_in = codex.join("auth.json");
    fs::write(&sign_in, "{}").unwrap();
    fs::set_permissions(&sign_in, fs::Permissions::from_mode(0o600)).unwrap();
}

#[cfg(target_os = "linux")]
fn seed_sandbox(root: &Path) {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    fs::write(
        root.join("sandbox.json"),
        json!({"runtime": "bubblewrap", "executable": bwrap}).to_string(),
    )
    .unwrap();
}

#[cfg(windows)]
fn harden_fixture(path: &Path) {
    let scope = wefton_host_state::platform_scope::platform_scope(path).unwrap();
    let sid = format!("*{}", scope.user_identity.strip_prefix("sid:").unwrap());
    let grant = format!("{sid}:(F)");
    for args in [
        ["/setowner", sid.as_str()],
        ["/grant:r", grant.as_str()],
        ["/inheritance:r", ""],
    ] {
        let mut command = std::process::Command::new("icacls.exe");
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

#[cfg(windows)]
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

#[cfg(windows)]
fn seed_approved_login(data: &Path) {
    let home = data.join("login");
    let user = wefton_host_state::platform_scope::platform_scope(data)
        .unwrap()
        .user_identity;
    let sid = user.strip_prefix("sid:").unwrap();
    create_owner_only_directory(&home, sid);
    let auth = home.join("auth.json");
    fs::write(&auth, br#"{"test-only":true}"#).unwrap();
    wefton_process::file_owner::set_file_owner(&auth, sid, Duration::from_secs(60))
        .expect("fixture setowner failed");
    let (volume_serial, file_id) =
        wefton_isolation_backends::win_mxc_plan::dir_identity_of(&home).unwrap();
    let approved = home.canonicalize().unwrap();
    let approved =
        wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(approved.to_str().unwrap());
    // Use the supported no-expiry approval for this temporary login.
    // Only the signed runtime list should expire in the launch fixture.
    fs::write(
        data.join("windows-switch-codex.json"),
        json!({
            "runtimeId": CODEX, "approvedRoot": approved, "volumeSerial": volume_serial,
            "fileId": file_id, "allowRwRotate": true, "descendantAccessAccepted": true,
        })
        .to_string(),
    )
    .unwrap();
}

#[cfg(windows)]
fn seed_git_repo(work: &Path) {
    fs::write(work.join("tracked.txt"), "rt-policy-01\n").unwrap();
    let run = |args: &[&str]| {
        let output = wefton_testkit::git::command()
            .args(args)
            .current_dir(work)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    run(&["init", "-q"]);
    run(&["add", "tracked.txt"]);
    run(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "base",
    ]);
}

struct Fixture {
    // Dropped first: revokes this install's entries before the data folder goes.
    #[cfg(windows)]
    _install: super::win_sandbox_install::SandboxInstall,
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self::new_without_verified_endpoints();
        #[cfg(windows)]
        {
            let (binary, digest) = windows_fixture(&fixture.root);
            super::win_verified_endpoints::signed::seed(&fixture.root, Some(&binary), digest);
            set_network(&fixture.root, "full");
        }
        fixture
    }

    // A negative test spawns under none, then requests full for the session
    // so the refusal being asserted comes from the launch itself.
    fn new_without_verified_endpoints() -> Self {
        #[cfg(windows)]
        let turn = super::win_sandbox_install::SessionTurn::take();
        #[cfg(windows)]
        let temp = tempfile::Builder::new()
            .prefix("wefton-rt-policy-01-")
            .tempdir_in(std::env::var_os("LOCALAPPDATA").expect("local profile directory"))
            .unwrap();
        #[cfg(not(windows))]
        let temp = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        harden_fixture(temp.path());
        #[cfg(windows)]
        let root = temp.path().join("data");
        #[cfg(not(windows))]
        let root = temp.path().to_path_buf();
        #[cfg(windows)]
        {
            let user = wefton_host_state::platform_scope::platform_scope(temp.path())
                .unwrap()
                .user_identity;
            create_owner_only_directory(&root, user.strip_prefix("sid:").unwrap());
        }
        let work = root.join("repo");
        fs::create_dir(&work).unwrap();
        let root = root.canonicalize().unwrap();
        let work = work.canonicalize().unwrap();
        #[cfg(windows)]
        seed_git_repo(&work);
        #[cfg(windows)]
        seed_approved_login(&root);
        #[cfg(target_os = "linux")]
        {
            seed_sign_in(&root);
            seed_sandbox(&root);
        }
        seed_project_state(&root, &work);
        Self {
            #[cfg(windows)]
            _install: super::win_sandbox_install::SandboxInstall::set_up(&root, turn),
            _temp: temp,
            root,
        }
    }
}

struct Spawned {
    agent: String,
    run: String,
    #[cfg(windows)]
    task: String,
}

fn run_installed_with_env(args: &[String], timeout: Duration, extra: &[(&str, String)]) -> Output {
    #[cfg(target_os = "linux")]
    let home = tempfile::tempdir().unwrap();
    #[cfg(target_os = "linux")]
    let mut env = std::collections::BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("HOME".into(), home.path().display().to_string()),
    ]);
    #[cfg(not(target_os = "linux"))]
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    for (name, value) in extra {
        env.insert((*name).into(), value.clone());
    }
    #[cfg(windows)]
    {
        use super::win_verified_endpoints::{data_dir_arg, fixture_trust_override};
        let (name, trust) = fixture_trust_override(data_dir_arg(args));
        if let Some(dir) = trust {
            env.insert(name.into(), dir.to_str().unwrap().into());
        } else {
            env.remove(name);
        }
    }
    let outcome = run_bounded(BoundedSpec {
        program: env!("CARGO_BIN_EXE_wefton").into(),
        args: args.to_vec(),
        env,
        cwd: std::env::temp_dir(),
        stdin: BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_secs(10),
        max_output: 65536,
        stdout_cap: 65536,
        stderr_cap: 65536,
        appcontainer_sid: None,
    });
    assert!(
        !outcome.timed_out && outcome.cleanup == BoundedCleanup::VerifiedDead,
        "{outcome:?}"
    );
    Output {
        status: outcome.exit.expect("installed command exit"),
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    }
}

fn spawn(root: &Path, name: &str, role: &str, runtime: &str, model: &str) -> Spawned {
    spawn_from(root, name, role, runtime, model, None)
}

// An explicit sender keeps this spawn independent of the leader lease.
fn spawn_from(
    root: &Path,
    name: &str,
    role: &str,
    runtime: &str,
    model: &str,
    sender: Option<&str>,
) -> Spawned {
    let mut args = vec![
        "agent".into(),
        "spawn".into(),
        "--project".into(),
        PROJECT.into(),
        "--actor".into(),
        ACTOR.into(),
        "--name".into(),
        name.into(),
        "--role".into(),
        role.into(),
        "--runtime".into(),
        runtime.into(),
        "--model".into(),
        model.into(),
        "--task-title".into(),
        format!("rt-policy-01 {name}"),
        "--task-text".into(),
        "Reply with the single word PROBE-OK and nothing else.".into(),
        "--data-dir".into(),
        root.to_string_lossy().into_owned(),
    ];
    if runtime != GROK {
        args.extend(["--effort".into(), EFFORT.into()]);
    }
    if let Some(sender) = sender {
        args.extend(["--from".into(), sender.into()]);
    }
    let output = run_installed_with_env(&args, Duration::from_secs(60), &[]);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let parsed: Value = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("spawn printed no JSON: {stdout} {stderr}"));
    Spawned {
        agent: parsed["agentId"].as_str().unwrap_or_default().to_owned(),
        run: parsed["runId"].as_str().unwrap_or_default().to_owned(),
        #[cfg(windows)]
        task: parsed["taskId"].as_str().unwrap_or_default().to_owned(),
    }
}

fn elect_leader(root: &Path) -> String {
    let leader = spawn(root, "leader", "leader", CODEX, CODEX_MODEL);
    assert!(!leader.agent.is_empty(), "leader spawn printed no agent id");
    leader.agent
}

fn session_run(root: &Path, agent: &str, run: &str) -> Output {
    session_run_with_env(root, agent, run, &[])
}

fn session_run_with_env(root: &Path, agent: &str, run: &str, extra: &[(&str, String)]) -> Output {
    run_installed_with_env(
        &[
            "session".to_owned(),
            "run".to_owned(),
            "--once".to_owned(),
            "--write".to_owned(),
            "--project".into(),
            PROJECT.to_owned(),
            "--agent".to_owned(),
            agent.to_owned(),
            "--actor".to_owned(),
            ACTOR.to_owned(),
            "--run-id".to_owned(),
            run.to_owned(),
            "--data-dir".to_owned(),
            root.to_string_lossy().into_owned(),
        ],
        Duration::from_secs(120),
        extra,
    )
}

fn assert_policy_refusal(output: &Output, en: &str, zh: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "unexpected success: {output:?}");
    assert!(stderr.contains(REASON), "{stderr}");
    assert!(stderr.contains(en), "{stderr}");
    assert!(stderr.contains(zh), "{stderr}");
}

fn agent_worktree(root: &Path, agent: &str) -> PathBuf {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let row = state
        .project_store(PROJECT)
        .unwrap()
        .get("agents", agent)
        .unwrap()
        .unwrap_or_else(|| panic!("agent row missing: {agent}"));
    let worktree = match row.fields.get("worktree") {
        Some(JsonValue::String(path)) => PathBuf::from(path),
        other => panic!("agent has no worktree: {other:?}"),
    };
    close(&mut services);
    worktree
}

#[cfg(windows)]
fn seed_review_binding(root: &Path, agent: &str, task: &str) {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let project = state.project_store(PROJECT).unwrap();
    let addressed: Vec<_> = project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&text(agent))
        })
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(addressed.len(), 1, "the reviewer must own one request");
    let request = addressed.into_iter().next().unwrap();
    project
        .update("messages", &request, None, &mut |row| {
            row.fields.insert("type".into(), text("REVIEW_REQUEST"));
            row.fields.insert("task_id".into(), text(task));
            let prompt = match row.fields.get("body") {
                Some(JsonValue::Object(body)) => body.get("text").cloned(),
                _ => None,
            };
            let mut body = std::collections::BTreeMap::from([
                ("kind".into(), text("review_request")),
                ("taskId".into(), text(task)),
                ("reportRevision".into(), number(1)),
            ]);
            if let Some(text) = prompt {
                body.insert("text".into(), text);
            }
            row.fields.insert("body".into(), JsonValue::Object(body));
            Ok(Some(row.clone()))
        })
        .unwrap();
    project
        .update("tasks", task, None, &mut |row| {
            row.fields.insert("reviewerAgentId".into(), text(agent));
            row.fields
                .insert("reviewRequestMessageId".into(), text(&request));
            row.fields.insert("reportRevision".into(), number(1));
            row.fields.insert(
                "reviewCopy".into(),
                object([
                    ("reviewerAgentId", text(agent)),
                    ("reportRevision", number(1)),
                    ("dir", text(root.join("repo").to_str().unwrap())),
                ]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    close(&mut services);
}

fn settlements(root: &Path) -> Vec<String> {
    let mut services = compose(root);
    let state = &services.state_inputs().unwrap().state;
    let replies = state
        .project_store(PROJECT)
        .unwrap()
        .list("reply-settlements", &|_| true)
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.fields.get("reply") {
            Some(JsonValue::String(reply)) => Some(reply.clone()),
            _ => None,
        })
        .collect();
    close(&mut services);
    replies
}

#[cfg(target_os = "linux")]
const CLI: &str = r#"#!/usr/bin/python3
import json
import os
import sys
import uuid

if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.171.0")
    sys.exit(0)

def record(value):
    with open("/work/runtime-trace.jsonl", "a", encoding="utf-8") as trace:
        print(json.dumps(value), file=trace)

def send(value):
    print(json.dumps(value), flush=True)

thread_id = "runtime-" + uuid.uuid4().hex
record({"argv": sys.argv[1:], "cwd": os.getcwd()})
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    if method == "initialize":
        result = {"codexHome": "/fixture", "platformFamily": "unix",
                  "platformOs": "linux", "userAgent": "fixture"}
    elif method == "thread/start":
        record(request)
        result = {"thread": {"id": thread_id}}
    elif method == "turn/start":
        result = {"turn": {"id": "runtime-turn"}}
    else:
        result = {}
    if "id" in request:
        send({"jsonrpc": "2.0", "id": request["id"], "result": result})
    if method == "turn/start":
        for frame in TURN_FRAMES:
            frame["params"]["threadId"] = thread_id
            send(frame)
"#;

#[cfg(target_os = "linux")]
const TURN_FRAMES: &str =
    include_str!("../../../transports/tests/it/fixtures/n01-two-assistant-messages.json");

#[cfg(target_os = "linux")]
fn linux_fixture(root: &Path) -> (PathBuf, String, Vec<AdmittedHelper>) {
    let install = root.join("runtimes/codex");
    let binary = install.join("bin/codex");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(install.join("codex-package.json"), "{}").unwrap();
    let app_server = CLI.replace("TURN_FRAMES", TURN_FRAMES.trim());
    wefton_testkit::exec_fixture::write_executable(&binary, app_server.as_bytes(), 0o700).unwrap();
    let helpers = [
        ("codex-code-mode-host", "bin/codex-code-mode-host"),
        ("bwrap", "codex-resources/bwrap"),
        ("rg", "codex-path/rg"),
    ]
    .into_iter()
    .map(|(name, relpath)| {
        let file = install.join(relpath);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let contents = format!("#!/bin/sh\n# {name} is an unused fixture companion\nexit 99\n");
        wefton_testkit::exec_fixture::write_executable(&file, contents.as_bytes(), 0o700).unwrap();
        AdmittedHelper {
            name: name.into(),
            relpath: relpath.into(),
            sha256: digest_bytes(contents.as_bytes()),
        }
    })
    .collect();
    (binary, digest_bytes(app_server.as_bytes()), helpers)
}

#[cfg(windows)]
fn fixture_executable() -> &'static [u8] {
    static EXE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let build = tempfile::tempdir().unwrap();
        let source = build.path().join("rt_policy_01_runtime.rs");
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
        let output = std::process::Command::new("rustc")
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

#[cfg(windows)]
fn windows_fixture(root: &Path) -> (PathBuf, String) {
    let binary = root.join("runtimes/codex/bin/codex.exe");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    let bytes = fixture_executable();
    fs::write(&binary, bytes).unwrap();
    (binary, digest_bytes(bytes))
}

fn ready_codex_worker() -> (Fixture, Spawned) {
    let fixture = Fixture::new();
    #[cfg(target_os = "linux")]
    seed_unverifiable_codex(&fixture.root);
    codex_worker(fixture)
}

fn seed_unverifiable_codex(root: &Path) {
    #[cfg(target_os = "linux")]
    let (binary, digest, helpers) = linux_fixture(root);
    #[cfg(windows)]
    let (binary, digest) = windows_fixture(root);
    #[cfg(windows)]
    let helpers = Vec::new();
    write_registry(root, &[(CODEX, Some(&binary), &digest)]);
    write_admissions(root, &[codex_admission(root, &digest, helpers)]);
}

fn codex_worker(fixture: Fixture) -> (Fixture, Spawned) {
    let sender = elect_leader(&fixture.root);
    let worker = spawn_from(
        &fixture.root,
        "worker",
        "worker",
        CODEX,
        CODEX_MODEL,
        Some(&sender),
    );
    (fixture, worker)
}

#[cfg(debug_assertions)]
pub(super) fn assert_admitted_launches_with_expired_list(envelope: &[u8]) {
    let (fixture, worker) = ready_codex_worker();
    let envelope_path = fixture.root.join("expired-list.json");
    fs::write(&envelope_path, envelope).unwrap();
    let env = [
        ("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01".into()),
        (
            "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
            envelope_path.to_string_lossy().into_owned(),
        ),
    ];
    let status = run_installed_with_env(
        &[
            "status".into(),
            "--json".into(),
            "--data-dir".into(),
            fixture.root.to_string_lossy().into_owned(),
        ],
        Duration::from_secs(30),
        &env,
    );
    assert!(status.status.success(), "{status:?}");
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["runtime_list"]["source"], "embedded", "{status}");
    assert_eq!(
        status["runtime_list"]["warning"]["reason"],
        "runtime_list_expired"
    );
    let output = session_run_with_env(&fixture.root, &worker.agent, &worker.run, &env);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(settlements(&fixture.root), vec![SETTLED_REPLY.to_owned()]);
}

#[test]
fn real_iso_rt_policy_01_installed_codex_worker_confirmed() {
    let (fixture, worker) = ready_codex_worker();
    let output = session_run(&fixture.root, &worker.agent, &worker.run);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(!stderr.contains(REASON), "{stderr}");
    let outcome: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(
        outcome,
        json!({"command": "session", "subcommand": "run", "ok": true, "exit_code": 0})
    );
    assert_eq!(
        settlements(&fixture.root),
        vec![SETTLED_REPLY.to_owned()],
        "the fixture turn must settle exactly one reply"
    );
    let worktree = agent_worktree(&fixture.root, &worker.agent);
    let trace: Vec<Value> = fs::read_to_string(worktree.join(TRACE))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    #[cfg(target_os = "linux")]
    assert_eq!(trace.len(), 2, "one launch and one thread/start: {trace:?}");
    #[cfg(windows)]
    assert_eq!(
        trace.len(),
        3,
        "one launch, one open and one turn: {trace:?}"
    );
    assert_eq!(
        trace[0]["argv"],
        json!(["-c", "cli_auth_credentials_store=file", "app-server"])
    );
    assert_eq!(trace[1]["method"], "thread/start");
    assert_eq!(trace[1]["params"]["sandbox"], "danger-full-access");
    assert_eq!(trace[1]["params"]["approvalPolicy"], "never");
    #[cfg(target_os = "linux")]
    assert_eq!(trace[1]["params"]["cwd"], "/work");
}

#[test]
fn rt_policy_01_installed_identity_refused() {
    let fixture = Fixture::new_without_verified_endpoints();
    write_registry(&fixture.root, &[(CODEX, None, &"0".repeat(64))]);
    elect_leader(&fixture.root);
    let worker = spawn(&fixture.root, "worker", "worker", CODEX, CODEX_MODEL);
    #[cfg(windows)]
    set_network(&fixture.root, "full");
    let output = session_run(&fixture.root, &worker.agent, &worker.run);
    assert_policy_refusal(&output, IDENTITY_EN, IDENTITY_ZH);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stderr.contains(ROLE_EN), "{stderr}");
    assert!(!stderr.contains(ROLE_ZH), "{stderr}");
    assert!(
        settlements(&fixture.root).is_empty(),
        "a refused launch must settle no reply"
    );
}

fn set_network(root: &Path, mode: &str) {
    let mut services = compose(root);
    services
        .state_inputs()
        .unwrap()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |project| {
            let Some(JsonValue::Object(policy)) = project.fields.get_mut("policy") else {
                panic!("missing fixture project policy");
            };
            let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else {
                panic!("missing fixture project sandbox");
            };
            sandbox.insert("network".into(), text(mode));
            project
                .fields
                .insert("policyRevision".into(), number(project.version + 1));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
}

/// Full network grants nothing to an unverifiable local record either:
/// the admission resolves for launch (the same fixture launches under
/// `none`), but Full is refused before launch with no reply and no
/// runtime trace. The spawn happens under the seeded none policy so the
/// test pins the session decision itself on both platforms.
#[test]
fn rt_policy_01_full_network_refused_for_unverifiable_local_record() {
    let fixture = Fixture::new_without_verified_endpoints();
    seed_unverifiable_codex(&fixture.root);
    let (fixture, worker) = codex_worker(fixture);
    set_network(&fixture.root, "full");
    let output = session_run(&fixture.root, &worker.agent, &worker.run);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "unexpected success: {output:?}");
    #[cfg(target_os = "linux")]
    {
        assert!(stderr.contains("full_network_unverified"), "{stderr}");
        assert!(stderr.contains("vendor-verified"), "{stderr}");
        assert!(stderr.contains("供應商已驗證"), "{stderr}");
    }
    #[cfg(windows)]
    {
        assert!(stderr.contains("verified_endpoints_missing"), "{stderr}");
    }
    assert!(
        settlements(&fixture.root).is_empty(),
        "a refused launch must settle no reply"
    );
    assert!(
        !agent_worktree(&fixture.root, &worker.agent)
            .join(TRACE)
            .exists(),
        "a refused launch must not start the runtime"
    );
}

/// Full network grants nothing to a runtime with no verified endpoints:
/// without any admission the session run is refused before launch and
/// settles no reply. The spawn happens under the seeded none policy so
/// the test pins the session decision itself on both platforms.
#[test]
fn rt_policy_01_full_network_refused_without_admission() {
    let fixture = Fixture::new_without_verified_endpoints();
    write_registry(&fixture.root, &[(CODEX, None, &"0".repeat(64))]);
    elect_leader(&fixture.root);
    let worker = spawn(&fixture.root, "worker", "worker", CODEX, CODEX_MODEL);
    set_network(&fixture.root, "full");
    let output = session_run(&fixture.root, &worker.agent, &worker.run);
    assert_policy_refusal(&output, IDENTITY_EN, IDENTITY_ZH);
    assert!(
        settlements(&fixture.root).is_empty(),
        "a refused launch must settle no reply"
    );
    assert!(
        !agent_worktree(&fixture.root, &worker.agent)
            .join(TRACE)
            .exists(),
        "a refused launch must not start the runtime"
    );
}

#[test]
fn rt_policy_01_role_refused() {
    let fixture = Fixture::new_without_verified_endpoints();
    let zero = "0".repeat(64);
    write_registry(&fixture.root, &[(CODEX, None, &zero), (MUSE, None, &zero)]);
    elect_leader(&fixture.root);
    let worker = spawn(&fixture.root, "muse-worker", "worker", MUSE, MUSE_MODEL);
    #[cfg(windows)]
    set_network(&fixture.root, "full");
    let output = session_run(&fixture.root, &worker.agent, &worker.run);
    assert_policy_refusal(&output, IDENTITY_EN, IDENTITY_ZH);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stderr.contains(ROLE_EN), "{stderr}");
    assert!(!stderr.contains(ROLE_ZH), "{stderr}");
    assert!(
        settlements(&fixture.root).is_empty(),
        "a refused launch must settle no reply"
    );
    let shipped = RuntimeRoleTable::shipped();
    if cfg!(windows) {
        assert!(!shipped.allows(MUSE, "windows", "worker", "write"));
    } else {
        assert!(shipped.allows(MUSE, "linux", "worker", "write"));
    }
    assert!(shipped.allows(MUSE, "linux", "reviewer", "write"));
    assert!(!shipped.allows(MUSE, "windows", "worker", "write"));
}

include!("runtime_role_launch.rs");
