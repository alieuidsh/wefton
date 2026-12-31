use super::*;

pub(super) struct PreparedNativeMuse {
    pub(super) invocation: wefton_transports::AuthorizedMuseInvocation,
    pub(super) key: wefton_transports::windows_login::ProtectedSecret,
    pub(super) end: Instant,
}

#[derive(Default)]
struct PlannedAttempt {
    space: Option<NativeSpace>,
    workspace: Option<Arc<dyn WindowsWorkspaceLease>>,
    owner: Option<Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>>,
}

impl WinMxcRetained {
    pub(super) fn spawn_planned(
        &self,
        request: &BackendSpawnRequest,
        launch_start: Instant,
        prepared_muse: Option<PreparedNativeMuse>,
    ) -> BackendLaunchResult {
        let mut attempt = PlannedAttempt::default();
        let result = self.try_planned(request, launch_start, prepared_muse, &mut attempt);
        // Pending may include an unassigned child. Even an empty job cannot clear it.
        if matches!(result, BackendLaunchResult::Refused(_)) {
            let fail = |reason| spawn_refused(request, PlatformErrorClass::IoError, reason);
            let end = Instant::now() + Duration::from_secs(5);
            if attempt
                .space
                .as_ref()
                .is_some_and(|space| space.stop(end).is_err())
            {
                return fail("retained_close_unconfirmed");
            }
            let end = Instant::now() + Duration::from_secs(5);
            let restored = attempt
                .workspace
                .is_none_or(|workspace| workspace.verified_aborted(end).is_ok());
            let released = attempt
                .owner
                .is_none_or(|owner| owner.release_after_verified_close().is_ok());
            if !restored {
                return fail("workspace_rollback_unconfirmed");
            }
            if !released {
                return fail("lease_release_unconfirmed");
            }
        }
        result
    }

    fn try_planned(
        &self,
        request: &BackendSpawnRequest,
        launch_start: Instant,
        prepared_muse: Option<PreparedNativeMuse>,
        attempt: &mut PlannedAttempt,
    ) -> BackendLaunchResult {
        use wefton_contracts::platform_records::{PlatformErrorClass, SpawnControlAvailability};
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};

        let refused =
            |class: PlatformErrorClass, reason: &str| spawn_refused(request, class, reason);
        // Milliseconds since launch start per step: a launch deadline names where the time went.
        let marks = std::cell::RefCell::new(String::new());
        let mark = |step: &str| {
            let mut text = marks.borrow_mut();
            let comma = if text.is_empty() { "" } else { "," };
            let elapsed = launch_start.elapsed().as_millis();
            text.push_str(&format!("{comma}{step}:{elapsed}"));
        };
        let at_stage = |class: PlatformErrorClass, reason: &str, stage: &str| {
            let mut result = refused(class, reason);
            if let BackendLaunchResult::Refused(ref mut error) = result {
                error
                    .message_args
                    .insert("stage".into(), JsonValue::String(stage.into()));
                if reason == crate::win_mxc_plan::LAUNCH_DEADLINE {
                    mark(stage);
                    let phases = marks.borrow().clone();
                    error
                        .message_args
                        .insert("phase_ms".into(), JsonValue::String(phases));
                }
            }
            result
        };

        let mut launch_end = launch_end(launch_start, &request.deadline, SystemTime::now());
        let prepared_end = prepared_muse.as_ref().map(|launch| launch.end);
        if let Some(end) = prepared_end {
            launch_end = launch_end.min(end);
        }
        let mut slot = match lock_slot_before(&self.slot, launch_end) {
            Ok(slot) => slot,
            Err(_) => {
                return refused(PlatformErrorClass::IoError, "retained_owner_unavailable");
            }
        };
        if slot.start.is_some() {
            return refused(PlatformErrorClass::InvalidInput, "retained_already_started");
        }
        if let Some(reason) = spawn_binding_reason(&slot.bound, request) {
            return refused(PlatformErrorClass::InvalidInput, reason);
        }
        let owner = match slot.owner.take() {
            Some(owner) => owner,
            None => {
                return refused(PlatformErrorClass::InvalidInput, "retained_bind_released");
            }
        };
        attempt.owner = Some(owner.clone());
        let login = slot.config.login.take();
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return at_stage(gate.class, gate.reason, "owner_gate");
        }
        use crate::win_mxc_plan as plan;
        let stage_error = |error: WeftonError| {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(reason)) => reason.as_str(),
                _ => "windows_launch_unverified",
            };
            let class = match (reason, error.code) {
                ("deadline" | "launch_deadline", _) => PlatformErrorClass::Deadline,
                (_, ErrorCode::Forbidden) => PlatformErrorClass::PolicyDenied,
                (_, ErrorCode::Unsupported) => PlatformErrorClass::Unsupported,
                (_, ErrorCode::IoError) => PlatformErrorClass::IoError,
                _ => PlatformErrorClass::InvalidInput,
            };
            let mut result = refused(class, reason);
            if let BackendLaunchResult::Refused(ref mut details) = result {
                if let Some(code @ JsonValue::Number(_)) = error.details.get("win32") {
                    details.message_args.insert("win32".into(), code.clone());
                }
                let fields: &[&str] = match reason {
                    "runtime_identity_changed" => &["field", "path"],
                    "review_scratch_busy"
                    | "review_scratch_unavailable"
                    | "windows_space_scratch_busy"
                    | "windows_space_scratch_unavailable" => &["path"],
                    "session_station_unsafe" => &["field", "principal", "pid"],
                    _ => &[],
                };
                for &key in fields {
                    if let Some(value) = error.details.get(key) {
                        details.message_args.insert(key.into(), value.clone());
                    }
                }
                // A scope or image refusal names what it refused; a launch that ran out of time
                // or could not sample its space names the stage, step and phase timings.
                for key in [
                    "grant",
                    "refused_path",
                    "image",
                    "stage",
                    "unconfirmed_step",
                    "phase_ms",
                ] {
                    if let Some(value @ JsonValue::String(_)) = error.details.get(key) {
                        details.message_args.insert(key.into(), value.clone());
                    }
                }
                if let Some(JsonValue::String(inner)) = error.details.get("phase_ms") {
                    let outer = marks.borrow();
                    let joined = format!("{outer},space({})", inner.replace(',', "+"));
                    details
                        .message_args
                        .insert("phase_ms".into(), JsonValue::String(joined));
                }
                if matches!(
                    reason,
                    "scope_denied"
                        | "image_stage_failed"
                        | "image_digest_mismatch"
                        | "image_cache_unverified"
                        | "image_node_launcher_outside"
                        | "review_scratch_busy"
                        | "review_scratch_unavailable"
                        | "windows_space_scratch_busy"
                        | "windows_space_scratch_unavailable"
                ) {
                    details.message_args.insert(
                        "cause_message".into(),
                        JsonValue::String(error.message.clone()),
                    );
                }
                if (reason == "relay_start_failed" || reason == plan::LAUNCH_DEADLINE)
                    && let Some(stage @ JsonValue::String(value)) = error.details.get("stage")
                    && value.len() <= 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                {
                    details.message_args.insert("stage".into(), stage.clone());
                }
            }
            result
        };
        if slot.config.prepared_muse != prepared_muse.is_some() {
            return refused(PlatformErrorClass::PolicyDenied, "muse_prepared_required");
        }
        let sealed = (|| {
            if let Some(PreparedNativeMuse {
                invocation, key, ..
            }) = prepared_muse
            {
                plan::verify_prepared_muse(request)?;
                let same_cwd = matches!(request.policy.approved_root_identities.as_slice(), [pinned]
                    if invocation.cwd().to_str().is_some_and(|cwd|
                        plan::strip_verbatim_prefix(cwd) == plan::strip_verbatim_prefix(pinned)));
                if !same_cwd
                    || invocation.program() != request.version.canonical_executable_identity
                    || invocation.stdin_input().is_some()
                    || invocation.write_access()
                        != wefton_contracts::launch_scope::RuntimeWriteAccess::Write
                {
                    return Err(refusal("muse_binding_mismatch"));
                }
                plan::check_windows_argv(invocation.program(), invocation.argv())?;
                return Ok((
                    invocation.program().to_owned(),
                    invocation.argv().to_vec(),
                    native_space::NativeCredential::Muse(key),
                ));
            }
            plan::build_mxc_plan(request)?;
            let key = plan::staged_key_from_access_ref(&request.policy.sign_in_store_access_ref);
            if key.is_some_and(|key| key != request.lease.lease_id) {
                return Err(plan::refusal(
                    ErrorCode::Forbidden,
                    "windows_login_lease_mismatch",
                    "The Windows login belongs to a different lease / Windows 登入不屬於此次租約",
                ));
            }
            let login = login.ok_or_else(|| refusal("windows_login_unstaged"))?;
            plan::verify_staged_directory(&login, &request.scope.data_dir_identity)
                .map_err(|error| error.to_wefton_error())?;
            let home =
                match plan::authorize_staged_windows_launch(&login, plan::host_now_utc_secs())
                    .map_err(|error| error.to_wefton_error())?
                {
                    wefton_transports::windows_login::WindowsLaunch::CodexDir {
                        codex_home,
                        ..
                    } => codex_home,
                    _ => {
                        return Err(plan::refusal(
                            ErrorCode::Forbidden,
                            "windows_login_unverified",
                            "The Windows login could not be verified / 無法驗證 Windows 登入",
                        ));
                    }
                };
            // Failover: a selected account's CLI reads auth from that account's own login home
            // (CODEX_HOME); the ambient staged login is still verified above.
            let home = match wefton_transports::account_login::resolve_account_login_env(
                &request.runtime_id,
                &request.account_login_ref,
            )? {
                Some(overlay) => overlay
                    .get(plan::CODEX_HOME_NAME)
                    .map(std::path::PathBuf::from)
                    .unwrap_or(home),
                None => home,
            };
            let (program, argv) = plan::resolve_catalog_launch(request)?;
            Ok((
                program,
                argv,
                native_space::NativeCredential::Codex(Box::new(login), home),
            ))
        })();
        // The restricted token has no network boundary: the network is open and no egress
        // relay is started (a policy that needs one is refused when the space is prepared).
        let (program, argv, credential) = match sealed {
            Ok(sealed) => sealed,
            Err(error) => return stage_error(error),
        };
        mark("sealed");
        let absolute_sample = Instant::now();
        let now = SystemTime::now();
        let Some(absolute) = request
            .deadline
            .absolute_not_after_utc
            .filter(|end| *end > now)
        else {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "wall_bound",
            );
        };
        if matches!(request.deadline.clock_evidence, ClockEvidence::Unconfirmed)
            || request.lease.expires_at_utc <= now
        {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "lease_bound",
            );
        }
        let launch = wefton_contracts::launch_scope::LaunchScope {
            project_id: request.work.project_id.clone(),
            agent_id: request.work.agent_id.clone(),
            session_id: request.work.session_id.clone(),
            mode: if request.policy.work_access == "rw" {
                wefton_contracts::launch_scope::RuntimeWriteAccess::Write
            } else {
                wefton_contracts::launch_scope::RuntimeWriteAccess::Read
            },
        };
        if let Err(error) = owner.verify(&request.scope, &launch, &request.lease) {
            return stage_error(error);
        }
        if Instant::now() >= launch_end {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "before_stage",
            );
        }
        let (program, argv, images) =
            match native_space::stage_recipe(request, program, argv, launch_end) {
                Ok(staged) => staged,
                Err(error) => return stage_error(error),
            };
        if Instant::now() >= launch_end {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "after_stage",
            );
        }
        mark("staged");
        let Some(recheck) = &slot.config.recheck else {
            return refused(
                PlatformErrorClass::PolicyDenied,
                "windows_policy_recheck_unavailable",
            );
        };
        if let Err(error) = recheck(request, &launch, owner.as_ref()) {
            return stage_error(error);
        }
        if Instant::now() >= launch_end {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "after_recheck",
            );
        }
        let mut turn_end = launch_start
            + Duration::from_millis(
                request
                    .deadline
                    .remaining_ms
                    .min(plan::order_caps().turn_max_ms),
            );
        if let Some(absolute_end) =
            absolute_sample.checked_add(absolute.duration_since(now).unwrap_or_default())
        {
            turn_end = turn_end.min(absolute_end);
        }
        if let Some(end) = prepared_end {
            turn_end = turn_end.min(end);
        }
        attempt.workspace = if request.policy.role == "reviewer"
            && let Some(begin) = &slot.config.workspace
        {
            match begin(request, launch_end) {
                Ok(lease) => Some(lease),
                Err(error) => return stage_error(error),
            }
        } else {
            None
        };
        let tag = crate::win_launch::live_tag(&request.request_id);
        let cpu_rate = slot.config.job_limits().cpu_rate_basis_points;
        let worker_channel = slot.config.worker_channel.clone();
        mark("checked");
        if Instant::now() >= launch_end {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "before_space",
            );
        }
        let space = match NativeSpace::prepare(
            request,
            images,
            credential,
            native_space::LaunchBounds {
                launch_end,
                turn_end,
                cpu_rate,
            },
            worker_channel.as_deref(),
        ) {
            Ok(space) => attempt.space.insert(space),
            Err(error) => return stage_error(error),
        };
        space.identity = slot.config.identity_for(request);
        mark(&format!("space({})", space.phases));
        let environment = match (|| {
            space.ready()?;
            space.authorize_login()?;
            recheck(request, &launch, owner.as_ref())?;
            space.environment()
        })() {
            Ok(environment) => environment,
            Err(error) => return stage_error(error),
        };
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return at_stage(gate.class, gate.reason, "ready_to_create");
        }
        // A standalone turn without an assigned task cannot publish a writer candidate.
        if request.policy.role == "worker"
            && request.policy.work_access == "rw"
            && !request.work.task_ids.is_empty()
            && let Some(begin) = &slot.config.workspace
        {
            attempt.workspace = match begin(request, launch_end) {
                Ok(lease) => Some(lease),
                Err(error) => return stage_error(error),
            };
        }
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return at_stage(gate.class, gate.reason, "workspace");
        }
        let remaining_ms = launch_end
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        if remaining_ms == 0 || request.lease.expires_at_utc <= SystemTime::now() {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "precreate_budget",
            );
        }
        let spawn_request = wefton_execution_ports::process::ProcessSpawnRequest {
            command: program,
            argv,
            cwd: space.cwd.clone(),
            environment,
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: PlatformDeadline {
                remaining_ms,
                ..request.deadline.clone()
            },
        };
        let Some(window) = space.window.as_ref() else {
            return refused(
                PlatformErrorClass::PolicyDenied,
                "windows_containment_unverified",
            );
        };
        let suspended = match wefton_process::win_process::spawn_restricted_suspended(
            &space.job,
            &spawn_request,
            &space.plan,
            window,
            Some(&space.images[0].file),
        ) {
            Ok(child) => child,
            Err(error) => {
                if let BackendLaunchResult::Pending(pending) =
                    crate::win_launch::spawn_error_result(request, &tag, true, &error)
                {
                    return BackendLaunchResult::Pending(pending);
                }
                return stage_error(error);
            }
        };
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return at_stage(gate.class, gate.reason, "child_suspended");
        }
        if Instant::now() >= launch_end {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "suspended_check",
            );
        }
        if let Err(error) = space
            .ready()
            .and_then(|()| space.authorize_login())
            .and_then(|()| recheck(request, &launch, owner.as_ref()))
        {
            return stage_error(error);
        }
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return at_stage(gate.class, gate.reason, "ready_to_resume");
        }
        if Instant::now() >= launch_end || Instant::now() >= turn_end {
            return at_stage(
                PlatformErrorClass::Deadline,
                plan::LAUNCH_DEADLINE,
                "preresume_budget",
            );
        }
        let child = match wefton_process::win_process::with_spawn_fault(|| suspended.resume()) {
            Ok(child) => Arc::new(child),
            Err(error) => {
                if let BackendLaunchResult::Pending(pending) =
                    crate::win_launch::spawn_error_result(request, &tag, true, &error)
                {
                    return BackendLaunchResult::Pending(pending);
                }
                return stage_error(error);
            }
        };
        space.runtime = Some(Arc::clone(&child));
        mark("resumed");
        wefton_foundation::eprintln_clean!("windows_launch_phase_ms={}", marks.borrow());
        space.forget_muse_key();
        let observed_limits = match wefton_process::win_process::job_snapshot(&space.job) {
            Ok(snapshot) if snapshot.active_processes > 0 => snapshot.limits,
            _ => return refused(PlatformErrorClass::Unsupported, "job_snapshot_unavailable"),
        };
        let stdin = child.take_stdin();
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let (stdin, stdout, stderr) = match (stdin, stdout, stderr) {
            (Some(stdin), Some(stdout), Some(stderr)) => (stdin, stdout, stderr),
            _ => {
                return refused(PlatformErrorClass::Unsupported, "pipes_unavailable");
            }
        };
        let pid = wefton_process::win_process::owned_process_id(&child);
        let creation = match wefton_process::win_process::owned_process_creation_time(&child) {
            Ok(creation) => creation,
            Err(_) => {
                return refused(PlatformErrorClass::Unsupported, "spawn_failed");
            }
        };
        let tree = {
            let now = std::time::SystemTime::now();
            wefton_contracts::platform_tree_records::ProcessTreeIdentity {
                interface_revision: crate::win_launch::INTERFACE_REVISION.to_string(),
                schema_version: crate::win_launch::SCHEMA_VERSION,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                tree_id: tag.clone(),
                work_identity_ref: request.work.attempt_id.clone(),
                owner_epoch: request.work.owner_epoch,
                boot_identity: "windows-mxc".to_string(),
                root_pid: pid,
                root_start_identity: creation.to_string(),
                supervision_ref: "win-job".to_string(),
                supervision_mechanism: SupervisionMechanism::Job,
                assignment_status: AssignmentStatus::Verified,
                mechanism_evidence_ref: format!(
                    "{}+cpu-bp:{cpu_rate}",
                    retained_evidence_ref(&observed_limits)
                ),
                lifecycle_claim_ref: request.lease.lease_id.clone(),
                backend_invocation_id: request.request_id.clone(),
                launch_version_ref: request.lease.version_identity_ref.clone(),
                created_at: now,
                last_verified_at: now,
            }
        };
        let track = match wefton_process::tree_supervision::track_external_tree(
            &tree,
            Arc::clone(&child),
            &space.job,
            &request.deadline,
        ) {
            Ok(track) => track,
            Err(_) => {
                return refused(PlatformErrorClass::Unsupported, "track_failed");
            }
        };
        debug_assert_eq!(track.creation_time(), creation);
        let mut stdio_refs = [String::new(), String::new(), String::new()];
        for (index, slot_ref) in stdio_refs.iter_mut().enumerate() {
            match stdio_nonce() {
                Ok(nonce) => *slot_ref = retained_stdio_ref(&tag, index, nonce),
                Err(_) => {
                    return refused(PlatformErrorClass::Unsupported, "spawn_nonce_failed");
                }
            }
        }
        let started_at = slot
            .config
            .effective_launch_time
            .unwrap_or_else(std::time::SystemTime::now);
        let started = wefton_contracts::platform_records::StartedTree {
            interface_revision: crate::win_launch::INTERFACE_REVISION.to_string(),
            schema_version: crate::win_launch::SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            work: request.work.clone(),
            tree: tree.clone(),
            selected_version: request.version.clone(),
            effective_policy_revision: request.policy.policy_revision,
            stdio_refs: stdio_refs.to_vec(),
            spawn_control_ref: None,
            spawn_control_availability: SpawnControlAvailability::Available,
            started_at,
        };
        let extra_owners = std::mem::take(&mut slot.config.extra_owners);
        let bound = slot.bound.clone();
        slot.closed_tree = None;
        slot.start = Some(RetainedStart {
            request_id: request.request_id.clone(),
            tree,
            stdio_refs,
            taken: false,
            os: Some(OsLaunch {
                job: RetainedJob::Planned(Box::new(attempt.space.take().expect("prepared space"))),
                stdin: Some(stdin),
                stdout: Some(stdout),
                stderr: Some(stderr),
                track,
            }),
            owner,
            workspace: attempt.workspace.take(),
            extra_owners,
            bound,
            profile_tag: tag,
            owned_cleanup_unconfirmed: false,
        });
        BackendLaunchResult::Started(Box::new(started))
    }
}
