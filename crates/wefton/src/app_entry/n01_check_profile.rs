use std::path::Path;
use std::sync::Arc;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::verify_exec::{CheckExecutor, check_executor};
use wefton_state_ports::store::StatePorts;

fn io_error(message: impl Into<String>) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: Default::default(),
    }
}

/// The bubblewrap words that verify a check image: the image bound at
/// `/`, running `/bin/sh -n` (parse only, nothing executes). Both check
/// entry points use this one function.
/// Public for the border test's fixed check-image row.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn check_image_probe_argv(image: &str) -> Vec<String> {
    let mut argv = wefton_contracts::sandbox_role::sandbox_base(false, Some(image));
    argv.extend(["--clearenv", "--chdir", "/work", "--", "/bin/sh", "-n"].map(str::to_owned));
    argv
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn probe_linux_sandbox(
    root: &Path,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    probe_override: Option<&wefton_contracts::platform_records::BackendProbeResult>,
) -> (bool, Option<String>, Option<String>) {
    use wefton_contracts::platform_records::BackendProbeStatus;
    use wefton_isolation_backends::linux_bubblewrap::CheckImagePort;
    if let Some(probe) = probe_override {
        let supported = probe.status == BackendProbeStatus::Supported;
        let digest = probe
            .capabilities
            .first()
            .map(|c| c.evidence_ref.clone())
            .or_else(|| Some("probe-image".to_string()));
        let reason = (!supported).then(|| probe.reason_code.clone());
        return (supported, digest, reason);
    }
    let Ok(config_root) = super::n01_project::pin_directory(filesystem, root) else {
        return (
            false,
            None,
            Some("sandbox configuration unavailable".into()),
        );
    };
    let uninitialized = config_root
        .stat(Path::new("sandbox.json"))
        .ok()
        .flatten()
        .is_none()
        && config_root
            .stat(Path::new("sandbox"))
            .ok()
            .flatten()
            .is_none();
    let _ = config_root.close();
    if uninitialized {
        return (
            false,
            None,
            Some("sandbox is not initialized / 沙箱尚未初始化".into()),
        );
    }
    let config = match super::n01_project::initialized_sandbox(filesystem) {
        Ok(JsonValue::Object(map)) => map,
        Ok(_) => return (false, None, Some("sandbox config invalid".into())),
        Err(err) => return (false, None, Some(err.message)),
    };
    let Some(JsonValue::Object(sandbox)) = config.get("sandbox") else {
        return (false, None, Some("sandbox config invalid".into()));
    };
    let (Some(JsonValue::String(runtime)), Some(JsonValue::String(executable))) =
        (sandbox.get("runtime"), sandbox.get("executable"))
    else {
        return (false, None, Some("sandbox runtime missing".into()));
    };
    if runtime != "bubblewrap" {
        return (false, None, Some("unsupported sandbox runtime".into()));
    }
    let tmp = root.join("tmp");
    if let Err(error) =
        super::n01_checks::ensure_dirs(filesystem, root, &[Path::new("tmp").to_path_buf()])
    {
        return (false, None, Some(error.message));
    }
    let Ok(boundary) = super::n01_project::pin_directory(filesystem, &tmp) else {
        return (
            false,
            None,
            Some("sandbox tmp directory unavailable".into()),
        );
    };
    let Ok(image) = super::n01_check_image::ShellImage::create(&tmp, boundary.as_ref()) else {
        return (false, None, Some("check image creation failed".into()));
    };
    let Ok((digest, image_path)) = image.resolve() else {
        return (false, None, Some("check image resolve failed".into()));
    };
    let Some(image_str) = image_path.to_str() else {
        return (false, None, Some("check image path is not UTF-8".into()));
    };
    let probe_argv = check_image_probe_argv(image_str);
    // The probe is a sandbox start like any other: no filter, no probe.
    let filter = match wefton_process::sealed_filter::SealedFilter::create() {
        Ok(filter) => filter,
        Err(_) => {
            return (
                false,
                Some(digest),
                Some("sandbox filter is unavailable".into()),
            );
        }
    };
    let mut sealed = vec!["--seccomp".to_owned(), filter.fd_number()];
    sealed.extend(probe_argv);
    match wefton_process::runtime_probe::verify_backend_command_sealed(
        executable,
        &sealed,
        Duration::from_secs(10),
        |command| filter.arm(command),
    ) {
        Ok(()) => (true, Some(digest), None),
        Err(err) => (false, Some(digest), Some(err.message)),
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn current_host_target() -> String {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu".into(),
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu".into(),
        ("windows", "x86_64") => "x86_64-pc-windows-msvc".into(),
        ("windows", "aarch64") => "aarch64-pc-windows-msvc".into(),
        ("macos", "aarch64") => "aarch64-apple-darwin".into(),
        ("macos", "x86_64") => "x86_64-apple-darwin".into(),
        (os, arch) => format!("{arch}-unknown-{os}"),
    }
}

pub(crate) fn select_execution_profile(
    root: &Path,
    _state: Arc<dyn StatePorts>,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    worktree: &Path,
    _policy: &JsonValue,
    _task: &JsonValue,
    probe_override: Option<&wefton_contracts::platform_records::BackendProbeResult>,
) -> wefton_review::check_plan::ExecutionProfile {
    use wefton_review::check_plan::{ExecutionProfile, LINUX_HOST_TARGET, compute_profile_digest};
    let is_rust_workspace = worktree.join("Cargo.toml").is_file();
    let locked = worktree.join("Cargo.lock").is_file();

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let mut profile = {
        let toolchain = wefton_isolation_backends::linux_rust_toolchain::RustToolchain::installed();
        let has_cargo = toolchain.is_some();
        let has_clippy = toolchain.as_ref().is_some_and(|tc| tc.has_clippy());
        let has_fmt = toolchain.as_ref().is_some_and(|tc| tc.has_fmt());
        let rustc_version = toolchain.as_ref().and_then(|tc| tc.rustc_version());
        let (sandbox_supported, image_digest, sandbox_reason) =
            probe_linux_sandbox(root, filesystem, probe_override);
        let profile_id = if is_rust_workspace {
            "linux-rust-workspace"
        } else {
            "linux-sandbox"
        };
        ExecutionProfile {
            profile_id: profile_id.into(),
            host_os: "linux".into(),
            host_target: LINUX_HOST_TARGET.into(),
            is_rust_workspace,
            locked,
            has_cargo,
            has_clippy,
            has_fmt,
            rustc_version,
            image_digest,
            sandbox_supported,
            sandbox_reason,
            profile_digest: String::new(),
        }
    };

    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let mut profile = {
        let _ = (root, filesystem);
        let _ = LINUX_HOST_TARGET;
        let (sandbox_supported, image_digest, sandbox_reason) = if let Some(probe) = probe_override
        {
            let ok =
                probe.status == wefton_contracts::platform_records::BackendProbeStatus::Supported;
            (
                ok,
                probe.capabilities.first().map(|c| c.evidence_ref.clone()),
                (!ok).then(|| probe.reason_code.clone()),
            )
        } else {
            (
                false,
                None,
                Some(
                    "sandbox check runtime unavailable on this host / 本主機缺少沙箱檢查執行期"
                        .into(),
                ),
            )
        };
        ExecutionProfile {
            profile_id: if cfg!(windows) {
                "windows-host"
            } else {
                "host"
            }
            .into(),
            host_os: std::env::consts::OS.into(),
            host_target: current_host_target(),
            is_rust_workspace,
            locked,
            has_cargo: false,
            has_clippy: false,
            has_fmt: false,
            rustc_version: None,
            image_digest,
            sandbox_supported,
            sandbox_reason,
            profile_digest: String::new(),
        }
    };

    profile.profile_digest = compute_profile_digest(&profile);
    profile
}

pub(crate) struct HostCheckEnvironment {
    pub(crate) data_dir: std::path::PathBuf,
    pub(crate) state: Arc<dyn StatePorts>,
    pub(crate) process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    pub(crate) backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    pub(crate) verification_probe: Option<wefton_contracts::platform_records::BackendProbeResult>,
    pub(crate) clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub(crate) git_run: Arc<dyn wefton_execution_ports::process::GitRunPort>,
}

impl wefton_review::check_plan::CheckEnvironmentPort for HostCheckEnvironment {
    fn select_execution_profile(
        &self,
        worktree: &Path,
        policy: &JsonValue,
        task: &JsonValue,
    ) -> Result<wefton_review::check_plan::ExecutionProfile, WeftonError> {
        let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&self.data_dir)?;
        Ok(select_execution_profile(
            &self.data_dir,
            self.state.clone(),
            &filesystem,
            worktree,
            policy,
            task,
            self.verification_probe.as_ref(),
        ))
    }

    fn check_executor(&self, project_id: &str) -> Result<Arc<CheckExecutor>, WeftonError> {
        let project_scoped =
            crate::close_sequence::project_state(self.state.clone(), project_id.to_owned());
        if let Some(probe) = &self.verification_probe {
            use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
            let filesystem =
                wefton_host_state::fs_boundary::host_filesystem_adapter(&self.data_dir)?;
            let logs = self.data_dir.join("logs");
            std::fs::create_dir_all(logs.join("verify")).map_err(|e| io_error(e.to_string()))?;
            std::fs::create_dir_all(self.data_dir.join("tmp"))
                .map_err(|e| io_error(e.to_string()))?;
            let identity = filesystem
                .checked_path(&logs, false)?
                .identity()
                .ok_or_else(|| io_error("log directory identity unavailable"))?;
            let artifact_root = filesystem.acquire(&AcquisitionRequest {
                registered_source: logs.clone(),
                authorized_identity: identity,
            })?;
            let executor = check_executor(
                self.process.clone(),
                self.backend.clone(),
                Arc::new(filesystem),
                Some(probe.clone()),
                Arc::from(artifact_root),
                logs,
                self.clock.clone(),
            );
            return Ok(Arc::new(super::n01_checks::bind_recovery(
                executor,
                project_scoped,
            )));
        }
        let executor = super::n01_checks::compose_executor(&self.data_dir, project_scoped.clone())?;
        Ok(Arc::new(super::n01_checks::bind_recovery(
            executor,
            project_scoped,
        )))
    }

    fn resolve_worktree_head(
        &self,
        worktree: &Path,
        whose: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<Option<String>, WeftonError> {
        if !worktree.join(".git").exists() {
            return Ok(None);
        }
        #[cfg(target_os = "linux")]
        use wefton_messages::task_lifecycle::TaskLifecycle;
        let status = self.git_run.run_git(
            worktree,
            #[cfg(target_os = "linux")]
            &wefton_execution_ports::process::review_git_argv(TaskLifecycle::WORKER_STATUS),
            #[cfg(not(target_os = "linux"))]
            &["status".into(), "--porcelain".into()],
            &Default::default(),
            None,
            whose,
        )?;
        if status.exit_code != 0 {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "Could not inspect git status for worktree / 無法檢查工作區的 git 狀態"
                    .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("git_status_failed".into()),
                )]
                .into(),
            });
        }
        #[cfg(target_os = "linux")]
        let dirty = !TaskLifecycle::worker_status_clean(worktree, &status.stdout);
        #[cfg(not(target_os = "linux"))]
        let dirty = !status.stdout.is_empty();
        if dirty {
            return Err(WeftonError {
                code: ErrorCode::InvalidTransition,
                message: "Worktree has uncommitted changes; commit or clean before precheck / 工作區有未提交的變更；前置檢查前請先提交或清理".into(),
                details: [
                    ("reason".into(), JsonValue::String("dirty_worktree".into())),
                    ("failingStep".into(), JsonValue::Null),
                ]
                .into(),
            });
        }
        self.git_run.head_commit(worktree, whose).map(Some)
    }
}

pub(crate) fn host_check_environment(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
) -> Arc<dyn wefton_review::check_plan::CheckEnvironmentPort> {
    Arc::new(HostCheckEnvironment {
        data_dir: state.data_dir.clone(),
        state: state.state.clone(),
        process: execution.process.clone(),
        backend: execution.backend.clone(),
        verification_probe: execution.verification_probe.clone(),
        clock: execution.clock.clone(),
        git_run: execution.git_run.clone(),
    })
}

pub(crate) fn host_check_environment_for_cli(
    data_dir: &Path,
    state: Arc<dyn StatePorts>,
) -> Arc<dyn wefton_review::check_plan::CheckEnvironmentPort> {
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    #[cfg(target_os = "linux")]
    let backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend> = Arc::new(
        wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend::new(process.clone()),
    );
    #[cfg(not(target_os = "linux"))]
    let backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend> =
        Arc::new(wefton_isolation_backends::win_launch::WindowsMxcBackend);
    Arc::new(HostCheckEnvironment {
        data_dir: data_dir.to_path_buf(),
        state,
        process,
        backend,
        verification_probe: None,
        clock: Arc::new(wefton_process::clock::NativeClock),
        git_run: Arc::new(wefton_process::worktree_git::GitRunAdapter),
    })
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod check_profile_probe_tests {
    use super::probe_linux_sandbox;
    use std::path::Path;

    const EXECUTABLE: &str = "/nonexistent/bwrap-probe";

    fn sandbox_fixture(data: &Path) {
        std::fs::write(
            data.join("sandbox.json"),
            format!(
                r#"{{"kind":"container","runtime":"bubblewrap","executable":"{EXECUTABLE}","image":"name:tag","network":"none"}}"#
            ),
        )
        .unwrap();
        std::fs::create_dir(data.join("sandbox")).unwrap();
        std::fs::write(
            data.join("sandbox/authority.json"),
            format!(r#"{{"backend":"bwrap","binary":"{EXECUTABLE}"}}"#),
        )
        .unwrap();
    }

    fn adapter(data: &Path) -> impl wefton_state_ports::filesystem::FilesystemPort {
        wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()
    }

    fn fresh_data() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("data");
        let data = dir.path().canonicalize().unwrap();
        (dir, data)
    }

    #[test]
    fn probe_makes_no_default_project_folder() {
        let (_dir, data) = fresh_data();
        sandbox_fixture(&data);
        let filesystem = adapter(&data);
        let (supported, _digest, _reason) = probe_linux_sandbox(&data, &filesystem, None);
        assert!(!supported, "bogus backend executable must not verify");
        assert!(
            !data.join("projects").join("default").exists(),
            "the probe must not create projects/default"
        );
        assert!(data.join("tmp").is_dir(), "the probe still prepares tmp");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(data.join("tmp"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o7777,
                0o700,
                "tmp must stay owner-only"
            );
        }
    }

    #[test]
    fn probe_reports_tmp_creation_failure() {
        let (_dir, data) = fresh_data();
        sandbox_fixture(&data);
        std::fs::write(data.join("tmp"), b"blocking file").unwrap();
        let filesystem = adapter(&data);
        let (supported, _digest, reason) = probe_linux_sandbox(&data, &filesystem, None);
        assert!(!supported, "the probe must not pass without tmp");
        assert!(reason.is_some(), "the tmp failure is the probe reason");
        assert!(
            !data.join("projects").join("default").exists(),
            "the probe must not create projects/default"
        );
    }
}
