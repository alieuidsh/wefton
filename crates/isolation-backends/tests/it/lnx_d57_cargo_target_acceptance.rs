//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use crate::common::{Authorized, Script, spawn_request};
use crate::u_n01_linux_exec_lifecycle::real_iso_fixture::{RealIsoFixture, real_iso_fixture};
use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicU64};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackend};
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_isolation_backends::runtime_owner_common::RuntimeCatalog;

pub(super) struct MountFixture {
    pub(super) work: PathBuf,
    pub(super) scratch: Option<PathBuf>,
    pub(super) state: PathBuf,
}

impl LinuxAuthorizationPort for MountFixture {
    fn acquire_authorized_values(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
        _: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        let bind = |source: PathBuf, target: &str, access| LinuxBind {
            source_identity: source.to_str().unwrap().into(),
            source,
            destination: target.into(),
            access,
        };
        let auth = "/var/lib/wefton-state/auth.json";
        let mut mounts = vec![
            bind(
                self.state.clone(),
                "/var/lib/wefton-state",
                LinuxMountAccess::ReadWrite,
            ),
            bind(
                self.state.join("auth.json"),
                auth,
                LinuxMountAccess::ReadOnly,
            ),
        ];
        if let Some(scratch) = &self.scratch {
            mounts.push(bind(scratch.clone(), "/tmp", LinuxMountAccess::ReadWrite));
        }
        Ok(Box::new(Authorized(
            Script {
                calls: Default::default(),
                drops: Default::default(),
                budget: Arc::new(AtomicU64::new(u64::MAX)),
                fail: 0,
                class: PlatformErrorClass::IoError,
                reason: "fixture",
                retained: Default::default(),
                strict_sign_in: false,
            },
            LinuxAuthorizedValues {
                host_cwd: self.work.clone(),
                runtime_cwd: "/work".into(),
                state_identity: self.state.to_str().unwrap().into(),
                mounts,
                credential: LinuxCredentialProjection {
                    store_access_ref: "fixture".into(),
                    destination: auth.into(),
                    state_link: auth.into(),
                    link_target: auth.into(),
                },
                launcher_environment: Default::default(),
                runtime_environment: [("CODEX_HOME".into(), "/var/lib/wefton-state".into())].into(),
            },
        )))
    }
}

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::{
    linux_bubblewrap::with_launch_inputs,
    runtime_executable::{RuntimeExecutableOwner, codex_admitted_row},
    runtime_profile::RuntimeProfileOwner,
};

const PROJECT: &str = "project_4123456789abcdef0123456789abcdef";
const OTHER_PROJECT: &str = "project_5123456789abcdef0123456789abcdef";
const TARGET: &str = "/tmp/wefton-cargo/target";

fn outer_bwrap_available() -> bool {
    let wrapper = Path::new("/usr/bin/bwrap");
    let available = wefton_isolation_backends::bwrap_launch::OuterProbe::new(wrapper).is_ok()
        && std::process::Command::new(wrapper)
            .args(["--ro-bind", "/", "/", "--", "/bin/true"])
            .status()
            .is_ok_and(|status| status.success());
    if !available && std::env::var("WEFTON_REQUIRE_REAL_BWRAP").is_ok_and(|value| value == "1") {
        panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but outer-verified bubblewrap is unavailable");
    }
    available
}

fn rust_toolchain_available() -> bool {
    if wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed().is_some() {
        return true;
    }
    assert!(
        std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
        "WEFTON_REQUIRE_REAL_BWRAP=1 but no host Rust toolchain is installed below the run's home"
    );
    eprintln!("SKIP lnx_d57: no host Rust toolchain below the run's home");
    false
}

#[test]
fn real_iso_lnx_d57_target_persists_across_turns() {
    if crate::run_with_real_helper(
        "lnx_d57_cargo_target_acceptance::real_iso_lnx_d57_target_persists_across_turns",
        "WEFTON_LNX_D57_SUPERVISED_CHILD",
    ) {
        return;
    }
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "lnx_d57_cargo_target_acceptance::real_iso_lnx_d57_target_persists_across_turns",
    ) {
        return;
    }
    if !outer_bwrap_available() {
        eprintln!("SKIP lnx_d57: outer-verified bubblewrap unavailable in this environment");
        return;
    }
    // No target bind without the host Rust toolchain below the run's
    // home; without it the premise is absent.
    if !rust_toolchain_available() {
        return;
    }
    let fixture = real_iso_fixture("WEFTON_TEST_D57_CODEX_DIR", "d57");
    let work = make_tree(&fixture.install, "first");
    let other = make_tree(&fixture.install, "other");
    let data = on_disk_data("d57");
    let _cleanup = CleanupDir(data.clone());

    let setup = r#"test -n "$CARGO_TARGET_DIR" && echo retained > "$CARGO_TARGET_DIR/witness""#;
    assert_eq!(run_probe(&fixture, &data, &work, PROJECT, setup), 0);
    let persistence = r#"
        test "$(cat "$CARGO_TARGET_DIR/witness")" = retained || exit 57
        awk -v t="$CARGO_TARGET_DIR" '$5 == t && $0 !~ / - tmpfs / { found=1 } END { exit !found }' /proc/self/mountinfo
    "#;
    assert_eq!(
        run_probe(&fixture, &data, &work, PROJECT, persistence),
        0,
        "the new worker must see the target witness on a separate on-disk mount"
    );

    let first_cache = wefton_host_state::cargo_targets::prepare(&data, PROJECT, &work).unwrap();
    let check = format!(
        r#"test -z "$(ls -A "$CARGO_TARGET_DIR")" &&
           test ! -e '{path}/witness' && test ! -e '/host{path}/witness'"#,
        path = first_cache.path().display(),
    );
    assert_eq!(run_probe(&fixture, &data, &other, PROJECT, &check), 0);
    assert_eq!(run_probe(&fixture, &data, &work, OTHER_PROJECT, &check), 0);
    if fixture.synthetic {
        fs::remove_dir_all(&fixture.install).unwrap();
    }
}

#[test]
fn real_iso_lnx_d57_target_bind_outside_data_refused() {
    if crate::run_with_real_helper(
        "lnx_d57_cargo_target_acceptance::real_iso_lnx_d57_target_bind_outside_data_refused",
        "WEFTON_LNX_D57_SUPERVISED_CHILD",
    ) {
        return;
    }
    // Needs the Rust toolchain installed in the account's home.
    if wefton_testkit::made_up_home::rerun_in_account_home(
        "lnx_d57_cargo_target_acceptance::real_iso_lnx_d57_target_bind_outside_data_refused",
    ) {
        return;
    }
    if !outer_bwrap_available() {
        eprintln!("SKIP lnx_d57: outer-verified bubblewrap unavailable in this environment");
        return;
    }
    // No target bind without the host Rust toolchain below the run's
    // home; without it the premise is absent.
    if !rust_toolchain_available() {
        return;
    }
    let fixture = real_iso_fixture("WEFTON_TEST_D57_CODEX_DIR", "d57-negative");
    let work = make_tree(&fixture.install, "first");
    let data = on_disk_data("d57-negative");
    let _cleanup = CleanupDir(data.clone());
    let outside = fixture.install.join("outside");
    fs::create_dir_all(&outside).unwrap();
    assert_eq!(
        run_probe(
            &fixture,
            &data,
            &work,
            PROJECT,
            r#"test -w "$CARGO_TARGET_DIR""#
        ),
        0,
        "the verifier accepts the worktree's own target before rejecting a substitution"
    );
    let (backend, request) = worker(&fixture, &data, &work, PROJECT, Some(outside));
    let result = backend.spawn(&request);
    assert!(
        matches!(&result, BackendLaunchResult::Refused(error) if error.reason_code == "outer_bubblewrap_unverified"),
        "mount verification must refuse the substituted bind: {result:?}"
    );
    if fixture.synthetic {
        fs::remove_dir_all(&fixture.install).unwrap();
    }
}

struct CleanupDir(PathBuf);

impl Drop for CleanupDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn on_disk_data(label: &str) -> PathBuf {
    let mut base = std::env::current_exe().expect("test executable path");
    base.pop();
    if base.file_name() == Some(std::ffi::OsStr::new("deps")) {
        base.pop();
        base.pop();
    }
    let data = base.join(format!("wefton-{label}-data-{}", std::process::id()));
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    data.canonicalize().unwrap()
}

fn make_tree(root: &Path, label: &str) -> PathBuf {
    let work = root.join(label);
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("Cargo.toml"), b"").unwrap();
    work
}

fn run_probe(
    fixture: &RealIsoFixture,
    data: &Path,
    work: &Path,
    project: &str,
    script: &str,
) -> i64 {
    let (backend, request) = worker(fixture, data, work, project, None);
    let result = backend.spawn(&request);
    let BackendLaunchResult::Started(started) = result else {
        panic!("{result:?}")
    };
    let mut child = backend
        .take_stdio(&request, &started.tree, &started.stdio_refs)
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(child.stdout).lines().map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && tx.send(value).is_err()
            {
                break;
            }
        }
    });
    let message = json!({
        "id": 57, "method": "command/exec", "params": {
            "command": ["sh", "-c", script], "cwd": "/work",
            "sandboxPolicy": { "type": "dangerFullAccess" }, "timeoutMs": 5000
        }
    });
    writeln!(child.stdin, "{message}").unwrap();
    child.stdin.flush().unwrap();
    let reply = rx.recv_timeout(Duration::from_secs(60));
    backend.close(&request, &started.tree).unwrap();
    drop(child.stdin);
    drop(child.stderr);
    reader.join().unwrap();
    let reply = reply.expect("stub completed the command in the guest");
    reply["result"]["exitCode"]
        .as_i64()
        .unwrap_or_else(|| panic!("{reply}"))
}

struct Catalog;
#[rustfmt::skip]
impl RuntimeCatalog for Catalog {
    fn profiles(&self) -> Result<Vec<wefton_foundation::core_error::JsonValue>, WeftonError> {
        fn convert(v: serde_json::Value) -> wefton_foundation::core_error::JsonValue {
            use wefton_foundation::core_error::JsonValue as J;
            match v {
                serde_json::Value::Null => J::Null,
                serde_json::Value::String(s) => J::String(s),
                serde_json::Value::Array(v) => J::Array(v.into_iter().map(convert).collect()),
                serde_json::Value::Object(v) => J::Object(v.into_iter().map(|(k, v)| (k, convert(v))).collect()),
                serde_json::Value::Bool(flag) => J::Bool(flag),
                serde_json::Value::Number(number) => J::Number(
                    number
                        .as_i64()
                        .map(wefton_foundation::core_error::JsonNumber::Signed)
                        .or_else(|| {
                            number
                                .as_u64()
                                .map(wefton_foundation::core_error::JsonNumber::Unsigned)
                        })
                        .unwrap_or(wefton_foundation::core_error::JsonNumber::Float(
                            number.as_f64().unwrap_or(f64::NAN),
                        )),
                ),
            }
        }
        let data: serde_json::Value = serde_json::from_str(include_str!("../../../../assets/runtimes/runtime_records.json")).unwrap();
        Ok(data["profiles"].as_array().unwrap().iter().cloned().map(convert).collect())
    }
}

fn worker(
    fixture: &RealIsoFixture,
    data: &Path,
    work: &Path,
    project: &str,
    substitute: Option<PathBuf>,
) -> (
    wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend,
    BackendSpawnRequest,
) {
    let install = &fixture.install;
    let reviewed = &fixture.identity;
    let state = install.join("worker-state");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("auth.json"), "{}").unwrap();
    let (process, cancel) = wefton_process::tree_supervision::native_tree_supervisor(false)
        .for_cancellation_run()
        .unwrap();
    let mut request = spawn_request(vec![work.to_str().unwrap().into()]);
    request.scope.project_id = Some(project.into());
    request.scope.data_dir_identity = data.to_str().unwrap().into();
    request.scope.user_identity = format!("uid:{}", fs::metadata(data).unwrap().uid());
    request.work.project_id = project.into();
    request.work.scope = request.scope.clone();
    request.version.scope = request.scope.clone();
    request.policy.scope = request.scope.clone();
    request.lease.scope = request.scope.clone();
    request.cancel_ref = cancel.reference().into();
    request.work.mode = "foreground".into();
    request.deadline.remaining_ms = 40_000;
    request.version.selected_version = reviewed.runtime_version.into();
    request.version.canonical_executable_identity =
        install.join("bin/codex").to_str().unwrap().into();
    request.version.capability_record_ref = request.version.verification_record_ref.clone();
    request.policy.version_evidence = Some(LaunchVersionEvidence {
        runtime_id: reviewed.runtime_id.into(),
        runtime_version: reviewed.runtime_version.into(),
        schema_hash: reviewed.schema_hash.into(),
        binary_hash: reviewed.binary_hash.into(),
        evidence_ref: request.version.verification_record_ref.clone(),
        expires_at: SystemTime::now() + Duration::from_secs(60),
    });
    let binding = || LinuxAdmissionBinding {
        scope: request.scope.clone(),
        request_id: request.request_id.clone(),
        attempt_id: request.work.attempt_id.clone(),
        policy_revision: request.policy.policy_revision,
        runtime_id: request.runtime_id.clone(),
        mode: request.mode.clone(),
        install_id: request.version.install_id.clone(),
    };
    let inputs = LinuxLaunchInputs {
        admissions: LinuxControlAdmissions {
            mount: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: Vec::new(),
            }),
            network: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: LinuxNetworkControl::Isolated,
            }),
            resource: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: LinuxResourceControl {
                    cgroup: PathBuf::new(),
                },
            }),
            native_control: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: LinuxNativeControl {
                    inherited_fds: Vec::new(),
                },
            }),
        },
        profiles: Arc::new(
            RuntimeProfileOwner::new(
                "profile-fixture".into(),
                "argv-fixture".into(),
                "settings".into(),
                "openai.codex".into(),
                "app-server".into(),
                Arc::new(Catalog),
            )
            .unwrap(),
        ),
        executables: Arc::new(
            RuntimeExecutableOwner::new(
                Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(install).unwrap()),
                "/usr/bin/bwrap".into(),
                codex_admitted_row(reviewed),
            )
            .unwrap(),
        ),
        authorization: Arc::new(MountFixture {
            work: work.into(),
            scratch: None,
            state,
        }),
        stdio: Arc::new(wefton_process::linux_stdio::NativeStdioRetention::default()),
    };
    let data = data.to_path_buf();
    let process: Arc<dyn ProcessPort> = Arc::new(process);
    let process = substitute.map_or_else(
        || process.clone(),
        |outside| {
            Arc::new(SubstituteBind {
                process: process.clone(),
                outside,
            }) as Arc<dyn ProcessPort>
        },
    );
    let backend = with_launch_inputs(process, inputs, None)
        .with_scope_limits(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                .unwrap(),
        )
        .with_work_ref("d57-probe")
        .with_verified_outer_boundary()
        .with_host_masks(Arc::new(move |_| {
            let mut roots = vec![data.clone()];
            if let Some(home) = std::env::home_dir() {
                roots.extend([home.join(".rustup"), home.join(".cargo")]);
            }
            Ok(roots
                .into_iter()
                .map(
                    |path| wefton_isolation_backends::linux_bubblewrap::HostMask {
                        path,
                        directory: true,
                        from: None,
                    },
                )
                .collect())
        }));
    (backend, request)
}

struct SubstituteBind {
    process: Arc<dyn ProcessPort>,
    outside: PathBuf,
}

#[rustfmt::skip]
impl ProcessPort for SubstituteBind {
    fn spawn_owned_scoped(&self, request: &ProcessSpawnRequest, work: &WorkIdentity, work_ref: &str) -> SpawnOutcome {
        let mut request = request.clone();
        for index in 2..request.argv.len() {
            if request.argv[index] == TARGET && request.argv[index - 2] == "--bind" {
                request.argv[index - 1] = self.outside.to_str().unwrap().into();
            }
        }
        self.process.spawn_owned_scoped(&request, work, work_ref)
    }

    fn cancellation_requested(&self, reference: &str) -> Result<bool, WeftonError> {
        self.process.cancellation_requested(reference)
    }

    fn wait_exit(&self, tree: &ProcessTreeIdentity, deadline: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> {
        self.process.wait_exit(tree, deadline)
    }

    fn spawn_detached(&self, request: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        self.process.spawn_detached(request)
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.process.spawn(request)
    }

    fn check_fresh_identity(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        self.process.check_fresh_identity(request)
    }

    fn sample_activity(&self, tree: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.process.sample_activity(tree)
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.process.close_tree(request)
    }
}
