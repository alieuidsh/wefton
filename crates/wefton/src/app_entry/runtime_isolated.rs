use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wefton_isolation_backends::sealed_command::SealedCommand;

pub(crate) use wefton_contracts::runtime_list::{VERSION_TIMEOUT, VERSION_UNREADABLE};

const GUEST: &str = "/opt/wefton/runtime/codex";
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
pub(crate) const COMMUNITY_NEEDS_LINUX: &str = "Community runtimes run only inside Linux isolation; this system cannot start them / 社群執行環境只能在 Linux 隔離中執行，此系統無法啟動";

pub trait IsolatedRuntimePort: Send + Sync {
    fn agy_login_status(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        _timeout: Duration,
    ) -> bool {
        false
    }

    fn agy_login_status_in(
        &self,
        _data_dir: &Path,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> bool {
        self.agy_login_status(candidate, timeout)
    }

    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<String, &'static str>;

    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str>;

    fn help_surface(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        Err(VERSION_UNREADABLE)
    }
}

/// Recheck the candidate's verified files right before a probe runs it and
/// return what to launch. On Linux a vendor-verified candidate is wefton's
/// private, read-only copy of the package (`runtime_snapshot`): the recheck
/// rehashes that copy, not the vendor folder, and the sandbox binds the copy,
/// so a change to the vendor folder after this point cannot reach the run.
/// Threat model: sandboxed agents and package updaters are in scope; other
/// processes of the same OS user are not, as they can already debug wefton.
pub fn checked_launch(
    candidate: &super::host_admission::AdmittedCandidate,
) -> Result<&str, &'static str> {
    candidate
        .recheck()
        .map_err(|_| wefton_contracts::runtime_list::HELPER_UNVERIFIED)?;
    #[cfg(test)]
    after_recheck::run();
    Ok(candidate.launch())
}

/// Test seam: an action run between the recheck and the spawn, where a
/// change to the vendor folder would race the launch.
#[cfg(test)]
pub(crate) mod after_recheck {
    type Action = Box<dyn FnMut()>;
    thread_local! {
        static ACTION: std::cell::RefCell<Option<Action>> = const { std::cell::RefCell::new(None) };
    }

    pub(crate) fn set(action: impl FnMut() + 'static) {
        ACTION.with(|slot| *slot.borrow_mut() = Some(Box::new(action)));
    }

    pub(crate) fn clear() {
        ACTION.with(|slot| *slot.borrow_mut() = None);
    }

    pub(super) fn run() {
        ACTION.with(|slot| {
            if let Some(action) = slot.borrow_mut().as_mut() {
                action();
            }
        });
    }
}

/// One runtime's probes with the install's shared lock held around every
/// start of its program. The bare launcher below is shared across runtimes
/// and knows neither data folder nor runtime, so every production probe
/// wraps it here, where both are known; the guard is taken through the one
/// [`start_installed`](wefton_isolation_backends::run_lease_sync::start_installed)
/// function and held until the probe has ended. Busy or an unnameable
/// install fails the probe like an unreadable one; without OFD locks the
/// probe runs unprotected, like a turn.
pub(crate) struct LockedIsolatedLaunch<I = Arc<dyn IsolatedRuntimePort>> {
    inner: I,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    data_dir: PathBuf,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    runtime: String,
}

/// Hold one candidate install's shared lock for one probe call.
#[cfg(target_os = "linux")]
fn probe_guard(
    data_dir: &Path,
    runtime: &str,
    candidate: &super::host_admission::AdmittedCandidate,
) -> Result<
    wefton_isolation_backends::run_lease_sync::StartGuard,
    wefton_host_state::run_locks::TakeError,
> {
    use wefton_host_state::run_locks::TakeError;
    let Some(install) = wefton_host_state::run_locks::install_for_digest(candidate.sha256()) else {
        return Err(TakeError::Busy);
    };
    wefton_isolation_backends::run_lease_sync::start_installed(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data_dir.to_path_buf(),
            runtime: runtime.to_owned(),
            install,
        },
    )
}

impl LockedIsolatedLaunch<Arc<dyn IsolatedRuntimePort>> {
    pub(crate) fn wrap(
        inner: Arc<dyn IsolatedRuntimePort>,
        data_dir: PathBuf,
        runtime: String,
    ) -> Arc<dyn IsolatedRuntimePort> {
        Arc::new(Self {
            inner,
            data_dir,
            runtime,
        })
    }
}

impl<'a> LockedIsolatedLaunch<&'a dyn IsolatedRuntimePort> {
    /// Borrowing the inner launcher, for probes that only hold a `&dyn`
    /// ([`read_version`](super::host_probe::read_version)).
    pub(crate) fn wrap_ref(
        inner: &'a dyn IsolatedRuntimePort,
        data_dir: PathBuf,
        runtime: String,
    ) -> Self {
        Self {
            inner,
            data_dir,
            runtime,
        }
    }
}

impl<'t, I> IsolatedRuntimePort for LockedIsolatedLaunch<I>
where
    I: std::ops::Deref<Target = dyn IsolatedRuntimePort + 't> + Send + Sync,
{
    fn agy_login_status(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> bool {
        #[cfg(target_os = "linux")]
        let _guard = match probe_guard(&self.data_dir, &self.runtime, candidate) {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        self.inner
            .agy_login_status_in(&self.data_dir, candidate, timeout)
    }

    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<String, &'static str> {
        #[cfg(target_os = "linux")]
        let _guard = probe_guard(&self.data_dir, &self.runtime, candidate)
            .map_err(|_| VERSION_UNREADABLE)?;
        self.inner.version_line(candidate, timeout)
    }

    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        #[cfg(target_os = "linux")]
        let _guard = probe_guard(&self.data_dir, &self.runtime, candidate)
            .map_err(|_| VERSION_UNREADABLE)?;
        self.inner.schema_files(candidate, files, timeout)
    }

    fn help_surface(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        #[cfg(target_os = "linux")]
        let _guard = probe_guard(&self.data_dir, &self.runtime, candidate)
            .map_err(|_| VERSION_UNREADABLE)?;
        self.inner.help_surface(candidate, timeout)
    }
}

pub(crate) struct NoIsolatedLaunch;

impl IsolatedRuntimePort for NoIsolatedLaunch {
    fn version_line(
        &self,
        _: &super::host_admission::AdmittedCandidate,
        _: Duration,
    ) -> Result<String, &'static str> {
        Err(VERSION_UNREADABLE)
    }
    fn schema_files(
        &self,
        _: &super::host_admission::AdmittedCandidate,
        _: &[&str],
        _: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        Err(VERSION_UNREADABLE)
    }
}

/// Success flag, stdout and the requested output files of one contained runtime run.
type CaptureResult = Result<(bool, Vec<u8>, BTreeMap<String, Vec<u8>>), &'static str>;

pub(crate) struct WindowsMxcRuntimeLaunch {
    #[cfg_attr(not(windows), allow(dead_code))]
    data_dir: PathBuf,
}

impl WindowsMxcRuntimeLaunch {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    /// Runs the runtime (its verified image-cache copy when it lives outside the data folder)
    /// under a one-shot restricted identity that may only execute it. `out_files` adds
    /// `--out <dir>` inside the identity's own space; the files are read back before it retires.
    #[cfg(windows)]
    fn run_capture(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        args: &[&str],
        out_files: Option<&[&str]>,
        timeout: Duration,
    ) -> CaptureResult {
        use wefton_isolation_backends::win_restricted_oneshot::{RestrictedOneShot, helper_image};
        use wefton_isolation_backends::win_rt_acl::ops::{GrantAccess, LaunchGrant};
        let launch = checked_launch(candidate)?;
        let end = Instant::now() + timeout;
        let preparation = wefton_isolation_backends::win_restricted_oneshot::launch_end(end);
        let digest = (std::path::Path::new(launch) == candidate.path()
            && candidate.sha256().len() == 64)
            .then(|| candidate.sha256());
        let image = helper_image(
            &self.data_dir,
            std::path::Path::new(launch),
            digest,
            preparation,
        )
        .map_err(|error| map_win_mxc_error(&error))?;
        let launch = image.path().to_string_lossy().into_owned();
        let grants = vec![LaunchGrant {
            path: image.path().to_path_buf(),
            access: GrantAccess::Execute,
        }];
        let mut run =
            RestrictedOneShot::acquire(&self.data_dir, "runtime-probe", grants, preparation)
                .map_err(|error| map_win_mxc_error(&error))?;
        let captured = (|| {
            let space = run.space().to_path_buf();
            // One level only below the acquired space, which already
            // exists: a gone data folder fails here instead of being
            // rebuilt for the probe.
            let folder = |path: PathBuf| match std::fs::create_dir(&path) {
                Ok(()) => Ok(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(path),
                Err(_) => Err(wefton_foundation::core_error::WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::IoError,
                    message: "the probe output folder cannot be created".into(),
                    details: Default::default(),
                }),
            };
            let mut argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            let out = match out_files {
                Some(_) => {
                    let out = folder(space.join("out"))?;
                    argv.push("--out".to_owned());
                    argv.push(out.to_string_lossy().into_owned());
                    Some(out)
                }
                None => None,
            };
            let request = wefton_execution_ports::process::ProcessSpawnRequest {
                command: launch.clone(),
                argv,
                cwd: space,
                environment: run.environment()?,
                controls: wefton_execution_ports::process::SpawnControls::none(),
                deadline: wefton_contracts::platform_records::PlatformDeadline {
                    operation_id: "runtime-probe".to_owned(),
                    phase: "spawn".to_owned(),
                    remaining_ms: timeout.as_millis() as u64,
                    absolute_not_after_utc: None,
                    clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
                },
            };
            let output = run.run(&request, &[], None, MAX_OUTPUT as usize, end)?;
            let mut found = BTreeMap::new();
            if let (Some(out), Some(files), Some(0)) = (&out, out_files, output.exit_code) {
                for file in files {
                    if let Some(bytes) = read_schema_file(out, file, end) {
                        found.insert((*file).to_owned(), bytes);
                    }
                }
            }
            Ok::<_, wefton_foundation::core_error::WeftonError>((output, found))
        })();
        let closed = run.close(Instant::now() + Duration::from_secs(5));
        let (output, found) = captured.map_err(|error| map_win_mxc_error(&error))?;
        if closed.is_err() {
            return Err("runtime_cleanup_unconfirmed");
        }
        match output.exit_code {
            None => Err(VERSION_TIMEOUT),
            Some(code) => Ok((code == 0, output.stdout, found)),
        }
    }

    #[cfg(not(windows))]
    fn run_capture(
        &self,
        _: &super::host_admission::AdmittedCandidate,
        _: &[&str],
        _: Option<&[&str]>,
        _: Duration,
    ) -> CaptureResult {
        Err(VERSION_UNREADABLE)
    }
}

#[cfg(any(windows, test))]
fn map_win_mxc_error(error: &wefton_foundation::core_error::WeftonError) -> &'static str {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason))
            if matches!(reason.as_str(), "deadline_exceeded" | "launch_deadline") =>
        {
            VERSION_TIMEOUT
        }
        Some(wefton_foundation::core_error::JsonValue::String(reason))
            if matches!(
                reason.as_str(),
                "profile_cleanup_failed" | "cleanup_unconfirmed" | "oneshot_job_not_empty"
            ) =>
        {
            "runtime_cleanup_unconfirmed"
        }
        Some(wefton_foundation::core_error::JsonValue::String(reason))
            if reason == "sandbox_setup_required" =>
        {
            "sandbox_setup_required"
        }
        _ => VERSION_UNREADABLE,
    }
}

impl IsolatedRuntimePort for WindowsMxcRuntimeLaunch {
    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<String, &'static str> {
        let (ok, bytes, _) = self.run_capture(candidate, &["--version"], None, timeout)?;
        let text = String::from_utf8(bytes).map_err(|_| VERSION_UNREADABLE)?;
        match text.lines().next().map(str::trim) {
            Some(line) if ok && !line.is_empty() => Ok(line.to_owned()),
            _ => Err(VERSION_UNREADABLE),
        }
    }

    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        let (ok, _, found) = self.run_capture(
            candidate,
            &["app-server", "generate-json-schema"],
            Some(files),
            timeout,
        )?;
        if ok {
            Ok(found)
        } else {
            Err(VERSION_UNREADABLE)
        }
    }

    fn help_surface(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        let mut surface = Vec::new();
        let each = timeout / 2;
        for args in [&["--help"][..], &["exec", "--help"][..]] {
            let (ok, bytes, _) = self.run_capture(candidate, args, None, each)?;
            if !ok {
                return Err(VERSION_UNREADABLE);
            }
            surface.extend_from_slice(&bytes);
            surface.push(b'\n');
        }
        Ok(surface)
    }
}

/// A runtime probe command with its sandbox seal: on Linux the command
/// is a scope-wrapped bubblewrap start carrying the product syscall
/// filter, and the seal lends the filter file until the spawn finished.
/// The caller keeps the whole value alive until then, whichever of the
/// three spawn paths runs it (the bounded runner, a direct spawn, or the
/// ACP catalog probe). Off Linux it carries a command that never starts.
/// The scoped start is shared read-only; the plain command below the
/// scope is never handed out, so no caller can start it.
pub(crate) struct SealedProbeCommand {
    inner: ProbeInner,
}

enum ProbeInner {
    Community {
        command: Command,
        sealed: SealedCommand,
    },
    #[cfg(target_os = "linux")]
    Reviewed(wefton_isolation_backends::reviewed_sandbox::ScopedReviewedCommand),
}

impl SealedProbeCommand {
    /// Spawn controls for a decomposed seal: the ACP catalog probe splits
    /// the command into program plus arguments, which drops fd
    /// inheritance, so the lent filter travels in the request's controls
    /// instead. The seal itself must stay alive until the probe returns.
    pub(crate) fn catalog_controls(&self) -> wefton_execution_ports::process::SpawnControls {
        match &self.inner {
            ProbeInner::Community { sealed, .. } => sealed.controls(),
            #[cfg(target_os = "linux")]
            ProbeInner::Reviewed(scoped) => scoped.seal_controls(),
        }
    }

    /// Inherit the filter in a command rebuilt from the scoped one.
    pub(crate) fn arm(&self, command: &mut Command) {
        match &self.inner {
            ProbeInner::Community { sealed, .. } => sealed.arm(command),
            #[cfg(target_os = "linux")]
            ProbeInner::Reviewed(scoped) => scoped.arm_seal(command),
        }
    }

    /// The scoped start, read-only. A shared reference starts nothing.
    pub(crate) fn as_scoped_command(&self) -> &Command {
        match &self.inner {
            ProbeInner::Community { command, .. } => command,
            #[cfg(target_os = "linux")]
            ProbeInner::Reviewed(scoped) => scoped.as_scoped_command(),
        }
    }

    /// The scoped start with chosen stdio, for the login probe's
    /// interactive child: configures and spawns the scope-wrapped
    /// command. The seal stays alive in `self` until the spawn
    /// finished; the plain command below the scope never leaves.
    pub(crate) fn spawn_scoped(
        &mut self,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> std::io::Result<wefton_process::reap::Waited> {
        match &mut self.inner {
            ProbeInner::Community { command, .. } => wefton_process::reap::Waited::spawn(
                command.stdin(stdin).stdout(stdout).stderr(stderr),
            ),
            #[cfg(target_os = "linux")]
            ProbeInner::Reviewed(scoped) => {
                // Qualified: the sealed start returns a Waited, not a bare child.
                scoped.stdin(stdin).stdout(stdout).stderr(stderr);
                wefton_isolation_backends::reviewed_sandbox::ScopedReviewedCommand::spawn(scoped)
            }
        }
    }
}

pub(crate) struct BubblewrapRuntimeLaunch {
    table: wefton_isolation_backends::launch_table::Launch,
    bwrap: PathBuf,
    scratch: PathBuf,
}

impl BubblewrapRuntimeLaunch {
    pub(crate) fn new(bwrap: PathBuf, scratch: PathBuf) -> Self {
        Self {
            table: wefton_isolation_backends::launch_table::Launch::runtime_isolated(),
            bwrap,
            scratch,
        }
    }

    fn bind_source(launch: &str) -> (String, Option<std::fs::File>) {
        if launch.starts_with("/proc/")
            && launch.contains("/fd/")
            && let Ok(file) = std::fs::File::open(launch)
        {
            return ("/proc/self/fd/0".to_owned(), Some(file));
        }
        (launch.to_owned(), None)
    }

    fn command(
        &self,
        launch: &str,
        stdin_file: Option<std::fs::File>,
        out: Option<&Path>,
        args: &[&str],
    ) -> Result<SealedProbeCommand, &'static str> {
        self.command_with_login(launch, stdin_file, out, args, None)
    }

    pub(crate) fn community_command(
        &self,
        binary: &Path,
        pins: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        args: &[String],
        guard: &wefton_isolation_backends::run_lease_sync::StartGuard,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        self.community_invocation(binary, pins, env, args, None, guard)
    }
    pub(crate) fn community_invocation(
        &self,
        binary: &Path,
        pins: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        args: &[String],
        login: Option<(&Path, &str)>,
        guard: &wefton_isolation_backends::run_lease_sync::StartGuard,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        // Bubblewrap exists only on Linux. Anywhere else the command could not
        // isolate the runtime, so it is never built.
        if !cfg!(target_os = "linux") {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: COMMUNITY_NEEDS_LINUX.into(),
                details: Default::default(),
            });
        }
        let sealed = self.community_invocation_command(binary, pins, env, args, login, guard)?;
        // A probe is a sandbox start like any other: it runs in a scope
        // with the fixed small helper budget and the product syscall
        // filter No scope or no filter, no probe. The seal
        // runs after the launch list, which reads the bubblewrap
        // arguments, not the scope prefix.
        #[cfg(target_os = "linux")]
        return Self::seal_probe_command(sealed);
        #[cfg(not(target_os = "linux"))]
        return Ok(SealedProbeCommand {
            inner: ProbeInner::Community {
                command: Command::new(sealed.get_program()),
                sealed,
            },
        });
    }

    /// Build a community command with the product filter but without a
    /// scope: bubblewrap arguments, login binds, environment, pins, and
    /// the launch-list check. Private: the caller seals the result with
    /// [`Self::seal_probe_command`] (or [`Self::seal_probe_command_in`]
    /// with a stand-in scope in unit tests, which need no user scope),
    /// so no caller ever holds the plain command. Takes the install's
    /// shared-lock guard like the sealed callers: only a lock holder
    /// builds this start.
    fn community_invocation_command(
        &self,
        binary: &Path,
        pins: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        args: &[String],
        login: Option<(&Path, &str)>,
        _guard: &wefton_isolation_backends::run_lease_sync::StartGuard,
    ) -> Result<
        wefton_isolation_backends::sealed_command::SealedCommand,
        wefton_foundation::core_error::WeftonError,
    > {
        wefton_contracts::child_env::validate_child_env(env)?;
        if !wefton_contracts::runtime_list::community::valid_pins(pins.iter().map(String::as_str)) {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                message: "bad_pinned_file / 釘選路徑無效".into(),
                details: Default::default(),
            });
        }
        let mut command = self.base(&binary.to_string_lossy(), false);
        command.env("PATH", "/usr/bin:/bin");
        if let Some((store, relative)) = login {
            use wefton_transports::acp_manifest::{LOGIN_DIR, STATE_DIR};
            command
                .args([
                    "--tmpfs", STATE_DIR, "--setenv", "HOME", STATE_DIR, "--bind",
                ])
                .arg(store)
                .arg(LOGIN_DIR)
                .arg("--bind")
                .arg(store)
                .arg(Path::new(STATE_DIR).join(relative));
        }
        for (k, v) in env {
            command.args(["--setenv", k, v]);
        }
        for rel in pins {
            command
                .arg("--ro-bind")
                .arg(binary.with_file_name(rel))
                .arg(Path::new(GUEST).with_file_name(rel));
        }
        command
            .args(["--chdir", "/tmp", "--", GUEST])
            .args(args)
            .current_dir(&self.scratch);
        // The launch list checks a community start like every other start.
        self.table
            .admit(&command.get_args().collect::<Vec<_>>())
            .map_err(|_| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Forbidden,
                message: "launch_table_endpoint_refused / 啟動清單拒絕這個掛載".into(),
                details: Default::default(),
            })?;
        Ok(command)
    }
    /// Seal a probe command: a systemd scope with the fixed small helper
    /// budget around the already-sealed bubblewrap command. Every command
    /// these builders return is sealed and scoped, wherever the caller
    /// spawns it. No scope or no filter, no probe.
    #[cfg(target_os = "linux")]
    fn seal_probe_command(
        sealed: wefton_isolation_backends::sealed_command::SealedCommand,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits};
        let scope = Scope::detect(ScopeLimits::probe(), std::time::Duration::from_secs(30))
            .map_err(|error| WeftonError {
                code: ErrorCode::Unsupported,
                message: format!("{error} / 無法使用 systemd 使用者範圍"),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("sandbox_user_scope_unavailable".into()),
                )]),
            })?;
        Self::seal_probe_command_in(sealed, &scope)
    }

    /// Seal a probe command in a caller-chosen scope: the fixed small
    /// helper budget around an already-sealed command. Production passes
    /// a scope systemd just confirmed; unit tests pass [`Scope::stand_in`],
    /// so they need no user scope. A stand-in builds argv for inspection,
    /// but a reviewed launch through it never spawns.
    #[cfg(target_os = "linux")]
    pub(crate) fn seal_probe_command_in(
        sealed: wefton_isolation_backends::sealed_command::SealedCommand,
        scope: &wefton_isolation_backends::bwrap_launch::Scope,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        if !sealed.is_sealed() {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "sandbox filter is unavailable / 無法準備沙盒系統呼叫過濾器".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("sandbox_seccomp_unavailable".into()),
                )]),
            });
        }
        let command = scope.wrap_sealed_command(&sealed);
        Ok(SealedProbeCommand {
            inner: ProbeInner::Community { command, sealed },
        })
    }
    /// A reviewed session/new probe: the pinned binary, the user's
    /// sign-in file by name, and the prepared payload when the runtime
    /// self-unpacks. Networked: the model list may come from the
    /// server. Nothing else from the home folder is mounted; the
    /// session home is a tmpfs, gone with the probe. The probe is a
    /// sandbox start like any other: it runs scoped, with the fixed
    /// small helper budget, and sealed, like every probe this type
    /// returns. No scope or no filter, no probe.
    #[cfg(target_os = "linux")]
    pub(crate) fn reviewed_probe_command(
        &self,
        snapshot: &Path,
        env: &wefton_contracts::child_env::ChildEnvironment,
        args: &[String],
        home: &Path,
        payload: Option<(&Path, &Path)>,
        guard: &wefton_isolation_backends::run_lease_sync::StartGuard,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits};
        let scope = Scope::detect(ScopeLimits::probe(), std::time::Duration::from_secs(30))
            .map_err(|error| WeftonError {
                code: ErrorCode::Unsupported,
                message: format!("{error} / 無法使用 systemd 使用者範圍"),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("sandbox_user_scope_unavailable".into()),
                )]),
            })?;
        self.reviewed_probe_command_in(snapshot, env, args, home, payload, &scope, guard)
    }

    /// Build a reviewed probe command in a caller-chosen scope: the
    /// fixed small helper budget around the one reviewed builder.
    /// Production passes a scope systemd just confirmed; unit tests
    /// pass [`probe_stand_in`], so they need no user scope. A stand-in
    /// builds argv for inspection, but its launch never spawns. The
    /// caller holds the install's shared lock like every other start.
    #[cfg(target_os = "linux")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reviewed_probe_command_in(
        &self,
        snapshot: &Path,
        env: &wefton_contracts::child_env::ChildEnvironment,
        args: &[String],
        home: &Path,
        payload: Option<(&Path, &Path)>,
        scope: &wefton_isolation_backends::bwrap_launch::Scope,
        guard: &wefton_isolation_backends::run_lease_sync::StartGuard,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        use wefton_transports::acp_manifest::STATE_DIR;
        wefton_contracts::child_env::validate_child_env(env)?;
        // The one reviewed builder, like the preparation and like a
        // session: the verified wrapper, the binary inherited on
        // purpose and the same network files. `home` is the probe's own
        // throwaway home, which the caller seeds. The whole scoped
        // start travels inside the probe command, so the inherited
        // descriptor and the seal outlive the transport's spawn; the
        // plain command below the scope is never handed out.
        let env_refs: Vec<(&str, &str)> = env
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut scoped = wefton_isolation_backends::reviewed_sandbox::command_scoped(
            &wefton_isolation_backends::reviewed_sandbox::ReviewedLaunch {
                bwrap: &self.bwrap,
                binary: snapshot,
                guest_exe: GUEST,
                argv: &argv,
                env: &env_refs,
                home_src: Some(home),
                home_guest: STATE_DIR,
                work_src: None,
                chdir: "/tmp",
                payload,
                networked: true,
            },
            scope,
            guard,
        )
        .map_err(|error| wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Forbidden,
            message: format!("reviewed probe refused: {error}"),
            details: Default::default(),
        })?;
        if !scoped.is_sealed() {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "sandbox filter is unavailable / 無法準備沙盒系統呼叫過濾器".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(
                        "sandbox_seccomp_unavailable".into(),
                    ),
                )]),
            });
        }
        scoped.current_dir(&self.scratch);
        // The launch list reads the bubblewrap arguments inside the
        // builder, not the scope prefix around them, and the
        // arguments are never handed out.
        scoped
            .admit(&self.table)
            .map_err(|_| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Forbidden,
                message: "launch_table_endpoint_refused / 啟動清單拒絕這個掛載".into(),
                details: Default::default(),
            })?;
        Ok(SealedProbeCommand {
            inner: ProbeInner::Reviewed(scoped),
        })
    }

    /// Without bubblewrap there is no isolation to put the runtime
    /// in: the probe refuses, like the community command does.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn reviewed_probe_command(
        &self,
        _: &Path,
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: &[String],
        _: &Path,
        _: Option<(&Path, &Path)>,
        _: &wefton_isolation_backends::run_lease_sync::StartGuard,
    ) -> Result<SealedProbeCommand, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: COMMUNITY_NEEDS_LINUX.into(),
            details: Default::default(),
        })
    }

    pub(crate) fn base(&self, launch: &str, networked: bool) -> SealedCommand {
        let mut command = SealedCommand::bwrap(&self.bwrap, networked);
        command.args(wefton_contracts::sandbox_role::sandbox_system());
        command.args([
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/tmp",
            "--ro-bind",
            launch,
            GUEST,
        ]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }
    fn command_with_login(
        &self,
        launch: &str,
        stdin_file: Option<std::fs::File>,
        out: Option<&Path>,
        args: &[&str],
        agy: Option<&Path>,
    ) -> Result<SealedProbeCommand, &'static str> {
        // A seal that fails is a failed probe with its cause, never a
        // panic: version, schema and help all run through here.
        self.command_with_login_and_network(launch, stdin_file, out, args, agy, false)
    }

    /// Networked variant for the Antigravity login probe only. `login --status`
    /// validates the vendor session online, so the probe shares the host
    /// network namespace the same way a Full-network product launch does
    /// (codex/muse); every other probe stays in an empty network namespace.
    fn command_with_login_and_network(
        &self,
        launch: &str,
        stdin_file: Option<std::fs::File>,
        out: Option<&Path>,
        args: &[&str],
        agy: Option<&Path>,
        networked: bool,
    ) -> Result<SealedProbeCommand, &'static str> {
        let sealed = self.probe_command_unsealed(launch, stdin_file, out, args, agy, networked)?;
        // A seal that fails is a failed probe with its cause, never a
        // panic: version, schema and help all run through here.
        #[cfg(target_os = "linux")]
        return Self::seal_probe_command(sealed)
            .map_err(|_| wefton_contracts::runtime_list::PROBE_SEAL_FAILED);
        #[cfg(not(target_os = "linux"))]
        return Ok(SealedProbeCommand {
            inner: ProbeInner::Community {
                command: Command::new(sealed.get_program()),
                sealed,
            },
        });
    }

    /// Build a version/schema/help probe command with the product filter
    /// but without a scope. Private: [`Self::command_with_login_and_network`]
    /// seals the result (unit tests use [`Self::seal_probe_command_in`]
    /// with a stand-in scope, so they need no user scope), so no caller
    /// ever holds the plain command.
    fn probe_command_unsealed(
        &self,
        launch: &str,
        stdin_file: Option<std::fs::File>,
        out: Option<&Path>,
        args: &[&str],
        agy: Option<&Path>,
        networked: bool,
    ) -> Result<SealedCommand, &'static str> {
        let mut command = self.base(launch, networked);
        #[cfg(target_os = "linux")]
        if networked {
            wefton_isolation_backends::bwrap_launch::network_files::bind_at_paths(&mut command)
                .map_err(|_| VERSION_UNREADABLE)?;
        }
        if let Some(out) = out {
            command.arg("--bind").arg(out).arg("/out");
        }
        if let Some(directory) = agy {
            command
                .args(["--setenv", "AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1"])
                .arg("--ro-bind")
                .arg(directory)
                .arg("/tmp/.gemini/antigravity-cli");
        }
        // A networked probe shares the host network: on a scoping
        // kernel it runs behind the Landlock helper like a
        // shared-network turn, or the probe is refused, never
        // started unscoped.
        let scoped =
            networked && wefton_isolation_backends::desktop_launch::landlock_scoping_available();
        let helper = scoped
            .then(wefton_isolation_backends::self_executable::self_executable)
            .transpose()
            .map_err(|_| VERSION_UNREADABLE)?;
        if let Some(helper) = &helper {
            command
                .arg("--ro-bind")
                .arg(helper)
                .arg(wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST);
        }
        let mut guest = vec![GUEST.to_owned()];
        guest.extend(args.iter().map(|arg| (*arg).to_owned()));
        if helper.is_some() {
            guest = wefton_isolation_backends::desktop_launch::wrap_shared_network_runtime(
                std::path::Path::new(
                    wefton_isolation_backends::desktop_launch::SHARED_NETWORK_HELPER_GUEST,
                ),
                guest,
                false,
            )
            .map_err(|_| VERSION_UNREADABLE)?;
        }
        command.args(["--chdir", "/tmp", "--"]).args(guest);
        match stdin_file {
            Some(file) => command.stdin(Stdio::from(file)),
            None => command.stdin(Stdio::null()),
        };
        self.table
            .admit(&command.get_args().collect::<Vec<_>>())
            .map_err(|_| VERSION_UNREADABLE)?;
        Ok(command)
    }

    /// Production Antigravity login probe with an injectable home. Production
    /// passes the real home via [`IsolatedRuntimePort::agy_login_status`];
    /// tests pass a fixture home. Holds the `networked=true` call so the
    /// probe shares the host network namespace while every other probe stays
    /// in an empty network namespace.
    #[cfg(target_os = "linux")]
    pub(crate) fn agy_login_status_at(
        &self,
        data_dir: &Path,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> bool {
        let Ok(login) = wefton_isolation_backends::bwrap_launch::login::antigravity_dir(data_dir)
        else {
            return false;
        };
        let Ok(launch) = checked_launch(candidate) else {
            return false;
        };
        let (source, stdin) = Self::bind_source(launch);
        let Ok(command) = self.command_with_login_and_network(
            &source,
            None,
            None,
            &["login", "--status"],
            Some(&login),
            true,
        ) else {
            return false;
        };
        matches!(Self::run(command, stdin, timeout), Ok((true, _)))
    }

    /// Start an installed program's probe command with its shared lock
    /// held: the one locked start for commands built outside the trait
    /// methods (community, ACP). Elsewhere the lock is taken by
    /// [`LockedIsolatedLaunch`]. The command is the sealed probe: scoped
    /// with its limits and filter-armed, like every other start.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub(crate) fn run_locked(
        data_dir: &Path,
        runtime: &str,
        install: &str,
        command: SealedProbeCommand,
        stdin_file: Option<std::fs::File>,
        timeout: Duration,
    ) -> Result<(bool, Vec<u8>), &'static str> {
        #[cfg(target_os = "linux")]
        let _guard = {
            use wefton_isolation_backends::run_lease_sync::{InstalledStart, start_installed};
            start_installed(&InstalledStart {
                data_dir: data_dir.to_path_buf(),
                runtime: runtime.to_owned(),
                install: install.to_owned(),
            })
            .map_err(|_| VERSION_UNREADABLE)?
        };
        Self::run(command, stdin_file, timeout)
    }

    /// [`run_locked`](Self::run_locked) with the full outcome.
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub(crate) fn run_detailed_locked(
        data_dir: &Path,
        runtime: &str,
        install: &str,
        command: SealedProbeCommand,
        stdin_file: Option<std::fs::File>,
        timeout: Duration,
    ) -> Result<ProbeOutcome, &'static str> {
        #[cfg(target_os = "linux")]
        let _guard = {
            use wefton_isolation_backends::run_lease_sync::{InstalledStart, start_installed};
            start_installed(&InstalledStart {
                data_dir: data_dir.to_path_buf(),
                runtime: runtime.to_owned(),
                install: install.to_owned(),
            })
            .map_err(|_| VERSION_UNREADABLE)?
        };
        Self::run_detailed(command, stdin_file, timeout)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn run(
        _: SealedProbeCommand,
        _: Option<std::fs::File>,
        _: Duration,
    ) -> Result<(bool, Vec<u8>), &'static str> {
        Err(VERSION_UNREADABLE)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn run_detailed(
        _: SealedProbeCommand,
        _: Option<std::fs::File>,
        _: Duration,
    ) -> Result<ProbeOutcome, &'static str> {
        Err(VERSION_UNREADABLE)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn run(
        sealed: SealedProbeCommand,
        stdin_file: Option<std::fs::File>,
        timeout: Duration,
    ) -> Result<(bool, Vec<u8>), &'static str> {
        let outcome = Self::run_detailed(sealed, stdin_file, timeout)?;
        Ok((outcome.exit_code == Some(0), outcome.stdout))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn run_detailed(
        sealed: SealedProbeCommand,
        stdin_file: Option<std::fs::File>,
        timeout: Duration,
    ) -> Result<ProbeOutcome, &'static str> {
        let command = sealed.as_scoped_command();
        let env = wefton_process::bounded::command_env(command);
        let (child_timeout, cleanup) = split_budget(timeout);
        // The bounded run rebuilds the command from the spec, so the lent
        // filter arms through its spawn hook; the seal stays alive in
        // `sealed` until the run returns.
        let spec = wefton_process::bounded::BoundedSpec {
            program: command.get_program().to_string_lossy().into_owned(),
            args: wefton_process::bounded::command_args(command),
            env,
            cwd: command
                .get_current_dir()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default(),
            stdin: match stdin_file {
                Some(file) => wefton_process::bounded::BoundedStdin::File(file),
                None => wefton_process::bounded::BoundedStdin::Null,
            },
            timeout: child_timeout,
            cleanup,
            appcontainer_sid: None,
            max_output: MAX_OUTPUT as usize,
            stdout_cap: MAX_OUTPUT as usize,
            stderr_cap: MAX_OUTPUT as usize,
        };
        let outcome = wefton_process::bounded::run_bounded_with_hook(spec, |child| {
            sealed.arm(child);
        });
        if outcome.cleanup != wefton_process::bounded::BoundedCleanup::VerifiedDead {
            return Err("runtime_cleanup_unconfirmed");
        }
        if outcome.spawn_error.is_some() {
            return Err(VERSION_UNREADABLE);
        }
        if outcome.timed_out {
            return Err(VERSION_TIMEOUT);
        }
        Ok(ProbeOutcome {
            exit_code: outcome.exit.and_then(|status| status.code()),
            stdout: outcome.stdout,
            stderr: outcome.stderr,
        })
    }
}

pub(crate) struct ProbeOutcome {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub(crate) fn split_budget(timeout: Duration) -> (Duration, Duration) {
    const CLEANUP: Duration = Duration::from_secs(1);
    let cleanup = CLEANUP.min(timeout);
    (timeout - cleanup, cleanup)
}

/// Run one `runtime_isolated` probe (offline or networked with an optional
/// Antigravity login directory), admitted through its launch table and
/// started in its scope. Used by the border test to probe the real
/// production shape; the sealed command itself never leaves.
#[cfg(target_os = "linux")]
pub fn runtime_isolated_probe_output(
    bwrap: &Path,
    scratch: &Path,
    program: &str,
    args: &[&str],
    agy: Option<&Path>,
    networked: bool,
) -> std::io::Result<std::process::Output> {
    BubblewrapRuntimeLaunch::new(bwrap.to_path_buf(), scratch.to_path_buf())
        .command_with_login_and_network(program, None, None, args, agy, networked)
        .map_err(std::io::Error::other)?
        .spawn_scoped(Stdio::null(), Stdio::piped(), Stdio::piped())?
        .wait_with_output()
}

pub(crate) fn is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(crate) fn read_schema_file(out: &Path, file: &str, end: Instant) -> Option<Vec<u8>> {
    if Instant::now() >= end {
        return None;
    }
    if file.is_empty()
        || file.starts_with('/')
        || file
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.contains('\0'))
    {
        return None;
    }
    let mut path = out.to_path_buf();
    let mut parts = file.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = path.symlink_metadata().ok()?;
        if is_link_or_reparse(&meta) {
            return None;
        }
        if parts.peek().is_none() {
            if !meta.is_file() {
                return None;
            }
        } else if !meta.is_dir() {
            return None;
        }
    }
    if !path.starts_with(out) {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NONBLOCK: i32 = 0o4000;
        const O_NOFOLLOW: i32 = 0o400000;
        options.custom_flags(O_NONBLOCK | O_NOFOLLOW);
    }
    let handle = options.open(&path).ok()?;
    if !handle
        .metadata()
        .map(|meta| meta.is_file())
        .unwrap_or(false)
    {
        return None;
    }
    let mut capped = handle.take(MAX_OUTPUT.saturating_add(1));
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match capped.read(&mut chunk) {
            Ok(0) => break,
            Ok(size) => {
                bytes.extend_from_slice(&chunk[..size]);
                if bytes.len() as u64 > MAX_OUTPUT {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    Some(bytes)
}

impl IsolatedRuntimePort for BubblewrapRuntimeLaunch {
    #[cfg(target_os = "linux")]
    fn agy_login_status(
        &self,
        _candidate: &super::host_admission::AdmittedCandidate,
        _timeout: Duration,
    ) -> bool {
        // Never touch the person's `$HOME`; callers must supply `data_dir`
        // via `agy_login_status_in` (or `LockedIsolatedLaunch`).
        false
    }

    #[cfg(target_os = "linux")]
    fn agy_login_status_in(
        &self,
        data_dir: &Path,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> bool {
        self.agy_login_status_at(data_dir, candidate, timeout)
    }

    fn version_line(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<String, &'static str> {
        let launch = checked_launch(candidate)?;
        let (source, stdin_file) = Self::bind_source(launch);
        let (ok, bytes) = Self::run(
            self.command(&source, None, None, &["--version"])?,
            stdin_file,
            timeout,
        )?;
        let text = String::from_utf8(bytes).map_err(|_| VERSION_UNREADABLE)?;
        match text.lines().next().map(str::trim) {
            Some(line) if ok && !line.is_empty() => Ok(line.to_owned()),
            _ => Err(VERSION_UNREADABLE),
        }
    }

    fn schema_files(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        files: &[&str],
        timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        let launch = checked_launch(candidate)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let out = self
            .scratch
            .join(format!(".schema-{}-{stamp}", std::process::id()));
        // One level only: the parent (the system temp dir, or the data
        // folder for the launch probe) must already exist, so a gone data
        // folder fails here instead of being rebuilt for the probe.
        match std::fs::create_dir(&self.scratch) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(VERSION_UNREADABLE),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&out)
                .map_err(|_| VERSION_UNREADABLE)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir(&out).map_err(|_| VERSION_UNREADABLE)?;
        }
        let start = Instant::now();
        let end = start + timeout;
        let reserve = (timeout / 4).min(Duration::from_secs(1));
        let child_timeout = timeout.checked_sub(reserve).unwrap_or(Duration::ZERO);
        let (source, stdin_file) = Self::bind_source(launch);
        let command = match self.command(
            &source,
            None,
            Some(&out),
            &["app-server", "generate-json-schema", "--out", "/out"],
        ) {
            Ok(command) => command,
            Err(reason) => {
                let _ = std::fs::remove_dir_all(&out);
                return Err(reason);
            }
        };
        let ran = Self::run(command, stdin_file, child_timeout);
        let mut found = BTreeMap::new();
        if let Ok((true, _)) = ran {
            for file in files {
                if let Some(bytes) = read_schema_file(&out, file, end) {
                    found.insert((*file).to_owned(), bytes);
                }
            }
        }
        let removed = std::fs::remove_dir_all(&out).is_ok();
        let cleaned = removed && Instant::now() < end;
        match ran {
            Ok((true, _)) if !cleaned => Err("runtime_cleanup_unconfirmed"),
            Ok((true, _)) => Ok(found),
            Ok((false, _)) => Err(VERSION_UNREADABLE),
            Err(reason) => Err(reason),
        }
    }

    fn help_surface(
        &self,
        candidate: &super::host_admission::AdmittedCandidate,
        timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        let launch = checked_launch(candidate)?;
        let mut surface = Vec::new();
        let each = timeout / 2;
        for args in [&["--help"][..], &["exec", "--help"][..]] {
            let (source, stdin_file) = Self::bind_source(launch);
            let (ok, bytes) =
                Self::run(self.command(&source, None, None, args)?, stdin_file, each)?;
            if !ok {
                return Err(VERSION_UNREADABLE);
            }
            surface.extend_from_slice(&bytes);
            surface.push(b'\n');
        }
        Ok(surface)
    }
}

/// A scope systemd never confirmed: unit tests seal probe commands in
/// this instead of detecting a user scope, so they need none.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn probe_stand_in() -> wefton_isolation_backends::bwrap_launch::Scope {
    wefton_isolation_backends::bwrap_launch::Scope::stand_in(
        "wefton-bwrap-probe-test",
        wefton_isolation_backends::bwrap_launch::ScopeLimits::probe(),
    )
}

#[cfg(test)]
#[path = "runtime_isolated_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "leaselock_break_tests.rs"]
mod leaselock_break_tests;

#[test]
fn probe_companion_cannot_cover_executable() {
    let launch = BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), "/tmp".into());
    let data = tempfile::tempdir().unwrap();
    let guard = wefton_isolation_backends::run_lease_sync::start_installed(
        &wefton_isolation_backends::run_lease_sync::InstalledStart {
            data_dir: data.path().to_path_buf(),
            runtime: "test.runtime".into(),
            install: "host-fixture".into(),
        },
    )
    .unwrap();
    #[cfg(not(target_os = "linux"))]
    let plan = |name: &str| {
        launch.community_command(
            Path::new("/tmp/candidate"),
            &[name.into()],
            &Default::default(),
            &[],
            &guard,
        )
    };
    // The stand-in takes the place of the user scope systemd would
    // confirm: the sealed shape is asserted without needing one.
    #[cfg(target_os = "linux")]
    let plan = |name: &str| {
        launch
            .community_invocation_command(
                Path::new("/tmp/candidate"),
                &[name.into()],
                &Default::default(),
                &[],
                None,
                &guard,
            )
            .and_then(|command| {
                BubblewrapRuntimeLaunch::seal_probe_command_in(command, &probe_stand_in())
            })
    };
    // Off Linux no community command is built at all.
    assert_eq!(plan("demo.bundle").is_ok(), cfg!(target_os = "linux"));
    for name in [
        Path::new(GUEST).file_name().unwrap().to_str().unwrap(),
        "acp",
        "candidate",
        "assets/demo.bundle",
    ] {
        assert!(plan(name).is_err(), "{name}");
    }
}

#[cfg(test)]
#[path = "runtime_network_tests.rs"]
mod network_tests;
