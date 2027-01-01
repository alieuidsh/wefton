use super::{GroupEntry, WindowsState};

#[cfg(target_os = "linux")]
#[path = "session_restart.rs"]
pub(crate) mod restart;

#[path = "session_windows.rs"]
pub(crate) mod session_windows;

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(dispatch as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(windows)]
    let windows = Some(dispatch as super::OutputHandler);
    #[cfg(not(windows))]
    let windows = Some(session_windows::session_run_check as super::OutputHandler);
    GroupEntry {
        group: "session",
        linux,
        windows,
        windows_state: WindowsState::Pending("windows_session_once_required"),
    }
}

pub(crate) fn is_recovery(argv: &[String]) -> bool {
    matches!(
        argv.get(1).map(String::as_str),
        Some("recover" | "holds" | "release")
    )
}

#[cfg(any(target_os = "linux", windows))]
fn dispatch(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    if is_recovery(argv) {
        return recovery::run(argv, context, out);
    }
    // Refuse a quota bypass before session preflight reads project state.
    if let Some(wefton_sessions::session_command::ParsedSessionCommand::Run(options)) =
        crate::n01_session_command::parse_session_for_mcp(argv)
    {
        crate::app_entry::session_dispatch::check_quota_override(&options, context)?;
    }
    let mut translated = argv.to_vec();
    for i in 1..translated.len() {
        if let Some(path) = translated[i].strip_prefix("--instructions=") {
            translated[i] = format!(
                "--instructions={}",
                crate::context_defaults::translate_cli_path(path)?
            );
        } else if translated[i] == "--instructions" && i + 1 < translated.len() {
            translated[i + 1] = crate::context_defaults::translate_cli_path(&translated[i + 1])?;
        }
    }
    let argv = translated.as_slice();
    #[cfg(target_os = "linux")]
    return crate::code_index_triggers::session_linux(argv, context, out);
    #[cfg(all(windows, target_arch = "x86_64"))]
    return crate::n01_session_command::windows_once(argv, context, out);
    #[cfg(all(windows, not(target_arch = "x86_64")))]
    return session_windows::session_run_check(argv, context, out);
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) mod recovery {
    use crate::n01_commands::shared::{Flags, io_failure};
    use serde_json::{Value, json};
    use std::{io::Write, sync::Arc, time::Duration};
    use wefton_cli::cli_output::ExitCode;
    use wefton_contracts::platform_recovery_records::RecoveryReconcileStatus;
    use wefton_feature_ports::commands::{
        GlobalContext,
        flags::{SESSION_HOLDS, SESSION_RECOVER, SESSION_RELEASE},
    };
    use wefton_feature_ports::compose::QueueRecorder;
    use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
    use wefton_sessions::sessions::recovery_provider::{
        BoundRecoveryProvider, HOLDS, recovery_line, refusal,
    };
    use wefton_state_ports::store::{StatePorts, StoredRecord};

    fn field<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
        match row.fields.get(name) {
            Some(JsonValue::String(s)) => Some(s),
            _ => None,
        }
    }

    fn open(context: &GlobalContext, read_only: bool) -> Result<Arc<dyn StatePorts>, WeftonError> {
        use wefton_maintenance::ops_read_only::{ReadOnlyCredentials, ReadOnlyStatePorts};
        use wefton_state_ports::filesystem::LocalFolderGuard;
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{
            FileStoreOptions, open_pinned_file_store, storage_state_ports,
        };
        let root = &context.data_dir;
        wefton_host_state::core_synced_folders::SyncedFolderGuard.assert_local_folder(root)?;
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root)?;
        let lock_timeout = Duration::from_secs(10);
        let pin = wefton_storage::st_must_exist::pin_data_dir(root)?;
        let store = open_pinned_file_store(
            &pin,
            FileStoreOptions {
                dir: root.clone(),
                lock_timeout,
                max_cache_bytes: 0,
            },
        );
        let audit = open_audit_log(AuditLogOptions {
            file: root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout,
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        });
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(ReadOnlyCredentials),
        ));
        if read_only {
            Ok(Arc::new(ReadOnlyStatePorts::new(state)))
        } else {
            Ok(state)
        }
    }

    fn holder(
        store: &dyn wefton_state_ports::store::StorePort,
        project: &str,
    ) -> Result<Value, WeftonError> {
        use wefton_execution_ports::clock::ClockPort;
        let Some(row) = store.get("lifecycle-claims", &format!("epoch:host-service:{project}"))?
        else {
            return Ok(Value::Null);
        };
        let number = |key| match row.fields.get(key) {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
            _ => None,
        };
        let Some(pid) = number("pid").and_then(|n| u32::try_from(n).ok()) else {
            return Ok(Value::Null);
        };
        let Some(start) = field(&row, "startIdentity") else {
            return Ok(Value::Null);
        };
        let Some(boot) = field(&row, "bootIdentity") else {
            return Ok(Value::Null);
        };
        if wefton_process::owner_process::start_identity(pid).as_deref() != Some(start)
            || wefton_process::clock::NativeClock
                .boot_identity()
                .ok()
                .as_deref()
                != Some(boot)
        {
            return Ok(Value::Null);
        }
        Ok(
            json!({"pid":pid,"startIdentity":start,"bootIdentity":boot,"epoch":number("epoch"),"acquiredAt":number("acquiredAt")}),
        )
    }

    pub(crate) fn list(state: &dyn StatePorts, project: &str) -> Result<Value, WeftonError> {
        let store = state.project_store(project)?;
        let rows = store.list(HOLDS, &|r| field(r, "outcome").is_none())?;
        let holds: Vec<_> = rows
            .iter()
            .map(|row| {
                let reason = field(row, "reason").unwrap_or("recovery_evidence_missing");
                let since = match row.fields.get("since") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(n),
                    _ => None,
                };
                json!({
                    "work": field(row, "work"),
                    "hold": row.id,
                    "reason": reason,
                    "message": recovery_line(reason),
                    "since": since,
                    "action": field(row, "humanActionKey"),
                    "effect": field(row, "effect"),
                    "attempt": field(row, "attemptRef")
                })
            })
            .collect();
        let effects = store
            .list("tasks_messages_recovery", &|r| {
                field(r, "kind") == Some("dispatch_intent")
                    && matches!(field(r, "effect"), Some("accepted" | "settled"))
            })?
            .len();
        let receipts = store.list("settled-replies", &|_| true)?;
        let resolved = store.list(HOLDS, &|r| field(r, "outcome").is_some())?;
        let settlements = receipts.len()
            + resolved
                .iter()
                .filter(|r| {
                    field(r, "outcome") == Some("settled")
                        && !receipts
                            .iter()
                            .any(|receipt| field(receipt, "message_id") == field(r, "work"))
                })
                .count();
        let decisions = store.list("recovery-decisions", &|_| true)?;
        let count = |action: &str| {
            decisions
                .iter()
                .filter(|r| field(r, "action") == Some(action))
                .count()
        };
        let replays = count("restart");
        Ok(json!({
            "holds":holds,
            "counts":{"effects":effects,"settlements":settlements,"replays":replays,"holds":holds.len()},
            "decisionCounts":{"restart":replays,"settle":count("settle"),"hold":holds.len(),"release":resolved.len()},
            "holder":holder(store,project)?
        }))
    }

    fn release(
        state: &dyn StatePorts,
        project: &str,
        flags: &Flags,
        context: &GlobalContext,
    ) -> Result<(Value, ExitCode), WeftonError> {
        use wefton_cli::cli_context::is_valid_human_actor;
        use wefton_state_ports::audit::{
            AuditRelayBudget, relay_audit_obligations, sanitize_audit_event,
        };
        use wefton_state_ports::store::{
            AuditObligation, AuditedChange, project_lock::ProjectLock,
        };
        let invalid = || refusal("recovery_release_invalid");
        let required = |key| {
            if flags.all(key).len() != 1 {
                return Err(invalid());
            }
            flags
                .value(key)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(invalid)
        };
        let work = required("work")?;
        let reason = required("reason")?;
        let outcome = required("outcome")?;
        if !matches!(outcome, "settled" | "abandoned") || flags.all("actor").len() > 1 {
            return Err(invalid());
        }
        // Who releases is decided here, like the command dispatch decides
        // every caller: a bound agent acts as itself (naming anyone else
        // refuses); anyone else names --actor (or inherits the terminal
        // default), and a person inside a sandbox or worker mode never
        // counts. Only a well-shaped actor claim reaches the authority
        // below.
        let bound: Option<String> = match wefton_cli::caller::binding() {
            wefton_cli::caller::Binding::Agent(id) => Some(format!("agent:{id}")),
            wefton_cli::caller::Binding::Broken(_) => {
                return Err(refusal("recovery_release_actor_not_human"));
            }
            wefton_cli::caller::Binding::Absent => {
                context.actor.clone().filter(|a| a.starts_with("agent:"))
            }
        };
        let claimed = flags.value("actor").map(str::to_owned);
        let actor = match (bound, claimed) {
            (Some(bound), Some(claimed)) if claimed != bound => {
                return Err(refusal("recovery_release_actor_not_human"));
            }
            (Some(bound), _) => bound,
            (None, Some(claimed)) => claimed,
            // No binding and no flag: inherit the terminal default (a
            // person name or nothing), or refuse when nobody is named.
            (None, None) => flags
                .actor(context)
                .map_err(|_| refusal("recovery_release_actor_not_human"))?,
        };
        if wefton_policy_rules::rbac::agent_id_of(&actor).is_none() && !is_valid_human_actor(&actor)
        {
            return Err(refusal("recovery_release_actor_not_human"));
        }
        if is_valid_human_actor(&actor) && !wefton_cli::cli_context::outside_sandbox() {
            return Err(refusal("recovery_release_actor_not_human"));
        }
        // Recovery releases held work: the top authority of the project
        // decides, a person or the agent holding its live lease.
        let holder = state
            .project_store(project)
            .ok()
            .and_then(|store| store.get("leases", project).ok())
            .flatten()
            .and_then(|row| match row.fields.get("leaderId") {
                Some(wefton_foundation::core_error::JsonValue::String(holder)) => {
                    match row.fields.get("expiresAt") {
                        Some(wefton_foundation::core_error::JsonValue::String(expires))
                            if expires.as_str()
                                > wefton_agents::lease_store::lease_time_text(
                                    std::time::SystemTime::now(),
                                )
                                .as_str() =>
                        {
                            Some(holder.clone())
                        }
                        _ => None,
                    }
                }
                _ => None,
            });
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor: &actor,
            leader_id: holder.as_deref(),
        }) {
            return Err(wefton_policy_rules::lead::leader_required(
                "session release",
                Some(project),
                holder.as_deref(),
            ));
        }
        use wefton_contracts::platform_tree_records::TreeLivenessStatus as Live;
        use wefton_sessions::sessions::recovery_identity::held_identity;
        let mut scope = wefton_host_state::platform_scope::platform_scope(&context.data_dir)?;
        scope.project_id = Some(project.into());
        let store = state.project_store(project)?;
        let lookup = || {
            let mut rows = store.list(HOLDS, &|r| {
                field(r, "outcome").is_none() && (field(r, "work") == Some(work) || r.id == work)
            })?;
            if rows.len() != 1 {
                return Err(refusal("recovery_release_not_held"));
            }
            Ok(rows.remove(0))
        };
        let target = held_identity(store, &scope, &lookup()?)?;
        let guard = wefton_lifecycle::supervisor::SessionReleaseGuard::acquire(state, &target)?
            .ok_or_else(|| refusal("recovery_busy"))?;
        let lock = ProjectLock::acquire(state.store(), project).map_err(|e| {
            if matches!(e.details.get("reason"), Some(JsonValue::String(s)) if s == "lock_timeout")
            {
                refusal("recovery_busy")
            } else {
                e
            }
        })?;
        let mut row = lookup()?;
        if held_identity(store, &scope, &row)? != target {
            return Err(refusal("recovery_owner_stale"));
        }
        let release_id = format!("recovery.release:{}", row.id);
        let work = field(&row, "work").ok_or_else(invalid)?.to_owned();
        let key = format!(
            "audit.obligation/{}",
            release_id
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let text = |s: &str| JsonValue::String(s.to_owned());
        let held = wefton_foundation::redact::held_value_registry();
        let event = sanitize_audit_event(
            &actor,
            "recovery.release",
            &JsonValue::Object([("projectId".into(), text(project))].into()),
            &text(&row.id),
            &JsonValue::Object(
                [
                    ("work".into(), text(&work)),
                    ("releaseId".into(), text(&release_id)),
                    ("attemptRef".into(), text(&target.attempt_id)),
                    (
                        "epoch".into(),
                        JsonValue::Number(JsonNumber::Unsigned(target.owner_epoch)),
                    ),
                    ("reason".into(), text(reason)),
                    ("outcome".into(), text(outcome)),
                    ("outboxKey".into(), text(&key)),
                ]
                .into(),
            ),
            &held,
        )?;
        row.fields.extend([
            ("outcome".into(), text(outcome)),
            ("releaseActor".into(), text(&actor)),
            ("releaseId".into(), text(&release_id)),
            ("releaseReason".into(), text(reason)),
            ("action".into(), text("release")),
        ]);
        let clock = wefton_process::clock::NativeClock;
        let mut release = wefton_sessions::session_command::restart::prepare_release(
            &lock, store, &clock, &target, &row,
        )?;
        release.changes.push(AuditedChange::Replace {
            collection: HOLDS.into(),
            record: row,
        });
        let process = wefton_process::tree_supervision::native_tree_supervisor(false);
        let (live, delete) = guard
            .probe(&process, &clock, release.never_started)
            .map_err(|_| refusal("recovery_tree_unconfirmed"))?;
        match live {
            Live::Dead => {}
            Live::AliveMatch => return Err(refusal("recovery_tree_live")),
            Live::IdentityMismatch => return Err(refusal("recovery_identity_foreign")),
            _ => return Err(refusal("recovery_tree_unconfirmed")),
        }
        release.changes.extend(delete);
        store.commit_audited_at_head(
            &release.changes,
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        )?;
        lock.release()?;
        drop(guard);
        let start = std::time::Instant::now();
        relay_audit_obligations(
            state,
            &context.data_dir.join("locks/audit-obligations.lock"),
            Some(project),
            &held,
            &mut AuditRelayBudget {
                max_clear_attempts: 3,
                max_rows: 64,
                max_steps: 512,
                max_elapsed: Duration::from_secs(10),
                rows_used: 0,
                steps_used: 0,
                cleared: 0,
                last_elapsed: Duration::ZERO,
            },
            &|| start.elapsed(),
        )?;
        Ok((
            json!({"reason":"recovery_released","message":recovery_line("recovery_released"),
            "work":work,"outcome":outcome,"actor":actor,"releaseId":release_id}),
            ExitCode::Success,
        ))
    }

    fn execute(argv: &[String], context: &GlobalContext) -> Result<(Value, ExitCode), WeftonError> {
        let listing = argv[1] == "holds";
        let invalid = || refusal("recovery_arguments_invalid");
        let flags = Flags::parse_declared(
            &argv[2..],
            if argv[1] == "release" {
                SESSION_RELEASE
            } else if listing {
                SESSION_HOLDS
            } else {
                SESSION_RECOVER
            },
        )
        .map_err(|_| invalid())?;
        // `holds` reads like the other list commands: an exported
        // WEFTON_PROJECT fills a missing --project.
        let project = if listing {
            flags.project(context).ok_or_else(invalid)?
        } else {
            flags.value("project").ok_or_else(invalid)?.to_string()
        };
        let project = project.as_str();
        let projects = flags.all("project").len();
        if !flags.words.is_empty()
            || projects > 1
            || (!listing && projects != 1)
            || flags.all("session").len() > 1
        {
            return Err(invalid());
        }
        if wefton_foundation::core_ids::validate_id(project).is_err() || !context.data_dir.is_dir()
        {
            return Err(refusal("recovery_project_unknown"));
        }
        let dry = flags.has("dry-run");
        let state = open(context, listing || dry)?;
        if state.store().get("projects", project)?.is_none() {
            return Err(refusal("recovery_project_unknown"));
        }
        if argv[1] == "release" {
            return release(state.as_ref(), project, &flags, context);
        }
        if listing {
            let value = list(state.as_ref(), project)?;
            if value["counts"]["holds"].as_u64().is_some_and(|n| n > 0) {
                crate::guide_hint::held(Some(project));
            }
            return Ok((value, ExitCode::Success));
        }
        let mut scope = wefton_host_state::platform_scope::platform_scope(&context.data_dir)?;
        scope.project_id = Some(project.into());
        let clock = Arc::new(wefton_process::clock::NativeClock);
        // Session recover composes no services of its own, so its
        // settlement records into a local recorder: a requeue it commits is
        // runner-visible work again. The command drains it through the one
        // composition exit below, on success and on failure after commit.
        let queue = Arc::new(wefton_feature_ports::compose::QueueRecorder::default());
        let wake_queue = queue.clone();
        state.set_wake_note(Some(Arc::new(move |project: &str| {
            wake_queue.note_queued_work(project);
        })));
        let messages = Arc::new(
            wefton_messages::tasks_messages::recovery_settlement::production_settlement(
                state.clone(),
                clock.clone(),
            ),
        );
        let store = state.project_store(project)?;
        let session = flags.value("session");
        let host = wefton_process::native_runner_host(None)?;
        let route_recovery = wefton_agents::runner_svc::recover_routed_messages(
            state.clone(),
            clock.clone(),
            &host,
            project,
            None,
            dry,
        );
        let routes_pending = match route_recovery {
            Ok(pending) => pending,
            Err(error) => {
                drain_recovery_queue(context, &queue);
                return Err(error);
            }
        };
        let legacy = || {
            BoundRecoveryProvider::new(messages)
                .with_state(state.clone(), &context.data_dir)
                .with_clock(clock)
                .recover_project(scope.clone(), session, dry)
        };
        // Both recover paths can commit runner-visible work after this
        // point (the legacy settlement notes the local queue; the restart
        // flow forwards its composition's notes into it), so every exit
        // below drains the queue: a recover that committed work and then
        // failed still starts the runner. The list reads above committed
        // nothing and drain nothing.
        #[cfg(target_os = "linux")]
        let mut results = if !store
            .list("tasks_messages_recovery", &|r| {
                field(r, "session_id").is_some()
            })?
            .is_empty()
            || !store
                .list("recovery-decisions", &|r| {
                    field(r, "action") == Some("restart")
                })?
                .is_empty()
        {
            match super::restart::command(context, &scope, session, dry, &queue) {
                Ok(results) => results,
                Err(error) => {
                    drain_recovery_queue(context, &queue);
                    return Err(error);
                }
            }
        } else {
            match legacy() {
                Ok(results) => results,
                Err(error) => {
                    drain_recovery_queue(context, &queue);
                    return Err(error);
                }
            }
        };
        #[cfg(not(target_os = "linux"))]
        let mut results = match legacy() {
            Ok(results) => results,
            Err(error) => {
                drain_recovery_queue(context, &queue);
                return Err(error);
            }
        };
        let released = match store.list(HOLDS, &|r| field(r, "outcome").is_some()) {
            Ok(released) => released,
            Err(error) => {
                drain_recovery_queue(context, &queue);
                return Err(error);
            }
        };
        results.retain(|result| {
            if wefton_sessions::sessions::recovery_provider::unidentified_evidence(result) {
                return true;
            }
            !result.items.iter().any(|item| {
                released.iter().any(|r| {
                    field(r, "work") == Some(&item.work_identity_ref)
                        && field(r, "attemptRef") == item.attempt_ref.as_deref()
                })
            })
        });
        let (status, exit) = if routes_pending
            || results
                .iter()
                .any(|r| r.status == RecoveryReconcileStatus::Pending)
        {
            ("Pending", ExitCode::RuntimeFailure)
        } else if results
            .iter()
            .any(|r| r.status != RecoveryReconcileStatus::Complete)
        {
            crate::guide_hint::held(Some(project));
            ("Blocked", ExitCode::RefusedTerminal)
        } else {
            ("Complete", ExitCode::Success)
        };
        let items: Vec<_> = results
            .iter()
            .flat_map(|result| &result.items)
            .map(|item| {
                json!({
                    "work": item.work_identity_ref,
                    "reason": item.reason_code,
                    "message": recovery_line(&item.reason_code),
                    "action": item.human_action_key
                })
            })
            .collect();
        let mut value = json!({"status": status, "dryRun": dry, "items": items});
        if exit == ExitCode::Success {
            value["reason"] = json!("recovery_complete");
            value["message"] = json!(recovery_line("recovery_complete"));
        }
        drain_recovery_queue(context, &queue);
        Ok((value, exit))
    }

    /// Drain session recover's local queue recorder through the single
    /// composition exit: re-note what the settlement recorded into a fresh
    /// composition, whose exit starts the runner once per noted project. A
    /// recover that requeued nothing notes nothing and composes nothing, so
    /// the common path is unchanged. Never fails and never changes the
    /// command's result.
    #[cfg(target_os = "linux")]
    fn drain_recovery_queue(context: &GlobalContext, queue: &Arc<QueueRecorder>) {
        let noted = queue.take_queued_projects();
        if noted.is_empty() {
            return;
        }
        let _ = crate::n01_session_command::with_services_no_bootstrap(
            context,
            None,
            |_set, handles| {
                if let Ok(composed) = wefton_feature_ports::compose::queue_recorder(handles) {
                    for project in &noted {
                        composed.note_queued_work(project);
                    }
                }
                Ok::<(), WeftonError>(())
            },
        );
    }

    #[cfg(not(target_os = "linux"))]
    fn drain_recovery_queue(_context: &GlobalContext, _queue: &Arc<QueueRecorder>) {}

    fn handler_outcome(error: &WeftonError) -> (&str, ExitCode) {
        match error.details.get("reason") {
            Some(JsonValue::String(s))
                if matches!(
                    s.as_str(),
                    "claim_lost"
                        | "lifecycle_claim_stale"
                        | "lock_ownership_lost"
                        | "lock_timeout"
                        | "lock_filesystem_unsupported"
                        | "lock_dir_foreign_owner"
                ) =>
            {
                (s.as_str(), ExitCode::RefusedTerminal)
            }
            Some(JsonValue::String(s)) if s.starts_with("recovery_") => {
                (s.as_str(), ExitCode::RefusedTerminal)
            }
            // The authority wall speaks the project's refusal reasons; a
            // denied release is terminal, never a settlement to retry.
            Some(JsonValue::String(s))
                if s.as_str() == "leader_required" || s.as_str() == "leader_lease_expired" =>
            {
                (s.as_str(), ExitCode::RefusedTerminal)
            }
            _ => ("recovery_settlement_retry", ExitCode::RuntimeFailure),
        }
    }

    pub(super) fn run(
        argv: &[String],
        context: &GlobalContext,
        out: &mut dyn Write,
    ) -> Result<ExitCode, WeftonError> {
        let (value, exit) = match execute(argv, context) {
            Ok(result) => result,
            Err(e) => {
                let (reason, exit) = handler_outcome(&e);
                (
                    json!({"reason":reason,"message":recovery_line(reason)}),
                    exit,
                )
            }
        };
        if context.json_output || argv.iter().any(|arg| arg == "--json") {
            writeln!(out, "{value}").map_err(io_failure)?;
        } else if let Some(reason) = value["reason"].as_str()
            && (exit != ExitCode::Success || reason == "recovery_released")
        {
            writeln!(out, "{reason} {}", recovery_line(reason)).map_err(io_failure)?;
        } else {
            if value["holder"].is_object() {
                writeln!(out, "Holder / 持有者 {}", value["holder"]).map_err(io_failure)?;
            }
            if let Some(counts) = value.get("counts") {
                writeln!(
                    out,
                    "Holds / 暫停 {}  Effects / 效果 {}  Settlements / 結算 {}  Replays / 重播 {}",
                    counts["holds"], counts["effects"], counts["settlements"], counts["replays"]
                )
                .map_err(io_failure)?;
            } else if exit == ExitCode::Success {
                writeln!(
                    out,
                    "recovery_complete {}",
                    recovery_line("recovery_complete")
                )
                .map_err(io_failure)?;
            }
            for row in value["items"]
                .as_array()
                .or_else(|| value["holds"].as_array())
                .into_iter()
                .flatten()
            {
                let since = row
                    .get("since")
                    .map_or(String::new(), |ms| format!(" Since / 起始 (ms) {ms}"));
                writeln!(
                    out,
                    "{} {} {} {}{since}",
                    row["work"],
                    row["reason"].as_str().unwrap_or_default(),
                    row["message"].as_str().unwrap_or_default(),
                    row["action"].as_str().unwrap_or_default()
                )
                .map_err(io_failure)?;
            }
        }
        Ok(exit)
    }

    #[cfg(test)]
    mod handler_tests {
        use super::handler_outcome;
        use wefton_cli::cli_output::ExitCode;
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        use wefton_sessions::sessions::recovery_provider::recovery_line;

        fn storage_refusal(code: ErrorCode, reason: &str) -> WeftonError {
            WeftonError {
                code,
                message: format!("{reason} refusal"),
                details: [("reason".to_string(), JsonValue::String(reason.into()))].into(),
            }
        }

        #[test]
        fn new_lock_refusals_stay_refused_terminal() {
            for (code, reason) in [
                (ErrorCode::Unsupported, "lock_filesystem_unsupported"),
                (ErrorCode::Forbidden, "lock_dir_foreign_owner"),
            ] {
                assert_eq!(
                    handler_outcome(&storage_refusal(code, reason)),
                    (reason, ExitCode::RefusedTerminal),
                    "{reason}"
                );
            }
        }

        #[test]
        fn new_lock_refusals_render_their_own_bilingual_text() {
            for (reason, line) in [
                (
                    "lock_filesystem_unsupported",
                    "Refused: the data folder is on a network or mapped drive where locks are not reliable. Move it to a local folder and run the same command with --data-dir <local folder>. / 已拒絕：資料夾位於網路或對應磁碟機，鎖定不可靠。請將資料夾移到本機資料夾，並以 --data-dir <本機資料夾> 重新執行同一命令。",
                ),
                (
                    "lock_dir_foreign_owner",
                    "Refused: the lock folder belongs to another account. Run the command as that account, or move the data folder to one you own and pass it with --data-dir. / 已拒絕：鎖定資料夾屬於其他帳戶。請以該帳戶執行命令，或將資料夾移到您擁有的位置並以 --data-dir 指定。",
                ),
            ] {
                let rendered = recovery_line(reason);
                assert_eq!(rendered, line, "{reason}");
                assert_eq!(rendered.lines().count(), 1, "{reason}");
            }
        }

        #[test]
        fn recovery_live_and_busy_text_is_verbatim() {
            for (reason, line) in [
                (
                    "recovery_tree_live",
                    "The earlier process tree is still running. Stop the process before releasing the hold, or send a new message in a new run. / 先前的處理程序樹仍在執行。請先停止處理程序再解除暫停，或另開一次執行並傳送新訊息。",
                ),
                (
                    "recovery_busy",
                    "Refused: another run or recovery is using this project or session; try again later. / 已拒絕：另一個執行或復原正在使用此專案或工作階段，請稍後再試。",
                ),
            ] {
                assert_eq!(recovery_line(reason), line);
            }
        }

        #[test]
        fn unrelated_errors_still_retry() {
            assert_eq!(
                handler_outcome(&storage_refusal(ErrorCode::Conflict, "lock_timeout")),
                ("lock_timeout", ExitCode::RefusedTerminal)
            );
            assert_eq!(
                handler_outcome(&storage_refusal(ErrorCode::Conflict, "recovery_busy")),
                ("recovery_busy", ExitCode::RefusedTerminal)
            );
            assert_eq!(
                handler_outcome(&storage_refusal(ErrorCode::IoError, "locks_stat")),
                ("recovery_settlement_retry", ExitCode::RuntimeFailure)
            );
            assert_eq!(
                handler_outcome(&WeftonError {
                    code: ErrorCode::IoError,
                    message: "plain failure".into(),
                    details: Default::default(),
                }),
                ("recovery_settlement_retry", ExitCode::RuntimeFailure)
            );
        }
    }
}
