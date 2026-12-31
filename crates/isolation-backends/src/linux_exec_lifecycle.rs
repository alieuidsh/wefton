#[rustfmt::skip]
fn admitted<T>(record: &Option<LinuxAdmission<T>>, request: &BackendSpawnRequest) -> bool {
    record.as_ref().is_some_and(|record| {
        let b = &record.binding;
        record.admitted && b.scope == request.scope && b.request_id == request.request_id
            && b.attempt_id == request.work.attempt_id && b.policy_revision == request.policy.policy_revision
            && b.runtime_id == request.runtime_id && b.mode == request.mode
            && b.install_id == request.version.install_id
    })
}

/// The guest program with its arguments, as it goes behind the separator.
/// Codex takes its tool servers from the run's own arguments.
pub fn program_args(
    mut program: Vec<String>,
    runtime_id: &str,
    servers: Option<&[String]>,
) -> Vec<String> {
    if let Some(servers) = servers {
        super::worker_cli_mount::splice_codex_server_args(
            &mut program,
            runtime_id,
            super::worker_cli_mount::CLI,
            servers,
        );
    }
    program
}

/// Push validated bubblewrap controls onto the options list. The launch
/// keeps the options and the guest program with its arguments as two
/// lists until the last moment, so this never searches for `--`: a
/// `--setenv` value (or anything else) may legitimately be `--`, and the
/// single separator is appended once, when the two lists join for spawn.
#[rustfmt::skip]
pub fn push_controls(controls: &mut Vec<String>, mounts: &[LinuxBind], network: &LinuxNetworkControl, fds: &[InheritedFd]) -> std::io::Result<()> {
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid bubblewrap control");
    let mut fresh = Vec::new();
    for bind in mounts {
        let source = bind.source.to_str().ok_or_else(invalid)?;
        let destination = bind.destination.to_str().ok_or_else(invalid)?;
        if !safe_absolute(source) || !safe_absolute(destination) { return Err(invalid()); }
        fresh.extend([match bind.access { LinuxMountAccess::ReadOnly => "--ro-bind", LinuxMountAccess::ReadWrite => "--bind" }.into(), source.into(), destination.into()]);
    }
    if matches!(network, LinuxNetworkControl::Isolated) { fresh.push("--unshare-net".into()); }
    for fd in fds {
        if matches!(fd.purpose, ControlFdPurpose::MountSource) { continue; }
        let flag = match fd.purpose { ControlFdPurpose::BwrapInfo => Some("--info-fd"), ControlFdPurpose::BwrapBlockFd => Some("--block-fd"), ControlFdPurpose::SeccompFilter => Some("--seccomp"), ControlFdPurpose::SecretArgs | ControlFdPurpose::ReviewedBinary => None, ControlFdPurpose::NamespaceFd | ControlFdPurpose::MountSource => return Err(invalid()) };
        if let Some(flag) = flag {
            fresh.extend([flag.into(), fd.target.to_string()]);
        }
    }
    controls.extend(fresh);
    Ok(())
}

#[cfg(target_os = "linux")]
fn fd_number(source: &wefton_execution_ports::process::ControlFdRef) -> Option<u32> {
    wefton_process::process_group::controls::fd_number(source)
}
#[cfg(not(target_os = "linux"))]
fn fd_number(_: &wefton_execution_ports::process::ControlFdRef) -> Option<u32> {
    None
}

#[cfg(target_os = "linux")]
struct ReviewScratchFd(InheritedFd);

#[cfg(target_os = "linux")]
impl ReviewScratchFd {
    fn new(lock: std::fs::File) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let target = u32::try_from(lock.as_raw_fd()).map_err(std::io::Error::other)?;
        let source = wefton_process::process_group::controls::register(lock.into())?;
        Ok(Self(InheritedFd {
            target,
            source,
            purpose: ControlFdPurpose::MountSource,
        }))
    }
}

#[cfg(target_os = "linux")]
impl Drop for ReviewScratchFd {
    fn drop(&mut self) {
        wefton_process::process_group::controls::unregister(&self.0.source);
    }
}

#[cfg(target_os = "linux")]
pub(crate) struct Gate {
    writer: std::os::unix::net::UnixStream,
    source: ControlFdRef,
}
#[cfg(target_os = "linux")]
impl Gate {
    fn new() -> std::io::Result<Self> {
        let (reader, writer) = std::os::unix::net::UnixStream::pair()?;
        let source =
            wefton_process::process_group::controls::register(std::os::fd::OwnedFd::from(reader))?;
        Ok(Self { writer, source })
    }
    fn source(&self) -> ControlFdRef {
        self.source.clone()
    }
    pub(crate) fn open(&mut self) -> bool {
        use std::io::Write;
        if wefton_process::process_group::controls::fd_number(&self.source).is_none() {
            return false;
        }
        self.writer.write_all(&[1]).is_ok()
    }
}
#[cfg(target_os = "linux")]
impl Drop for Gate {
    fn drop(&mut self) {
        wefton_process::process_group::controls::unregister(&self.source);
    }
}
#[cfg(not(target_os = "linux"))]
pub(crate) struct Gate;
#[cfg(not(target_os = "linux"))]
impl Gate {
    fn new() -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn source(&self) -> ControlFdRef {
        ControlFdRef(0)
    }
    pub(crate) fn open(&mut self) -> bool {
        false
    }
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
fn run(
    request: &BackendSpawnRequest,
    process: &dyn ProcessPort,
    inputs: &LinuxLaunchInputs,
    links: &TreeLeaseLinks,
    evidence: Option<&LeaseResult>,
    work_ref: &str,
    masks: Option<HostMasks<'_>>,
    verify_outer: bool,
    role_tool_pruning: bool,
    secret: Option<InheritedFd>,
    #[cfg(target_os = "linux")] secret_words: usize,
    resource_mount: Option<&LinuxResourceMount>,
    worker_cli: Option<&super::worker_cli_mount::WorkerCliMount>,
    #[cfg(target_os = "linux")] code_index: Option<&super::code_index_mount::CodeIndexMount>,
    #[cfg(target_os = "linux")] review_scratch: Option<&ReviewScratchFd>,
    #[cfg(target_os = "linux")] scope_limits: super::bwrap_launch::ScopeLimits,
) -> Result<LifecycleOutcome, PlatformError> {
    let started = Instant::now();
    if let Some(error) = super::network_allowlist::refusal_error(request, "linux_authorization") {
        return Err(error);
    }
    if !matches!(request.policy.work_access.as_str(), "rw" | "ro") {
        return Err(error(request, PlatformErrorClass::InvalidInput, "linux_launch_input_invalid", "linux_profile"));
    }
    let _writable = work_writable(&request.policy.work_access);
    if request.request_id.is_empty()
        || request.profile_ref.is_empty()
        || request.argv_template_ref.is_empty()
        || request.cancel_ref.is_empty()
        || request.runtime_id.is_empty()
        || request.mode.is_empty()
    {
        return Err(error(
            request,
            PlatformErrorClass::InvalidInput,
            "linux_launch_input_invalid",
            "linux_profile",
        ));
    }
    if request.policy.approved_root_identities.is_empty() {
        return Err(error(
            request,
            PlatformErrorClass::PolicyDenied,
            "linux_launch_input_denied",
            "linux_authorization",
        ));
    }
    check_request_binding(request)?;
    let grant = evidence.map(|evidence| check_lease_grant(request, evidence)).transpose()?;
    // The turn's shared lock on its install, before the first look at the
    // program's files (and before the sandbox plan below, so the lock
    // folder is never born after it). The host holds it in the launch
    // guards until the tree has ended; no descriptor goes to the sandbox.
    // Busy (an uninstall, fetch, remove or clean-up holds it exclusive)
    // refuses the start; without OFD locks the turn runs unprotected.
    #[cfg(target_os = "linux")]
    let lease_guard = {
        use super::run_lease_sync::{InstalledStart, start_installed};
        use wefton_host_state::run_locks::TakeError;
        match start_installed(&InstalledStart {
            data_dir: request.scope.data_dir_identity.clone().into(),
            runtime: request.runtime_id.clone(),
            install: request.version.install_id.clone(),
        }) {
            Ok(guard) => Some(guard),
            Err(TakeError::Busy) => {
                return Err(error(
                    request,
                    PlatformErrorClass::Conflict,
                    "install_busy",
                    "linux_spawn",
                ));
            }
            Err(TakeError::Unsupported) | Err(TakeError::Io(_)) => {
                return Err(error(
                    request,
                    PlatformErrorClass::Unsupported,
                    "linux_launch_input_unavailable",
                    "linux_authorization",
                ));
            }
        }
    };
    #[cfg(not(target_os = "linux"))]
    let lease_guard: Option<super::run_lease_sync::StartGuard> = None;
    #[cfg(target_os = "linux")]
    let seat_guard = {
        use wefton_host_state::run_locks::{seat_key, take_shared, TakeError};
        match take_shared(std::path::Path::new(&request.scope.data_dir_identity),
            &seat_key(&request.work.project_id, &request.work.agent_id), std::time::Duration::from_secs(2)) {
            Ok(guard) => Some(guard),
            Err(TakeError::Unsupported) => None,
            Err(TakeError::Busy) => return Err(error(request, PlatformErrorClass::Conflict, "seat_busy", "linux_spawn")),
            Err(TakeError::Io(_)) => return Err(error(request, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable", "linux_authorization")),
        }
    };
    #[cfg(not(target_os = "linux"))]
    let seat_guard: Option<wefton_host_state::run_locks::RunLock> = None;
    let current = boundary(request, process, started)?;
    let profile = inputs.profiles.acquire_profile(&current)?;
    let current = boundary(request, process, started)?;
    let executable = inputs
        .executables
        .acquire_executable(&current, profile.as_ref())?;
    let current = boundary(request, process, started)?;
    let authorized = inputs.authorization.acquire_authorized_values(
        &current,
        profile.as_ref(),
        executable.as_ref(),
    )?;
    // Any refusal before the launch owns these values ends it here: nothing
    // was started.
    let authorized = EndUnlessHeld(Some(authorized));
    let current = boundary(request, process, started)?;
    profile.revalidate(&current)?;
    let current = boundary(request, process, started)?;
    executable.revalidate(&current)?;
    let current = boundary(request, process, started)?;
    authorized.revalidate(&current)?;
    let current = boundary(request, process, started)?;
    inputs.stdio.preflight(&current)?;
    let mut current = boundary(request, process, started)?;
    if resource_mount.is_some() && (!cfg!(target_os = "linux") || !verify_outer
        || request.policy.network.mode != NetworkMode::None) {
        return Err(error(request, PlatformErrorClass::PolicyDenied, "windows_grant_isolation_unverified", "linux_authorization"));
    }
    let needs_outer = worker_cli.is_some();
    #[cfg(target_os = "linux")]
    let needs_outer = needs_outer || code_index.is_some();
    if needs_outer && (!cfg!(target_os = "linux") || !verify_outer) {
        return Err(error(request, PlatformErrorClass::PolicyDenied, "outer_bubblewrap_unverified", "linux_authorization"));
    }
    // Resolve the snapshot only for a launch whose executable, policy and stdio
    // have passed preflight. Charge the filesystem work to this launch's deadline.
    let planned;
    let masks = match masks {
        Some(HostMasks::Static(masks)) => Some(masks),
        Some(HostMasks::Deferred(plan)) => {
            planned = plan(&current).map_err(|cause| host_mask_error(&current, cause))?;
            current = boundary(request, process, started)?;
            Some(planned.as_slice())
        }
        None => None,
    };
    #[cfg(target_os = "linux")]
    let turn_memory_mb = scope_limits.memory_bytes() / (1024 * 1024);
    #[cfg(not(target_os = "linux"))]
    let turn_memory_mb = 0;
    let launch = argv(
        &current,
        executable.values(),
        profile.values(),
        authorized.values(),
        role_tool_pruning,
        masks,
        resource_mount,
        worker_cli,
        #[cfg(target_os = "linux")]
        code_index,
        &|| process.cancellation_requested(&request.cancel_ref).unwrap_or(true),
        turn_memory_mb,
    )?;
    #[cfg(not(target_os = "linux"))]
    let _ = &launch.data_root;
    #[cfg(target_os = "linux")]
    let mut rust = launch.rust;
    #[cfg(target_os = "linux")]
    let scratch = ScratchHold(rust.as_mut().and_then(|toolchain| toolchain.take_scratch()));
    #[cfg(not(target_os = "linux"))]
    let scratch = ScratchHold();
    let mut command = launch.command;
    let mut launch_mounts = launch.mounts;
    let copy_hold = launch.copy_hold;
    let desktop_decision = launch.desktop;
    let marks = launch.held;
    let admissions = &inputs.admissions;
    if !admitted(&admissions.mount, request)
        || !admitted(&admissions.network, request)
        || !admitted(&admissions.resource, request)
        || !admitted(&admissions.native_control, request)
    {
        return Err(error(request, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable", "linux_authorization"));
    }
    let network = &admissions.network.as_ref().expect("checked admission").control;
    let matches_policy = matches!((&request.policy.network.mode, network), (NetworkMode::Full, LinuxNetworkControl::Full) | (NetworkMode::None, LinuxNetworkControl::Isolated));
    if !matches_policy || request.policy.network.domain_policy_ref.is_some() || request.policy.network.native_cidr_policy_ref.is_some() {
        return Err(error(request, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable", "linux_authorization"));
    }
    if matches!(network, LinuxNetworkControl::Full) {
        let exists = executable
            .host_file_exists(std::path::Path::new("/etc/ssl/certs/ca-certificates.crt"))
            .map_err(|_| error(request, PlatformErrorClass::Unconfirmed, "network_ca_bundle_unconfirmed", "linux_network"))?;
        if !exists {
            return Err(error(request, PlatformErrorClass::MissingComponent, "network_ca_bundle_missing", "linux_network"));
        }
    }
    let mounts = &admissions.mount.as_ref().expect("checked admission").control;
    if verify_outer && (!cfg!(target_os = "linux") || !mounts.is_empty()) {
        return Err(error(request, PlatformErrorClass::PolicyDenied, "outer_bubblewrap_unverified", "linux_authorization"));
    }
    let unavailable = || {
        let mut failure = error(request, PlatformErrorClass::Unsupported, "linux_launch_input_unavailable", "linux_authorization");
        failure.message_key = "native-controls: cgroup placement or control fds unavailable".into();
        failure
    };
    let resource = &admissions.resource.as_ref().expect("checked admission").control;
    let native = &admissions.native_control.as_ref().expect("checked admission").control;
    let placement = if resource.cgroup.as_os_str().is_empty() {
        None
    } else {
        if !resource.cgroup.is_absolute() || std::fs::OpenOptions::new().write(true).open(resource.cgroup.join("cgroup.procs")).is_err() { return Err(unavailable()); }
        Some(CgroupPlacement { path: resource.cgroup.clone() })
    };
    let mut inherited_fds = Vec::new();
    for fd in &native.inherited_fds {
        let target = fd_number(&fd.source).ok_or_else(unavailable)?;
        if target < 3 || inherited_fds.iter().any(|item: &InheritedFd| item.target == target) || matches!(fd.purpose, ControlFdPurpose::NamespaceFd | ControlFdPurpose::MountSource) { return Err(unavailable()); }
        inherited_fds.push(InheritedFd { target, source: fd.source.clone(), purpose: fd.purpose.clone() });
    }
    for fd in executable.inherited_fds() {
        if fd.purpose != ControlFdPurpose::MountSource || fd.target < 3
            || fd_number(&fd.source) != Some(fd.target)
            || inherited_fds.iter().any(|item: &InheritedFd| item.target == fd.target) {
            return Err(unavailable());
        }
        inherited_fds.push(fd);
    }
    #[cfg(target_os = "linux")]
    if let Some(control) = &launch.target_control {
        if inherited_fds.iter().any(|fd| fd.target == control.0.target) {
            return Err(unavailable());
        }
        inherited_fds.push(control.0.clone());
    }
    #[cfg(target_os = "linux")]
    if let Some(lock) = review_scratch {
        // Bubblewrap retains the same open file description for the sandbox's
        // lifetime, including if the Wefton process dies after spawning it.
        command.argv.extend(["--sync-fd".into(), lock.0.target.to_string()]);
        inherited_fds.push(lock.0.clone());
    }
    let gate = Gate::new().map_err(|_| unavailable())?;
    let target = fd_number(&gate.source()).ok_or_else(unavailable)?;
    if target < 3 || inherited_fds.iter().any(|item| item.target == target) { return Err(unavailable()); }
    inherited_fds.push(InheritedFd { target, source: gate.source(), purpose: ControlFdPurpose::BwrapBlockFd });

    if let Some(secret) = secret
        && !apply_secret_channel(&mut command.argv, &mut inherited_fds, secret)
    {
        return Err(unavailable());
    }
    #[cfg(target_os = "linux")]
    let build_scratch = matches!(request.policy.role.as_str(), "worker" | "engineer")
        .then(|| rust.as_ref().and_then(|toolchain| toolchain.private_build_scratch()))
        .flatten();
    #[cfg(target_os = "linux")]
    let outer = if verify_outer {
        super::bwrap_launch::mount_private_shm(&mut launch_mounts, scope_limits.memory_bytes());
        super::bwrap_launch::seal_outer_mounts(&mut launch_mounts);
        let probe = super::bwrap_launch::OuterProbe::new(&executable.values().bubblewrap_host_executable)
            .map_err(|cause| error(request, PlatformErrorClass::Unconfirmed, if cause.to_string() == "bubblewrap_setuid_unsupported" { "bubblewrap_setuid_unsupported" } else { "outer_bubblewrap_unverified" }, "linux_spawn"))?
            .with_rust(rust)
            .with_data_root(launch.data_root)
            .with_worker_cli(worker_cli)
            .with_code_index_mount(code_index);
        inherited_fds.push(probe.control());
        Some(probe)
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let _ = &mut launch_mounts;
    push_controls(&mut command.argv, mounts, network, &inherited_fds).map_err(|_| unavailable())?;
    // The two lists join here, once: options, the single separator, then
    // the guest program with its arguments.
    command.argv.push("--".into());
    let servers = worker_cli.map(|mount| mount.tool_servers.as_slice());
    command.argv.extend(program_args(launch.runtime, &request.runtime_id, servers));
    command.controls = SpawnControls {
        cgroup: placement,
        inherited_fds,
        stdio_null: false,
        systemd_scope_oom: false,
    };
    #[cfg(target_os = "linux")]
    let prepared = {
        command.deadline = boundary(request, process, started)?.deadline;
        let filter = super::bwrap_launch::SealedFilter::create().map_err(|_| {
            error(
                request,
                PlatformErrorClass::Unsupported,
                "sandbox_seccomp_unavailable",
                "linux_spawn",
            )
        })?;
        super::bwrap_launch::PreparedBwrap::new(
            &launch.table,
            command,
            &launch_mounts,
            scope_limits,
            secret_words,
            &filter,
        )
        .map_err(|failure| {
            let reason = match failure.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.as_str(),
                _ => "linux_launch_input_unavailable",
            };
            let mut denied = error(
                request,
                if reason == "linux_launch_deadline" {
                    PlatformErrorClass::Deadline
                } else {
                    PlatformErrorClass::Unconfirmed
                },
                reason,
                "linux_spawn",
            );
            if let Some(cause) = failure.details.get("cause_message") {
                denied.message_args.insert("cause_message".into(), cause.clone());
            }
            // Too much to hide names its folder: the sentence travels,
            // with the count that refused it.
            if reason == "sandbox_too_much_to_hide" {
                denied.message_key = failure.message;
                for key in ["words", "cap"] {
                    if let Some(value) = failure.details.get(key) {
                        denied.message_args.insert(key.into(), value.clone());
                    }
                }
            }
            denied
        })?
    };
    #[cfg(target_os = "linux")]
    let (command, mounts) = (prepared.request(), &[][..]);
    #[cfg(not(target_os = "linux"))]
    let (command, mounts) = (&command, launch_mounts.as_slice());
    #[cfg(target_os = "linux")]
    let scope_unit = super::bwrap_launch::unit_from_argv(&command.argv).map(str::to_owned);
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut outcome = lifecycle(
        request,
        command,
        mounts,
        Guards(profile, executable, authorized.hand_over(), scratch, copy_hold, lease_guard, seat_guard),
        Some(gate),
        work_ref,
        process,
        inputs.stdio.as_ref(),
        links,
        grant,
    );
    if let Some(held) = outcome.held.as_mut() {
        held.marks = marks;
    }
    #[cfg(target_os = "linux")]
    if let Some(mut outer) = outer
        && let BackendLaunchResult::Started(started_tree) = &outcome.result
        && let Some(mut held) = outcome.held.take()
    {
        let remaining = std::time::Duration::from_millis(request.deadline.remaining_ms)
            .saturating_sub(started.elapsed());
        let verification_started = Instant::now();
        outer.bind_tree(&started_tree.tree);
        let verified = outer.verify(
            started_tree.tree.root_pid, held._guards.2.values(), _writable,
            masks.is_some(), matches!(network, LinuxNetworkControl::Isolated), remaining, resource_mount,
        );
        if !verified || (held._guards.2.values().mounts.iter().any(|bind| {
            bind.source == bind.destination && matches!(bind.access, LinuxMountAccess::ReadWrite)
        }) && held._guards.2.revalidate(&current).is_err()) {
            let elapsed_ms = verification_started.elapsed().as_millis().to_string();
            let exited = super::bwrap_launch::wrapper_exited(started_tree.tree.root_pid);
            // Read the sandbox tool's own stderr before releasing stdio so a
            // setup failure names its cause. Only the exited wrapper's pipe
            // is read: a still-running tree keeps its output for its owner.
            let setup_stderr = if exited {
                inputs.stdio.stderr_snippet(request, &started_tree.tree)
            } else {
                None
            };
            let released = inputs.stdio.release(request, &started_tree.tree).is_ok();
            let reason = refusal_reason(exited, outer.timed_out());
            let mut refusal = error(request, PlatformErrorClass::Unconfirmed, reason, "linux_spawn");
            refusal.message_args.insert("elapsed_ms".into(), JsonValue::String(elapsed_ms));
            attach_setup_stderr(&mut refusal, setup_stderr);
            attach_scope_unit(&mut refusal, scope_unit.as_deref());
            attach_scope_result(&mut refusal, scope_unit.as_deref());
            attach_scope_oom_kills(&mut refusal, scope_unit.as_deref());
            let outcome = cleanup(request, started_tree.tree.clone(), held._guards, held.gate, process,
                refusal, released, links);
            reset_launch_scope(&outcome, scope_unit.as_deref());
            return Ok(outcome);
        }
        if worker_cli.is_some_and(|cli| !outer.bind_worker_cli(cli, &started_tree.tree)) {
            let released = inputs.stdio.release(request, &started_tree.tree).is_ok();
            let refusal = error(request, PlatformErrorClass::Unconfirmed, "worker_task_unavailable", "linux_spawn");
            let outcome = cleanup(request, started_tree.tree.clone(), held._guards, held.gate, process,
                refusal, released, links);
            reset_launch_scope(&outcome, scope_unit.as_deref());
            return Ok(outcome);
        }
        for (name, took) in [("outer_check", verification_started.elapsed()), ("launch", started.elapsed())] {
            super::launch_record::step(
                std::path::Path::new(&request.scope.data_dir_identity),
                &request.work.agent_id,
                name,
                took,
            );
        }
        if let Some(path) = build_scratch {
            wefton_process::tree_supervision::watch_build_scratch_for_tree(&started_tree.tree, path);
        }
        held.outer_verified = true;
        outcome.held = Some(held);
    }
    #[cfg(target_os = "linux")]
    reset_launch_scope(&outcome, scope_unit.as_deref());
    // The host session display record: the launch-time decision plus the
    // tree's cgroup, so status can report the display without reading
    // anything the agent can write. Only launches that reached this point
    // (started, or an adopted pending tree) are recorded; refused ones
    // leave the previous record, whose dead cgroup reports stopped.
    let tree = match &outcome.result {
        BackendLaunchResult::Started(started) => Some(&started.tree),
        _ => outcome.held.as_ref().and_then(|held| held.tree()),
    };
    if let Some(tree) = tree {
        super::desktop_launch::write_session_record(
            &request.scope.data_dir_identity,
            &desktop_decision,
            tree.root_pid,
        );
    }
    Ok(outcome)
}

/// Why a sandbox that was not verified is refused.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn refusal_reason(exited: bool, timed_out: bool) -> &'static str {
    if exited {
        "bubblewrap_setup_failed"
    } else if timed_out {
        "outer_bubblewrap_check_timeout"
    } else {
        "outer_bubblewrap_unverified"
    }
}

/// How long to wait before a failed setup is built again, from a fresh look at
/// the host. At most three starts, whatever the launcher said: a file under a
/// cover in the person's own project may be gone by the time of the start, and
/// a second look needs no wait. Memory pressure (the manager's `oom-kill`
/// word, or the kernel's oom_kill count above zero) comes in waves and gets
/// a longer one; an empty stderr proves nothing by itself. The deadline must
/// leave room for the wait and another start. The last refusal is the answer.
fn retry_backoff_for_setup(
    reason: &str,
    scope_result: Option<&str>,
    scope_oom_kills: Option<u64>,
    attempt: u32,
    remaining_ms: u64,
    elapsed_ms: u64,
) -> Option<std::time::Duration> {
    if attempt >= 2 || reason != "bubblewrap_setup_failed" {
        return None;
    }
    let pressure =
        scope_result == Some("oom-kill") || scope_oom_kills.is_some_and(|kills| kills > 0);
    let backoff = std::time::Duration::from_millis(if pressure { 1000 << attempt } else { 100 });
    let need_ms = backoff.as_millis().saturating_add(10_000);
    (u128::from(remaining_ms).saturating_sub(u128::from(elapsed_ms)) > need_ms).then_some(backoff)
}

/// Record which scope unit the failed launch used, so a failure can be
/// correlated with the manager journal. The name is random per launch and
/// carries no secrets. Never touches other units.
#[cfg(target_os = "linux")]
fn attach_scope_unit(refusal: &mut PlatformError, scope_unit: Option<&str>) {
    if let Some(unit) = scope_unit {
        refusal
            .message_args
            .insert("scope_unit".into(), JsonValue::String(unit.to_owned()));
    }
}

/// Name the scope stop result (for example an out-of-memory stop) when the
/// launcher left no stderr behind. Never touches other units.
#[cfg(target_os = "linux")]
fn attach_scope_result(refusal: &mut PlatformError, scope_unit: Option<&str>) {
    if refusal.message_args.contains_key("bwrap_stderr") {
        return;
    }
    let Some(unit) = scope_unit else {
        return;
    };
    if let Some(result) = super::bwrap_launch::launch_unit_result(unit) {
        refusal
            .message_args
            .insert("scope_result".into(), JsonValue::String(result));
    }
}

/// Name the scope's kernel oom_kill count, so a setup failure under memory
/// pressure waits longer. Attached however the launcher ended: the counter
/// is the pressure proof, not the stderr. Never touches other units.
#[cfg(target_os = "linux")]
fn attach_scope_oom_kills(refusal: &mut PlatformError, scope_unit: Option<&str>) {
    let Some(unit) = scope_unit else {
        return;
    };
    if let Some(kills) = super::bwrap_launch::launch_unit_oom_kill(unit) {
        refusal.message_args.insert(
            "scope_oom_kills".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_u64(kills)),
        );
    }
}

/// Stop and reset the scope unit of a failed launch so no failed scope stays
/// listed. Only runs for refusals (the tree is confirmed gone there) and
/// only for units this launcher named.
#[cfg(target_os = "linux")]
fn reset_launch_scope(outcome: &LifecycleOutcome, scope_unit: Option<&str>) {
    if !matches!(outcome.result, BackendLaunchResult::Refused(_)) {
        return;
    }
    if let Some(unit) = scope_unit {
        super::bwrap_launch::reset_launch_unit(unit);
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub(crate) fn launch(
    request: &BackendSpawnRequest,
    process: &dyn ProcessPort,
    inputs: &LinuxLaunchInputs,
    owned: &std::sync::Mutex<Vec<OwnedLaunch>>,
    links: &TreeLeaseLinks,
    evidence: Option<&LeaseResult>,
    work_ref: &str,
    masks: Option<&[HostMask]>,
    verify_outer: bool,
    #[cfg(target_os = "linux")] scope_limits: super::bwrap_launch::ScopeLimits,
) -> BackendLaunchResult {
    launch_with_secret_env(
        request,
        process,
        inputs,
        owned,
        links,
        evidence,
        work_ref,
        masks.map(HostMasks::Static),
        verify_outer,
        None,
        #[cfg(target_os = "linux")]
        0,
        None,
        None,
        #[cfg(target_os = "linux")]
        scope_limits,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_with_secret_env(
    request: &BackendSpawnRequest,
    process: &dyn ProcessPort,
    inputs: &LinuxLaunchInputs,
    owned: &std::sync::Mutex<Vec<OwnedLaunch>>,
    links: &TreeLeaseLinks,
    evidence: Option<&LeaseResult>,
    work_ref: &str,
    masks: Option<HostMasks<'_>>,
    verify_outer: bool,
    secret: Option<InheritedFd>,
    #[cfg(target_os = "linux")] secret_words: usize,
    resource_mount: Option<&LinuxResourceMount>,
    worker_cli: Option<&super::worker_cli_mount::WorkerCliMount>,
    #[cfg(target_os = "linux")] scope_limits: super::bwrap_launch::ScopeLimits,
) -> BackendLaunchResult {
    launch_with_code_index(
        request,
        process,
        inputs,
        owned,
        links,
        evidence,
        work_ref,
        masks,
        verify_outer,
        false,
        secret,
        #[cfg(target_os = "linux")]
        secret_words,
        resource_mount,
        worker_cli,
        Vec::new(),
        #[cfg(target_os = "linux")]
        None,
        #[cfg(target_os = "linux")]
        None,
        #[cfg(target_os = "linux")]
        scope_limits,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_with_code_index(
    request: &BackendSpawnRequest,
    process: &dyn ProcessPort,
    inputs: &LinuxLaunchInputs,
    owned: &std::sync::Mutex<Vec<OwnedLaunch>>,
    links: &TreeLeaseLinks,
    evidence: Option<&LeaseResult>,
    work_ref: &str,
    masks: Option<HostMasks<'_>>,
    verify_outer: bool,
    role_tool_pruning: bool,
    secret: Option<InheritedFd>,
    #[cfg(target_os = "linux")] secret_words: usize,
    resource_mount: Option<&LinuxResourceMount>,
    worker_cli: Option<&super::worker_cli_mount::WorkerCliMount>,
    scoped_secrets: Vec<wefton_foundation::redact::ScopedSecret>,
    #[cfg(target_os = "linux")] code_index: Option<&super::code_index_mount::CodeIndexMount>,
    #[cfg(target_os = "linux")] review_scratch: Option<std::fs::File>,
    #[cfg(target_os = "linux")] scope_limits: super::bwrap_launch::ScopeLimits,
) -> BackendLaunchResult {
    let launched_at = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    let review_scratch = match review_scratch.map(ReviewScratchFd::new).transpose() {
        Ok(lock) => lock,
        Err(_) => {
            return BackendLaunchResult::Refused(Box::new(error(
                request,
                PlatformErrorClass::Unconfirmed,
                "review_scratch_unavailable",
                "linux_spawn",
            )));
        }
    };
    let mut setup_attempt: u32 = 0;
    let outcome = loop {
        let attempt = run(
            request,
            process,
            inputs,
            links,
            evidence,
            work_ref,
            masks,
            verify_outer,
            role_tool_pruning,
            secret.clone(),
            #[cfg(target_os = "linux")]
            secret_words,
            resource_mount,
            worker_cli,
            #[cfg(target_os = "linux")]
            code_index,
            #[cfg(target_os = "linux")]
            review_scratch.as_ref(),
            #[cfg(target_os = "linux")]
            scope_limits.clone(),
        );
        let candidate = match attempt {
            Ok(candidate) => candidate,
            Err(error) => {
                // Authorization failures cannot heal here: the run lease is
                // granted above this layer, so a vanished lease needs a fresh
                // grant from the caller, which retries with one (see the
                // retained host). Fail at once with the cause attached.
                break Err(error);
            }
        };
        let BackendLaunchResult::Refused(refusal) = &candidate.result else {
            break Ok(candidate);
        };
        let detail = |key: &str| {
            refusal.message_args.get(key).and_then(|value| match value {
                JsonValue::String(result) => Some(result.as_str()),
                _ => None,
            })
        };
        let oom_kills = match refusal.message_args.get("scope_oom_kills") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(kills))) => {
                Some(*kills)
            }
            _ => None,
        };
        let elapsed_ms = u64::try_from(launched_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        match retry_backoff_for_setup(
            &refusal.reason_code,
            detail("scope_result"),
            oom_kills,
            setup_attempt,
            request.deadline.remaining_ms,
            elapsed_ms,
        ) {
            Some(wait) => {
                // The failed attempt is already cleaned up (tree closed, scope
                // reset).
                setup_attempt += 1;
                std::thread::sleep(wait);
            }
            None => break Ok(candidate),
        }
    };
    match outcome {
        Ok(outcome) => {
            if let Some(mut held) = outcome.held {
                held.scoped_secrets = scoped_secrets;
                let started = matches!(outcome.result, BackendLaunchResult::Started(_));
                let mut registry = owned.lock().unwrap_or_else(|e| e.into_inner());
                registry.push(held);
                if started
                    && let Some(held) = registry.last_mut()
                    && !held.open_gate()
                {
                    let held = registry.pop().expect("started launch is registered");
                    drop(registry);
                    let tree = held.tree.expect("started launch has a tree");
                    let released = inputs.stdio.release(request, &tree).is_ok();
                    let failure = error(
                        request,
                        PlatformErrorClass::IoError,
                        "linux_launch_gate_open_failed",
                        "linux_spawn",
                    );
                    let scoped_secrets = held.scoped_secrets;
                    let cleanup = cleanup(
                        request,
                        tree,
                        held._guards,
                        held.gate,
                        process,
                        failure,
                        released,
                        links,
                    );
                    if let Some(mut pending) = cleanup.held {
                        pending.scoped_secrets = scoped_secrets;
                        owned
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(pending);
                    }
                    return cleanup.result;
                }
            }
            outcome.result
        }
        Err(error) => BackendLaunchResult::Refused(Box::new(error)),
    }
}

use wefton_contracts::platform_records::{
    OwnedIdentity, PendingPlatformOperation, SpawnControlAvailability, StartedTree,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus,
};

pub(crate) const POLL_ROUTE: &str = "isolation-backends/linux_bubblewrap/reconcile";
pub(crate) const RECONCILE_ROUTE: &str = "isolation-backends/linux_bubblewrap/reconcile";

#[allow(dead_code)]
#[rustfmt::skip]
pub(crate) struct Guards(pub Box<dyn AdmittedLinuxProfile>, pub Box<dyn VerifiedLinuxExecutable>, pub Box<dyn AuthorizedLinuxValues>, pub ScratchHold, pub super::home_view::CopyHold, pub Option<super::run_lease_sync::StartGuard>, pub Option<wefton_host_state::run_locks::RunLock>);
/// The turn's scratch folder: it goes when the guards go, after the tree is closed.
#[cfg(target_os = "linux")]
pub(crate) struct ScratchHold(#[allow(dead_code)] pub Option<wefton_host_state::scratch::Scratch>);
#[cfg(not(target_os = "linux"))]
pub(crate) struct ScratchHold();
struct EndUnlessHeld(Option<Box<dyn AuthorizedLinuxValues>>);
impl EndUnlessHeld {
    fn hand_over(mut self) -> Box<dyn AuthorizedLinuxValues> {
        self.0.take().expect("held until handed over")
    }
}
impl std::ops::Deref for EndUnlessHeld {
    type Target = dyn AuthorizedLinuxValues;
    fn deref(&self) -> &Self::Target {
        &**self.0.as_ref().expect("held until handed over")
    }
}
impl Drop for EndUnlessHeld {
    fn drop(&mut self) {
        if let Some(authorized) = &self.0 {
            authorized.launch_ended();
        }
    }
}
pub(crate) struct OwnedLaunch {
    tree: Option<ProcessTreeIdentity>,
    pub(crate) stopped: Option<TreeCloseResult>,
    pub(crate) outer_verified: bool,
    pub(crate) _guards: Guards,
    gate: Option<Gate>,
    scoped_secrets: Vec<wefton_foundation::redact::ScopedSecret>,
    /// Given back when the sandbox is gone.
    pub(crate) marks: Option<Box<dyn std::any::Any + Send>>,
}
impl OwnedLaunch {
    pub(crate) fn tree(&self) -> Option<&ProcessTreeIdentity> {
        self.tree.as_ref()
    }
    pub(crate) fn open_gate(&mut self) -> bool {
        self.gate.as_mut().is_none_or(Gate::open)
    }
}
pub(crate) struct LifecycleOutcome {
    pub result: BackendLaunchResult,
    pub held: Option<OwnedLaunch>,
}

fn supervised(tree: &ProcessTreeIdentity) -> bool {
    tree.assignment_status == AssignmentStatus::Verified
        || (tree.supervision_mechanism == SupervisionMechanism::ProcessGroup
            && tree.assignment_status == AssignmentStatus::NotApplicable)
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
pub(crate) fn lifecycle(request: &BackendSpawnRequest, command: &ProcessSpawnRequest, launch_mounts: &[String], guards: Guards, gate: Option<Gate>, work_ref: &str, process: &dyn ProcessPort, stdio: &dyn StdioRetentionPort, links: &TreeLeaseLinks, grant: Option<&wefton_contracts::platform_policy_records::InstallationLease>) -> LifecycleOutcome {
    let refused = |class, reason: &str, phase: &str| LifecycleOutcome { result: BackendLaunchResult::Refused(Box::new(error(request, class, reason, phase))), held: None };

    #[cfg(target_os = "linux")]
    let outcome = {
        let mut prepared = command.clone();
        prepared.argv.splice(0..0, launch_mounts.iter().cloned());
        process.spawn_owned_scoped(&prepared, &request.work, work_ref)
    };
    #[cfg(not(target_os = "linux"))]
    let outcome = { let _ = launch_mounts; process.spawn_owned_scoped(command, &request.work, work_ref) };
    let child = match outcome {
        SpawnOutcome::Started(child) => child,
        SpawnOutcome::Refused(_) => { guards.2.launch_ended(); return refused(PlatformErrorClass::IoError, "linux_launch_io_failed", "linux_stdio") }
        SpawnOutcome::Uncertain { token, .. } => match process.reconcile_uncertain(&token) {
            Ok(Reconciled::Adopted(child)) => child,
            Ok(Reconciled::ClosedAbsent(_)) => { guards.2.launch_ended(); return refused(PlatformErrorClass::IoError, "linux_launch_io_failed", "linux_stdio") }
            _ => {
                let pending = PendingPlatformOperation { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), operation_id: request.deadline.operation_id.clone(), poll_route: POLL_ROUTE.into(), reconcile_route: RECONCILE_ROUTE.into(), attempt_id: request.work.attempt_id.clone(), deadline: request.deadline.clone(), last_owned_identity: Some(OwnedIdentity::Operation(token.0)) };
                return LifecycleOutcome { result: BackendLaunchResult::Pending(Box::new(pending)), held: Some(OwnedLaunch { tree: None, stopped: None, outer_verified: false, _guards: guards, gate, scoped_secrets: Vec::new(), marks: None }) };
            }
        },
    };
    let tree = child.tree.clone();
    if tree.scope != request.scope || !supervised(&tree) || tree.tree_id.is_empty() || tree.work_identity_ref != work_ref || tree.owner_epoch != request.work.owner_epoch {
        drop(child);
        return cleanup(request, tree, guards, gate, process, error(request, PlatformErrorClass::Unconfirmed, "linux_launch_input_unconfirmed", "linux_stdio"), true, links);
    }
    let retained = match stdio.retain(request, child) {
        Ok(retained) => retained,
        Err(failure) => {
            drop(failure.child);
            return cleanup(request, tree, guards, gate, process, failure.error, true, links);
        }
    };
    let expired = request.deadline.remaining_ms == 0 || (matches!(request.deadline.clock_evidence, ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }) && request.deadline.absolute_not_after_utc.is_some_and(|d| super::wall_now() >= d));
    if retained.tree != tree || retained.stdio_refs.len() != 3 || expired {
        let failure = if expired { error(request, PlatformErrorClass::Deadline, "linux_launch_deadline", "linux_stdio") } else { error(request, PlatformErrorClass::Unconfirmed, "linux_launch_input_unconfirmed", "linux_stdio") };
        let released = stdio.release(request, &tree).is_ok();
        return cleanup(request, tree, guards, gate, process, failure, released, links);
    }
    if let Some(lease) = grant
        && let Err(actual) = links.insert(&retained.tree, lease.clone())
    {
        let failure = binding_changed(request, "tree.lease_link", "unlinked", actual);
        let released = stdio.release(request, &tree).is_ok();
        return cleanup(request, tree, guards, gate, process, failure, released, links);
    }
    let started = StartedTree { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), work: request.work.clone(), tree: retained.tree, selected_version: request.version.clone(), effective_policy_revision: request.policy.policy_revision, stdio_refs: retained.stdio_refs, spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: super::wall_now() };
    LifecycleOutcome { result: BackendLaunchResult::Started(Box::new(started)), held: Some(OwnedLaunch { tree: Some(tree), stopped: None, outer_verified: false, _guards: guards, gate, scoped_secrets: Vec::new(), marks: None }) }
}

#[rustfmt::skip]
#[allow(clippy::too_many_arguments)]
fn cleanup(request: &BackendSpawnRequest, tree: ProcessTreeIdentity, guards: Guards, gate: Option<Gate>, process: &dyn ProcessPort, failure: PlatformError, released: bool, links: &TreeLeaseLinks) -> LifecycleOutcome {
    let close = TreeCloseRequest { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: tree.scope.clone(), reason_code: request.reason_code.clone(), tree: tree.clone(), mode: TreeCloseMode::Cancel, reason: "linux_launch_cleanup".into(), deadline: request.deadline.clone(), cancel_ref: request.cancel_ref.clone() };
    let close_result = process.close_tree(&close);
    let confirmed = close_result.as_ref().is_ok_and(|r| matches!(r.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone) && r.tree_id == tree.tree_id && r.scope == tree.scope && r.verified_scopes.contains(&tree.tree_id) && r.unconfirmed_scopes.is_empty());
    let lease_released = confirmed && links.release(&tree, close_result.as_ref().expect("confirmed close"));
    if confirmed {
        guards.2.launch_ended();
    }
    if confirmed && released && lease_released {
        drop(guards);
        #[cfg_attr(not(target_os = "linux"), allow(clippy::drop_non_drop))]
        drop(gate);
        LifecycleOutcome { result: BackendLaunchResult::Refused(Box::new(failure)), held: None }
    } else {
        let pending = PendingPlatformOperation { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), operation_id: request.deadline.operation_id.clone(), poll_route: POLL_ROUTE.into(), reconcile_route: RECONCILE_ROUTE.into(), attempt_id: request.work.attempt_id.clone(), deadline: request.deadline.clone(), last_owned_identity: Some(OwnedIdentity::Tree(Box::new(tree.clone()))) };
        LifecycleOutcome { result: BackendLaunchResult::Pending(Box::new(pending)), held: Some(OwnedLaunch { tree: Some(tree), stopped: close_result.ok().filter(|_| confirmed), outer_verified: false, _guards: guards, gate, scoped_secrets: Vec::new(), marks: None }) }
    }
}

include!("linux_tree_lease.rs");
