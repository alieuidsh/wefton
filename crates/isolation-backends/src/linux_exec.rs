#![allow(clippy::result_large_err)]
use std::time::Instant;
use wefton_contracts::platform_policy_records::{
    InstallationLease, LeasePurpose, LeaseResult, LeaseStatus, NetworkMode,
};
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendSpawnRequest, ClockEvidence, PlatformError, PlatformErrorClass,
    PlatformScope,
};
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, AuthorizedLinuxValues, LinuxAdmission, LinuxAuthorizedValues, LinuxBind,
    LinuxExecutableValues, LinuxLaunchInputs, LinuxMountAccess, LinuxNetworkControl,
    LinuxProfileValues, LinuxResourceMount, StdioRetentionPort, VerifiedLinuxExecutable,
};
use wefton_execution_ports::process::{
    CgroupPlacement, ControlFdPurpose, ControlFdRef, InheritedFd, ProcessPort, ProcessSpawnRequest,
    Reconciled, SpawnControls, SpawnOutcome,
};
use wefton_execution_ports::runtime_secret_env::apply_secret_channel;
use wefton_foundation::core_error::JsonValue;

pub const CODEX_GUEST_PATH: &str = "/opt/wefton/codex-path:/usr/bin:/bin";
#[cfg(target_os = "linux")]
const SYSTEM_GUEST_PATH: &str = "/usr/bin:/bin";

fn error(
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
    phase: &str,
) -> PlatformError {
    PlatformError {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        deadline_exceeded: class == PlatformErrorClass::Deadline,
        class,
        reason_code: reason.into(),
        retryable: false,
        phase: phase.into(),
        owned_identity: None,
        message_key: String::new(),
        message_args: Default::default(),
        remedy_key: String::new(),
    }
}

/// Attach a failed sandbox launch's own stderr to the refusal so the cause is
/// visible in errors and logs. The text is bounded to the last 2 KB and
/// scrubbed the way other process output is (callers with a secret registry
/// scrub the refusal again against it, as with every launch error).
#[cfg(target_os = "linux")]
pub(crate) fn attach_setup_stderr(refusal: &mut PlatformError, snippet: Option<String>) {
    let Some(text) = snippet else {
        return;
    };
    let scrubbed = wefton_foundation::redact::scrub_secrets(
        &text,
        &wefton_foundation::redact::held_value_registry(),
    );
    let tail = wefton_execution_ports::linux_launch_inputs::truncate_snippet_tail(&scrubbed);
    if tail.trim().is_empty() {
        return;
    }
    refusal
        .message_args
        .insert("bwrap_stderr".into(), JsonValue::String(tail.to_owned()));
}

fn binding_changed(
    request: &BackendSpawnRequest,
    field: &str,
    expected: impl ToString,
    actual: impl ToString,
) -> PlatformError {
    let mut error = error(
        request,
        PlatformErrorClass::Conflict,
        "linux_launch_binding_changed",
        "linux_revalidate",
    );
    error.message_args = [
        ("field".into(), JsonValue::String(field.into())),
        ("expected".into(), JsonValue::String(expected.to_string())),
        ("actual".into(), JsonValue::String(actual.to_string())),
    ]
    .into();
    error
}

/// Attach a failed toolchain target preparation's cause to its denial:
/// bounded to the last 2 KB and scrubbed like every other launch error,
/// so a path or env-derived value in the OS error never lands in
/// `message_args` raw. Other denials keep their shape (no cause).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn attach_denial_cause(denial: &mut PlatformError, reason: &str, cause: &std::io::Error) {
    if reason != "linux_toolchain_target_denied" {
        return;
    }
    let scrubbed = wefton_foundation::redact::scrub_secrets(
        &cause.to_string(),
        &wefton_foundation::redact::held_value_registry(),
    );
    let tail = wefton_execution_ports::linux_launch_inputs::truncate_snippet_tail(&scrubbed);
    denial
        .message_args
        .insert("cause".into(), JsonValue::String(tail.to_owned()));
}

/// How a failed toolchain target preparation surfaces: cancelled and
/// expired deadlines keep their launch shapes; any other preparation
/// failure names the toolchain step, so the failed turn tells the leader
/// what stopped it instead of a generic input denial.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn target_preparation_outcome(
    cause: &std::io::Error,
    deadline: Instant,
) -> (PlatformErrorClass, &'static str, &'static str) {
    use std::io::ErrorKind::{Interrupted, TimedOut};
    if cause.kind() == Interrupted {
        (
            PlatformErrorClass::Cancelled,
            "linux_launch_cancelled",
            "linux_revalidate",
        )
    } else if cause.kind() == TimedOut && Instant::now() >= deadline {
        (
            PlatformErrorClass::Deadline,
            "linux_launch_deadline",
            "linux_revalidate",
        )
    } else {
        (
            PlatformErrorClass::PolicyDenied,
            "linux_toolchain_target_denied",
            "linux_revalidate",
        )
    }
}

fn check_scope(
    request: &BackendSpawnRequest,
    field: &str,
    expected: &PlatformScope,
    actual: &PlatformScope,
) -> Result<(), PlatformError> {
    for (component, expected, actual) in [
        ("os", &expected.os, &actual.os),
        (
            "user_identity",
            &expected.user_identity,
            &actual.user_identity,
        ),
        (
            "data_dir_identity",
            &expected.data_dir_identity,
            &actual.data_dir_identity,
        ),
    ] {
        if expected != actual {
            return Err(binding_changed(
                request,
                &format!("{field}.{component}"),
                expected,
                actual,
            ));
        }
    }
    if expected.project_id != actual.project_id {
        return Err(binding_changed(
            request,
            &format!("{field}.project_id"),
            format!("{:?}", expected.project_id),
            format!("{:?}", actual.project_id),
        ));
    }
    Ok(())
}

fn check_request_binding(request: &BackendSpawnRequest) -> Result<(), PlatformError> {
    for (field, actual) in [
        ("work.scope", &request.work.scope),
        ("version.scope", &request.version.scope),
        ("lease.scope", &request.lease.scope),
        ("policy.scope", &request.policy.scope),
    ] {
        check_scope(request, field, &request.scope, actual)?;
    }

    if request.work.mode.is_empty() {
        return Err(binding_changed(request, "work.mode", "nonempty", ""));
    }
    for (field, expected, actual) in [
        (
            "work.runtime_id",
            &request.runtime_id,
            &request.work.runtime_id,
        ),
        (
            "version.runtime_id",
            &request.runtime_id,
            &request.version.runtime_id,
        ),
        (
            "lease.runtime_id",
            &request.runtime_id,
            &request.lease.runtime_id,
        ),
        ("mode", &request.version.mode, &request.mode),
        (
            "lease.install_id",
            &request.version.install_id,
            &request.lease.install_id,
        ),
        (
            "policy.install_identity",
            &request.version.install_id,
            &request.policy.install_identity,
        ),
    ] {
        if expected != actual {
            return Err(binding_changed(request, field, expected, actual));
        }
    }
    Ok(())
}

fn check_lease_grant<'a>(
    request: &BackendSpawnRequest,
    grant: &'a LeaseResult,
) -> Result<&'a InstallationLease, PlatformError> {
    if grant.status != LeaseStatus::Granted {
        return Err(binding_changed(
            request,
            "grant.status",
            "Granted",
            format!("{:?}", grant.status),
        ));
    }
    check_scope(request, "grant.scope", &request.scope, &grant.scope)?;
    let expected = &request.lease;
    let actual = grant
        .lease
        .as_ref()
        .ok_or_else(|| binding_changed(request, "grant.lease", "present", "missing"))?;
    check_scope(request, "grant.lease.scope", &expected.scope, &actual.scope)?;
    macro_rules! check_lease_fields {
        ($($field:ident),+ $(,)?) => {
            $(
                if expected.$field != actual.$field {
                    return Err(binding_changed(
                        request,
                        concat!("grant.lease.", stringify!($field)),
                        expected.$field.to_string(),
                        actual.$field.to_string(),
                    ));
                }
            )+
        };
    }
    check_lease_fields!(
        interface_revision,
        schema_version,
        request_id,
        reason_code,
        lease_id,
        runtime_id,
        install_id,
        version_identity_ref,
        owner_identity,
        owner_epoch,
        fencing_revision,
        operation_id,
    );
    if actual.purpose != LeasePurpose::RunUse {
        return Err(binding_changed(
            request,
            "grant.lease.purpose",
            "RunUse",
            format!("{:?}", actual.purpose),
        ));
    }
    if expected.purpose != actual.purpose {
        return Err(binding_changed(
            request,
            "grant.lease.purpose",
            format!("{:?}", expected.purpose),
            "RunUse",
        ));
    }
    if expected.expires_at_utc != actual.expires_at_utc {
        return Err(binding_changed(
            request,
            "grant.lease.expires_at_utc",
            format!("{:?}", expected.expires_at_utc),
            format!("{:?}", actual.expires_at_utc),
        ));
    }
    Ok(actual)
}

fn boundary(
    request: &BackendSpawnRequest,
    process: &dyn ProcessPort,
    started: Instant,
) -> Result<BackendSpawnRequest, PlatformError> {
    let mut current = request.clone();
    current.deadline.remaining_ms = request
        .deadline
        .remaining_ms
        .saturating_sub(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
    if current.deadline.remaining_ms == 0
        || (matches!(
            request.deadline.clock_evidence,
            ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
        ) && request
            .deadline
            .absolute_not_after_utc
            .is_some_and(|d| super::wall_now() >= d))
    {
        return Err(error(
            request,
            PlatformErrorClass::Deadline,
            "linux_launch_deadline",
            "linux_revalidate",
        ));
    }
    match process.cancellation_requested(&request.cancel_ref) {
        Ok(false) => Ok(current),
        Ok(true) => Err(error(
            request,
            PlatformErrorClass::Cancelled,
            "linux_launch_cancelled",
            "linux_revalidate",
        )),
        Err(_) => Err(error(
            request,
            PlatformErrorClass::Unconfirmed,
            "linux_launch_input_unconfirmed",
            "linux_revalidate",
        )),
    }
}

fn safe_absolute(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains('\0')
        && !path.split('/').any(|part| part == "." || part == "..")
}

pub fn runtime_argv(
    executable: &LinuxExecutableValues,
    profile: &LinuxProfileValues,
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
) -> Result<(String, Vec<String>), PlatformErrorClass> {
    runtime_argv_with_session(executable, profile, model, effort, None, false)
}

pub fn runtime_argv_with_session(
    executable: &LinuxExecutableValues,
    profile: &LinuxProfileValues,
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
    session_id: Option<&str>,
    compact: bool,
) -> Result<(String, Vec<String>), PlatformErrorClass> {
    use wefton_contracts::runtime_start::linux_argv;
    let host = executable
        .bubblewrap_host_executable
        .to_str()
        .ok_or(PlatformErrorClass::InvalidInput)?;
    if host.is_empty() {
        return Err(PlatformErrorClass::MissingComponent);
    }
    if !safe_absolute(host) {
        return Err(PlatformErrorClass::PolicyDenied);
    }
    let guest = executable
        .runtime_guest_executable
        .to_str()
        .ok_or(PlatformErrorClass::InvalidInput)?;
    if !safe_absolute(guest) {
        return Err(PlatformErrorClass::PolicyDenied);
    }
    // A choice that cannot be passed to the program fails closed before
    // the spawn, never silently reinterpreted.
    if model.is_some_and(|model| model.contains('\0'))
        || effort.is_some_and(|effort| effort.contains('\0'))
    {
        return Err(PlatformErrorClass::InvalidInput);
    }
    if guest == "/opt/wefton/antigravity" {
        if profile.executable_ref != "install:antigravity"
            || profile.profile_revision_ref != "native-catalog:google.agy:one-shot"
            || profile.argv_template != linux_argv("google.agy")
        {
            return Err(PlatformErrorClass::PolicyDenied);
        }
        // The CLI takes the prompt as the trailing print operand, not on
        // stdin: read one prompt from the retained stdin handover and exec
        // the print command with it appended after --print. The choice
        // flags carry the pair the one start core chose.
        let mut argv = vec![
            "/bin/sh".into(),
            "-ec".into(),
            "prompt=$(cat); exec \"$@\" \"$prompt\"".into(),
            "wefton-antigravity".into(),
            guest.to_owned(),
        ];
        argv.extend(wefton_transports::antigravity::argv_for(model, effort));
        return Ok((host.to_owned(), argv));
    }
    if guest == "/opt/wefton/muse"
        && profile.executable_ref == "install:muse"
        && profile.profile_revision_ref == "native-catalog:meta.muse:one-shot"
        && profile.argv_template == linux_argv("meta.muse")
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT_MUSE_PROMPT: AtomicUsize = AtomicUsize::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let prompt_path = format!(
            "/tmp/wefton-muse-prompt-{}-{stamp}-{}",
            std::process::id(),
            NEXT_MUSE_PROMPT.fetch_add(1, Ordering::Relaxed)
        );
        let mut argv = vec![
            "/bin/sh".into(),
            "-ec".into(),
            format!(
                "umask 077; /usr/bin/cat > {prompt_path}; test -s {prompt_path}; \
                 set +e; \"$@\"; code=$?; rm -f {prompt_path}; exit $code"
            ),
            "wefton-muse".into(),
            guest.to_owned(),
        ];
        // The choice flags carry the pair the one start core chose, as
        // `muse exec` takes it. An unnamed model or effort omits its flag.
        if let Some(sid) = session_id
            && !wefton_transports::meta_muse::is_valid_session_uuid(sid)
        {
            return Err(PlatformErrorClass::InvalidInput);
        }
        argv.extend(wefton_transports::meta_muse::linux_args_with_session(
            &prompt_path,
            model,
            effort,
            session_id,
            compact,
        ));
        return Ok((host.to_owned(), argv));
    }
    if guest == "/opt/wefton/pi/pi"
        && profile.executable_ref == "install:pi"
        && profile.profile_revision_ref == "native-catalog:pi.pi:one-shot"
        && profile.argv_template == linux_argv("pi.pi")
    {
        // The sandbox has no network: pi reaches its provider only through
        // the wefton helper running as the turn's relay forwarder. A shell
        // reads the one prompt from the retained stdin handover and appends
        // it after `--`, so a prompt starting with `-` stays data. Every
        // other argument is fixed here, before the turn: the prompt is the
        // only per-turn value the sandbox ever sees, and the key never
        // crosses, not even as a fixed string (it stands in the turn's
        // config file, which the host writes and scrubs).
        let helper = super::self_executable::self_executable()
            .map_err(|_| PlatformErrorClass::MissingComponent)?
            .to_str()
            .ok_or(PlatformErrorClass::InvalidInput)?
            .to_owned();
        let socket = profile
            .state_destination
            .join(wefton_transports::pi_pi::RELAY_SOCKET_NAME)
            .to_str()
            .ok_or(PlatformErrorClass::InvalidInput)?
            .to_owned();
        let mut argv = vec![
            "/bin/sh".into(),
            "-ec".into(),
            "prompt=$(cat); exec \"$@\" -- \"$prompt\"".into(),
            "wefton-pi".into(),
            helper,
            "--wefton-relay-forward".into(),
            socket,
            wefton_transports::pi_pi::PI_RELAY_PORT.to_string(),
            "--".into(),
            guest.to_owned(),
        ];
        argv.extend(wefton_transports::pi_pi::linux_args());
        return Ok((host.to_owned(), argv));
    }
    if guest == "/opt/wefton/acp"
        && profile.profile_revision_ref.starts_with("native-catalog:")
        && profile.profile_revision_ref.ends_with(":acp")
    {
        let mut argv = vec![guest.to_owned()];
        argv.extend(profile.argv_template.iter().cloned());
        return Ok((host.to_owned(), argv));
    }
    if profile.argv_template != linux_argv("openai.codex") {
        return Err(PlatformErrorClass::Unsupported);
    }
    let mut argv = vec![guest.to_string()];
    argv.extend(profile.argv_template.iter().cloned());
    Ok((host.to_string(), argv))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostMask {
    pub path: std::path::PathBuf,
    pub directory: bool,
    /// Not a mask: this file or folder is put back at `path`, read-only.
    pub from: Option<std::path::PathBuf>,
}

impl HostMask {
    /// The host view entry, or `None` when there is nothing on this host to
    /// cover or to put back.
    pub fn host_view_entry(
        &self,
        path: &str,
    ) -> Option<wefton_contracts::isolation_plan::MountPlanEntry> {
        use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry};
        let (source, access) = match &self.from {
            Some(from) if from.exists() => (from.to_str()?.to_owned(), MountAccess::ReadOnly),
            None if self.path.exists() => (
                String::new(),
                if self.directory {
                    MountAccess::MaskDirectory
                } else {
                    MountAccess::MaskFile
                },
            ),
            _ => return None,
        };
        Some(MountPlanEntry {
            source,
            target: format!("/host{path}"),
            access,
            alias: None,
        })
    }
}

pub type HostMaskPlanner = dyn Fn(&BackendSpawnRequest) -> Result<Vec<HostMask>, wefton_foundation::core_error::WeftonError>
    + Send
    + Sync;

#[derive(Clone, Copy)]
pub(crate) enum HostMasks<'a> {
    Static(&'a [HostMask]),
    Deferred(&'a HostMaskPlanner),
}

fn host_mask_error(
    request: &BackendSpawnRequest,
    cause: wefton_foundation::core_error::WeftonError,
) -> PlatformError {
    let reason = cause.details.get("reason").and_then(|value| match value {
        JsonValue::String(reason) if reason.starts_with("red_list_") => Some(reason.as_str()),
        _ => None,
    });
    let mut denied = error(
        request,
        PlatformErrorClass::PolicyDenied,
        reason.unwrap_or(&request.reason_code),
        "spawn",
    );
    if reason.is_some() {
        denied.message_args = cause.details;
    }
    denied
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn launcher_mounts(
    workspace: &std::path::Path,
    masks: Option<&[wefton_contracts::isolation_plan::MountPlanEntry]>,
    helper: &std::path::Path,
    writable: bool,
    binds: &[&LinuxBind],
    guest_cwd: &std::path::Path,
    data_root: Option<&std::path::Path>,
    growing_data: &std::path::Path,
    runtime_id: Option<&str>,
    isolated_network: bool,
) -> Result<Vec<String>, ()> {
    let host_view = masks.map(|m| super::bwrap_launch::HostView::new(m, data_root, growing_data));
    super::bwrap_launch::scoped_mounts_with_network(
        workspace,
        host_view,
        helper,
        writable,
        binds,
        guest_cwd,
        runtime_id,
        isolated_network,
    )
    .map_err(|_| ())
}
#[cfg(not(target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
fn launcher_mounts(
    _: &std::path::Path,
    _: Option<&[wefton_contracts::isolation_plan::MountPlanEntry]>,
    _: &std::path::Path,
    _: bool,
    _: &[&LinuxBind],
    _: &std::path::Path,
    _: Option<&std::path::Path>,
    _: &std::path::Path,
    _: Option<&str>,
    _: bool,
) -> Result<Vec<String>, ()> {
    Ok(Vec::new())
}

/// When the writable folder is a repository of the user's own (not a copy inside a data
/// folder, whose settings the host never obeys), its git settings, hooks and attributes
/// stay read-only. The git folder is its own mount so that it cannot be renamed away.
fn own_repository_mounts(
    host: &std::path::Path,
    guest: &std::path::Path,
) -> std::io::Result<Vec<String>> {
    let git = host.join(".git");
    if wefton_foundation::data_folder::in_data_folder(host) {
        return Ok(Vec::new());
    }
    let Ok(kind) = git.symlink_metadata() else {
        return Ok(Vec::new());
    };
    let (Some(host_text), Some(guest_text)) = (host.to_str(), guest.to_str()) else {
        // Arguments are text here. The launch goes on, and says what is not in place.
        wefton_foundation::eprintln_clean!(
            "wefton: your repository's git settings are not protected from this agent: its path \
             is not Unicode / 路徑不是 Unicode，無法保護你的儲存庫 git 設定"
        );
        return Ok(Vec::new());
    };
    let mut places = vec![host_text];
    if guest_text != host_text {
        places.push(guest_text);
    }
    let own = format!("{host_text}/.git");
    let mut mounts = Vec::new();
    if kind.is_file() {
        // A linked worktree: the file that says where its git folder is cannot be changed.
        for dest in places {
            mounts.extend(["--ro-bind".into(), own.clone(), format!("{dest}/.git")]);
        }
        return Ok(mounts);
    }
    // Made now when absent, so that the agent cannot be the one who creates them.
    for dir in ["hooks", "info", "modules"] {
        std::fs::create_dir_all(git.join(dir))?;
    }
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(git.join("config.worktree"))?;
    for dest in places {
        mounts.extend(["--bind".into(), own.clone(), format!("{dest}/.git")]);
        for name in ["config", "hooks", "info", "config.worktree", "modules"] {
            if git.join(name).exists() {
                mounts.extend([
                    "--ro-bind".into(),
                    format!("{own}/{name}"),
                    format!("{dest}/.git/{name}"),
                ]);
            }
        }
    }
    Ok(mounts)
}

/// Judge the project folder and add what is hidden to the view's plans. A link that leads
/// anywhere but into the project stops the start. Returns the files that become unseen.
#[cfg(target_os = "linux")]
fn hide_project(
    request: &BackendSpawnRequest,
    work: &std::path::Path,
    plans: &mut Vec<wefton_contracts::isolation_plan::MountPlanEntry>,
) -> Result<Vec<String>, PlatformError> {
    use super::project_view;
    use wefton_contracts::isolation_plan::MountAccess;
    let refused = |code: &str, path: &str| {
        let text = wefton_contracts::project_autorun::refusal_text(code, Some(path), work.to_str());
        wefton_foundation::eprintln_clean!("wefton: {}", text.unwrap_or_default());
        let class = PlatformErrorClass::PolicyDenied;
        let mut denied = error(request, class, code, "linux_authorization");
        let path = JsonValue::String(path.into());
        denied.message_args.insert("path".into(), path);
        let folder = JsonValue::String(work.to_string_lossy().into_owned());
        denied.message_args.insert("folder".into(), folder);
        denied
    };
    let found = project_view::hidden(work).map_err(|refusal| {
        let (code, path) = refusal.code();
        refused(code, path)
    })?;
    if let Some(path) = project_view::drive_refusal(work, &found) {
        return Err(refused(
            wefton_contracts::project_autorun::REFUSED_DRIVE,
            path,
        ));
    }
    for hidden in &found {
        let path = work.join(&hidden.path);
        let Some(mut entry) = path.to_str().and_then(|text| {
            HostMask {
                path: path.clone(),
                directory: hidden.folder,
                from: None,
            }
            .host_view_entry(text)
        }) else {
            // A name the sandbox arguments cannot carry: nothing may be left in sight.
            return Err(error(
                request,
                PlatformErrorClass::PolicyDenied,
                "linux_launch_input_denied",
                "linux_authorization",
            ));
        };
        let covered = plans.iter().any(|plan| {
            plan.target == entry.target
                || plan.access == MountAccess::MaskDirectory
                    && entry
                        .target
                        .strip_prefix(&plan.target)
                        .is_some_and(|rest| rest.starts_with('/'))
        });
        if !covered {
            entry.alias = Some(super::bwrap_launch::PROJECT_MASK.to_owned());
            plans.push(entry);
        }
    }
    let project = request.scope.project_id.as_deref();
    if let Some(notice) = project_view::notice_once(
        std::path::Path::new(&request.scope.data_dir_identity),
        project.unwrap_or_else(|| work.to_str().unwrap_or_default()),
        &found,
    ) {
        wefton_foundation::eprintln_clean!("{notice}");
    }
    Ok(found.into_iter().flat_map(|hidden| hidden.files).collect())
}

/// Keep the agent's git from seeing hidden files as changed, for as long as the sandbox runs.
#[cfg(target_os = "linux")]
fn mark_hidden(
    request: &BackendSpawnRequest,
    work: &std::path::Path,
    files: &[String],
) -> Option<Box<dyn std::any::Any + Send>> {
    let data = std::path::Path::new(&request.scope.data_dir_identity);
    super::seat_marks::take_back_lost(data);
    if files.is_empty() {
        return None;
    }
    let files = files.iter().map(String::as_str).collect();
    match super::seat_marks::SeatMarks::set(data, work, &files) {
        Ok(marks) => Some(Box::new(marks)),
        // The files stay hidden and the report still refuses a change of them.
        Err(error) => {
            wefton_foundation::eprintln_clean!(
                "wefton: hidden tracked files may look changed to the agent's git ({error}) / 代理的 git 可能把隱藏檔案看成已變更（{error}）"
            );
            None
        }
    }
}

fn work_writable(access: &str) -> bool {
    access == "rw"
}

/// The turn's approved skills, read-only: at one place for every runtime, and
/// in the folder of the seat's own home that this program reads by itself.
/// Mounted also when there are none, so that nothing else can lie there.
#[cfg(target_os = "linux")]
fn seat_skill_mounts(
    data: &std::path::Path,
    agent: &str,
    runtime: &str,
    seat_home: Option<&std::path::Path>,
) -> std::io::Result<Vec<String>> {
    use wefton_contracts::seat_skills;
    let Some(source) = seat_skills::host_dir(data, agent).filter(|source| source.is_dir()) else {
        return Ok(Vec::new());
    };
    let mut places = vec![std::path::PathBuf::from(seat_skills::GUEST_DIR)];
    if let Some((folder, home)) = seat_skills::program_folder(runtime).zip(seat_home) {
        places.push(home.join(folder));
    }
    let text = |path: &std::path::Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))
    };
    let mut args = Vec::new();
    for place in places {
        args.extend(["--ro-bind".to_owned(), text(&source)?, text(&place)?]);
    }
    // The other approved folders are for explicit reads only. Keep them
    // outside every runtime's skill scan, including pi's --skill directory.
    let other = seat_skills::other_dir(&source);
    if other.is_dir() {
        args.extend([
            "--ro-bind".into(),
            text(&other)?,
            seat_skills::OTHER_GUEST_DIR.into(),
        ]);
    }
    if runtime == "google.agy" && std::fs::read_dir(&source)?.next().transpose()?.is_some() {
        let workspace = seat_skills::AGY_WORKSPACE;
        args.extend([
            "--tmpfs".into(),
            workspace.into(),
            "--dir".into(),
            format!("{workspace}/.agents"),
            "--ro-bind".into(),
            text(&source)?,
            format!("{workspace}/.agents/skills"),
            "--remount-ro".into(),
            workspace.into(),
        ]);
    }
    Ok(args)
}

pub(crate) struct LaunchArgv {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    table: super::launch_table::Launch,
    runtime: Vec<String>,
    desktop: super::desktop_launch::DesktopDecision,
    command: ProcessSpawnRequest,
    pub(crate) mounts: Vec<String>,
    #[cfg(target_os = "linux")]
    rust: Option<super::linux_rust_toolchain::RustToolchain>,
    #[cfg(target_os = "linux")]
    target_control: Option<super::linux_rust_toolchain::TargetControl>,
    data_root: Option<std::path::PathBuf>,
    /// What must live exactly as long as the sandbox: the marks on hidden files.
    pub(crate) held: Option<Box<dyn std::any::Any + Send>>,
    copy_hold: super::home_view::CopyHold,
}

fn prune_runtime_tools(
    argv: &mut Vec<String>,
    runtime: &str,
    role: &str,
    read_only: bool,
    enabled: bool,
) {
    if runtime == "pi.pi" {
        use wefton_transports::pi_pi::{PI_READ_TOOLS, TOOLS};
        let tools = match (enabled, role) {
            // Keep bash for wefton's outline, review checks and dispatcher
            // rules.md. Exact lists replace Pi's defaults and config.
            (true, "reviewer") if !read_only => None,
            (true, "reviewer" | "researcher") => Some("read,bash,grep,find,ls"),
            (true, "dispatcher") => Some("bash"),
            _ if read_only => Some(PI_READ_TOOLS),
            _ => None,
        };
        if let Some(tools) = tools
            && let Some(arg) = argv.iter_mut().find(|arg| *arg == TOOLS)
        {
            *arg = tools.to_owned();
        }
    }
    if enabled && read_only && runtime == "meta.muse" && matches!(role, "reviewer" | "researcher") {
        // muse exec --help lists this flag for non-shell workspace writes.
        argv.push("--disable-write".into());
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn argv(
    request: &BackendSpawnRequest,
    executable: &LinuxExecutableValues,
    profile: &LinuxProfileValues,
    authorized: &LinuxAuthorizedValues,
    role_tool_pruning: bool,
    masks: Option<&[HostMask]>,
    resource: Option<&LinuxResourceMount>,
    worker_cli: Option<&super::worker_cli_mount::WorkerCliMount>,
    #[cfg(target_os = "linux")] code_index: Option<&super::code_index_mount::CodeIndexMount>,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] cancelled: &dyn Fn() -> bool,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] turn_memory_mb: u64,
) -> Result<LaunchArgv, PlatformError> {
    let invalid = || {
        error(
            request,
            PlatformErrorClass::InvalidInput,
            "linux_launch_input_invalid",
            "linux_executable",
        )
    };
    let denied = || {
        error(
            request,
            PlatformErrorClass::PolicyDenied,
            "linux_launch_input_denied",
            "linux_executable",
        )
    };
    let review_copy = matches!((request.policy.approved_root_identities.as_slice(), request.policy.review_roots.as_slice()), ([root], [copy, scratch]) if root == copy && copy != scratch && std::path::Path::new(copy).is_absolute() && std::path::Path::new(scratch).is_absolute());
    let reviewer_workspace = request.policy.role == "reviewer" && review_copy;
    if !matches!(
        (
            request.policy.role.as_str(),
            request.policy.work_access.as_str()
        ),
        ("worker" | "engineer", "rw" | "ro")
            | (
                "reviewer" | "researcher" | "dispatcher" | "integrator",
                "ro"
            )
    ) && !(reviewer_workspace && request.policy.work_access == "rw")
    {
        return Err(denied());
    }
    let (host, mut runtime) = runtime_argv_with_session(
        executable,
        profile,
        request.model.as_ref(),
        request.effort.as_deref(),
        request.session_id.as_deref(),
        request.compact,
    )
    .map_err(|class| match class {
        PlatformErrorClass::InvalidInput => invalid(),
        PlatformErrorClass::MissingComponent => error(
            request,
            PlatformErrorClass::MissingComponent,
            "linux_launch_component_missing",
            "linux_executable",
        ),
        PlatformErrorClass::Unsupported => error(
            request,
            PlatformErrorClass::Unsupported,
            "linux_launch_input_unavailable",
            "linux_profile",
        ),
        _ => denied(),
    })?;
    if request.mode == "one-shot" {
        prune_runtime_tools(
            &mut runtime,
            &request.runtime_id,
            &request.policy.role,
            request.policy.work_access == "ro",
            role_tool_pruning,
        );
    }
    if executable
        .installation_mounts
        .iter()
        .any(|bind| matches!(bind.access, LinuxMountAccess::ReadWrite))
    {
        return Err(denied());
    }
    let data_root = masks
        .unwrap_or_default()
        .iter()
        .find(|mask| {
            mask.directory && mask.path == std::path::Path::new(&request.scope.data_dir_identity)
        })
        .map(|mask| mask.path.as_path());
    let plans = masks
        .map(|masks| {
            masks
                .iter()
                .filter(|mask| Some(mask.path.as_path()) != data_root)
                .map(|mask| {
                    let path = mask.path.to_str().ok_or_else(invalid)?;
                    if !safe_absolute(path) || path == "/" {
                        return Err(denied());
                    }
                    Ok(mask.host_view_entry(path))
                })
                .collect::<Result<Vec<_>, PlatformError>>()
                .map(|entries| entries.into_iter().flatten().collect::<Vec<_>>())
        })
        .transpose()?;
    // Review assignments already projected their base instructions before
    // any guest had the copy. Its later contents belong to that sandbox.
    #[cfg(target_os = "linux")]
    let mut plans = plans;
    #[cfg(target_os = "linux")]
    let project = match &mut plans {
        Some(plans) if !reviewer_workspace => hide_project(request, &authorized.host_cwd, plans)?,
        _ => Vec::new(),
    };
    let installed = &executable.installation_mounts;
    let binds: Vec<_> = installed.iter().chain(&authorized.mounts).collect();
    if let Some(root) = data_root
        && matches!(request.policy.role.as_str(), "worker" | "engineer")
    {
        for bind in &authorized.mounts {
            #[cfg(target_os = "linux")]
            // The sandbox projects only declared read-only Antigravity files
            // under the selected seat home. Never grant the holder directory.
            if super::bwrap_launch::login::read_only_store_bind(request, root, bind)
                || (matches!(bind.access, LinuxMountAccess::ReadOnly)
                    && super::bwrap_launch::login::is_declared_for_data(
                        bind,
                        &request.runtime_id,
                        root,
                        &profile.state_destination,
                    ))
            {
                continue;
            }
            if bind.source.starts_with(root)
                && bind.source != std::path::Path::new(&authorized.state_identity)
            {
                return Err(error(
                    request,
                    PlatformErrorClass::PolicyDenied,
                    "worker_data_bind_denied",
                    "linux_authorization",
                ));
            }
        }
    }
    for bind in &binds {
        let source = bind.source.to_str().ok_or_else(invalid)?;
        let destination = bind.destination.to_str().ok_or_else(invalid)?;
        if !safe_absolute(source) || !safe_absolute(destination) {
            return Err(denied());
        }
    }
    let cwd = authorized.runtime_cwd.to_str().ok_or_else(invalid)?;
    let work = authorized.host_cwd.to_str().ok_or_else(invalid)?;
    if !safe_absolute(cwd) || !safe_absolute(work) {
        return Err(denied());
    }
    let helper = super::self_executable::self_executable().map_err(|_| {
        error(
            request,
            PlatformErrorClass::InvalidInput,
            "wefton_upgraded_restart_required",
            "linux_executable",
        )
    })?;
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut table = super::launch_table::Launch::linux_agent(&request.policy.role);
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut mounts = launcher_mounts(
        &authorized.host_cwd,
        plans.as_deref(),
        &helper,
        work_writable(&request.policy.work_access),
        &binds,
        &authorized.runtime_cwd,
        data_root,
        std::path::Path::new(&request.scope.data_dir_identity),
        Some(request.runtime_id.as_str()),
        // Only `full` shares the host network. Any other policy launches in
        // an empty network namespace, which must not get a host socket that
        // reaches the network by path either.
        request.policy.network.mode != NetworkMode::Full,
    )
    .map_err(|_| denied())?;
    if work_writable(&request.policy.work_access) && !reviewer_workspace {
        mounts.extend(
            own_repository_mounts(&authorized.host_cwd, &authorized.runtime_cwd)
                .map_err(|_| denied())?,
        );
    }
    #[cfg(target_os = "linux")]
    let held = mark_hidden(request, &authorized.host_cwd, &project);
    #[cfg(not(target_os = "linux"))]
    let held = None;
    #[cfg(target_os = "linux")]
    if let Some(worker_cli) = worker_cli {
        table
            .mount_channel(worker_cli, &mut mounts, &authorized.host_cwd, &binds)
            .map_err(|_| {
                error(
                    request,
                    PlatformErrorClass::PolicyDenied,
                    "worker_task_unavailable",
                    "linux_authorization",
                )
            })?;
    }
    #[cfg(target_os = "linux")]
    mounts.extend([
        "--tmpfs".to_owned(),
        super::bwrap_launch::TURN_ROOT.to_owned(),
    ]);
    #[cfg(target_os = "linux")]
    if let Some(resource) = resource {
        super::resource_mount::append(
            &mut mounts,
            resource,
            &authorized.host_cwd,
            &authorized.runtime_cwd,
            std::path::Path::new(&request.scope.data_dir_identity),
            &binds,
        )
        .map_err(|_| denied())?;
    }
    #[cfg(target_os = "linux")]
    if let Some(code_index) = code_index {
        if !super::code_index_mount::verified_scope(
            code_index,
            &request.work.project_id,
            &request.policy.role,
            &request.work.agent_id,
        ) {
            return Err(denied());
        }
        super::code_index_mount::append(
            &mut mounts,
            code_index,
            &authorized.host_cwd,
            &authorized.runtime_cwd,
            std::path::Path::new(&request.scope.data_dir_identity),
            &binds,
        )
        .map_err(|_| denied())?;
    }
    #[cfg(target_os = "linux")]
    let rust = (matches!(
        request.policy.role.as_str(),
        "worker" | "engineer" | "reviewer"
    ) && authorized
        .host_cwd
        .join("Cargo.toml")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file()))
    .then(super::linux_rust_toolchain::RustToolchain::installed)
    .flatten()
    .and_then(|toolchain| {
        toolchain.project(
            &authorized.host_cwd,
            Some(std::path::Path::new(&request.scope.data_dir_identity)),
            masks
                .unwrap_or_default()
                .iter()
                .filter(|mask| mask.from.is_none())
                .map(|mask| (mask.path.as_path(), mask.directory)),
        )
    });
    #[cfg(target_os = "linux")]
    let rust = rust
        .map(|mut toolchain| {
            if matches!(request.policy.role.as_str(), "worker" | "engineer") {
                let data = data_root.ok_or_else(denied)?;
                if request.scope.project_id.as_deref() != Some(request.work.project_id.as_str()) {
                    return Err(denied());
                }
                let deadline = Instant::now()
                    + std::time::Duration::from_millis(request.deadline.remaining_ms);
                if let Err(cause) = toolchain.prepare_target(
                    data,
                    &request.work.project_id,
                    &authorized.host_cwd,
                    deadline,
                    cancelled,
                ) {
                    let (class, reason, phase) = target_preparation_outcome(&cause, deadline);
                    if reason != "linux_toolchain_target_denied" || Instant::now() >= deadline {
                        let mut denial = error(request, class, reason, phase);
                        attach_denial_cause(&mut denial, reason, &cause);
                        return Err(denial);
                    }
                    // The target remains unset. The existing private scratch
                    // mount then supplies CARGO_TARGET_DIR for this launch.
                    if cause.kind() == std::io::ErrorKind::TimedOut {
                        wefton_foundation::eprintln_clean!(
                            "kept build folder unavailable after waiting up to {} s. Using private build scratch.",
                            wefton_host_state::cargo_targets::TURN_SLOT_WAIT.as_secs(),
                        );
                    } else {
                        wefton_foundation::eprintln_clean!(
                            "kept build folder unavailable ({}). Using private build scratch.",
                            cause.kind(),
                        );
                    }
                }
            }
            Ok(toolchain)
        })
        .transpose()?
        .map(|toolchain| {
            use super::linux_rust_toolchain::RustToolchain;
            let private = matches!(request.policy.role.as_str(), "worker" | "engineer")
                && toolchain.target().is_none();
            let scratch = if private {
                RustToolchain::with_private_build_scratch
            } else {
                RustToolchain::with_scratch
            };
            scratch(
                toolchain,
                std::path::Path::new(&request.scope.data_dir_identity),
                &request.work.project_id,
                &request.work.agent_id,
            )
            .map_err(|_| denied())
        })
        .transpose()?;
    #[cfg(target_os = "linux")]
    let target_control = if let Some(toolchain) = &rust {
        let control = toolchain.target_control().map_err(|_| denied())?;
        toolchain.append_mounts(&mut mounts).map_err(|_| denied())?;
        if let (Some(target), Some(control)) = (toolchain.target(), &control) {
            super::linux_rust_toolchain::RustToolchain::append_target_mount(
                &mut mounts,
                target.path(),
                control.0.target,
            )
            .map_err(|_| denied())?;
        }
        control
    } else {
        None
    };
    // Desktop mounts come last, exactly as the predictor appends them: the
    // plan reads only the launch record, the role and access, the network
    // posture, and the helper path, so both sides agree byte for byte. The
    // host view follows the mask list, identically predicted. The decision
    // is recorded after the spawn, once the session tree (and its cgroup)
    // exists.
    let desktop = super::desktop_launch::plan_for(
        std::path::Path::new(&request.scope.data_dir_identity),
        request.policy.role.as_str(),
        request.policy.work_access.as_str(),
        request.policy.network.mode != NetworkMode::Full,
        &helper,
    );
    super::desktop_launch::append_mounts(&mut mounts, desktop.plan);
    // LibreOffice's config lands inside the /etc span (before its seal),
    // desktop turns only; every other plan inserts nothing.
    super::desktop_launch::insert_libreoffice_mounts(&mut mounts, desktop.plan);
    let mut argv = vec!["--clearenv".into(), "--chdir".into(), cwd.into()];
    for (name, value) in &authorized.runtime_environment {
        argv.extend(["--setenv".into(), name.clone(), value.clone()]);
    }
    // After the caller's environment, so the preset display wins over any
    // DISPLAY the caller carried: while the turn's display is up, every
    // plain command of the turn lands on it.
    super::desktop_launch::append_env(&mut argv, desktop.plan);
    // The launched agent's role rides into the sandbox as an
    // informative hint only. It shapes help and the offered tool list,
    // and grants nothing.
    argv.extend([
        "--setenv".into(),
        "WEFTON_AGENT_PROFILE".to_owned(),
        request.policy.role.clone(),
    ]);
    // One harmless switch keeps ordinary Python tools from writing
    // `__pycache__` into the person's project during a test run, so a
    // leftover of the run never reads as unfinished work at report time.
    argv.extend([
        "--setenv".into(),
        "PYTHONDONTWRITEBYTECODE".to_owned(),
        "1".to_owned(),
    ]);
    #[cfg(target_os = "linux")]
    if let Some(code_index) = code_index {
        argv.extend([
            "--setenv".into(),
            super::code_index_mount::INDEX_DIR_ENV.into(),
            super::code_index_mount::INDEX_MOUNT_DIR.into(),
            "--setenv".into(),
            super::code_index_mount::INDEX_REPO_ENV.into(),
            code_index.repo_id.clone(),
        ]);
        if let Some(ov) = &code_index.overlay {
            argv.extend([
                "--setenv".into(),
                super::code_index_mount::INDEX_SPACE_ENV.into(),
                ov.space_id.clone(),
            ]);
        }
    }
    let path = if resource.is_some() {
        format!(
            "{}:{CODEX_GUEST_PATH}",
            wefton_execution_ports::resource_grant::BROKER_CLI_DIR
        )
    } else {
        CODEX_GUEST_PATH.into()
    };
    let path = if worker_cli.is_some() {
        format!("{}:{path}", super::worker_cli_mount::BIN_DIR)
    } else {
        path
    };
    #[cfg(target_os = "linux")]
    let path = if let Some(toolchain) = &rust {
        super::linux_rust_toolchain::RustToolchain::append_env(&mut argv);
        // A reviewer builds with the same parallelism as a worker: no
        // per-role job cap rides into the sandbox.
        path.replacen(SYSTEM_GUEST_PATH, &toolchain.path(SYSTEM_GUEST_PATH), 1)
    } else {
        path
    };
    // Home tools of this project, from wefton's own judged copies: the same
    // for a worker, a reviewer, a researcher and an integrator, none for the
    // dispatcher. The mounts and the PATH come from the one function, the
    // PATH composed there, once — a tool of the home never hides one of
    // wefton. The workspace itself is excluded from the openings: its files
    // are already at the cwd.
    #[cfg(target_os = "linux")]
    let home_tools = {
        let opened: Vec<std::path::PathBuf> = masks
            .unwrap_or_default()
            .iter()
            .filter(|mask| mask.from.is_some())
            .map(|mask| mask.path.clone())
            .filter(|path| !path.starts_with(&authorized.host_cwd))
            .collect();
        std::env::home_dir().map(|home| {
            super::home_view::tools_for_launch(
                &request.policy.role,
                super::home_view::PlanMode::Turn,
                &home,
                std::slice::from_ref(&authorized.host_cwd),
                &[],
                &opened,
                std::path::Path::new(&request.scope.data_dir_identity),
                &path,
            )
        })
    };
    #[cfg(target_os = "linux")]
    if let Some(tools) = &home_tools {
        mounts.extend(tools.args.iter().cloned());
    }
    // The holds on the mounted row copies travel with the launch into its
    // guards, until the sandbox ends.
    #[cfg(target_os = "linux")]
    let (path, copy_hold) = home_tools
        .map(|tools| (tools.path, tools.hold))
        .unwrap_or((path, super::home_view::CopyHold::empty()));
    #[cfg(not(target_os = "linux"))]
    let copy_hold = super::home_view::CopyHold::empty();
    #[cfg(target_os = "linux")]
    {
        let skill_mounts = seat_skill_mounts(
            std::path::Path::new(&request.scope.data_dir_identity),
            &request.work.agent_id,
            &request.runtime_id,
            // The seat's own home is its state folder, the first mount.
            authorized
                .mounts
                .first()
                .filter(|bind| bind.source_identity == authorized.state_identity)
                .map(|bind| bind.destination.as_path()),
        )
        .map_err(|_| denied())?;
        if request.runtime_id == "google.agy"
            && skill_mounts
                .windows(2)
                .any(|pair| pair == ["--tmpfs", wefton_contracts::seat_skills::AGY_WORKSPACE])
        {
            // Before `--print`: the shell wrapper appends the brief as the
            // last word, and it must stay the value of `--print`.
            let at = runtime
                .iter()
                .rposition(|arg| arg == "--print")
                .ok_or_else(denied)?;
            runtime.splice(
                at..at,
                [
                    "--add-dir".into(),
                    wefton_contracts::seat_skills::AGY_WORKSPACE.into(),
                ],
            );
        }
        mounts.extend(skill_mounts);
    }
    argv.extend(["--setenv".into(), "PATH".into(), path]);
    // Every agent starts below the turn supervisor: the guest command is
    // the launcher's helper with the launcher-made turn arguments (turn
    // folder, worker memory budget, worker idle time), then the agent.
    // Never environment: the agent's children can see and set their own.
    // The turn folder is a fixed path on a memory folder of its own, so the
    // supervisor and every browser call agree without trusting input, and a
    // killed turn takes it along. `/tmp` and `TMPDIR` can be folders of the
    // host (a review's scratch is): a door left there refused the next launch
    // of the same reviewer.
    #[cfg(target_os = "linux")]
    let runtime = {
        let turn = super::bwrap_launch::TurnOpts::new(
            format!(
                "{}/{}",
                super::bwrap_launch::TURN_ROOT,
                super::bwrap_launch::TURN_DIR_NAME
            ),
            turn_memory_mb,
            super::bwrap_launch::TURN_IDLE_SECS,
        );
        super::bwrap_launch::supervised_guest_argv(
            &helper,
            super::bwrap_launch::HELPER_NO_PIPE,
            &turn,
            &runtime,
        )
    };
    // No separator here: the options stay a pure options list, and the
    // single `--` joins them with the guest program at spawn time.
    // The supervisor and everything below it stand behind this one restriction.
    // Every turn on a shared network runs behind the Landlock
    // self-restriction helper where the kernel offers abstract-socket
    // scoping (from inside, only abstract sockets made inside stay
    // reachable); older kernels run exactly as before. The desktop wrap
    // runs first and the shared wrap is idempotent, so a scoped desktop
    // turn is wrapped exactly once. Where the kernel can scope, a turn
    // that cannot be wrapped is refused here, before anything starts,
    // never started unscoped.
    let isolated_network = request.policy.network.mode != NetworkMode::Full;
    let runtime = super::desktop_launch::wrap_shared_network_runtime(
        &helper,
        super::desktop_launch::wrap_runtime(&helper, runtime, desktop.plan, isolated_network),
        isolated_network,
    )
    .map_err(|why| {
        let mut refused = error(
            request,
            PlatformErrorClass::PolicyDenied,
            "linux_shared_network_scoping_denied",
            "linux_executable",
        );
        refused
            .message_args
            .insert("why".into(), JsonValue::String(why.into()));
        refused
    })?;
    Ok(LaunchArgv {
        table,
        runtime,
        desktop,
        command: ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: host,
            argv,
            cwd: authorized.host_cwd.clone(),
            environment: authorized.launcher_environment.clone(),
            deadline: request.deadline.clone(),
        },
        mounts,
        #[cfg(target_os = "linux")]
        rust,
        #[cfg(target_os = "linux")]
        target_control,
        held,
        data_root: data_root.map(std::path::Path::to_path_buf),
        copy_hold,
    })
}

include!("linux_exec_lifecycle.rs");

#[cfg(all(test, target_os = "linux"))]
mod seat_skills_tests {
    use super::seat_skill_mounts;
    use std::path::Path;

    /// Every runtime's own folder, in a real sandbox with the seat's state
    /// writable around it: the files are there and cannot be changed.
    #[test]
    fn real_iso_every_program_finds_its_skills_read_only() {
        let data = crate::test_scratch::Scratch::new("seat-skills").unwrap();
        let data: &Path = &data;
        let skill = data.join("seat-skills/a1/pdf");
        std::fs::create_dir_all(skill.join("scripts")).unwrap();
        std::fs::write(skill.join("SKILL.md"), "main").unwrap();
        std::fs::write(skill.join("scripts/run.sh"), "echo ran").unwrap();
        let other = data.join("seat-skills/a1.other/refund");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("SKILL.md"), "refund").unwrap();
        for (runtime, folder) in [
            ("openai.codex", Some(".agents/skills")),
            ("meta.muse", Some(".agents/skills")),
            ("github.copilot", Some(".agents/skills")),
            ("xai.grok", Some(".grok/skills")),
            // By `--skill`, and by the paths in the pack.
            ("pi.pi", None),
            ("google.agy", None),
            ("unverified.demo", None),
        ] {
            let state = data.join(runtime);
            std::fs::create_dir(&state).unwrap();
            let home = Path::new("/var/lib/wefton-state");
            let mounts = seat_skill_mounts(data, "a1", runtime, Some(home)).unwrap();
            let own = folder.map(|folder| format!("{}/{folder}", home.display()));
            let agy = (runtime == "google.agy").then_some("/opt/wefton/agy-skills/.agents/skills");
            let places: Vec<&str> = std::iter::once("/opt/wefton/skills")
                .chain(own.as_deref())
                .chain(agy)
                .collect();
            let mut script = places
                .iter()
                .map(|place| {
                    format!(
                        "cat {place}/pdf/SKILL.md; sh {place}/pdf/scripts/run.sh; \
                         if touch {place}/new || rm -r {place}/pdf || rmdir {place}; then echo CHANGED; fi 2>/dev/null; "
                    )
                })
                .collect::<String>();
            script.push_str("test \"$(cat /opt/wefton/other-skills/refund/SKILL.md)\" = refund || exit 10; if touch /opt/wefton/other-skills/new 2>/dev/null; then exit 11; fi; ");
            if runtime == "google.agy" {
                script.push_str("test \"$(ls -A /opt/wefton/agy-skills)\" = .agents || exit 8; test \"$(ls -A /opt/wefton/agy-skills/.agents)\" = skills || exit 9; if touch /opt/wefton/agy-skills/extra || touch /opt/wefton/agy-skills/.agents/extra; then echo CHANGED; fi 2>/dev/null;");
            }
            let done = std::process::Command::new("/usr/bin/bwrap")
                .args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin"])
                .args([
                    "--symlink",
                    "usr/lib",
                    "/lib",
                    "--symlink",
                    "usr/lib64",
                    "/lib64",
                ])
                .args(["--dev", "/dev", "--bind"])
                .arg(&state)
                .arg(home)
                .args(&mounts)
                .args(["/bin/sh", "-c", &script])
                .output()
                .unwrap();
            assert!(
                done.status.success(),
                "{runtime}: {}",
                String::from_utf8_lossy(&done.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&done.stdout),
                "mainran\n".repeat(places.len()),
                "{runtime}: {}",
                String::from_utf8_lossy(&done.stderr)
            );
            assert_eq!(
                mounts.len(),
                3 + if agy.is_some() { 12 } else { places.len() * 3 },
                "{runtime}"
            );
        }
        assert!(skill.join("scripts/run.sh").is_file());
        assert!(
            seat_skill_mounts(data, "other", "openai.codex", None)
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod pi_argv_tests {
    fn pi_profile() -> wefton_execution_ports::linux_launch_inputs::LinuxProfileValues {
        wefton_execution_ports::linux_launch_inputs::LinuxProfileValues {
            profile_revision_ref: "native-catalog:pi.pi:one-shot".into(),
            executable_ref: "install:pi".into(),
            argv_template: wefton_transports::pi_pi::linux_args(),
            cwd_alias: std::path::PathBuf::new(),
            state_ref: String::new(),
            state_destination: std::path::PathBuf::from("/var/lib/wefton-state"),
            state_home_env: "PI_CODING_AGENT_DIR".into(),
            sign_in: wefton_execution_ports::linux_launch_inputs::LinuxSignInSpec {
                destination: std::path::PathBuf::new(),
                state_link: std::path::PathBuf::new(),
                link_target: std::path::PathBuf::new(),
                refresh_access:
                    wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
            },
            extra_read_refs: Vec::new(),
            extra_write_refs: Vec::new(),
            extra_enumeration_refs: Vec::new(),
            env_fixes: Default::default(),
            additional_env_fixes: Default::default(),
            guest_path: String::new(),
            transport_settings_ref: String::new(),
        }
    }

    fn pi_executable() -> wefton_execution_ports::linux_launch_inputs::LinuxExecutableValues {
        wefton_execution_ports::linux_launch_inputs::LinuxExecutableValues {
            bubblewrap_host_executable: std::path::PathBuf::from("/usr/bin/bwrap"),
            runtime_guest_executable: std::path::PathBuf::from("/opt/wefton/pi/pi"),
            runtime_executable_identity: String::new(),
            installation_mounts: Vec::new(),
        }
    }

    #[test]
    fn tokensave_pruning_reaches_pi_stand_in() {
        use super::{prune_runtime_tools, runtime_argv};
        let (_, initial) = runtime_argv(&pi_executable(), &pi_profile(), None, None).unwrap();
        for (role, read_only, enabled, expected) in [
            ("worker", false, true, wefton_transports::pi_pi::TOOLS),
            ("reviewer", false, true, wefton_transports::pi_pi::TOOLS),
            ("reviewer", true, true, "read,bash,grep,find,ls"),
            ("researcher", true, true, "read,bash,grep,find,ls"),
            ("dispatcher", true, true, "bash"),
            ("reviewer", false, false, wefton_transports::pi_pi::TOOLS),
        ] {
            let mut argv = initial.clone();
            prune_runtime_tools(&mut argv, "pi.pi", role, read_only, enabled);
            let stand_in = std::process::Command::new("/bin/sh")
                .args(["-ec", r#"printf '%s\n' "$@""#, "pi-stand-in"])
                .args(&argv[10..])
                .output()
                .unwrap();
            assert!(stand_in.status.success());
            let stdout = String::from_utf8(stand_in.stdout).unwrap();
            assert!(
                stdout
                    .lines()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|pair| pair == ["--tools", expected]),
                "{role}: {stdout}"
            );
        }
    }

    #[test]
    fn tokensave_pruning_reaches_muse_stand_in() {
        let mut argv = wefton_transports::meta_muse::linux_args("muse-test-prompt", None, None);
        super::prune_runtime_tools(&mut argv, "meta.muse", "reviewer", false, true);
        let stand_in = std::process::Command::new("/bin/sh")
            .args(["-ec", r#"printf '%s\n' "$@""#, "muse-stand-in"])
            .args(argv)
            .output()
            .unwrap();
        assert!(stand_in.status.success());
        let stdout = String::from_utf8(stand_in.stdout).unwrap();
        assert!(
            !stdout.lines().any(|line| line == "--disable-write"),
            "{stdout}"
        );
        assert!(
            stdout.lines().any(|line| line == "--prompt-file"),
            "{stdout}"
        );
        let mut readonly = wefton_transports::meta_muse::linux_args("muse-test-prompt", None, None);
        super::prune_runtime_tools(&mut readonly, "meta.muse", "reviewer", true, true);
        assert!(readonly.iter().any(|arg| arg == "--disable-write"));
    }

    #[test]
    fn tokensave_role_vendor_table_keeps_writable_reviewer_tools() {
        use wefton_contracts::runtime_roles::RuntimeRoleTable;
        let table = RuntimeRoleTable::shipped();
        // The booleans are worker, reviewer, researcher, dispatcher support.
        for (runtime, supported) in [
            ("openai.codex", [true, true, true, true]),
            ("meta.muse", [true, true, false, true]),
            ("google.agy", [true, true, false, false]),
            ("xai.grok", [true, true, true, true]),
            ("github.copilot", [true, true, true, true]),
            ("pi.pi", [true, true, false, false]),
        ] {
            for (role, expected) in ["worker", "reviewer", "researcher", "dispatcher"]
                .into_iter()
                .zip(supported)
            {
                let allowed = table.allows(runtime, "linux", role, "read")
                    || table.allows(runtime, "linux", role, "write");
                assert_eq!(allowed, expected, "{runtime} {role}");
                let initial = wefton_contracts::runtime_start::linux_argv(runtime);
                let mut argv = initial.clone();
                let read_only = matches!(role, "researcher" | "dispatcher");
                super::prune_runtime_tools(&mut argv, runtime, role, read_only, true);
                if expected && matches!(role, "worker" | "reviewer") {
                    assert!(
                        table.allows(runtime, "linux", role, "write"),
                        "{runtime} {role}"
                    );
                    assert_eq!(argv, initial, "{runtime} {role}");
                    assert!(!argv.iter().any(|arg| arg == "--disable-write"));
                } else if expected && runtime != "pi.pi" {
                    assert_eq!(argv, initial, "{runtime} {role}");
                }
            }
        }
    }

    #[test]
    fn pi_argv_runs_the_forwarder_around_the_pinned_binary() {
        use super::runtime_argv;
        let (host, argv) = runtime_argv(&pi_executable(), &pi_profile(), None, None).unwrap();
        assert_eq!(host, "/usr/bin/bwrap");
        // A shell reads the one prompt from the retained stdin handover and
        // appends it after `--`, so a prompt starting with `-` stays data.
        assert_eq!(argv[0], "/bin/sh");
        assert_eq!(argv[1], "-ec");
        assert_eq!(argv[2], "prompt=$(cat); exec \"$@\" -- \"$prompt\"");
        assert_eq!(argv[3], "wefton-pi");
        // Then the wefton helper as the relay forwarder: the only way out
        // of the network-less sandbox is the turn's Unix socket.
        let helper = argv[4].clone();
        assert!(
            std::path::Path::new(&helper).is_file(),
            "forwarder is the wefton program: {helper}"
        );
        assert_eq!(argv[5], "--wefton-relay-forward");
        assert_eq!(argv[6], "/var/lib/wefton-state/relay.sock");
        assert_eq!(argv[7], wefton_transports::pi_pi::PI_RELAY_PORT.to_string());
        assert_eq!(argv[8], "--");
        assert_eq!(argv[9], "/opt/wefton/pi/pi");
        let fixed = wefton_transports::pi_pi::linux_args();
        assert_eq!(&argv[10..], fixed.as_slice());
        let shown = argv.join(" ");
        // No placeholder may survive into the sandbox: the argument list is
        // fixed before the turn, and only the prompt arrives, on stdin.
        for banned in [
            "{prompt}",
            "{session_id}",
            "{state_dir}",
            "__API_PROVIDER__",
        ] {
            assert!(!shown.contains(banned), "{banned} in {shown}");
        }
    }

    #[test]
    fn pi_argv_refuses_anything_but_the_pinned_row() {
        use super::runtime_argv;
        let mut other_template = pi_profile();
        other_template.argv_template.pop();
        assert!(runtime_argv(&pi_executable(), &other_template, None, None).is_err());
        let mut other_ref = pi_profile();
        other_ref.executable_ref = "install:muse".into();
        assert!(runtime_argv(&pi_executable(), &other_ref, None, None).is_err());
        let mut other_guest = pi_executable();
        other_guest.runtime_guest_executable = std::path::PathBuf::from("/opt/wefton/pi");
        assert!(runtime_argv(&other_guest, &pi_profile(), None, None).is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod own_repository_tests {
    use super::own_repository_mounts;
    use std::process::Command;

    #[test]
    fn real_iso_gittrust_own_repository_settings_are_read_only_inside() {
        let base = std::env::temp_dir().join(format!("wefton-ownrepo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(
            Command::new("sh")
                .args(["-c", "git init -q && echo a > a && git add a"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let guest = std::path::Path::new("/tmp/work");
        let mounts = own_repository_mounts(&repo, guest).unwrap();
        let script = "cd /tmp/work || exit 9; \
            git -c user.name=t -c user.email=t@example.test commit -qm inside || exit 1; \
            echo x >> .git/config && exit 2; echo x > .git/hooks/post-commit && exit 3; \
            echo x > .git/info/attributes && exit 4; mv .git .git-moved && exit 5; exit 0";
        let status = Command::new("bwrap")
            .args([
                "--unshare-all",
                "--ro-bind",
                "/",
                "/",
                "--tmpfs",
                "/tmp",
                "--dev",
                "/dev",
            ])
            .args(["--bind"])
            .arg(&repo)
            .arg(&repo)
            .args(["--bind"])
            .arg(&repo)
            .arg(guest)
            .args(&mounts)
            .args(["--", "/bin/sh", "-c", script])
            .status();
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(status.unwrap().code(), Some(0));
    }

    fn inside(folder: &std::path::Path, script: &str) -> Option<i32> {
        let mounts = own_repository_mounts(folder, folder).unwrap();
        Command::new("bwrap")
            .args(["--unshare-all", "--ro-bind", "/", "/", "--dev", "/dev"])
            .arg("--bind")
            .arg(folder)
            .arg(folder)
            .args(&mounts)
            .arg("--chdir")
            .arg(folder)
            .args(["--", "/bin/sh", "-c", script])
            .status()
            .unwrap()
            .code()
    }

    #[test]
    fn real_iso_gittrust_absent_parts_and_a_git_file_cannot_be_planted() {
        let base = std::env::current_dir()
            .unwrap()
            .join(format!("target-ownrepo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let setup = "git init -q && git -c user.name=t -c user.email=t@example.test \
            commit -q --allow-empty -m a && git worktree add -q ../linked -b linked";
        assert!(
            Command::new("sh")
                .args(["-c", setup])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        let absent = "echo x > .git/config.worktree && exit 2; \
            mkdir .git/modules/x && exit 3; exit 0";
        let git_file = "echo 'gitdir: mine' > .git && exit 4; rm -f .git && exit 5; exit 0";
        let results = (
            inside(&repo, absent),
            inside(&base.join("linked"), git_file),
        );
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(results, (Some(0), Some(0)));
    }
}

#[cfg(test)]
mod target_preparation_tests {
    use super::{attach_denial_cause, target_preparation_outcome};
    use std::collections::BTreeMap;
    use std::io::{Error, ErrorKind};
    use std::time::{Duration, Instant};
    use wefton_contracts::platform_records::{PlatformError, PlatformErrorClass, PlatformScope};
    use wefton_foundation::core_error::JsonValue;

    #[test]
    fn preparation_failures_keep_their_shapes_and_name_the_toolchain_step() {
        let denied = |kind: ErrorKind, deadline: Instant| {
            target_preparation_outcome(&Error::new(kind, "prep failed"), deadline)
        };
        assert_eq!(
            denied(ErrorKind::Interrupted, Instant::now()),
            (
                PlatformErrorClass::Cancelled,
                "linux_launch_cancelled",
                "linux_revalidate"
            )
        );
        assert_eq!(
            denied(ErrorKind::TimedOut, Instant::now() - Duration::from_secs(1)),
            (
                PlatformErrorClass::Deadline,
                "linux_launch_deadline",
                "linux_revalidate"
            )
        );
        // Any other preparation failure names the toolchain step; the
        // caller attaches the bounded cause to the denial.
        assert_eq!(
            denied(ErrorKind::PermissionDenied, Instant::now()),
            (
                PlatformErrorClass::PolicyDenied,
                "linux_toolchain_target_denied",
                "linux_revalidate"
            )
        );
    }

    fn denial() -> PlatformError {
        PlatformError {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: PlatformScope {
                os: String::new(),
                user_identity: String::new(),
                data_dir_identity: String::new(),
                project_id: None,
            },
            class: PlatformErrorClass::PolicyDenied,
            reason_code: "linux_toolchain_target_denied".into(),
            retryable: false,
            phase: "linux_revalidate".into(),
            deadline_exceeded: false,
            owned_identity: None,
            message_key: String::new(),
            message_args: BTreeMap::new(),
            remedy_key: String::new(),
        }
    }

    fn attached_cause(denial: &PlatformError) -> &str {
        match denial.message_args.get("cause") {
            Some(JsonValue::String(cause)) => cause,
            other => panic!("a string cause is attached: {other:?}"),
        }
    }

    #[test]
    fn toolchain_denial_cause_is_scrubbed_at_insertion() {
        // A secret the OS error carries never lands in `message_args`
        // raw, even when a consumer reads the denial first.
        let planted = "target-denial-fixture-planted-77881";
        let _held = wefton_foundation::redact::remember_scoped_secret(planted)
            .expect("the fixture secret registers");
        let mut denied = denial();
        attach_denial_cause(
            &mut denied,
            "linux_toolchain_target_denied",
            &Error::new(
                ErrorKind::PermissionDenied,
                format!("prepare target: {planted}"),
            ),
        );
        let cause = attached_cause(&denied);
        assert!(!cause.contains(planted), "{cause}");
        assert!(cause.contains("prepare target"), "{cause}");
    }

    #[test]
    fn toolchain_denial_cause_keeps_its_bounded_tail_only() {
        let mut denied = denial();
        attach_denial_cause(
            &mut denied,
            "linux_toolchain_target_denied",
            &Error::new(
                ErrorKind::PermissionDenied,
                format!("{}tail-marker", "x".repeat(4096)),
            ),
        );
        let cause = attached_cause(&denied);
        assert_eq!(cause.len(), 2048, "bounded like every launch snippet");
        assert!(cause.ends_with("tail-marker"), "{cause}");
        // Other denials keep their shape: no cause is attached.
        let mut other = denial();
        attach_denial_cause(
            &mut other,
            "linux_launch_cancelled",
            &Error::new(ErrorKind::Interrupted, "cancelled"),
        );
        assert!(!other.message_args.contains_key("cause"));
    }
}
