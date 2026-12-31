use super::*;

impl WinMxcRetained {
    pub(super) fn spawn_retained(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        use wefton_contracts::platform_records::{PlatformErrorClass, SpawnControlAvailability};
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};

        let refused =
            |class: PlatformErrorClass, reason: &str| spawn_refused(request, class, reason);
        let refused_with = |class: PlatformErrorClass, reason: &str, cause: &WeftonError| {
            spawn_refused_with_cause(request, class, reason, cause)
        };

        let launch_start = Instant::now();
        let launch_end = launch_end(launch_start, &request.deadline, SystemTime::now());
        let mut slot = match lock_slot_before(&self.slot, launch_end) {
            Ok(slot) => slot,
            Err(_) => {
                return refused(PlatformErrorClass::IoError, "retained_owner_unavailable");
            }
        };
        if slot.config.recheck.is_some()
            || slot
                .bound
                .policy
                .sign_in_store_access_ref
                .starts_with(crate::win_mxc_plan::STAGED_LOGIN_PREFIX)
        {
            drop(slot);
            return self.spawn_planned(request, launch_start, None);
        }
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
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return refused(gate.class, gate.reason);
        }
        if let Err(error) = crate::win_mxc_plan::build_mxc_plan(request) {
            let reason = error
                .details
                .get("reason")
                .and_then(|value| match value {
                    JsonValue::String(text) => Some(text.as_str()),
                    _ => None,
                })
                .unwrap_or("invalid_input");
            let class = match reason {
                "policy_denied" => PlatformErrorClass::PolicyDenied,
                "deadline" | "launch_deadline" => PlatformErrorClass::Deadline,
                _ => PlatformErrorClass::InvalidInput,
            };
            return refused(class, reason);
        }
        let (program, argv) = match crate::win_mxc_plan::resolve_catalog_launch(request) {
            Ok(resolved) => resolved,
            Err(error) => {
                let reason = error
                    .details
                    .get("reason")
                    .and_then(|value| match value {
                        JsonValue::String(text) => Some(text.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "catalog_launch_ref_mismatch".to_string());
                return refused(PlatformErrorClass::InvalidInput, &reason);
            }
        };
        let _image_pins = if request.policy.version_evidence.is_some() {
            match native_space::pin_recipe(request, &program, launch_end) {
                Ok(pins) => Some(pins),
                Err(error) => {
                    // A runtime file changed after admission keeps its own reason and names
                    // the file.
                    let changed = matches!(
                        error.details.get("reason"),
                        Some(JsonValue::String(reason)) if reason == "runtime_identity_changed"
                    );
                    if !changed {
                        return refused(
                            PlatformErrorClass::InvalidInput,
                            "spawn_executable_unverified",
                        );
                    }
                    let mut result =
                        refused(PlatformErrorClass::InvalidInput, "runtime_identity_changed");
                    if let BackendLaunchResult::Refused(ref mut details) = result {
                        for key in ["field", "path"] {
                            if let Some(value) = error.details.get(key) {
                                details.message_args.insert(key.into(), value.clone());
                            }
                        }
                    }
                    return result;
                }
            }
        } else {
            None
        };
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            return refused(gate.class, gate.reason);
        }
        let tag = crate::win_launch::live_tag(&request.request_id);
        let mut limits = slot.config.job_limits();
        limits.job_memory_bytes = super::native_space::effective_job_memory_bytes(request);
        let job = match wefton_process::win_process::create_job_with_limits(&limits) {
            Ok(job) => job,
            Err(_) => return refused(PlatformErrorClass::Unsupported, "job_create_failed"),
        };
        let (job, appcontainer_sid, profile_tag) = if let Some((space, metadata)) =
            slot.config.space.take()
        {
            let profile =
                match crate::win_mxc_os::OwnedSpaceProfile::provision(space, job, metadata) {
                    Ok(profile) => profile,
                    Err(cause) => {
                        return refused_with(
                            PlatformErrorClass::Unsupported,
                            "profile_create_failed",
                            &cause,
                        );
                    }
                };
            let sid = profile.grants().spec().sid.clone();
            (RetainedJob::Owned(Box::new(profile)), sid, String::new())
        } else {
            let mut roots = match native_space::policy_grants(request) {
                Ok(roots) => roots,
                Err(_) => return refused(PlatformErrorClass::InvalidInput, "policy_denied"),
            };
            if let Some(images) = &_image_pins {
                match native_space::image_grants(images) {
                    Ok(images) => roots.extend(images),
                    Err(_) => return refused(PlatformErrorClass::InvalidInput, "policy_denied"),
                }
            }
            let Some(owner) = crate::win_mxc_os::current_owner_identity() else {
                return refused_with(
                    PlatformErrorClass::Unsupported,
                    "profile_create_failed",
                    &WeftonError {
                        code: ErrorCode::Unsupported,
                        message: "the current owner identity is unavailable".to_string(),
                        details: [(
                            "reason".to_string(),
                            JsonValue::String("owner_identity_unavailable".to_string()),
                        )]
                        .into(),
                    },
                );
            };
            let spec = crate::win_mxc_os::SpaceSpec {
                profile_name: tag.clone(),
                sid: Vec::new(),
                roots,
                owner,
                space_id: tag.clone(),
                run_id: request.work.run_id.clone(),
                attempt_id: request.work.attempt_id.clone(),
                data_root: request.scope.data_dir_identity.clone().into(),
            };
            let profile =
                match crate::win_mxc_os::OwnedSpaceProfile::provision_named(spec, job, false) {
                    Ok(profile) => profile,
                    Err(cause) => {
                        return refused_with(
                            PlatformErrorClass::Unsupported,
                            "profile_create_failed",
                            &cause,
                        );
                    }
                };
            let sid = profile.grants().spec().sid.clone();
            (RetainedJob::Owned(Box::new(profile)), sid, String::new())
        };
        let observed_limits = match wefton_process::win_process::job_snapshot(job.job()) {
            Ok(snapshot) => snapshot.limits,
            Err(_) => {
                if cleanup_failed_launch(job).is_err() {
                    return refused(
                        PlatformErrorClass::IoError,
                        "retained_profile_cleanup_unconfirmed",
                    );
                }
                return refused(PlatformErrorClass::Unsupported, "job_create_failed");
            }
        };
        let program_path = std::path::Path::new(&program);
        if !program_path.is_absolute()
            || std::fs::canonicalize(program_path)
                .map(|canonical| !canonical.is_file())
                .unwrap_or(true)
        {
            if cleanup_failed_launch(job).is_err() {
                return refused(
                    PlatformErrorClass::IoError,
                    "retained_profile_cleanup_unconfirmed",
                );
            }
            return refused(
                PlatformErrorClass::Unsupported,
                "spawn_executable_unavailable",
            );
        }
        let cwd = match request
            .policy
            .approved_root_identities
            .first()
            .and_then(|root| std::fs::canonicalize(root).ok())
            .and_then(|canonical| {
                canonical.to_str().map(|s| {
                    std::path::PathBuf::from(crate::win_mxc_plan::strip_verbatim_prefix(s))
                })
            }) {
            Some(cwd) => cwd,
            None => {
                if cleanup_failed_launch(job).is_err() {
                    return refused(
                        PlatformErrorClass::IoError,
                        "retained_profile_cleanup_unconfirmed",
                    );
                }
                return refused(
                    PlatformErrorClass::Unsupported,
                    "spawn_work_root_unavailable",
                );
            }
        };
        let parent: std::collections::BTreeMap<String, String> = std::env::vars().collect();
        let env_block = crate::win_mxc_plan::filter_env(
            &parent,
            &request.policy.env_name_allowlist,
            &request.policy.secret_ref_names,
        );
        let mut environment: wefton_contracts::child_env::ChildEnvironment =
            env_block.into_iter().collect();
        // Laid over the copied environment last; see the planned launch.
        let identity = slot.config.identity_for(request);
        for (name, value) in wefton_execution_ports::git_identity::launch_env(&identity) {
            environment.retain(|key, _| !key.eq_ignore_ascii_case(&name));
            environment.insert(name, value);
        }
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            if cleanup_failed_launch(job).is_err() {
                return refused(
                    PlatformErrorClass::IoError,
                    "retained_profile_cleanup_unconfirmed",
                );
            }
            return refused(gate.class, gate.reason);
        }
        let elapsed_ms = launch_start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let spawn_request = wefton_execution_ports::process::ProcessSpawnRequest {
            command: program,
            argv,
            cwd,
            environment,
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: request.deadline.operation_id.clone(),
                phase: "spawn".to_string(),
                remaining_ms: request
                    .deadline
                    .remaining_ms
                    .saturating_sub(elapsed_ms)
                    .min(10_000),
                absolute_not_after_utc: request.deadline.absolute_not_after_utc,
                clock_evidence: request.deadline.clock_evidence.clone(),
            },
        };
        let spawn = wefton_process::win_process::with_spawn_fault(|| {
            let child = wefton_process::win_process::spawn_in_job_suspended_checked_appcontainer(
                job.job(),
                &spawn_request,
                &appcontainer_sid,
                None,
            )?;
            let RetainedJob::Owned(profile) = &job else {
                return Err(unconfirmed("retained_owner_unavailable"));
            };
            profile
                .grants()
                .record_recovery(profile.job(), &child, launch_end)?;
            child.resume()
        });
        let child = match spawn {
            Ok(child) => child,
            Err(error) => {
                if cleanup_failed_launch(job).is_err() {
                    return refused(
                        PlatformErrorClass::IoError,
                        "retained_profile_cleanup_unconfirmed",
                    );
                }
                let expired = matches!(
                    error.details.get("reason"),
                    Some(JsonValue::String(reason)) if reason == "spawn_deadline_expired"
                );
                if expired {
                    return refused(
                        PlatformErrorClass::Deadline,
                        crate::win_mxc_plan::LAUNCH_DEADLINE,
                    );
                }
                if let BackendLaunchResult::Pending(pending) =
                    crate::win_launch::spawn_error_result(request, &tag, true, &error)
                {
                    return BackendLaunchResult::Pending(pending);
                }
                let reason = match error.details.get("reason") {
                    Some(JsonValue::String(reason))
                        if matches!(reason.as_str(), "desktop_failed" | "policy_failed") =>
                    {
                        reason
                    }
                    _ => "spawn_failed",
                };
                let mut result = refused(PlatformErrorClass::Unsupported, reason);
                if let BackendLaunchResult::Refused(ref mut details) = result
                    && let Some(code @ JsonValue::Number(_)) = error.details.get("win32")
                {
                    details.message_args.insert("win32".into(), code.clone());
                }
                return result;
            }
        };
        if let Some(gate) = gate_slot(&slot, request, launch_start) {
            if cleanup_failed_launch(job).is_err() {
                return refused(
                    PlatformErrorClass::IoError,
                    "retained_profile_cleanup_unconfirmed",
                );
            }
            return refused(gate.class, gate.reason);
        }
        if !wefton_process::win_process::is_process_in_job(job.job(), &child).unwrap_or(false) {
            if cleanup_failed_launch(job).is_err() {
                return refused(
                    PlatformErrorClass::IoError,
                    "retained_profile_cleanup_unconfirmed",
                );
            }
            return refused(PlatformErrorClass::Unsupported, "assign_failed");
        }
        let child = Arc::new(child);
        let stdin = child.take_stdin();
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let (stdin, stdout, stderr) = match (stdin, stdout, stderr) {
            (Some(stdin), Some(stdout), Some(stderr)) => (stdin, stdout, stderr),
            _ => {
                if cleanup_failed_launch(job).is_err() {
                    return refused(
                        PlatformErrorClass::IoError,
                        "retained_profile_cleanup_unconfirmed",
                    );
                }
                return refused(PlatformErrorClass::Unsupported, "pipes_unavailable");
            }
        };
        let pid = wefton_process::win_process::owned_process_id(&child);
        let creation = match wefton_process::win_process::owned_process_creation_time(&child) {
            Ok(creation) => creation,
            Err(_) => {
                if cleanup_failed_launch(job).is_err() {
                    return refused(
                        PlatformErrorClass::IoError,
                        "retained_profile_cleanup_unconfirmed",
                    );
                }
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
                mechanism_evidence_ref: retained_evidence_ref(&observed_limits),
                lifecycle_claim_ref: request.lease.lease_id.clone(),
                backend_invocation_id: request.request_id.clone(),
                launch_version_ref: request.lease.version_identity_ref.clone(),
                created_at: now,
                last_verified_at: now,
            }
        };
        let mut stdio_refs = [String::new(), String::new(), String::new()];
        for (index, slot_ref) in stdio_refs.iter_mut().enumerate() {
            match stdio_nonce() {
                Ok(nonce) => *slot_ref = retained_stdio_ref(&tag, index, nonce),
                Err(_) => {
                    if cleanup_failed_launch(job).is_err() {
                        return refused(
                            PlatformErrorClass::IoError,
                            "retained_profile_cleanup_unconfirmed",
                        );
                    }
                    return refused(PlatformErrorClass::Unsupported, "spawn_nonce_failed");
                }
            }
        }
        let track = match wefton_process::tree_supervision::track_external_tree(
            &tree,
            Arc::clone(&child),
            job.job(),
            &request.deadline,
        ) {
            Ok(track) => track,
            Err(_) => {
                if cleanup_failed_launch(job).is_err() {
                    return refused(
                        PlatformErrorClass::IoError,
                        "retained_profile_cleanup_unconfirmed",
                    );
                }
                return refused(PlatformErrorClass::Unsupported, "track_failed");
            }
        };
        debug_assert_eq!(track.creation_time(), creation);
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
                job,
                stdin: Some(stdin),
                stdout: Some(stdout),
                stderr: Some(stderr),
                track,
            }),
            owner,
            workspace: None,
            extra_owners,
            bound,
            profile_tag,
            owned_cleanup_unconfirmed: false,
        });
        BackendLaunchResult::Started(Box::new(started))
    }

    pub(super) fn take_owned_stdio(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        refs: &[String],
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        let end = bounded_end(&request.deadline);
        let mut slot =
            lock_slot_before(&self.slot, end).map_err(|_| conflict("retained_tree_mismatch"))?;
        match slot.process.cancellation_requested(&request.cancel_ref) {
            Ok(false) => {}
            Ok(true) => return Err(conflict("retained_take_cancelled")),
            Err(_) => return Err(unconfirmed("retained_cancel_unchecked")),
        }
        let start = slot
            .start
            .as_mut()
            .ok_or_else(|| conflict("retained_tree_mismatch"))?;
        validate_start(request, tree, start)?;
        if start.stdio_refs.as_slice() != refs {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "The retained stdio references do not match / 保留的標準輸入輸出參照不符"
                    .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("retained_stdio_mismatch".into()),
                )]
                .into(),
            });
        }
        if start.taken {
            return Err(WeftonError {
                code: ErrorCode::PluginNotReady,
                message:
                    "The retained stdio streams were already taken / 保留的標準輸入輸出串流已被取用"
                        .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("retained_stdio_taken".into()),
                )]
                .into(),
            });
        }
        let os = start
            .os
            .as_mut()
            .ok_or_else(|| unconfirmed("retained_pipes_unavailable"))?;
        let stdin = os.stdin.take();
        let stdout = os.stdout.take();
        let stderr = os.stderr.take();
        #[cfg(feature = "test-runtime")]
        let stderr = if stderr.is_some()
            && std::env::var("WEFTON_TEST_MXC_OS_CASE").as_deref() == Ok("missing-stderr")
        {
            wefton_foundation::eprintln_clean!("test MXC boundary: original stderr lost");
            None
        } else {
            stderr
        };
        match (stdin, stdout, stderr) {
            (Some(stdin), Some(stdout), Some(stderr)) => {
                start.taken = true;
                Ok(wefton_execution_ports::process::ChildHandle {
                    tree: start.tree.clone(),
                    stdin: Box::new(stdin),
                    stdout: Box::new(stdout),
                    stderr: Box::new(stderr),
                })
            }
            _ => Err(unconfirmed("retained_pipes_unavailable")),
        }
    }

    pub(super) fn stop_owned(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        let end = bounded_end(&request.deadline);
        if Instant::now() >= end {
            return Err(unconfirmed("cleanup_unconfirmed"));
        }
        let slot =
            lock_slot_before(&self.slot, end).map_err(|_| conflict("retained_tree_mismatch"))?;
        let start = slot
            .start
            .as_ref()
            .ok_or_else(|| conflict("retained_tree_mismatch"))?;
        validate_start(request, tree, start)?;
        let os = start
            .os
            .as_ref()
            .ok_or_else(|| unconfirmed("retained_pipes_unavailable"))?;
        if Instant::now() >= end {
            return Err(unconfirmed("cleanup_unconfirmed"));
        }
        if let RetainedJob::Planned(space) = &os.job {
            return space.stop(end);
        }
        terminate_and_verify(os.job.job(), "retained_stop_unconfirmed", end)
    }

    pub(super) fn close_owned(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<bool, WeftonError> {
        let end = bounded_end(&request.deadline);
        if Instant::now() >= end {
            return Err(unconfirmed("cleanup_unconfirmed"));
        }
        let mut slot =
            lock_slot_before(&self.slot, end).map_err(|_| conflict("retained_tree_mismatch"))?;
        if Instant::now() >= end {
            return Err(unconfirmed("cleanup_unconfirmed"));
        }
        if slot.start.is_none()
            && slot.closed_tree.as_ref() == Some(tree)
            && lifecycle_binding_ok(request, &slot.bound.original.request_id, tree, &slot.bound)
        {
            return Ok(false);
        }
        let start = slot
            .start
            .as_mut()
            .ok_or_else(|| conflict("retained_tree_mismatch"))?;
        validate_start(request, tree, start)?;
        if let Some(OsLaunch {
            job: RetainedJob::Planned(space),
            ..
        }) = start.os.as_mut()
        {
            space.close(end)?;
            let workspace = start.workspace.clone();
            let owner = start.owner.clone();
            drop(slot);
            if let Some(workspace) = workspace {
                workspace.verified_closed(tree, end)?;
            }
            owner.release_after_verified_close()?;
            slot = lock_slot_before(&self.slot, end)?;
            let start = slot
                .start
                .as_ref()
                .ok_or_else(|| conflict("retained_tree_mismatch"))?;
            validate_start(request, tree, start)?;
            finish_close_profile(&mut slot, |_| true)?;
            return Ok(true);
        }
        if start.owned_cleanup_unconfirmed {
            return Err(unconfirmed("retained_profile_cleanup_unconfirmed"));
        }
        if let Some(os) = start.os.as_ref() {
            terminate_and_verify(os.job.job(), "retained_close_unconfirmed", end)?;
        }
        if start
            .os
            .as_ref()
            .is_some_and(|os| matches!(os.job, RetainedJob::Owned(_)))
            && let Some(OsLaunch {
                job: RetainedJob::Owned(profile),
                track,
                ..
            }) = start.os.take()
        {
            drop(track);
            if profile.close(end).is_err() {
                start.owned_cleanup_unconfirmed = true;
                return Err(unconfirmed("retained_profile_cleanup_unconfirmed"));
            }
        }
        finish_close_profile(&mut slot, crate::win_mxc_os::delete_profile)?;
        Ok(true)
    }
}
