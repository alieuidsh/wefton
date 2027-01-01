use super::*;
use super::{prompt_file, prompt_prefix};

pub(super) fn prompt_skill_text(runtime: &str, placed: &wefton_skills::Placed) -> String {
    let own_folder = wefton_contracts::seat_skills::program_folder(runtime).is_some()
        || matches!(runtime, "google.agy" | "pi.pi");
    if placed.lines.is_empty() {
        "none".into()
    } else if own_folder && placed.compact && !placed.ids.is_empty() {
        // The runtime discovers the picks itself. Keep the fallback and
        // dispatcher catalog verbatim, even when no words matched.
        std::iter::once(placed.ids.join(", "))
            .chain(placed.lines[placed.ids.len()..].iter().cloned())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        placed.lines.join("\n")
    }
}

// A skill listing can push the dispatcher over the inline cap. Keep
// exactly the bytes that the prefix guard will fingerprint.
fn dispatch_pack_pointer(pack: &mut String, prefix_bytes: usize) {
    let bytes = pack.len();
    pack.truncate(prefix_bytes);
    if !pack.is_empty() {
        pack.push('\n');
    }
    pack.push_str(&format!(
        "Context pack saved at pack.md ({bytes} bytes). Read pack.md before acting."
    ));
}

#[cfg(test)]
#[test]
fn skill_overflow_preserves_dispatcher_prefix_before_pack_pointer() {
    let prefix = "Context pack (role: dispatcher)\nsources: 網路";
    let mut text = format!("{prefix}\nskills: {}", "card ".repeat(1600));
    dispatch_pack_pointer(&mut text, prefix.len());
    assert!(text.starts_with(&format!("{prefix}\nContext pack saved at pack.md")));
    assert!(!text.contains("card"));
}

#[cfg(test)]
#[test]
fn skill_prompt_ids_preserve_order_for_own_folder() {
    let mut placed = wefton_skills::Placed::default();
    assert_eq!(prompt_skill_text("google.agy", &placed), "none");
    placed.ids = vec!["one".into(), "two".into()];
    placed.lines = vec![
        "one | purpose | path | reason".into(),
        "two | purpose | path | reason".into(),
    ];
    assert_eq!(
        prompt_skill_text("openai.codex", &placed),
        placed.lines.join("\n")
    );
    let other = "Other approved skills (open by name) three four";
    let catalog = "review | review purpose | catalog only | approved for reviewer";
    placed.compact = true;
    placed.lines.extend([other.into(), catalog.into()]);
    assert_eq!(
        prompt_skill_text("unknown.runtime", &placed),
        placed.lines.join("\n")
    );
    assert_eq!(
        prompt_skill_text("openai.codex", &placed),
        format!("one, two\n{other}\n{catalog}")
    );
    placed.ids.clear();
    placed.lines.drain(..2);
    assert_eq!(
        prompt_skill_text("pi.pi", &placed),
        format!("{other}\n{catalog}")
    );
}

use restart::DispatchOutcome;
use wefton_contracts::platform_tree_records::TreeCloseMode;
use wefton_contracts::turn_contract::{
    CloseRequest, CloseResult, TurnDeadline, TurnRequest, TurnResult, TurnStatus,
    default_turn_timeouts,
};
use wefton_feature_ports::sessions::SessionHostOutcome;
use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
use wefton_foundation::core_error::is_schema_write_refusal;
use wefton_usage::quota_events;

fn record_outcome(
    coordinator: &SessionCoordinator,
    ids: &host_run_record::RunIds,
    turn: &TurnRequest,
    result: &Result<TurnResult, WeftonError>,
    counts: &host_run_record::EventCounts,
    at: std::time::SystemTime,
    intent: Option<wefton_state_ports::store::AuditedChange>,
) -> Result<(), WeftonError> {
    let now = at;
    let at = host_launch_runtime::updated_at(now);
    let store = coordinator._store.project_store(&ids.project_id);
    let record = store.as_ref().ok().zip(at.as_ref().ok());
    let keeping = intent.is_some();
    let mut write_refusal = result
        .as_ref()
        .err()
        .filter(|error| is_schema_write_refusal(error))
        .or_else(|| {
            store
                .as_ref()
                .err()
                .filter(|error| is_schema_write_refusal(error))
        })
        .cloned();
    let turn_recorded = if write_refusal.is_some() {
        false
    } else if let Some((store, at)) = record {
        // Each transport reports its own turn-end usage when its runtime
        // shape carries per-turn counters (a declared `usage` field or a
        // stream `usage` record); otherwise it reports none and the row
        // keeps the explicit unknown reason instead of a zero. The source
        // is the selected runtime id (exact), never derived.
        let reported = result.as_ref().ok().and_then(|turn| {
            turn.usage.as_ref().and_then(|usage| {
                let has_any = usage.counters.input_count.is_some()
                    || usage.counters.output_count.is_some()
                    || usage.counters.cache_read_count.is_some()
                    || usage.counters.cache_write_count.is_some()
                    || usage.counters.total_count.is_some()
                    || usage.reasoning_count.is_some()
                    || usage.model.is_some();
                has_any.then(|| host_run_record::RecordedTurnUsage {
                    input_tokens: usage.counters.input_count,
                    output_tokens: usage.counters.output_count,
                    source: Some(ids.runtime_id.clone()),
                    cache_read_tokens: usage.counters.cache_read_count,
                    cache_write_tokens: usage.counters.cache_write_count,
                    total_tokens: usage.counters.total_count,
                    reasoning_tokens: usage.reasoning_count,
                    requests: usage.requests,
                    model: usage.model.clone(),
                    providers: usage
                        .providers
                        .iter()
                        .map(|served| host_run_record::RecordedProviderUsage {
                            provider: served.provider.clone(),
                            model: served.model.clone(),
                            day: served.day,
                            requests: served.requests,
                            input_tokens: served.input,
                            output_tokens: served.output,
                            cache_read_tokens: served.cache_read,
                            cache_write_tokens: served.cache_write,
                            estimated_tokens: served.estimated,
                            cost: served.cost,
                        })
                        .collect(),
                })
            })
        });
        let reported = if ids.runtime_id == "meta.muse"
            && reported.as_ref().is_none_or(|r| {
                r.input_tokens.is_none()
                    && r.output_tokens.is_none()
                    && r.cache_read_tokens.is_none()
                    && r.cache_write_tokens.is_none()
                    && r.total_tokens.is_none()
                    && r.reasoning_tokens.is_none()
            })
            && let Some(fallback) = super::muse_session::read_session_usage_fallback(
                coordinator._store.filesystem(),
                &coordinator._data_dir,
                &ids.agent_id,
                &turn.runtime_session_id,
            ) {
            let fallback_model = fallback
                .model
                .or_else(|| reported.as_ref().and_then(|r| r.model.clone()));
            Some(host_run_record::RecordedTurnUsage {
                input_tokens: fallback.counters.input_count,
                output_tokens: fallback.counters.output_count,
                source: Some(ids.runtime_id.clone()),
                cache_read_tokens: fallback.counters.cache_read_count,
                cache_write_tokens: fallback.counters.cache_write_count,
                total_tokens: fallback.counters.total_count,
                reasoning_tokens: fallback.reasoning_count,
                requests: fallback.requests,
                model: fallback_model,
                providers: Vec::new(),
            })
        } else {
            reported
        };
        let reported = reported.or_else(|| {
            crate::runtime_pool_holds::reported_model(result).map(|model| {
                host_run_record::RecordedTurnUsage {
                    source: Some(ids.runtime_id.clone()),
                    model: Some(model.into()),
                    ..Default::default()
                }
            })
        });
        // With no answer to checkpoint (or a lost fence), a completed
        // transport cannot deliver. Commit that failure with the native
        // record so even an outage before settlement cannot publish Done.
        let intent = if intent.is_none()
            && result
                .as_ref()
                .is_ok_and(wefton_contracts::turn_text::turn_ended_final)
        {
            Some(host_run_record::undeliverable_turn(ids, at, &turn.turn_id)?)
        } else {
            intent
        };
        let record = || {
            host_run_record::record_turn_with_intent(
                *store,
                ids,
                at,
                Some(now),
                &turn.turn_id,
                result.as_ref(),
                counts,
                reported.as_ref(),
                intent.clone(),
            )
        };
        let mut outcome = record();
        if let Some(wefton_state_ports::store::AuditedChange::Insert {
            collection,
            record: kept,
        }) = &intent
        {
            for pause in [50, 250, 1_000] {
                if outcome.is_ok() {
                    break;
                }
                // A storage error after commit still leaves this exact end and
                // answer on disk. Do not append a second ledger entry.
                if store
                    .get(collection, &kept.id)
                    .is_ok_and(|row| row.is_some_and(|row| row.fields == kept.fields))
                {
                    outcome = Ok(());
                    break;
                }
                coordinator._clock.sleep(pause);
                outcome = record();
            }
        }
        let recorded = outcome.is_ok();
        if recorded && reported.is_some() && ids.runtime_id == wefton_usage::api_route::RUNTIME {
            // Kept twice it would still count once; the next round tidies up.
            let _ = wefton_usage::api_route::recorded(
                coordinator._store.store(),
                &ids.project_id,
                &ids.agent_id,
                &turn.turn_id,
            );
        }
        match outcome {
            Err(host_run_record::RecordFailure::WriteRefused(error)) => {
                write_refusal = Some(*error)
            }
            outcome => host_run_record::report_failure(outcome),
        }
        recorded
    } else {
        wefton_foundation::eprintln_clean!("run_record_write_failed: native-rpc");
        false
    };
    if let Some(error) = write_refusal {
        return Err(error);
    }
    if (keeping || coordinator.native_standalone) && !turn_recorded {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_answer_checkpoint_failed",
        ));
    }
    Ok(())
}

fn drain_after_turn(
    coordinator: &SessionCoordinator,
    turn: &TurnRequest,
    transport: &dyn wefton_execution_ports::transport::TransportPort,
) -> Option<CloseResult> {
    let cleanup_budget = Duration::from_secs(5);
    let expires_at = coordinator._clock.deadline_after(cleanup_budget)?;
    Some(transport.drain(&CloseRequest {
        runtime_session_id: turn.runtime_session_id.clone(),
        mode: TreeCloseMode::Drain,
        deadline: TurnDeadline {
            expires_at,
            cleanup_budget,
        },
    }))
}

fn record_close(
    coordinator: &SessionCoordinator,
    ids: &host_run_record::RunIds,
    turn: &TurnRequest,
    transport: &dyn wefton_execution_ports::transport::TransportPort,
    preclosed: Option<CloseResult>,
    close_on_completion: bool,
    write_refusal: Option<&WeftonError>,
) -> Result<Option<CloseResult>, WeftonError> {
    let at = host_launch_runtime::updated_at(coordinator._clock.now());
    let store = coordinator._store.project_store(&ids.project_id);
    let record = store.as_ref().ok().zip(at.as_ref().ok());
    let closed = preclosed.or_else(|| {
        (close_on_completion || write_refusal.is_some())
            .then(|| drain_after_turn(coordinator, turn, transport))
            .flatten()
    });
    let closed = closed.filter(|closed| {
        !coordinator.native_standalone || closed.runtime_session_id == turn.runtime_session_id
    });
    if let Some(error) = write_refusal {
        return Err(error.clone());
    }
    if let Some((store, at)) = record {
        let at = host_launch_runtime::updated_at(coordinator._clock.now())
            .unwrap_or_else(|_| at.clone());
        let recorded = host_run_record::record_close(
            *store,
            ids,
            &at,
            host_run_record::ClosePhase::EndOfRun,
            closed.as_ref().map(|_| TreeCloseMode::Drain),
            closed.as_ref(),
        );
        match recorded {
            Err(host_run_record::RecordFailure::WriteRefused(error)) => {
                if closed.is_none() && !close_on_completion {
                    drain_after_turn(coordinator, turn, transport);
                }
                return Err(*error);
            }
            Err(_) if coordinator.native_standalone => {
                return Err(turn_context_error(
                    ErrorCode::IntegrityFailure,
                    "windows_session_close_record_failed",
                ));
            }
            recorded => host_run_record::report_failure(recorded),
        }
    }
    if coordinator.native_standalone
        && (record.is_none()
            || !closed.as_ref().is_some_and(|closed| {
                closed.cleanup == wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
            }))
    {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "windows_session_cleanup_unconfirmed",
        ));
    }
    Ok(closed)
}

/// Builds the dispatch settings for a host turn from the admitted operation
/// clock, the invocation identity and the effective project limits.
///
/// The heartbeat interval is read from the top-level `heartbeat_s` policy
/// key (see `crate::turn_dispatch::heartbeat_interval_s`); it must stay
/// wired here so a real `session run` keeps emitting `turn.alive` lines
/// while the body runs instead of silently running with the heartbeat
/// disabled.
pub(crate) fn turn_dispatch_settings(
    operation_clock: wefton_contracts::platform_policy_records::OperationClock,
    cancellation_revision: u64,
    agent_id: String,
    turn_limits: wefton_policy_rules::policy_limits::SessionTurnLimits,
    limits: &JsonValue,
) -> crate::turn_dispatch::TurnDispatchSettings {
    crate::turn_dispatch::TurnDispatchSettings {
        operation_clock,
        cancellation_revision,
        agent_id,
        turn_limits,
        heartbeat_s: crate::turn_dispatch::heartbeat_interval_s(limits),
    }
}

fn format_left_out_notice(paths: &str) -> String {
    if paths.trim().is_empty() {
        return String::new();
    }
    format!(
        "\n\nNot put into the sandbox this time (on the protected list, or too large to check):\n{paths}\
         A tool from there is not available; do not search for it. Tell your leader: a smaller folder can be opened with `wefton home open <path>`, or the tool installed in the system folders (/usr/local).\n\
         本次未放進沙箱的路徑如上（在保護清單上，或大到無法檢查）。其中的工具不可用，不必尋找；請告知負責人：可用 `wefton home open <路徑>` 開放較小的資料夾，或把工具安裝在系統資料夾（/usr/local）。"
    )
}

/// What this launch could not put back from the home, for the agent: so that
/// it does not search for a tool that is not there.
fn left_out_notice(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data_dir: &std::path::Path,
    agent: &str,
) -> String {
    // Absent is the normal case: nothing was left out.
    let paths = super::research_report::boundary(fs, data_dir)
        .ok()
        .and_then(|root| {
            root.read(&std::path::Path::new("home-left-out-own").join(agent))
                .ok()
        })
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    format_left_out_notice(&paths)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    ready: &host_admission::Ready,
    runtime_session: &str,
    evidence: &wefton_feature_ports::intake::EffectEvidence,
    fence: &host_agent_lock::LockFence,
    claim: Option<&wefton_contracts::stall_zero::DispatchClaimV1>,
    prepared_l1: Option<l1_staging::PreparedL1Launch>,
    retained_launch: bool,
    // The pack's `skills` field: what stands in the seat since the launch.
    skills: &str,
    #[cfg(all(windows, target_arch = "x86_64"))] mut window: Option<
        &mut windows_standalone::Window,
    >,
) -> Result<
    (
        wefton_feature_ports::sessions::SessionHostOutcome,
        Option<CloseResult>,
        // What failed while settling a turn that itself ran to its end.
        Option<WeftonError>,
    ),
    WeftonError,
> {
    fence.check()?;
    let admitted = &ready.admitted;
    if let Some(planner) = coordinator._retained_planner.as_ref() {
        planner.check_login(
            &admitted.work.runtime_id,
            admitted.account_login_ref.as_deref(),
        )?;
    }
    let mode = ready.launch_access(request.write);
    let verify_review = || -> Result<(), WeftonError> {
        if let Some(expected) = &ready.review {
            let store = coordinator
                ._store
                .project_store(&admitted.work.project_id)?;
            let ([task], [message]) = (
                admitted.work.task_ids.as_slice(),
                admitted.work.request_message_ids.as_slice(),
            ) else {
                return Err(turn_context_error(
                    ErrorCode::IntegrityFailure,
                    "review_request_binding_unconfirmed",
                ));
            };
            let current = review_turn::launch_assignment(
                store,
                &admitted.work.project_id,
                &admitted.work.agent_id,
                message,
            )?;
            if &current != expected || &current.task != task {
                return Err(turn_context_error(
                    ErrorCode::Conflict,
                    "review_request_binding_unconfirmed",
                ));
            }
        }
        Ok(())
    };
    verify_review()?;
    // The next round sends the refusals note a settled answer is
    // still owed (a send that failed, or a process that ended).
    terminal_notice::resend_missing_refusals_note(
        coordinator,
        &admitted.work.project_id,
        &admitted.work.agent_id,
    );
    let store = coordinator
        ._store
        .project_store(&admitted.work.project_id)?;
    for id in &admitted.work.request_message_ids {
        if let Some(message) = store.get("messages", id)? {
            wefton_messages::msg_send::check_assignment(store, &message, &admitted.work.agent_id)?;
        }
    }
    let review_window = review_settlement::snapshot(coordinator, ready)?;
    let invocation = admitted.invocation(coordinator._store.clone(), mode)?;
    // What the writer holds now is what a report of this turn answers for.
    // Without it the turn does not start: a later try looks again.
    let held_at_start = research_report::intent::held_at_start(
        coordinator,
        &invocation.work.project_id,
        &invocation.work.agent_id,
        &invocation.message,
    )?;
    let actor = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    let key = crate::turn_admission::TurnAdmissionKey {
        project_id: invocation.work.project_id.clone(),
        runtime_plugin_id: invocation.work.runtime_id.clone(),
        agent_id: invocation.work.agent_id.clone(),
        actor: actor.into(),
        model: request.model.clone(),
        attempt: invocation.attempt,
        ignore_quota: request.ignore_quota,
    };
    let reconciled = coordinator
        ._clock
        .reconcile_clock(&invocation.operation_clock)?;
    if reconciled.remaining_ms == 0
        || reconciled.status
            != wefton_contracts::platform_policy_records::ClockReconcileStatus::WithinDeadline
        || reconciled.remaining_ms > invocation.operation_clock.remaining_ms
        || reconciled.scope != invocation.operation_clock.scope
        || reconciled.request_id != invocation.operation_clock.request_id
    {
        return Err(turn_context_error(
            ErrorCode::Unsupported,
            "turn_operation_clock_unavailable",
        ));
    }
    let remaining = Duration::from_millis(reconciled.remaining_ms);
    let expires_at = coordinator
        ._clock
        .deadline_after(remaining)
        .ok_or_else(|| {
            turn_context_error(ErrorCode::Unsupported, "turn_operation_clock_unavailable")
        })?;
    let agent = coordinator._services.get_agent(&key.agent_id)?;
    let agent_role = match &agent {
        JsonValue::Object(fields) => match fields.get("role") {
            Some(JsonValue::String(role)) => Some(role.as_str()),
            _ => None,
        },
        _ => None,
    };
    let prompt = admitted.prompt(
        coordinator._store.as_ref(),
        ready.first_prompt(),
        agent_role,
    )?;
    let waiting = (|| {
        super::steer::waiting_for_task(
            coordinator
                ._store
                .project_store(&invocation.work.project_id)?,
            &invocation.work.agent_id,
            &invocation.message,
        )
    })()
    .map_err(|mut error| {
        error
            .details
            .insert("dispatch_retry_unsent".into(), JsonValue::Bool(true));
        error
            .details
            .insert("steering_read_failure".into(), JsonValue::Bool(true));
        error
    })?;
    let text = prompt.render(|text| {
        let text = super::steer::with_waiting(text, &waiting);
        let text = if held_at_start.truncated {
            format!("The open task holdings list was cut at 512; inspect the remaining assignments before reporting them.\n\n{text}")
        } else {
            text
        };
        ready.with_instructions(text.into()).into_owned()
    });
    let mut timeouts = default_turn_timeouts();
    timeouts.total_ms = timeouts.total_ms.min(reconciled.remaining_ms);
    let mut turn = TurnRequest {
        effort: request.effort.clone(),
        project_id: invocation.work.project_id.clone(),
        agent_id: invocation.work.agent_id.clone(),
        message_id: invocation.message.clone(),
        turn_id: invocation.turn.clone(),
        runtime_session_id: runtime_session.into(),
        context_policy: ready.context_decision.policy.clone(),
        text,
        prompt_member_ids: invocation.prompt_members.clone(),
        timeouts: timeouts.clone(),
        deadline: TurnDeadline {
            expires_at,
            cleanup_budget: Duration::from_secs(5),
        },
        cancellation_ref: format!("session.run/{}", invocation.work.run_id),
    };
    host_resolution::validate_write(
        ready.launch_access(request.write)
            == wefton_execution_ports::transport::RuntimeWriteAccess::Write,
        &agent,
        ready.review.is_some(),
    )?;
    let role = match &agent {
        JsonValue::Object(fields) => match fields.get("role") {
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("leader") => {
                wefton_policy_rules::rbac::AgentRole::Leader
            }
            Some(JsonValue::String(role))
                if role.eq_ignore_ascii_case("worker") || role.eq_ignore_ascii_case("engineer") =>
            {
                wefton_policy_rules::rbac::AgentRole::Worker
            }
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("reviewer") => {
                wefton_policy_rules::rbac::AgentRole::Reviewer
            }
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("researcher") => {
                wefton_policy_rules::rbac::AgentRole::Researcher
            }
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("dispatcher") => {
                wefton_policy_rules::rbac::AgentRole::Dispatcher
            }
            Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("integrator") => {
                wefton_policy_rules::rbac::AgentRole::Integrator
            }
            _ => {
                return Err(turn_context_error(
                    ErrorCode::Unsupported,
                    "turn_agent_role_unavailable",
                ));
            }
        },
        _ => {
            return Err(turn_context_error(
                ErrorCode::IntegrityFailure,
                "turn_agent_record_invalid",
            ));
        }
    };
    let limits = coordinator
        ._services
        .effective_project_limits(&key.project_id)?;
    let (record, _) = crate::continuity::get(
        coordinator._store.project_store(&key.project_id)?,
        &key.agent_id,
    )?
    .ok_or_else(|| turn_context_error(ErrorCode::IntegrityFailure, "turn_continuity_invalid"))?;
    if record.runtime_session_id != runtime_session {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "turn_continuity_changed",
        ));
    }
    let role_name = match role {
        wefton_policy_rules::rbac::AgentRole::Leader => "leader",
        wefton_policy_rules::rbac::AgentRole::Worker => "worker",
        wefton_policy_rules::rbac::AgentRole::Reviewer => "reviewer",
        wefton_policy_rules::rbac::AgentRole::Researcher => "researcher",
        wefton_policy_rules::rbac::AgentRole::Dispatcher => "dispatcher",
        wefton_policy_rules::rbac::AgentRole::Integrator => "integrator",
    };

    let role_pack::BuiltPack {
        input: mut pack_input,
        full_notes,
    } = role_pack::build(
        coordinator,
        role_name,
        &key.project_id,
        &key.agent_id,
        &agent,
        &key.runtime_plugin_id,
        ready,
        role_pack::PackSkills {
            write: ready.launch_access(request.write)
                == wefton_execution_ports::transport::RuntimeWriteAccess::Write,
            retained: retained_launch,
            brief: &turn.text,
            skills,
        },
    )?;
    let steady = wefton_policy_rules::policy_limits::prefix_guard_enabled(&limits);
    let seat_fields = if steady {
        prompt_prefix::seat_fields(&mut pack_input)
    } else {
        0
    };
    let sources = steady.then(|| {
        prompt_prefix::source_digest(
            &key.runtime_plugin_id,
            &pack_input,
            seat_fields,
            prepared_l1.as_ref(),
        )
    });
    let dispatch_dir = if role == wefton_policy_rules::rbac::AgentRole::Dispatcher {
        Some(
            super::host_launch_inputs::prepare_dispatch_pack(
                coordinator._store.filesystem(),
                &coordinator._data_dir,
                &key.project_id,
                &key.agent_id,
            )
            .map_err(|error| {
                terminal_notice::prompt_unavailable(coordinator, &key, &turn, error)
            })?,
        )
    } else {
        None
    };
    let inbox_cwd = dispatch_dir
        .as_ref()
        .map(|d| d.dir.as_path())
        .unwrap_or(&record.cwd);
    let raw_brief = turn.text.clone();
    let dispatcher_inline_cap = pack_input.inline_cap_chars;
    let dispatcher_brief_long =
        dispatch_dir.is_some() && raw_brief.chars().count() > dispatcher_inline_cap;
    if dispatch_dir.is_some() {
        // Dispatcher briefs never duplicate into `.wefton-inbox/`; long briefs go
        // straight to `dispatch-packs/.../brief.md` below.
        turn.text.clear();
    }
    // Long findings, fields, and messages are handed over whole, as files
    // that this seat can read.
    let pack = prompt_file::prepare(
        coordinator,
        &key,
        inbox_cwd,
        ready
            .review
            .as_ref()
            .and_then(|review| review.tmp_dir.as_deref()),
        full_notes.as_deref(),
        &mut pack_input,
        seat_fields,
        &mut turn,
    )
    .map_err(|error| terminal_notice::prompt_unavailable(coordinator, &key, &turn, error))?;
    let pack_prefix_bytes = pack.prefix_bytes;
    let mut pack = pack.text;
    let pack_layers =
        Some(wefton_session_rules::role_context::layers::compute_pack_layers(&pack_input, &pack));
    if let Some(dir) = &dispatch_dir {
        let task_mod = super::l1_staging::resolve_task_mod(
            &coordinator._store,
            coordinator._mod_store.as_ref(),
            &coordinator._data_dir,
            &key.project_id,
            &ready.admitted.work.task_ids,
        )?;
        let rules = match &task_mod {
            Some(resolved) => {
                wefton_session_rules::role_prompts::l2_details_for(&resolved.texts, "dispatcher")
                    .unwrap_or_default()
            }
            None => {
                wefton_session_rules::role_prompts::l2_details("dispatcher").unwrap_or_default()
            }
        };
        let pack_long = pack.chars().count() > dispatcher_inline_cap;
        // The folder keeps the whole turn on disk for the dispatcher, the person and the
        // leader; only the turn input shortens to a pointer when over the cap.
        super::host_launch_inputs::write_dispatch_turn(dir, &pack, &raw_brief, &rules).map_err(
            |error| terminal_notice::prompt_unavailable(coordinator, &key, &turn, error),
        )?;
        if pack_long {
            dispatch_pack_pointer(&mut pack, if steady { pack_prefix_bytes } else { 0 });
        }
        if dispatcher_brief_long {
            let preview: String = raw_brief
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(160)
                .collect();
            turn.text = format!(
                "Brief saved at brief.md ({} bytes). First line: {preview}\nRead brief.md in full before acting.",
                raw_brief.len()
            );
        } else {
            turn.text = raw_brief;
        }
    }
    let pack = format!(
        "{pack}{}",
        left_out_notice(
            coordinator._store.filesystem(),
            &coordinator._data_dir,
            &key.agent_id
        )
    );
    let retry = super::retry_brief::brief_for_turn(
        coordinator,
        &key.project_id,
        &key.agent_id,
        admitted.work.task_ids.first().map(String::as_str),
        &invocation.message,
        role_name,
    );
    // A continued conversation repeats the full role text every turn on purpose: a vendor may compact a long conversation itself, which would otherwise drop the role rules without a word.
    if steady {
        let task_pointer = prepared_l1
            .as_ref()
            .and_then(|l1| l1.task_pointer.as_deref());
        let context = [task_pointer, Some(&retry)]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();
        let brief = std::mem::take(&mut turn.text);
        turn.text = format!("{pack}\n\n---\n\n");
        for section in context {
            turn.text.push_str(section);
            turn.text.push_str("\n\n---\n\n");
        }
        turn.text.push_str(&brief);
    } else {
        turn.text = format!("{pack}\n\n---\n\n{}", turn.text);
        if !retry.is_empty() {
            turn.text = format!("{retry}\n\n---\n\n{}", turn.text);
        }
    }
    let pack_and_brief_bytes = turn.text.len();
    let mut outcome = SessionHostOutcome {
        conversation_restarted: ready.conversation_restarted.clone(),
        ..SessionHostOutcome::default()
    };
    let l1_guard = l1_staging::apply_to_turn(
        prepared_l1,
        record.role_prompt_sent,
        &key.runtime_plugin_id,
        steady,
        &mut turn.text,
        &mut outcome,
    );
    let prefix_bytes = turn.text.len() - pack_and_brief_bytes + pack_prefix_bytes;
    let turn_limits = wefton_policy_rules::policy_limits::session_turn_limits_of(&limits, role);
    // The dispatch ledger has its own stricter caps and watchdog. Keep
    // them aligned, including when no project timeout is configured.
    if coordinator.stall_zero {
        let policy = wefton_policy_rules::policy_limits::stall_zero_policy(&limits);
        for warning in policy.warnings {
            wefton_foundation::eprintln_clean!("{warning}");
        }
        timeouts = wefton_contracts::turn_contract::TurnTimeouts {
            first_event_ms: policy.first_event_ms,
            idle_ms: policy.idle_ms,
            tool_ms: policy.tool_ms,
            total_ms: policy.total_ms,
        };
    } else {
        timeouts = wefton_policy_rules::policy_limits::turn_timeouts_of(&limits);
    }
    timeouts.total_ms = timeouts
        .total_ms
        .min(reconciled.remaining_ms)
        .min(turn_limits.max_turn_ms.unwrap_or(u64::MAX));
    timeouts.first_event_ms = timeouts.first_event_ms.min(timeouts.total_ms);
    timeouts.idle_ms = timeouts.idle_ms.min(timeouts.total_ms);
    timeouts.tool_ms = timeouts.tool_ms.min(timeouts.total_ms);
    turn.timeouts = timeouts.clone();
    let settings = turn_dispatch_settings(
        invocation.operation_clock.clone(),
        invocation.cancel_revision,
        key.agent_id.clone(),
        turn_limits,
        &limits,
    );
    transport_map::select(&coordinator._transports, &key.runtime_plugin_id)?;
    let transport = coordinator
        ._transports
        .iter()
        .find(|value| value.runtime_id() == Some(key.runtime_plugin_id.as_str()))
        .cloned()
        .ok_or_else(|| turn_context_error(ErrorCode::NotFound, "runtime_transport_missing"))?;
    let budget = turn_invocation::UsageBudgetGate::with_operation(
        coordinator._services.as_ref(),
        &key,
        coordinator._clock.as_ref(),
        ready.clock.remaining_ms,
    );
    fence.check()?;
    let issued = turn_invocation::issue_host_turn(
        coordinator,
        invocation,
        &key,
        &admitted.admission,
        evidence,
        &budget,
    )?;
    let journal = restart::Dispatch::begin(coordinator, ready, request, claim, &record)?;
    // Crash-test pause: the dispatch attempt is written (send_state
    // "intent") and nothing has been sent yet. Armed by a scratch file
    // like the route-recovery-pause above admission.
    #[cfg(all(target_os = "linux", feature = "test-runtime", not(test)))]
    if coordinator
        ._store
        .filesystem()
        .entry_stat(&coordinator._data_dir.join("scratch/route-recovery-intent"))
        .is_ok()
    {
        let root =
            research_report::boundary(coordinator._store.filesystem(), &coordinator._data_dir)?;
        let marker = std::path::Path::new("route-recovery-point");
        root.create_file(marker, b"intent", 0o600)?;
        let elapsed = coordinator._clock.elapsed_origin();
        // A test that lets the process continue can remove the arm file,
        // leaving the boundary's pinned marker untouched until the send ends.
        let arm = coordinator._data_dir.join("scratch/route-recovery-intent");
        while elapsed() < Duration::from_secs(60)
            && root.stat(marker)?.is_some()
            && coordinator._store.filesystem().entry_stat(&arm).is_ok()
        {
            coordinator._clock.sleep(20);
        }
    }
    let host = running_host::RunningHost {
        session: admitted.work.session_id.clone(),
        turn: turn.turn_id.clone(),
        project: key.project_id.clone(),
        actor: actor.into(),
        attempt: admitted.work.attempt_id.clone(),
    };
    let generation = coordinator
        ._running_hosts
        .lock()
        .map_err(|_| {
            turn_context_error(
                ErrorCode::IntegrityFailure,
                "turn_host_registry_unavailable",
            )
        })?
        .register(host.clone())?;
    let make_supervisor = if coordinator.stall_zero {
        wefton_session_rules::turn_supervisor::verified_turn_supervisor
    } else {
        wefton_session_rules::turn_supervisor::turn_supervisor_from_hand_over
    };
    let mut supervisor = make_supervisor(
        &wefton_session_rules::turn_supervisor::TurnSupervisorConfig {
            idle_ms: timeouts.idle_ms,
            tool_cap_ms: timeouts.tool_ms,
            total_ms: timeouts.total_ms,
            first_event_ms: Some(timeouts.first_event_ms),
        },
        0,
    );
    if coordinator.stall_zero {
        supervisor.wait_for_prompt();
    }
    let turn_invocation::IssuedTurn {
        evidence,
        guard,
        authority,
        launch_scope,
    } = issued;
    let _authorization = (evidence, authority, launch_scope);
    let lost_cancel = wefton_contracts::turn_contract::CancellationRequest {
        caller: None,
        turn_id: turn.turn_id.clone(),
        revision: settings.cancellation_revision,
        reason: wefton_contracts::turn_contract::CancellationReason {
            reason: "agent_lock_lost".into(),
        },
        deadline: turn.deadline.clone(),
    };
    host_turn_fence::cancel_on_loss(fence, std::sync::Arc::clone(&transport), lost_cancel);
    let guard: Box<dyn crate::turn_dispatch::SendClaimGuard> =
        Box::new(host_turn_fence::FencedGuard::new(
            guard,
            fence.clone(),
            coordinator._store.clone(),
            key.project_id.clone(),
            key.agent_id.clone(),
            runtime_session.into(),
        ));
    let assignment = admitted.work.task_ids.first().and_then(|id| {
        held_at_start
            .mine
            .get(id)
            .map(|holding| (id.clone(), holding.epoch))
    });
    let guard = journal.guard(guard, assignment);
    let drain_transport = std::sync::Arc::clone(&transport);
    let mut sample = None;
    let mut counts = host_run_record::EventCounts {
        pack_layers,
        runtime_labels: ready.runtime_labels.clone(),
        ..host_run_record::EventCounts::default()
    };
    // Keep the grant locked only while this exact host turn is executing.
    let grant = if role_name == "integrator" {
        match super::running_host::grant(coordinator._store.as_ref(), &mut turn, generation) {
            Ok(grant) => Some(grant),
            Err(error) => {
                fence.clear_on_lost();
                if let Ok(mut registry) = coordinator._running_hosts.lock() {
                    registry.remove(&host, generation);
                }
                let mut error = error;
                if let Err(cleanup) = journal.finish(DispatchOutcome::HandledWithoutReply) {
                    error.details.insert(
                        "dispatch_cleanup_error".into(),
                        JsonValue::String(cleanup.message),
                    );
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    let mut observation =
        claim.map(|claim| stall_dispatch::Observation::new(coordinator, claim, &turn));
    let steer_transport = std::sync::Arc::clone(&transport);
    let mut steering = super::steer::TurnSteering::new(
        coordinator._store.project_store(&turn.project_id)?,
        coordinator._services.as_ref(),
        steer_transport.as_ref(),
        &turn,
        coordinator._clock.as_ref(),
    );
    if let Err(mut error) = steering.carried(&waiting) {
        fence.clear_on_lost();
        if let Ok(mut registry) = coordinator._running_hosts.lock() {
            registry.remove(&host, generation);
        }
        if let Err(cleanup) = journal.finish(DispatchOutcome::Unresolved) {
            error.details.insert(
                "dispatch_cleanup_error".into(),
                JsonValue::String(cleanup.message),
            );
        }
        error
            .details
            .insert("dispatch_retry_unsent".into(), JsonValue::Bool(true));
        error
            .details
            .insert("steering_read_failure".into(), JsonValue::Bool(true));
        return Err(error);
    }
    let mut watched = super::steer::Watched {
        inner: observation
            .as_mut()
            .map(|observer| observer as &mut dyn crate::turn_dispatch::DurableObservation),
        steering: &mut steering,
    };
    let run_store = coordinator._store.project_store(&turn.project_id)?;
    let mut signs = super::turn_signs::TurnSigns::new(
        &mut watched,
        run_store,
        coordinator._clock.as_ref(),
        &admitted.work,
    );
    let deciding = crate::turn_decision::open(crate::turn_decision::turn_key(
        &admitted.work.project_id,
        &admitted.work.run_id,
    ));
    let has_quota_reader =
        wefton_usage_rules::read_parse::has_source_family(&key.runtime_plugin_id);
    if has_quota_reader || (!coordinator.native_standalone && role_name == "worker") {
        counts.start_head = terminal_notice::start_head(coordinator, &key, &record.cwd);
    }
    // Opening the transport and preparing the prompt may have taken time.
    // A refusal another seat has published meanwhile stops the unsent turn.
    let mut result =
        host_runtime_holds::before_prompt(coordinator, &key.project_id, &key.agent_id, &ready.pool)
            .and_then(|()| {
                crate::turn_dispatch::dispatch_supervised_observed(
                    &turn,
                    transport,
                    coordinator._clock.as_ref(),
                    &settings,
                    &mut supervisor,
                    &mut |event| {
                        counts.observe(&event);
                        if let Some(windows) = quota_events::parse(&key.runtime_plugin_id, &event) {
                            sample = Some((windows, event.observed_at));
                        }
                    },
                    crate::turn_dispatch::heartbeat_sink(),
                    Some(guard),
                    Some(&mut signs),
                    ready.send_boundary.clone(),
                    Some(std::sync::Arc::clone(&coordinator._clock)),
                )
            });
    // The turn guard still owns the answer if the register cannot add a
    // settlement slot. Account for the write without delaying the checkpoint.
    let _settlement = run_store
        .begin_host_work(
            wefton_state_ports::host_work::WorkKind::Settlement,
            &turn.turn_id,
        )
        .ok()
        .flatten();
    #[cfg(all(feature = "test-runtime", target_os = "linux"))]
    if result.as_ref().is_ok_and(|result| result.reply.is_some()) {
        super::retry_brief::pause_before_record(coordinator, &turn.project_id);
    }
    counts.last_tool = signs.last_tool();
    // What the turn decided by command counts when the turn ended well, and
    // before what its text says. Everything below reads this one reply.
    let decision = deciding.close();
    if let Some(decision) = &decision
        && let Ok(result) = &mut result
        && wefton_contracts::turn_text::turn_ended_final(result)
    {
        let reply = crate::turn_decision::reply_with(decision, result.reply.as_deref());
        result.reply = Some(reply);
    }
    // An answer with nothing in it is no answer, whatever the runtime says.
    if let Ok(result) = &mut result
        && result.status == TurnStatus::Completed
        && result.cleanup == wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
        && result
            .reply
            .as_deref()
            .is_some_and(|reply| reply.trim().is_empty())
    {
        result.status = TurnStatus::Failed;
        result.ok = false;
        result.reply = None;
        result.reason = Some("EmptyReply".into());
    }
    let suspicious = has_quota_reader
        && decision.is_none()
        && result.as_ref().is_ok_and(host_runtime_holds::short_answer)
        && !counts.saw_tool
        && counts.tool_start == 0
        && counts.tool_end == 0
        && fence.check().is_ok()
        && terminal_notice::unchanged_worktree(
            coordinator,
            &key,
            &record.cwd,
            counts.start_head.as_deref(),
        );
    let between_turns = wefton_usage_rules::read_parse::read_between_turns(&key.runtime_plugin_id);
    // The program has answered. Give up the retained login lock before a
    // reader that only runs between turns. Keep the close result for the
    // ordinary end-of-run accounting, and keep the same turn admission fence.
    let early_close = if between_turns && suspicious && fence.check().is_ok() {
        drain_after_turn(coordinator, &turn, drain_transport.as_ref())
    } else {
        None
    };
    if suspicious && let Ok(answer) = &mut result {
        host_runtime_holds::check_short_answer(coordinator, &key, &ready.pool, answer);
    }
    counts.limit = super::turn_limit::ended_by(
        &result,
        &timeouts,
        &settings.turn_limits,
        signs.at_limit.take(),
        supervisor.silence_at_timeout,
        role_name == "reviewer",
    );
    let mut ids = host_run_record::RunIds::from_work(&admitted.work);
    ids.account_label = ready.pool.account().map(str::to_owned);
    ids.model = request.model.clone();
    ids.effort = request.effort.clone();
    ids.runtime_labels = counts.runtime_labels.clone();
    let mut held_at_start = held_at_start;
    held_at_start.handed = steering.handed();
    let at = coordinator._clock.now();
    let kept = result.as_ref().ok().and_then(|result| {
        research_report::intent::Intent::of(
            coordinator,
            &agent,
            &turn,
            result,
            &counts.running_processes,
            counts.no_review_work(),
            held_at_start,
        )
    });
    let checkpointed = fence.check().is_ok()
        && kept
            .as_ref()
            .zip(result.as_ref().ok())
            .is_some_and(|(intent, end)| {
                !intent.reply.trim().is_empty()
                    || !wefton_contracts::turn_text::turn_ended_final(end)
            });
    let checkpoint = match (&kept, &result) {
        (Some(intent), Ok(outcome)) if checkpointed => Some(kept_answer::record(
            intent,
            &turn,
            &key,
            outcome,
            at,
            counts.limit.as_ref(),
            &ids.run_id,
        )?),
        _ => None,
    };
    let recorded = if result
        .as_ref()
        .is_err_and(wefton_state_ports::effects::is_suspended)
    {
        // There was no vendor turn. Cleanup still closes the opened
        // session, settles the unsent journal and refunds the reservation.
        Ok(())
    } else {
        record_outcome(coordinator, &ids, &turn, &result, &counts, at, checkpoint)
    };
    let quota_written = if recorded.is_ok()
        && let Ok(answer) = &result
        && answer.failure_class
            == Some(wefton_contracts::turn_contract::FailureClass::QuotaExhausted)
        && fence.check().is_ok()
    {
        host_runtime_holds::publish_turn_quota(coordinator, &turn.turn_id, &ready.pool, answer, at)
    } else {
        Ok(())
    };
    drop(grant);
    if let Some(sources) = sources
        && ready
            .send_boundary
            .load(std::sync::atomic::Ordering::Acquire)
            == 1
        && let Err(error) = prompt_prefix::record(
            run_store,
            &key.agent_id,
            &turn.turn_id,
            sources,
            &turn.text[..prefix_bytes],
        )
    {
        outcome.notices.push(
            wefton_feature_ports::sessions::SessionHostNotice::PrefixUnavailable {
                agent: key.agent_id.clone(),
                turn: turn.turn_id.clone(),
            },
        );
        if !is_schema_write_refusal(&error)
            && let Err(notice) = prompt_prefix::report_unavailable(
                run_store,
                &turn,
                super::stall_dispatch::epoch_ms(at),
            )
        {
            wefton_foundation::eprintln_clean!(
                "Prompt prefix notice unavailable: {}",
                notice.message
            );
        }
        wefton_foundation::eprintln_clean!(
            "Prompt prefix observation unavailable: {}",
            error.message
        );
    }
    if checkpointed && recorded.is_ok() {
        super::retry_brief::maybe_retry_stop(coordinator, &key.project_id, "after-keep");
    } else if !checkpointed
        && let Some(intent) = &kept
        && intent.reply.trim().is_empty()
    {
        research_report::intent::keep(coordinator, intent);
    }
    steering.finish(result.as_ref().is_ok_and(|result| result.ok));
    coordinator
        ._running_hosts
        .lock()
        .map_err(|_| {
            turn_context_error(
                ErrorCode::IntegrityFailure,
                "turn_host_registry_unavailable",
            )
        })?
        .remove(&host, generation);
    fence.clear_on_lost();
    let before_send_failure = result.is_err()
        && ready
            .send_boundary
            .load(std::sync::atomic::Ordering::Acquire)
            != 1;
    if before_send_failure
        && let Err(error) = &mut result
        && let Err(cleanup) = journal.finish(DispatchOutcome::HandledWithoutReply)
    {
        error.details.insert(
            "dispatch_cleanup_error".into(),
            JsonValue::String(cleanup.message),
        );
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Some(window) = window.as_deref_mut() {
        window.close_attempted = true;
    }
    let drain = ((request.once || ready.review.is_some())
        && (coordinator.native_standalone || retained_launch))
        || (between_turns && host_runtime_holds::close_for_quota_read(&result, &ready.pool, at));
    let closed = {
        let _cleanup = run_store
            .begin_host_work(
                wefton_state_ports::host_work::WorkKind::Cleanup,
                &turn.turn_id,
            )
            .ok()
            .flatten();
        record_close(
            coordinator,
            &ids,
            &turn,
            drain_transport.as_ref(),
            early_close,
            drain,
            recorded
                .as_ref()
                .err()
                .filter(|error| is_schema_write_refusal(error)),
        )?
    };
    recorded?;
    quota_written?;
    if let Err(error) = fence.check() {
        // A turn already fenced at the checkpoint cannot create an intent.
        // If it lost the lock later, recovery owns the durable answer.
        if !checkpointed && let Some(record) = &kept {
            research_report::intent::discard(coordinator, record);
        }
        if !before_send_failure {
            journal.finish(DispatchOutcome::Unresolved)?;
        }
        return Err(error);
    }
    if checkpointed {
        result = Ok(kept_answer::read(coordinator, &turn)?);
    }
    let result = match result {
        // The admission guard still owns the route. A terminal reply would
        // acknowledge the message before the guard can return it to the queue.
        Err(error) if before_send_failure => {
            if model_retirement::is_open_refusal(&error)
                || model_retirement::is_named_binding_refusal(ready, &error)
            {
                return Err(model_retirement::handle(
                    coordinator,
                    request,
                    ready,
                    claim,
                    model_retirement::Refusal::Open(&error),
                ));
            }
            return Err(error);
        }
        result => result,
    };
    if let Some((windows, at)) = sample {
        let _ = quota_events::save(
            coordinator._store.clone(),
            coordinator._services.as_ref(),
            &key.project_id,
            &key.agent_id,
            &key.runtime_plugin_id,
            &windows,
            at,
        );
    }
    if let Ok(result) = &result
        && result.status == TurnStatus::Failed
        && result.cleanup == wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
        && result
            .reply
            .as_deref()
            .is_none_or(|reply| reply.trim().is_empty())
        && model_retirement::is_model_refusal(result)
    {
        let vendor = result
            .failure_detail
            .as_deref()
            .or(result.reason.as_deref())
            .unwrap_or_default();
        let mut error = model_retirement::handle(
            coordinator,
            request,
            ready,
            claim,
            model_retirement::Refusal::Turn(vendor),
        );
        let outcome = if error.code == ErrorCode::StaleEpoch
            || matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "model_refusal_uncommitted")
        {
            DispatchOutcome::Unresolved
        } else {
            DispatchOutcome::HandledWithoutReply
        };
        if outcome == DispatchOutcome::HandledWithoutReply {
            research_report::intent::remove(coordinator, &turn.project_id, &turn.turn_id);
        }
        if let Err(cleanup) = journal.finish(outcome) {
            error.details.insert(
                "dispatch_cleanup_error".into(),
                JsonValue::String(cleanup.message),
            );
        }
        return Err(error);
    }
    let ended_early =
        matches!(&result, Ok(value) if !wefton_contracts::turn_text::turn_ended_final(value));
    let (hold, already_held, keep_early, requeue_rate_limited) = match &kept {
        Some(intent) if ended_early => {
            let ended = kept_answer::finish_early(
                coordinator,
                &key,
                &ready.pool,
                &turn,
                &result,
                &counts,
                intent,
                at,
            )?;
            if let Err(error) = &ended.evidence {
                wefton_foundation::eprintln_clean!("turn_evidence_pending: {}", error.message);
            }
            (
                ended.hold,
                ended.already_held,
                ended.keep,
                ended.requeue_rate_limited,
            )
        }
        _ => (
            host_runtime_holds::record_failure_at(
                coordinator,
                &key,
                &ready.pool,
                &limits,
                &turn,
                &result,
                at,
                true,
            )?,
            false,
            false,
            false,
        ),
    };
    if ready.review.is_some()
        && (result
            .as_ref()
            .is_ok_and(wefton_contracts::turn_text::turn_ended_final)
            || hold.is_some()
            || requeue_rate_limited)
        && let Some(planner) = &coordinator._retained_planner
        && let Err(error) = planner.finish_review_copy(&admitted.work)
    {
        wefton_foundation::eprintln_clean!("Review repair checkpoint: {}", error.message);
    }
    if let Some(error) = hold {
        journal.finish(DispatchOutcome::HandledWithoutReply)?;
        if ended_early && !keep_early {
            research_report::intent::remove(coordinator, &turn.project_id, &turn.turn_id);
        }
        if already_held {
            return Err(error);
        }
        return Err(match ready.routed_message.as_deref() {
            Some(id) => host_admission::requeue_routed(coordinator, id, &key.actor, error),
            None => error,
        });
    }
    // A routed review already owns its continuation. Do not enqueue
    // a verdict correction with a new message ID when its process dies.
    let review_resumes = if ready.review.is_some()
        && counts.other > 0
        && wefton_feature_ports::request::load(run_store, &turn.message_id)?.is_none()
        && let Err(error) = &result
        && matches!(error.details.get("cleanup"), Some(JsonValue::String(cleanup)) if cleanup == "verified_stopped")
    {
        wefton_state_ports::store::project_write(run_store, &key.project_id, || {
            if !verdict_intake::resume_after_runtime_exit(coordinator, &turn, error)? {
                return Ok(false);
            }
            terminal_notice::deliver_review_resuming(coordinator, &key, &turn, &result, &counts)?;
            Ok(true)
        })?
    } else {
        false
    };
    if review_resumes {
        journal.finish(DispatchOutcome::StoppedWithoutReply)?;
    }
    if !review_resumes
        && result.is_err()
        && let Err(error) = terminal_notice::deliver_terminal_notice(
            true,
            coordinator,
            &key,
            &turn,
            &result,
            &counts,
            terminal_notice::SettleReply::Absent,
        )
    {
        wefton_foundation::eprintln_clean!("terminal_notice_failed: {}", error.message);
    }
    let result = result?;
    if !wefton_contracts::turn_text::turn_ended_final(&result) {
        // A fresh Muse launch also persisted its session before sending the prompt.
        if admitted.work.runtime_id == "meta.muse"
            && result.reason.as_deref() == Some("context_too_long")
            && let Ok(project_store) = coordinator._store.project_store(&key.project_id)
            && let Ok(Some((rec, version))) = crate::continuity::get(project_store, &key.agent_id)
            && rec.runtime_session_id == turn.runtime_session_id
        {
            let _ = host_admission::discard_continuity(
                coordinator,
                &key.project_id,
                &key.agent_id,
                version,
            );
        }
        journal.finish(if requeue_rate_limited {
            DispatchOutcome::HandledWithoutReply
        } else if result.cleanup == wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped
        {
            DispatchOutcome::StoppedWithoutReply
        } else {
            DispatchOutcome::Unresolved
        })?;
        if !keep_early {
            research_report::intent::remove(coordinator, &turn.project_id, &turn.turn_id);
        }
        let reason = match (
            coordinator.native_standalone,
            &result.status,
            result.reason.as_deref(),
        ) {
            (true, _, Some("output_limit")) => "windows_session_output_limit",
            (true, TurnStatus::TimedOut, _) => "windows_session_timeout",
            _ => "turn_not_completed",
        };
        let mut error = turn_context_error(ErrorCode::Unsupported, reason);
        let status = match result.status {
            TurnStatus::Completed => "completed",
            TurnStatus::Failed => "failed",
            TurnStatus::TimedOut => "timed_out",
            TurnStatus::Cancelled => "cancelled",
        };
        error
            .details
            .insert("turn_status".into(), JsonValue::String(status.into()));
        if claim.is_some() {
            let cleanup = match result.cleanup {
                wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped => {
                    "verified_stopped"
                }
                _ => "cleanup_unconfirmed",
            };
            error
                .details
                .insert("cleanup".into(), JsonValue::String(cleanup.into()));
        }
        let cause = wefton_session_rules::runtime_failure::turn_failure(
            &wefton_contracts::vendor_fault::VendorFault::from_turn(&result),
            &result.quota_windows,
            request.model.as_deref(),
            result.failure_retry_after_ms,
            coordinator._clock.now(),
        );
        error.details.insert(
            "failure_class".into(),
            JsonValue::String(terminal_notice::failure_class_name(cause.class).into()),
        );
        if let Some(method) = counts.last_rpc_method {
            error
                .details
                .insert("method".into(), JsonValue::String(method));
        }
        let reason = if claim.is_some() && result.reason.as_deref() == Some("model_not_found") {
            result.reason
        } else if let Some(rpc) = counts.last_rpc_error {
            Some(rpc)
        } else {
            match (result.reason, result.failure_detail) {
                (Some(reason), Some(tail)) => Some(format!("{reason}: {tail}")),
                (Some(reason), None) => Some(reason),
                (None, detail) => detail,
            }
        };
        if let Some(reason) = reason {
            error.details.insert(
                "turn_reason".into(),
                JsonValue::String(wefton_foundation::runtime_diag::turn_reason(&reason)),
            );
        }
        return Err(match ready.routed_message.as_deref() {
            Some(id) if requeue_rate_limited => {
                host_admission::requeue_routed(coordinator, id, &key.actor, error)
            }
            _ => error,
        });
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if window.is_some() {
        let reply = result
            .reply
            .as_deref()
            .filter(|reply| !reply.is_empty())
            .ok_or_else(|| {
                turn_context_error(
                    ErrorCode::IntegrityFailure,
                    "windows_session_transcript_unconfirmed",
                )
            })?;
        windows_standalone::check_reply_size(reply)?;
        windows_standalone::verify_capture(&admitted.work, coordinator._store.as_ref())?;
    }
    let verify = || {
        fence.check()?;
        review_settlement::verify(coordinator, ready, &review_window, &verify_review)
    };
    let delivery_failed = |error: WeftonError| {
        if is_schema_write_refusal(&error) {
            if closed.is_none()
                && let Some(expires_at) = coordinator._clock.deadline_after(Duration::from_secs(5))
            {
                drain_transport.drain(&CloseRequest {
                    runtime_session_id: turn.runtime_session_id.clone(),
                    mode: TreeCloseMode::Drain,
                    deadline: TurnDeadline {
                        expires_at,
                        cleanup_budget: Duration::from_secs(5),
                    },
                });
            }
            return error;
        }
        if checkpointed {
            // The runner still owns this answer and retries settlement.
            let recorded = host_launch_runtime::updated_at(coordinator._clock.now())
                .map_err(|_| {
                    host_run_record::RecordFailure::Rows(vec![host_run_record::REPLY_DELIVERY])
                })
                .and_then(|at| {
                    host_run_record::record_reply_delivery_failure(store, &ids, &at, &turn.turn_id)
                });
            host_run_record::report_failure(recorded);
        } else {
            // No saved answer. The native batch already records the failure.
            terminal_notice::deliver_reply_failure(coordinator, &key, &turn);
        }
        error
    };
    // The answered turn's refusals note is recorded before either
    // settlement below: a failed send or an ended process leaves the
    // row, and the next round sends the missing note once.
    if !result.refusals.is_empty() {
        terminal_notice::record_pending_refusals_note(
            store,
            &terminal_notice::PendingRefusalsNote {
                agent_id: key.agent_id.clone(),
                message_id: turn.message_id.clone(),
                attempt: u64::from(key.attempt),
                refusals: result.refusals.clone(),
            },
        )
        .map_err(delivery_failed)?;
    }
    let task = claim
        .and_then(|claim| claim.dispatch.task_id.as_deref())
        .or_else(|| admitted.work.task_ids.first().map(String::as_str));
    let reply = kept_answer::prepare_completed(coordinator, &turn, task, &result)
        .map_err(delivery_failed)?;
    let full_reply = result.reply.as_deref().unwrap_or_default();
    verify().map_err(delivery_failed)?;
    coordinator
        ._messages
        .stage_reply_with_text(&reply, full_reply)
        .map_err(delivery_failed)?;
    // Crash-test pause: the reply is stored but nothing is settled yet.
    #[cfg(all(target_os = "linux", feature = "test-runtime", not(test)))]
    if coordinator
        ._store
        .filesystem()
        .entry_stat(&coordinator._data_dir.join("scratch/route-recovery-staged"))
        .is_ok()
    {
        let root =
            research_report::boundary(coordinator._store.filesystem(), &coordinator._data_dir)?;
        let marker = std::path::Path::new("route-recovery-point");
        root.create_file(marker, b"reply", 0o600)?;
        let elapsed = coordinator._clock.elapsed_origin();
        while elapsed() < Duration::from_secs(60) && root.stat(marker)?.is_some() {
            coordinator._clock.sleep(20);
        }
    }
    super::retry_brief::maybe_retry_stop(coordinator, &key.project_id, "after-stage");
    verify().map_err(delivery_failed)?;
    if let Some(claim) = claim {
        use wefton_contracts::stall_zero::{EndClass, TurnEndEvidenceV1};
        let now = stall_dispatch::epoch_ms(coordinator._clock.now());
        // The settled reply is transport-level Done
        // (replied), while the machine turn outcome for the answered task is
        // recorded next to it. Only a worker-role turn bound to a task
        // carries an outcome; anything else leaves it unset.
        let mut unknown_facts = Vec::new();
        let turn_outcome = if let Some(task_id) = claim.dispatch.task_id.as_deref() {
            use wefton_messages::task_lifecycle::{ReportScope, report_line_task};
            let count = open_task_count(store, &turn.project_id, &turn.agent_id);
            let description = task_description(store, task_id);
            let label = report_line_task(full_reply);
            let other = match label {
                Some(label) if label.trim() != task_id => {
                    task_exists(coordinator._store.as_ref(), label.trim())
                }
                _ => Ok(false),
            };
            if count.is_err() {
                unknown_facts.push("open_task_count");
            }
            if description.is_err() {
                unknown_facts.push("task_description");
            }
            if other.is_err() {
                unknown_facts.push("task_exists");
            }
            match (count, description, other) {
                (Ok(count), Ok(description), Ok(other)) => {
                    wefton_messages::task_lifecycle::loopguard::classify_turn_outcome(
                        role_name,
                        true,
                        full_reply,
                        task_id,
                        description.as_deref(),
                        ReportScope {
                            label_is_other_task: other,
                            seat_open_tasks: count,
                        },
                    )
                }
                _ => None,
            }
        } else {
            None
        };
        if !unknown_facts.is_empty() {
            coordinator
                ._messages
                .stage_reply_read_failures(&reply, &unknown_facts)
                .map_err(delivery_failed)?;
            for fact in &unknown_facts {
                wefton_foundation::eprintln_clean!(
                    "turn description {fact}: not known (read failed)"
                );
            }
        }
        coordinator
            ._services
            .settle_dispatch_reply(
                &reply,
                claim,
                TurnEndEvidenceV1 {
                    agent: Some(turn.agent_id.clone()),
                    turn_id: Some(turn.turn_id.clone()),
                    ended_at: now,
                    observed_at: now,
                    class: EndClass::Done,
                    reason: "completed".into(),
                    need: None,
                    cleanup: None,
                    reply_ref: None,
                    result_ref: None,
                    turn_outcome,
                },
            )
            .map_err(delivery_failed)?;
    } else {
        coordinator
            ._messages
            .settle_reply(&reply)
            .map_err(delivery_failed)?;
    }
    super::retry_brief::maybe_retry_stop(coordinator, &key.project_id, "after-settle");
    journal.finish(DispatchOutcome::ReplySettled)?;
    // The answered turn's refusals are told as their own note: the
    // settled reply above stays exactly what the agent wrote.
    if !result.refusals.is_empty() {
        terminal_notice::deliver_refusals_note(coordinator, &key, &turn, &result.refusals);
    }
    dispatch_apply::after_settlement(coordinator, &agent, &turn, &result);
    session_skills::tell_proposals(coordinator, &turn, &result);
    let settled = review_settlement::after_settlement(
        coordinator,
        ready,
        &review_window,
        &agent,
        &turn,
        &result,
        &counts,
    );
    research_report::after_settlement(coordinator, &agent, &turn, &result);
    if kept.as_ref().is_some_and(|intent| intent.role == "other") {
        research_report::intent::remove(coordinator, &turn.project_id, &turn.turn_id);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Some(window) = window {
        windows_standalone::finish(coordinator, ready, window, &turn, &reply.reply)?;
    }

    if let Some(guard) = l1_guard
        && let Err(error) = guard.finish()
    {
        wefton_foundation::eprintln_clean!("l1_instruction_file_cleanup_failed: {error:?}");
    }
    Ok((outcome, closed, settled.err()))
}

/// Count a seat's open tasks without treating a failed or capped read as zero.
pub(super) fn open_task_count(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent_id: &str,
) -> Result<usize, WeftonError> {
    use wefton_state_ports::store::Bounded;
    match store.list_bounded("tasks", &|task| {
        matches!(task.fields.get("projectId"), Some(JsonValue::String(project)) if project == project_id)
            && matches!(task.fields.get("assignee"), Some(JsonValue::String(assignee)) if assignee == agent_id)
            && matches!(task.fields.get("state"), Some(JsonValue::String(state)) if state == "ASSIGNED" || state == "IN_PROGRESS")
    }, 512, 100_000)? {
        Bounded::Complete(rows) => Ok(rows.len()),
        Bounded::Exceeded { .. } => Err(turn_context_error(ErrorCode::Unsupported, "open_task_scan_limit")),
    }
}

/// Read the task description without conflating a failed read with absence.
pub(super) fn task_description(
    store: &dyn wefton_state_ports::store::StorePort,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(store
        .get("tasks", task_id)?
        .and_then(|row| match row.fields.get("description") {
            Some(JsonValue::String(description)) => Some(description.clone()),
            _ => None,
        }))
}

/// Look up a task label across projects, failing closed if the scan cannot finish.
pub(super) fn task_exists(
    state: &dyn wefton_state_ports::store::StatePorts,
    label: &str,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::Bounded;
    if label.is_empty() {
        return Ok(false);
    }
    let projects = match state
        .store()
        .list_bounded("projects", &|_| true, 512, 100_000)?
    {
        Bounded::Complete(projects) => projects,
        Bounded::Exceeded { .. } => {
            return Err(turn_context_error(
                ErrorCode::Unsupported,
                "project_scan_limit",
            ));
        }
    };
    for project in projects {
        if state
            .project_store(&project.id)?
            .get("tasks", label)?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod left_out_notice_tests {
    use super::format_left_out_notice;

    #[test]
    fn the_agent_is_told_what_was_left_out() {
        let notice = format_left_out_notice("/h/docs\n/h/pic\n");
        assert!(notice.contains("/h/docs"), "{notice}");
        assert!(notice.contains("wefton home open"), "{notice}");
        assert!(notice.contains("負責人"), "{notice}");
    }

    #[test]
    fn blank_paths_mean_no_notice() {
        assert_eq!(format_left_out_notice(""), String::new());
        assert_eq!(format_left_out_notice("  \n"), String::new());
    }
}
