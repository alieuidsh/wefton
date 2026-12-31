#![allow(clippy::result_large_err)]
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use super::fixtures::profile_values;

#[derive(Clone)]
pub(crate) struct Ports {
    pub(crate) helper: String,
    pub(crate) runtime: String,
    pub(crate) workspace: Option<std::path::PathBuf>,
}
impl LinuxProfilePort for Ports {
    fn acquire_profile(
        &self,
        _request: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        struct Profile(LinuxProfileValues);
        impl LinuxLaunchLease for Profile {
            fn revalidate(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
                Ok(())
            }
        }
        impl AdmittedLinuxProfile for Profile {
            fn values(&self) -> &LinuxProfileValues {
                &self.0
            }
        }
        Ok(Box::new(Profile(profile_values())))
    }
}

impl LinuxExecutablePort for Ports {
    fn acquire_executable(
        &self,
        _request: &BackendSpawnRequest,
        _profile: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        struct Executable(LinuxExecutableValues);
        impl LinuxLaunchLease for Executable {
            fn revalidate(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
                Ok(())
            }
        }
        impl VerifiedLinuxExecutable for Executable {
            fn values(&self) -> &LinuxExecutableValues {
                &self.0
            }
        }
        Ok(Box::new(Executable(LinuxExecutableValues {
            bubblewrap_host_executable: self.helper.clone().into(),
            runtime_guest_executable: self.runtime.clone().into(),
            runtime_executable_identity: "rt3-fixture".into(),
            installation_mounts: vec![],
        })))
    }
}

impl LinuxAuthorizationPort for Ports {
    fn acquire_authorized_values(
        &self,
        _request: &BackendSpawnRequest,
        _profile: &dyn AdmittedLinuxProfile,
        _executable: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        struct Authorized(LinuxAuthorizedValues);
        impl LinuxLaunchLease for Authorized {
            fn revalidate(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
                Ok(())
            }
        }
        impl AuthorizedLinuxValues for Authorized {
            fn values(&self) -> &LinuxAuthorizedValues {
                &self.0
            }
        }
        Ok(Box::new(Authorized(LinuxAuthorizedValues {
            host_cwd: self.workspace.clone().unwrap_or_else(|| "/tmp".into()),
            runtime_cwd: "/work".into(),
            state_identity: "state".into(),
            mounts: vec![],
            credential: LinuxCredentialProjection {
                store_access_ref: "store".into(),
                destination: "/auth".into(),
                state_link: "/var/lib/wefton-state/auth.json".into(),
                link_target: "/auth/auth.json".into(),
            },
            launcher_environment: BTreeMap::new(),
            runtime_environment: ChildEnvironment::new(),
        })))
    }
}
pub(crate) struct SimpleStdio;

impl StdioRetentionPort for SimpleStdio {
    fn preflight(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
    fn retain(
        &self,
        _request: &BackendSpawnRequest,
        child: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure> {
        Ok(RetainedStdio {
            tree: child.tree.clone(),
            stdio_refs: vec!["s0".to_string(), "s1".to_string(), "s2".to_string()],
        })
    }
    fn take(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
        _stdio_refs: &[String],
    ) -> Result<ChildHandle, PlatformError> {
        unreachable!("take is not part of the launch path")
    }
    fn release(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}
fn refuse_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

pub(crate) struct FakeProcess {
    pub(crate) captured: Mutex<Vec<ProcessSpawnRequest>>,
    start: bool,
    scope: PlatformScope,
    owner_epoch: u64,
}
impl ProcessPort for FakeProcess {
    fn spawn_owned_scoped(
        &self,
        request: &ProcessSpawnRequest,
        _work: &WorkIdentity,
        _work_ref: &str,
    ) -> SpawnOutcome {
        self.captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(request.clone());
        if self.start {
            let now = std::time::SystemTime::now();
            SpawnOutcome::Started(ChildHandle {
                tree: ProcessTreeIdentity {
                    interface_revision: "S15-IF-2".to_string(),
                    schema_version: 1,
                    request_id: String::new(),
                    scope: self.scope.clone(),
                    reason_code: String::new(),
                    tree_id: "tree-rt3".to_string(),
                    work_identity_ref: "w".to_string(),
                    owner_epoch: self.owner_epoch,
                    boot_identity: String::new(),
                    root_pid: 4242,
                    root_start_identity: String::new(),
                    supervision_ref: String::new(),
                    supervision_mechanism: SupervisionMechanism::ProcessGroup,
                    assignment_status: AssignmentStatus::NotApplicable,
                    mechanism_evidence_ref: String::new(),
                    lifecycle_claim_ref: String::new(),
                    backend_invocation_id: String::new(),
                    launch_version_ref: String::new(),
                    created_at: now,
                    last_verified_at: now,
                },
                stdin: Box::new(Vec::new()),
                stdout: Box::new(std::io::empty()),
                stderr: Box::new(std::io::empty()),
            })
        } else {
            SpawnOutcome::Refused(refuse_error("injected spawn failure"))
        }
    }
    fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        unreachable!("wait_exit is not part of these tests")
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        unreachable!("spawn_detached is not part of these tests")
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        unreachable!("spawn is not part of these tests")
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        unreachable!("check_fresh_identity is not part of these tests")
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        unreachable!("sample_activity is not part of these tests")
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(refuse_error("close_tree is not part of these tests"))
    }
}
pub(crate) fn fake_process(start: bool, scope: PlatformScope) -> FakeProcess {
    FakeProcess {
        captured: Mutex::new(Vec::new()),
        start,
        scope,
        owner_epoch: 1,
    }
}
pub(crate) struct OutputStdio {
    pub(crate) output: Arc<Mutex<String>>,
    pub(crate) done: Arc<AtomicBool>,
    pub(crate) stderr: Arc<Mutex<String>>,
    pub(crate) stderr_done: Arc<AtomicBool>,
    pub(crate) secret: String,
}
impl StdioRetentionPort for OutputStdio {
    fn preflight(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
    fn retain(
        &self,
        _request: &BackendSpawnRequest,
        child: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure> {
        use std::io::BufRead;
        let tree = child.tree.clone();
        let sink = self.output.clone();
        let finished = self.done.clone();
        let ChildHandle {
            tree: _,
            stdin,
            stdout,
            stderr,
        } = child;
        drop(stdin);
        std::thread::Builder::new()
            .name("rt3-a5-stdout".to_string())
            .spawn(move || {
                let mut reader = std::io::BufReader::new(stdout);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            sink.lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .push_str(&line);
                        }
                        Err(_) => break,
                    }
                }
                finished.store(true, Ordering::Release);
            })
            .expect("reader thread spawns");
        let stderr_sink = self.stderr.clone();
        let stderr_done = self.stderr_done.clone();
        let secret = self.secret.clone();
        std::thread::Builder::new()
            .name("rt3-a5-stderr".to_string())
            .spawn(move || {
                use std::io::Read;
                let mut drained = Vec::new();
                let mut errors = stderr;
                let _ = errors.read_to_end(&mut drained);
                let sanitized = sanitized_stderr(&drained, &secret);
                *stderr_sink
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = sanitized;
                stderr_done.store(true, Ordering::Release);
            })
            .expect("drain thread spawns");
        Ok(RetainedStdio {
            tree,
            stdio_refs: vec!["s0".to_string(), "s1".to_string(), "s2".to_string()],
        })
    }
    fn take(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
        _stdio_refs: &[String],
    ) -> Result<ChildHandle, PlatformError> {
        unreachable!("take is not part of the launch path")
    }
    fn release(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

fn sanitized_stderr(bytes: &[u8], secret: &str) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    for form in super::helpers::leak_forms(secret) {
        text = text.replace(&form, "[REDACTED]");
    }
    text
}

#[test]
fn stderr_diagnostics_redact_secret_forms() {
    let secret = "test-value-123";
    let forms = super::helpers::leak_forms(secret);
    let raw = format!("exec failed: {}", forms.join(" | "));
    let safe = sanitized_stderr(raw.as_bytes(), secret);
    assert!(safe.starts_with("exec failed:"));
    for form in forms {
        assert!(!safe.contains(&form));
    }
    assert_eq!(safe.matches("[REDACTED]").count(), 4);
}
