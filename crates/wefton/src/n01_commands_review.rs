#[path = "n01_review_verify.rs"]
mod exact_verify;

/// The one sentence every review command prints when the reviewer and
/// the author use the same vendor.
const SAME_VENDOR_NOTE: &str = "note: the reviewer and the author use the same vendor, so this review is not independent of it / 注意：審查者與作者使用同一廠商，此審查對該廠商不具獨立性";

#[path = "n01_review_refs.rs"]
pub(crate) mod review_refs;

#[path = "n01_review_ledger.rs"]
mod review_ledger;

mod review_findings {
    include!("review_findings.rs");
}

use std::io::Write;
use std::sync::Arc;
use wefton_cli::cli_output::ExitCode;
#[cfg(target_os = "linux")]
use wefton_cli::compose::ServiceSet;
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::AcquisitionRequest;

#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{failure, inputs_of, io_failure, with_services};
use crate::n01_commands::review_support::{
    Flags, agents_of, canonical_actor_of, models_of, text, usage,
};
#[cfg(windows)]
use crate::n01_commands::review_support::{failure, io_failure};

#[cfg(windows)]
use crate::win_check::{win_inputs_of as inputs_of, win_with_services as with_services};

pub(crate) fn review(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    #[cfg(windows)]
    if !crate::win_check::is_windows_manual_review(&context.platform, args) {
        return crate::n01_commands::linux_only(args, context, out);
    }
    review_with_git(args, context, out, None)
}

#[cfg(target_os = "linux")]
pub fn dispatch_integrator_with_stdin(
    args: &[String],
    context: &GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if !crate::worker_cli_wire::valid_integrator_request(args) {
        return Err(review_refs::invalid_options());
    }
    let flags = Flags::parse_with(
        &args[2..],
        |name| match name {
            "json" => Some(false),
            "project" | "actor" => Some(true),
            _ => None,
        },
        |_| false,
    )
    .map_err(|_| review_refs::invalid_options())?;
    if flags.all("project").len() > 1 || flags.all("actor").len() > 1 {
        return Err(review_refs::invalid_options());
    }
    if flags
        .value("project")
        .is_some_and(|p| Some(p) != context.project.as_deref())
        || flags
            .value("actor")
            .is_some_and(|a| Some(a) != context.actor.as_deref())
    {
        return Err(review_refs::invalid_options());
    }
    review_refs::run_integrate_with_stdin(&flags, context, stdin_override, out, None)
}

/// The worker channel's integrate entry: the caller is `agent` (the one the
/// channel server recorded for the turn), never the spawn environment. A
/// `--project` or `--actor` flag that contradicts the recorded scope is
/// refused like above.
#[cfg(target_os = "linux")]
pub fn dispatch_integrator_with_binding(
    args: &[String],
    context: &GlobalContext,
    stdin_override: Option<&[u8]>,
    out: &mut dyn Write,
    agent: &str,
) -> Result<ExitCode, WeftonError> {
    if !crate::worker_cli_wire::valid_integrator_request(args) {
        return Err(review_refs::invalid_options());
    }
    let flags = Flags::parse_with(
        &args[2..],
        |name| match name {
            "json" => Some(false),
            "project" | "actor" => Some(true),
            _ => None,
        },
        |_| false,
    )
    .map_err(|_| review_refs::invalid_options())?;
    if flags.all("project").len() > 1 || flags.all("actor").len() > 1 {
        return Err(review_refs::invalid_options());
    }
    if flags
        .value("project")
        .is_some_and(|p| Some(p) != context.project.as_deref())
        || flags
            .value("actor")
            .is_some_and(|a| Some(a) != context.actor.as_deref())
    {
        return Err(review_refs::invalid_options());
    }
    review_refs::run_integrate_with_binding(&flags, context, stdin_override, out, agent)
}

#[doc(hidden)]
pub fn review_with_git(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    git: Option<&dyn GitRunPort>,
) -> Result<ExitCode, WeftonError> {
    let operation = args.get(1).map(String::as_str);
    if operation == Some("ledger") {
        return review_ledger::run(args, context, out);
    }
    let ref_operation = matches!(operation, Some("promote" | "bisect"));
    let (valued, switches): (&[&str], &[&str]) = match operation {
        Some("assign") => (
            &[
                "task",
                "project",
                "actor",
                "reviewer",
                "note",
                "focus-file",
                "audit-of",
                "part",
                "area",
            ],
            &["override-diversity"],
        ),
        Some("record") => (
            &[
                "task",
                "project",
                "actor",
                "reviewer",
                "verdict",
                "summary",
                "request",
                "findings-file",
            ],
            &["close"],
        ),
        Some("bisect") => (
            &["project", "actor", "base", "members", "integration-ref"],
            &[],
        ),
        Some("promote") => (
            &[
                "task",
                "project",
                "actor",
                "integration-ref",
                "expect-main",
                "batch",
                "expect-tip",
                "version",
                "no-check-reason",
            ],
            &[],
        ),
        Some("integrate") => (&["project", "actor"], &["json"]),
        Some("verify") => (&["task", "project", "actor"], &[]),
        _ => {
            return Err(usage("Expected a review operation / 請指定審查操作"));
        }
    };
    let mut flags = Flags::parse_with(
        &args[2..],
        |name| {
            use wefton_feature_ports::commands::flags::{self, find};
            let declared = match operation {
                Some("assign") => flags::REVIEW_ASSIGN,
                Some("record") => flags::REVIEW_RECORD,
                Some("verify") => flags::REVIEW_VERIFY,
                _ => {
                    return if switches.contains(&name) {
                        Some(false)
                    } else if valued.contains(&name) {
                        Some(true)
                    } else {
                        None
                    };
                }
            };
            find(declared, name).map(|flag| flag.value.is_some())
        },
        |name| {
            use wefton_feature_ports::commands::flags::{self, find};
            let declared = match operation {
                Some("assign") => Some(flags::REVIEW_ASSIGN),
                Some("record") => Some(flags::REVIEW_RECORD),
                Some("verify") => Some(flags::REVIEW_VERIFY),
                _ => None,
            };
            declared.is_some_and(|table| find(table, name).is_some_and(|flag| flag.repeatable))
        },
    )
    .map_err(|error| {
        if ref_operation {
            review_refs::invalid_options()
        } else {
            error
        }
    })?;
    if let Some(declared) = match operation {
        Some("assign") => Some(wefton_feature_ports::commands::flags::REVIEW_ASSIGN),
        Some("record") => Some(wefton_feature_ports::commands::flags::REVIEW_RECORD),
        Some("verify") => Some(wefton_feature_ports::commands::flags::REVIEW_VERIFY),
        _ => None,
    } {
        flags.translate_paths(declared)?;
    }
    if valued.iter().any(|name| flags.all(name).len() > 1) {
        return Err(if ref_operation {
            review_refs::invalid_options()
        } else {
            usage("review options cannot be repeated")
        });
    }
    if operation == Some("integrate") {
        if !flags.has("json") {
            return Err(usage("review integrate requires --json"));
        }
        return review_refs::run_integrate(&flags, context, out, git);
    }
    if ref_operation {
        return review_refs::run(&flags, context, out, git, operation == Some("promote"));
    }
    if operation == Some("verify") {
        return exact_verify::run(&flags, context, out, git);
    }
    let task = match (flags.value("task"), flags.words.as_slice()) {
        (Some(task), []) => task,
        (None, [task]) => task.as_str(),
        _ => return Err(usage("review requires one task id (positional or --task)")),
    };
    let project = flags.project_required(context)?;
    let actor = flags.actor(context)?;
    let close_requested = operation == Some("record") && flags.has("close");
    if close_requested && flags.value("verdict") != Some("PASS") {
        return Err(usage(wefton_cli::ui_text::pick(
            "review record --close requires --verdict PASS",
            "review record --close 需要 --verdict PASS",
        )));
    }
    let reviewer_flag = flags.value("reviewer").map(str::to_owned);
    if operation == Some("record") && reviewer_flag.is_none() {
        return Err(usage("review requires --reviewer"));
    }
    #[cfg(target_os = "linux")]
    let operator = context.actor.clone();
    #[cfg(windows)]
    let native_findings = if operation == Some("record") {
        let reviewer = reviewer_flag
            .as_deref()
            .ok_or_else(|| usage("review requires --reviewer"))?;
        if wefton_foundation::core_ids::validate_id(reviewer).is_ok()
            && actor.strip_prefix("agent:") != Some(reviewer)
        {
            return Err(failure(
                ErrorCode::Forbidden,
                "verdict must be signed by the assigned reviewer",
                "review_signer_mismatch",
            ));
        }
        if !matches!(flags.value("verdict"), Some("PASS" | "FAIL")) {
            return Err(usage("review record requires --verdict PASS or FAIL"));
        }
        Some(review_findings::read(
            flags.value("findings-file"),
            reviewer,
        )?)
    } else {
        None
    };
    let focus = match (flags.value("note"), flags.value("focus-file")) {
        (Some(_), Some(_)) => return Err(usage("choose either --note or --focus-file")),
        (Some(note), None) => Some(note.to_owned()),
        (None, Some(path)) => Some(review_focus(task, path)?),
        (None, None) => None,
    };
    let (mut result, close_refusal) = with_services(context, Some(&project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let (state, execution) = inputs_of(set)?;
        #[cfg(target_os = "linux")]
        let review_git = execution.git_run.clone();
        #[cfg(windows)]
        let review_git: Arc<dyn GitRunPort> = Arc::new(
            wefton_review::review_copy::archive_copy::WindowsReviewGit::new(
                state.state.clone(),
                project.clone(),
                task.to_owned(),
            ),
        );
        let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
            state.state.clone(),
            project.clone(),
            execution.clock.clone(),
            review_git.clone(),
        );
        let owner = wefton_review::review_assign::review_coordinator(
            state.state.clone(),
            handles.clone(),
            handles.clone(),
            Arc::new(copies),
            models_of(handles)?,
            handles.clone(),
            execution.clock.clone(),
            review_git,
            crate::app_entry::n01_login::SignInState::of(state, execution),
        )
        .with_cli_entry(
            context.data_source == "worker-cli"
                || matches!(
                    wefton_cli::caller::binding(),
                    wefton_cli::caller::Binding::Agent(_)
                ),
        );

        #[cfg(all(feature = "test-runtime", target_os = "linux"))]
        let owner = owner.with_loop_sync_test_hooks(crate::test_seams::loop_sync_hooks_from_env());
        if operation == Some("assign") {
            let agents = agents_of(handles)?.list_agent_rows(&project, None, None, true)?;
            let evidence = review_evidence(&agents)?;
            let store = state.state.project_store(&project)?;
            let task_record = store
                .get("tasks", task)?
                .ok_or_else(part_dispatch::review_task_scope_error)?;
            let author = required_field(&task_record.fields, "assignee")?;
            evidence.get(author).ok_or_else(invalid_evidence)?;
            let part = flags.value("part").map(str::to_owned);
            let area = flags.value("area").map(str::to_owned);
            if part.is_some() != area.is_some() {
                return Err(usage(wefton_cli::ui_text::pick(
                    "review assign --part requires --area (and --area requires --part)",
                    "review assign --part 需要 --area（--area 也需要 --part）",
                )));
            }
            if let Some((part, area)) = part.as_deref().zip(area.as_deref()) {
                wefton_review::review::parts::validate_part_id(part)?;
                wefton_review::review::parts::validate_area(area)?;
            }
            let reviewer = match &reviewer_flag {
                Some(reference) => {
                    agents_of(handles)?.resolve_agent_id(reference, Some(&project))?
                }
                // No flag: the one choice names the seat; a tell waits
                // with its commands instead of failing for no idle seat.
                None => {
                    let decision = if flags.has("override-diversity") {
                        owner.choose_reviewer_with_override(task, &actor)?
                    } else {
                        owner.choose_reviewer(task)?
                    };
                    match decision.choice {
                        wefton_contracts::review_choice::ReviewChoice::Assign { seat, .. } => {
                            // A busy seat under `off` still requires an explicit --reviewer.
                            if !store.get("agents", &seat)?.is_some_and(|row| {
                                matches!(row.fields.get("status"), Some(JsonValue::String(status)) if status == "IDLE")
                            }) {
                                return Err(no_idle_reviewer());
                            }
                            seat
                        }
                        wefton_contracts::review_choice::ReviewChoice::Wait { seat } => seat,
                        wefton_contracts::review_choice::ReviewChoice::Tell { kind, .. } => {
                            let Some(said) = owner.wait_for_reviewer(
                                task,
                                &actor,
                                part.as_deref().zip(area.as_deref()),
                            )?
                            else {
                                return Err(failure(
                                    ErrorCode::Conflict,
                                    "review waits for a seat / 審查等待席位",
                                    "review_waits_for_other_vendor",
                                ));
                            };
                            if kind == wefton_contracts::review_choice::TellKind::Seat
                                && part.is_none()
                            {
                                return Ok((waiting_receipt(task, &said), None));
                            }
                            return Err(failure(
                                ErrorCode::Conflict,
                                &said,
                                "review_waits_for_other_vendor",
                            ));
                        }
                    }
                }
            };
            if !evidence.contains_key(reviewer.as_str()) {
                let known = agents.iter().any(|row| {
                    let JsonValue::Object(fields) = row else {
                        return false;
                    };
                    matches!(fields.get("id"), Some(JsonValue::String(id)) if id == &reviewer)
                        || matches!(fields.get("name"), Some(JsonValue::String(name)) if Some(name.as_str()) == reviewer_flag.as_deref() || name == &reviewer)
                });
                if !known {
                    let named = reviewer_flag.as_deref().unwrap_or(reviewer.as_str());
                    return Err(failure(
                        ErrorCode::InvalidInput,
                        &format!(
                            "no such reviewer {named} in this project / 此專案沒有此審查員 {named}"
                        ),
                        "reviewer_not_found",
                    ));
                }
                return Err(invalid_evidence());
            }
            crate::optimizer::ledger::check_assignment(
                context,
                state.state.project_store(&project)?,
                &project,
                task,
                &reviewer,
            )?;
            let _admission = state
                .state
                .project_store(&project)?
                .begin_host_work(wefton_state_ports::host_work::WorkKind::Turn, task)?;
            // The leader's own assign opens one more round past a spent
            // round budget, before the assignment commits. This stays in
            // the command's own path: the runner retries waiting reviews
            // through assign_by_command too, and an automatic step never
            // opens a round.
            let opened = if crate::next_commands::leader_round_actor(
                agents_of(handles)?.as_ref(),
                &project,
                &actor,
            )? {
                let project_store = state.state.project_store(&project)?;
                wefton_review::review::loop_sync::open_leader_round(
                    project_store,
                    &project,
                    task,
                    &actor,
                )?
            } else {
                None
            };
            if let Some(opened) = &opened {
                wefton_foundation::eprintln_clean!(
                    "opened round {} of {} by the leader / 已由領導者加開一輪（{} 輪中的第 {} 輪）",
                    opened.round,
                    opened.base_limit,
                    opened.base_limit,
                    opened.round,
                );
            }
            // Capture the boundary before queueing: even a reviewer finishing
            // before the leader pastes the wait must be visible.
            let audit = state
                .state
                .audit()
                .read_tail(1, &mut |_| {})?
                .last()
                .map_or(0, |row| row.seq);
            let started = execution
                .clock
                .now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let mut outcome = assign_by_command(&ByCommand {
                data_dir: &context.data_dir,
                state: state.state.as_ref(),
                owner: &owner,
                sessions: handles.as_ref(),
                project: &project,
                task,
                actor: &actor,
                reviewer: &reviewer,
                focus: focus.as_deref(),
                override_diversity: flags.has("override-diversity"),
                audit_of: flags.value("audit-of"),
                part: part.as_deref().zip(area.as_deref()),
            });
            if let Err(error) = &outcome
                && wefton_review::review_assign::waits_for_seat(error)
                && error.details.get("waitingForSeat") == Some(&JsonValue::Bool(true))
            {
                return Ok((waiting_receipt(task, &error.message), None));
            }
            // Under require, an assignment that names nobody waits.
            if let Err(error) = &outcome
                && reviewer_flag.is_none()
                && error.details.get("reason")
                    == Some(&JsonValue::String("review_diversity_unmet".into()))
            {
                wefton_review::review_assign::keep_seat_wait(
                    &owner,
                    task,
                    &actor,
                    &reviewer,
                    part.as_deref().zip(area.as_deref()),
                )?;
                return Ok((
                    waiting_receipt(
                        task,
                        "review waits for a seat of another vendor and starts by itself / 審查等待另一家廠商的席位，之後會自動開始",
                    ),
                    None,
                ));
            }
            // Keep the reviewer instructions in the reviewer's own pack.
            if let Ok((assigned, None)) = &mut outcome {
                withdraw_superseded_review_request(
                    handles,
                    state.state.as_ref(),
                    &project,
                    task,
                    &task_record,
                    assigned,
                    &actor,
                );
                let actual = assigned_reviewer(assigned, &reviewer).to_owned();
                if let JsonValue::Object(fields) = assigned {
                    // Replaying a queued assignment uses the original run boundary.
                    let at = match fields.get("reviewAssignedAt") {
                        Some(JsonValue::String(at)) => wefton_foundation::deadline::parse(at, 0)
                            .ok()
                            .and_then(|ms| u128::try_from(ms).ok()),
                        _ => None,
                    }
                    .unwrap_or(started)
                    .min(started)
                    .saturating_sub(1);
                    let since = format!("m0.a{audit}.r{at}");
                    let wait = wefton_foundation::next_command::PrintedCommand::wefton(&["wait"])
                        .flag("project", &project)
                        .flag("actor", &actor)
                        .flag("agent", &actual)
                        .flag("for", "run")
                        .flag("since", since)
                        .flag("timeout", "540");
                    let wait = crate::next_commands::command_at_data_dir(
                        wait.to_string(),
                        &context.data_dir,
                        &context.data_source,
                    );
                    fields.insert("next".into(), JsonValue::String(wait));
                }
            }
            outcome
        } else {
            let verdict = flags
                .value("verdict")
                .ok_or_else(|| usage("review record requires --verdict PASS or FAIL"))?;
            let reviewer = reviewer_flag
                .as_deref()
                .ok_or_else(|| usage("review requires --reviewer"))?;
            let reviewer = agents_of(handles)?.resolve_agent_id(reviewer, Some(&project))?;
            let reviewer = reviewer.as_str();
            #[cfg(target_os = "linux")]
            let findings = review_findings::read(flags.value("findings-file"), reviewer)?;
            #[cfg(windows)]
            let findings = native_findings.unwrap_or_default();
            let request = flags.value("request");
            #[cfg(windows)]
            let settlement = wefton_review::review_copy::windows_review_settlement(
                state.state.as_ref(),
                &project,
                task,
                reviewer,
                request,
            )?;
            #[cfg(windows)]
            let request = Some(settlement.request());
            if !close_requested {
                let mut recorded = owner.record_review_with_findings(
                    task,
                    &actor,
                    reviewer,
                    verdict,
                    flags.value("summary"),
                    request,
                    findings,
                )?;
                #[cfg(target_os = "linux")]
                let rechecked = crate::app_entry::n01_check_return::recheck_repair(
                    &context.data_dir,
                    state.state.clone(),
                    &project,
                    task,
                )?;
                #[cfg(target_os = "linux")]
                {
                    let store = state.state.project_store(&project)?;
                    owner.progress_repair_confirmation(
                        store,
                        &project,
                        task,
                        std::time::SystemTime::now(),
                        std::process::id(),
                    )?;
                    // The recheck can make a repaired PASS deliverable when
                    // the task does not require confirmation. after_verdict
                    // re-reads the selected PASS and the delivery receipt.
                    if rechecked
                        || flags
                            .value("summary")
                            .is_some_and(|text| text.trim() == "CONFIRM")
                    {
                        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict(
                            handles.as_ref(), task, &format!("agent:{reviewer}"), reviewer,
                        )?;
                    }
                }
                if let JsonValue::Object(fields) = &mut recorded
                    && let Some(state) = wefton_review::review::parts::parts_state(fields)
                    && !wefton_review::review::parts::pending_parts(&state).is_empty()
                {
                    fields.insert(
                        "reason".into(),
                        JsonValue::String("review_parts_pending".into()),
                    );
                    fields.insert(
                        "message".into(),
                        JsonValue::String(
                            "review part recorded; waiting for remaining parts / 已記錄審查分區；等待其餘分區"
                                .into(),
                        ),
                    );
                }
                // A FAIL verdict's rework request was noted in the
                // composition's recorder when it committed; the composition
                // exit starts the runner. A PASS verdict notes nothing.
                {
                    let project_store = state.state.project_store(&project)?;
                    let leader =
                        crate::next_commands::leader_actor(project_store, &project, &actor);
                    let parts_pending = matches!(&recorded,
                        JsonValue::Object(fields) if matches!(fields.get("reason"), Some(JsonValue::String(reason)) if reason == "review_parts_pending")
                    );
                    // The last part may say PASS even though the set failed.
                    let failed = wefton_feature_ports::required_checks::object(&recorded)
                        .and_then(|fields| fields.get("recorded_review"))
                        .and_then(wefton_feature_ports::required_checks::object)
                        .and_then(|review| {
                            wefton_feature_ports::required_checks::string(review, "verdict")
                        })
                        .unwrap_or(verdict)
                        .eq_ignore_ascii_case("FAIL");
                    let mut lines = Vec::new();
                    let row = project_store.get("tasks", task)?;
                    if let Some(row) = row.as_ref()
                        && let Some(wait) = wefton_feature_ports::task_wait::repair_wait(row)
                    {
                        let (text, _) = wefton_feature_ports::task_wait::review_statement(
                            &wait,
                            task,
                            Some(row),
                            &project,
                            Some(&leader),
                            &|| None,
                        );
                        lines.push(text);
                    } else if parts_pending {
                        lines.push(wefton_foundation::next_command::next_line(
                            &crate::next_commands::show_words(
                                task,
                                &project,
                                &leader,
                                &context.data_dir,
                                &context.data_source,
                            ),
                        ));
                    } else if failed {
                        let worker = row
                            .as_ref()
                            .filter(|row| crate::next_commands::rework_in_progress(row))
                            .and_then(|row| match row.fields.get("assignee") {
                                Some(JsonValue::String(assignee)) => {
                                    Some(format!("agent:{assignee}"))
                                }
                                _ => None,
                            });
                        let epoch = row
                            .as_ref()
                            .map(|row| crate::next_commands::task_epoch(&row.fields))
                            .unwrap_or(0);
                        // The review said FAIL and the worker seat is gone:
                        // the rework goes to a live worker, never back to
                        // the gone seat. Same step `task show` prints.
                        let worker_gone = row.as_ref().is_some_and(|row| {
                            crate::next_commands::fail_with_worker_gone(project_store, row)
                                .is_some()
                        });
                        if worker_gone {
                            let show = wefton_foundation::next_command::also_line(
                                &crate::next_commands::show_words(
                                    task,
                                    &project,
                                    &leader,
                                    &context.data_dir,
                                    &context.data_source,
                                ),
                            );
                            match crate::task_close::task_settlement::first_idle_worker(
                                project_store,
                                &project,
                            ) {
                                Ok(Some(target)) => {
                                    lines.push(wefton_foundation::next_command::next_line(
                                        &crate::next_commands::handover_words(
                                            task,
                                            &target,
                                            &project,
                                            &leader,
                                            &context.data_dir,
                                            &context.data_source,
                                        ),
                                    ));
                                    lines.push(show);
                                }
                                Ok(None) => {
                                    lines.push(wefton_foundation::next_command::next_none(
                                        "the worker is gone and no idle worker is free; free or spawn one, then give it the rework",
                                        "工人已退役且沒有空閒的工人；請先釋出或新增一位工人，再將返工交給它",
                                    ));
                                    lines.push(show);
                                }
                                // A seat scan that cannot be read is not
                                // "nobody is free": name the failed read,
                                // with no other next step for this item.
                                Err(e) => {
                                    lines.extend(crate::task_close::task_settlement::read_failed(
                                        "agents",
                                        e,
                                        &context.data_dir,
                                        &context.data_source,
                                    ))
                                }
                            }
                        } else {
                            match worker {
                                Some(worker) => {
                                    lines.push(wefton_foundation::next_command::next_line(
                                        &crate::next_commands::report_words(
                                            task,
                                            &project,
                                            &worker,
                                            &crate::next_commands::report_summary(
                                                task,
                                                "<what changed>",
                                            ),
                                            epoch,
                                            &context.data_dir,
                                            &context.data_source,
                                        ),
                                    ));
                                    lines.push(wefton_foundation::next_command::also_line(
                                        &crate::next_commands::show_words(
                                            task,
                                            &project,
                                            &leader,
                                            &context.data_dir,
                                            &context.data_source,
                                        ),
                                    ));
                                }
                                None => lines.push(wefton_foundation::next_command::next_line(
                                    &crate::next_commands::show_words(
                                        task,
                                        &project,
                                        &leader,
                                        &context.data_dir,
                                        &context.data_source,
                                    ),
                                )),
                            }
                        }
                    } else if let Some(row) = row.as_ref()
                        && wefton_feature_ports::task_wait::delivery_step(row)
                            != wefton_feature_ports::task_wait::DeliveryStep::PromoteWork
                    {
                        lines = crate::task_close::task_settlement::show_next_lines(
                            state.state.store(),
                            project_store,
                            &project,
                            row,
                            &actor,
                            &context.data_dir,
                            &context.data_source,
                        );
                    } else {
                        lines.push(wefton_foundation::next_command::next_line(
                            &crate::next_commands::verify_words(
                                task,
                                &project,
                                &leader,
                                &context.data_dir,
                                &context.data_source,
                            ),
                        ));
                    }
                    crate::next_commands::emit_for(context, args, false, &lines);
                }
                return Ok((recorded, None::<WeftonError>));
            }

            #[cfg(windows)]
            {
                Err(failure(
                    ErrorCode::Unsupported,
                    "Windows review record --close requires the native exact-tip task close",
                    "windows_review_close_unavailable",
                ))
            }
            #[cfg(target_os = "linux")]
            {
                let project_store = state.state.project_store(&project)?;
                let _review_lock = project_store.acquire_file_lock(
                    &crate::close_sequence::review_lock_path(&project),
                    &wefton_state_ports::store::default_lock_options(),
                )?;
                let mut recorded = owner.record_review_under_review_lock(
                    task,
                    &actor,
                    reviewer,
                    verdict,
                    flags.value("summary"),
                    request,
                    findings,
                )?;
                drop(_review_lock);
                crate::app_entry::n01_check_return::recheck_repair(
                    &context.data_dir,
                    state.state.clone(),
                    &project,
                    task,
                )?;
                owner.progress_repair_confirmation(
                    project_store,
                    &project,
                    task,
                    std::time::SystemTime::now(),
                    std::process::id(),
                )?;
                let _review_lock = project_store.acquire_file_lock(
                    &crate::close_sequence::review_lock_path(&project),
                    &wefton_state_ports::store::default_lock_options(),
                )?;
                #[cfg(all(feature = "test-runtime", target_os = "linux"))]
                crate::test_seams::pause_between_record_and_close();
                let close_actor = operator
                    .as_deref()
                    .filter(|candidate| *candidate != actor.as_str())
                    .unwrap_or(actor.as_str());
                {
                    let leader =
                        crate::next_commands::leader_actor(project_store, &project, &actor);
                    crate::next_commands::emit_for(
                        context,
                        args,
                        false,
                        &[wefton_foundation::next_command::next_line(
                            &crate::next_commands::show_words(
                                task,
                                &project,
                                &leader,
                                &context.data_dir,
                                &context.data_source,
                            ),
                        )],
                    );
                }
                match close_recorded_task_under_review_lock(
                    set,
                    handles,
                    &project,
                    task,
                    close_actor,
                ) {
                    Ok(closed) => {
                        if let JsonValue::Object(fields) = &mut recorded {
                            let state =
                                text(wefton_messages::task_lifecycle::state_text(&closed.state));
                            fields.insert("state".into(), state.clone());
                            fields.insert("closed".into(), JsonValue::Bool(true));
                            fields.insert("closeState".into(), state);
                            fields.insert("closedTaskId".into(), text(&closed.id));
                        }
                        crate::code_index_triggers::on_branch_promoted(
                            &context.data_dir,
                            &project,
                            state.state.as_ref(),
                        );
                        Ok((recorded, None))
                    }
                    Err(error) => Ok((recorded, Some(error))),
                }
            }
        }
    })?;
    if operation == Some("assign")
        && let Some(error) = close_refusal
    {
        return Err(error);
    }
    if operation == Some("record") {
        crate::optimizer::ledger::committed(context, &project);
    }
    if same_vendor(&result) {
        wefton_foundation::eprintln_clean!("{}", SAME_VENDOR_NOTE);
    }
    if operation == Some("assign") {
        print_assign_warnings(&result, &project, &actor, context);
        if let JsonValue::Object(fields) = &result
            && fields.get("status") == Some(&text("waiting"))
            && let Some(JsonValue::String(message)) = fields.get("message")
        {
            wefton_foundation::eprintln_clean!("{message}");
        }
    } else if let JsonValue::Object(fields) = &result
        && let Some(JsonValue::Array(warnings)) = fields.get("warnings")
    {
        for warning in warnings {
            if let JsonValue::String(warning) = warning {
                let line = format!("warning: review effort {warning}");
                wefton_foundation::eprintln_clean!(
                    "{}",
                    wefton_cli::text_table::localize("", &line)
                );
            }
        }
    }
    // A same-vendor assignment counts, but it must not pass without a word:
    // the leader chose (or was given) a reviewer from the worker's own side.
    if operation == Some("assign")
        && let JsonValue::Object(fields) = &result
        && matches!(fields.get("independence"), Some(JsonValue::String(kind)) if kind == "same_vendor")
    {
        let reviewer = match fields.get("reviewerAgentId") {
            Some(JsonValue::String(id)) => id.as_str(),
            _ => "the reviewer",
        };
        wefton_foundation::eprintln_clean!(
            "{}",
            wefton_cli::ui_text::pick(
                &format!(
                    "warning: {reviewer} reviews on the same vendor as the worker; the review still counts"
                ),
                &format!("警告：{reviewer} 與工人屬同一廠商；此次審查仍然有效"),
            )
        );
    }
    if operation == Some("assign")
        && let Some(lines) = assign_short_lines(&result, task)
    {
        crate::next_commands::emit_for(context, args, false, &lines);
        // The ordinary receipt needs only the assignment, its ids and the
        // wait. Keep the full task for --json, batch and multipart clients.
        if crate::next_commands::person_reads(crate::next_commands::json_flag(context, args), false)
            && let JsonValue::Object(fields) = &mut result
            && !fields.contains_key("assignedPart")
        {
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "id" | "reviewerAgentId"
                        | "reviewRequestMessageId"
                        | "review_request"
                        | "runId"
                        | "next"
                        | "modelHold"
                        | "independence"
                        | "warnings"
                )
            });
        }
    }
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&result)
    )
    .map_err(io_failure)?;
    if let Some(error) = close_refusal {
        if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
            if matches!(reason.as_str(), "review_stale" | "review_unverifiable"))
        {
            return Err(error);
        }
        return Err(failure(
            error.code,
            wefton_cli::ui_text::pick(
                &format!(
                    "review verdict recorded, but task close was refused: {}; the recorded verdict is kept",
                    error.message
                ),
                &format!(
                    "已記錄審查結果，但任務關閉被拒絕：{}；已記錄的結果會保留",
                    error.message
                ),
            ),
            "review_close_refused",
        ));
    }
    Ok(ExitCode::Success)
}

fn invalid_evidence() -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        "Review runtime evidence is missing or inconsistent / 審查執行環境資料缺漏或不一致",
        "review_runtime_unconfirmed",
    )
}
fn required_field<'a>(
    fields: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<&'a str, WeftonError> {
    match fields.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() && !s.chars().any(char::is_whitespace) => Ok(s),
        _ => Err(invalid_evidence()),
    }
}
fn review_evidence(
    agents: &[JsonValue],
) -> Result<std::collections::BTreeMap<&str, &str>, WeftonError> {
    let mut evidence = std::collections::BTreeMap::new();
    for agent in agents {
        let JsonValue::Object(fields) = agent else {
            return Err(invalid_evidence());
        };
        let id = required_field(fields, "id")?;
        let runtime = required_field(
            fields,
            if fields.contains_key("runtimePluginId") {
                "runtimePluginId"
            } else {
                "runtime"
            },
        )?;
        if (fields.contains_key("runtime") && required_field(fields, "runtime")? != runtime)
            || evidence.insert(id, runtime).is_some()
        {
            return Err(invalid_evidence());
        }
    }
    Ok(evidence)
}
fn has_reviewer_seat(agents: &[JsonValue]) -> bool {
    agents.iter().any(|agent| {
        let JsonValue::Object(fields) = agent else {
            return false;
        };
        let is_reviewer =
            matches!(fields.get("role"), Some(JsonValue::String(role)) if role == "reviewer");
        let retired =
            matches!(fields.get("status"), Some(JsonValue::String(status)) if status == "RETIRED");
        let community = matches!(
            fields.get("runtimePluginId").or_else(|| fields.get("runtime")),
            Some(JsonValue::String(runtime)) if runtime.starts_with("unverified.")
        );
        is_reviewer && !retired && !community
    })
}

pub(super) fn no_idle_reviewer_for(
    agents: &[JsonValue],
    project: &str,
    actor: &str,
) -> WeftonError {
    if !has_reviewer_seat(agents) {
        let spawn = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
            .flag("name", "reviewer")
            .flag("role", "reviewer")
            .arg("--seat")
            .flag("project", project)
            .flag("actor", actor);
        return usage(&format!(
            "no idle reviewer is available; open one: {spawn} / 沒有可用的閒置審查員；請先建立審查員席位：{spawn}"
        ));
    }
    no_idle_reviewer()
}

pub(super) fn no_idle_reviewer() -> WeftonError {
    usage(wefton_cli::ui_text::pick(
        "no idle reviewer is available; pass --reviewer <agent id> to assign a reviewer explicitly",
        "沒有可用的閒置審查員；請傳入 --reviewer <agent id> 明確指定審查員",
    ))
}

#[cfg(target_os = "linux")]
pub(super) fn close_recorded_task_under_review_lock(
    set: &ServiceSet,
    handles: &Arc<ServiceHandles>,
    project: &str,
    task: &str,
    actor: &str,
) -> Result<wefton_messages::task_lifecycle::TaskRecord, WeftonError> {
    let (state, execution) = inputs_of(set)?;
    let scoped = crate::close_sequence::project_state(state.state.clone(), project.to_owned());
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        scoped.clone(),
        execution.clock.clone(),
    ));
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        scoped.clone(),
        agents,
        handles.clone(),
        execution.clock.clone(),
    )
    .with_stall_results()
    .with_git(execution.git_run.clone());
    // Verify the whole ledger chain before committing anything: a failed
    // verification refuses the close (the refusal is audited inside
    // prepare) and the completion anchor commits with the close itself,
    // prepared again while a rival chain move takes its number.
    crate::close_sequence::close_sequence_under_review_lock_with_anchor(
        &tasks,
        &scoped,
        &state.state,
        &crate::close_sequence::CloseRequest {
            project: project.to_owned(),
            task_id: task.to_owned(),
            actor: actor.to_owned(),
            reason: None,
            force: false,
            answer_seat: None,
            waive_reason: None,
        },
        &mut || {
            let store = state.state.project_store(project)?;
            review_ledger::prepare_named_completion(store, project, task, execution)
                .map_err(|error| close_refusal(error, task, project))
        },
    )
}

#[cfg(target_os = "linux")]
fn close_refusal(error: WeftonError, task: &str, project: &str) -> WeftonError {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(reason)) if reason == "ledger_anchor_mismatch" => {
            "ledger_anchor_mismatch"
        }
        _ => "ledger_chain_broken",
    };
    let mut refusal = failure(
        error.code,
        &review_ledger::close_refused_message(task, project),
        reason,
    );
    if let Some(row) = error.details.get("unlinkedRow") {
        refusal.details.insert("unlinkedRow".into(), row.clone());
    }
    refusal
}

/// A re-assign supersedes the previous review request: withdraw it while it
/// is still queued, so the reviewer seat never starts a turn that cannot
/// bind. Best effort: a request already in flight stays, and the assign goes
/// on either way.
#[allow(clippy::too_many_arguments)]
fn withdraw_superseded_review_request(
    handles: &Arc<ServiceHandles>,
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    before: &wefton_state_ports::store::StoredRecord,
    assigned: &JsonValue,
    actor: &str,
) {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    use wefton_feature_ports::required_checks::{object, string};
    let old = if let Some(part) = object(assigned).and_then(|fields| string(fields, "assignedPart"))
    {
        before
            .fields
            .get("reviewParts")
            .and_then(object)
            .and_then(|parts| parts.get(part))
            .and_then(object)
            .and_then(|entry| string(entry, "request"))
    } else {
        string(&before.fields, "reviewRequestMessageId")
    };
    let Some(old) = old.filter(|id| !id.is_empty()) else {
        return;
    };
    let new = match assigned {
        JsonValue::Object(fields) => match fields.get("reviewRequestMessageId") {
            Some(JsonValue::String(id)) => Some(id.as_str()),
            _ => None,
        },
        _ => None,
    };
    if new == Some(old) {
        return;
    }
    let withdrawable = state
        .project_store(project)
        .and_then(|store| store.get("messages", old))
        .ok()
        .flatten()
        .is_some_and(|row| {
            matches!(row.fields.get("delivery_state"), Some(JsonValue::String(state)) if state == "QUEUED")
        });
    if !withdrawable {
        return;
    }
    let withdrawn = (|| -> Result<(), WeftonError> {
        let BoundService::Messages(messages) = bound_service(handles, ServiceSlot::Messages)?
        else {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "the messages slot holds another service",
                "slot_mismatch",
            ));
        };
        messages.withdraw_message(old, actor, "superseded_by_reassign")?;
        Ok(())
    })();
    if let Err(error) = withdrawn {
        wefton_foundation::eprintln_clean!(
            "warning: the superseded review request {old} for {task} was not withdrawn: {} / 警告：未能撤回 {task} 已被取代的審查請求 {old}：{}",
            error.message,
            error.message,
        );
    }
}

pub(super) fn bind_review_run(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    actor: &str,
    assignment: &mut JsonValue,
) -> Result<(), WeftonError> {
    let invalid = || {
        failure(
            ErrorCode::IntegrityFailure,
            &missing_reviewer_message(task, project, actor),
            "review_run_binding_unconfirmed",
        )
    };
    let JsonValue::Object(fields) = assignment else {
        return Err(invalid());
    };
    let string = |key| match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value.as_str()),
        _ => Err(invalid()),
    };
    let run = wefton_agents::agent_dispatch::queue_review_run(
        state,
        project,
        task,
        string("reviewerAgentId")?,
        string("reviewRequestMessageId")?,
        actor,
    )?;
    let output = match fields.get_mut("review_request") {
        Some(JsonValue::Object(request)) => request,
        _ => fields,
    };
    output.insert("runId".into(), text(&run.run_id));
    Ok(())
}

/// The reviewer the assignment actually gave the review to: the
/// request's seat when the choice substituted another one, else the
/// requested seat. Next commands name the actual reviewer only (live
/// 12-28: they named the requested seat that did not get the review).
fn assigned_reviewer<'a>(assigned: &'a JsonValue, requested: &'a str) -> &'a str {
    match assigned {
        JsonValue::Object(fields) => match fields.get("review_request") {
            Some(JsonValue::Object(request)) => match request.get("to") {
                Some(JsonValue::String(to)) => to.as_str(),
                _ => requested,
            },
            _ => match fields.get("reviewerAgentId") {
                Some(JsonValue::String(id)) => id,
                _ => requested,
            },
        },
        _ => requested,
    }
}

fn waiting_receipt(task: &str, message: &str) -> JsonValue {
    JsonValue::Object(
        [
            ("taskId".into(), text(task)),
            ("status".into(), text("waiting")),
            ("reason".into(), text("review_waits_for_other_vendor")),
            ("message".into(), text(message)),
        ]
        .into(),
    )
}

/// Use the same assignment receipt on the first call and a retry.
fn assign_short_lines(result: &JsonValue, task: &str) -> Option<Vec<String>> {
    let JsonValue::Object(fields) = result else {
        return None;
    };
    let JsonValue::String(wait) = fields.get("next")? else {
        return None;
    };
    let reviewer = assigned_reviewer(result, "unknown");
    let mut lines = vec![format!(
        "assigned task {task} to reviewer {reviewer} / 已將任務 {task} 指派給審查者 {reviewer}"
    )];
    if let Some(JsonValue::String(reason)) = fields.get("modelHold") {
        lines.push(reason.clone());
    }
    lines.push(format!("next: {wait}"));
    Some(lines)
}

/// Effort warnings in words, each with the command that
/// fixes it. Free-text notices pass through as plain warnings.
fn print_assign_warnings(result: &JsonValue, project: &str, actor: &str, context: &GlobalContext) {
    let mut warnings: &[JsonValue] = &[];
    if let JsonValue::Object(fields) = result
        && let Some(JsonValue::Array(items)) = fields.get("warnings")
    {
        warnings = items;
    }
    let reviewer = assigned_reviewer(result, "<agent-id>");
    for warning in warnings {
        let JsonValue::String(code) = warning else {
            continue;
        };
        let set = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "set-model"])
            .arg(reviewer)
            .flag_raw("effort", "<effort>")
            .flag("project", project)
            .flag("actor", actor);
        let set = crate::next_commands::command_at_data_dir(
            set.to_string(),
            &context.data_dir,
            &context.data_source,
        );
        let fix = format!("{set} (valid efforts: wefton models list)");
        let line = match code.as_str() {
            "unresolved_effort" => format!(
                "warning: reviewer {reviewer} has no effort set; set it: {fix} / 警告：審查者 {reviewer} 未設定思考強度；請設定：{fix}"
            ),
            "equal_effort" => format!(
                "warning: reviewer {reviewer} effort equals the author's; the review may be weak. Raise it: {fix} / 警告：審查者 {reviewer} 的思考強度與作者相同；審查可能不夠深入。請提高：{fix}"
            ),
            "lower_effort" => format!(
                "warning: reviewer {reviewer} effort is lower than the author's; the review may be weak. Raise it: {fix} / 警告：審查者 {reviewer} 的思考強度低於作者；審查可能不夠深入。請提高：{fix}"
            ),
            _ => format!("warning: {code}"),
        };
        wefton_foundation::eprintln_clean!("{}", wefton_cli::text_table::localize("", &line));
    }
}

fn missing_reviewer_message(task: &str, project: &str, actor: &str) -> String {
    let assign = wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
        .arg(task)
        .flag("project", project)
        .flag("actor", actor)
        .flag_raw("reviewer", "<agent-id>");
    format!(
        "review assignment is missing its reviewer or request; assign again: {assign} / 審查指派缺少審查者或請求；請重新指派：{assign}"
    )
}

pub(super) struct PartReservation {
    pub part: String,
    pub revision: u64,
    pub run_row_id: String,
    pub newly_created: bool,
}

#[path = "n01_review_part_dispatch.rs"]
mod part_dispatch;
pub(super) use part_dispatch::*;
/// The host asks for the join review by itself: the SAME reviewer that
/// passed the task, or another idle seat when it is gone. Returns the
/// reviewer asked. A review already pending for the current tip is kept
/// (no re-assign churn): its reviewer is returned.
pub(crate) fn assign_join_review(
    context: &GlobalContext,
    project: &str,
    task: &str,
    actor: &str,
    reviewer: &str,
) -> Result<String, WeftonError> {
    with_services(context, Some(project), |set, handles| {
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, actor, Some(project));
        let (state, execution) = inputs_of(set)?;
        // A review already pending for this tip stays: asking again would
        // withdraw it and churn the reviewer's run.
        {
            let store = state.state.project_store(project)?;
            let current = store
                .get("tasks", task)?
                .ok_or_else(part_dispatch::review_task_scope_error)?;
            if let (
                Some(JsonValue::String(request)),
                Some(JsonValue::String(tip)),
                Some(JsonValue::String(who)),
            ) = (
                current.fields.get("reviewRequestMessageId"),
                current.fields.get("tip"),
                current.fields.get("reviewerAgentId"),
            ) && let Ok(Some(outbox)) = store.get("review-outbox", request)
                && outbox.fields.get("oid") == Some(&JsonValue::String(tip.clone()))
            {
                return Ok(who.clone());
            }
        }
        #[cfg(target_os = "linux")]
        let review_git = execution.git_run.clone();
        #[cfg(windows)]
        let review_git: Arc<dyn GitRunPort> = Arc::new(
            wefton_review::review_copy::archive_copy::WindowsReviewGit::new(
                state.state.clone(),
                project.to_owned(),
                task.to_owned(),
            ),
        );
        let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
            state.state.clone(),
            project.to_owned(),
            execution.clock.clone(),
            review_git.clone(),
        );
        let owner = wefton_review::review_assign::review_coordinator(
            state.state.clone(),
            handles.clone(),
            handles.clone(),
            Arc::new(copies),
            models_of(handles)?,
            handles.clone(),
            execution.clock.clone(),
            review_git,
            crate::app_entry::n01_login::SignInState::of(state, execution),
        );
        let agents = agents_of(handles)?.list_agent_rows(project, None, None, true)?;
        let evidence = review_evidence(&agents)?;
        let task_record = state
            .state
            .project_store(project)?
            .get("tasks", task)?
            .ok_or_else(part_dispatch::review_task_scope_error)?;
        let author = required_field(&task_record.fields, "assignee")?;
        evidence.get(author).ok_or_else(invalid_evidence)?;
        // The same reviewer; another seat when it is gone, named by
        // the one review-vendor decision, or the join review waits like
        // any other review (the caller falls through to the leader).
        let reviewer = match agents_of(handles)?.resolve_agent_id(reviewer, Some(project)) {
            Ok(id) if evidence.contains_key(id.as_str()) => id,
            _ => {
                let decision = owner.choose_reviewer(task)?;
                match decision.choice {
                    wefton_contracts::review_choice::ReviewChoice::Assign { seat, .. }
                    | wefton_contracts::review_choice::ReviewChoice::Wait { seat } => seat,
                    wefton_contracts::review_choice::ReviewChoice::Tell { .. } => {
                        let _ = owner.retell_seat_wait(task);
                        return Err(no_idle_reviewer_for(&agents, project, &actor));
                    }
                }
            }
        };
        crate::optimizer::ledger::check_assignment(
            context,
            state.state.project_store(project)?,
            project,
            task,
            &reviewer,
        )?;
        let assigned = assign_by_command(&ByCommand {
            data_dir: &context.data_dir,
            state: state.state.as_ref(),
            owner: &owner,
            sessions: handles.as_ref(),
            project,
            task,
            actor: &actor,
            reviewer: &reviewer,
            focus: None,
            override_diversity: false,
            audit_of: None,
            part: None,
        });
        let assigned = match assigned {
            Err(error)
                if error.details.get("reason")
                    == Some(&JsonValue::String("review_diversity_unmet".into())) =>
            {
                // No seat of another vendor right now: the wish is kept
                // and the review starts by itself when one idles.
                wefton_review::review_assign::keep_seat_wait(
                    &owner, task, &actor, &reviewer, None,
                )?;
                return Ok(reviewer);
            }
            assigned => assigned?,
        };
        if let Some(error) = assigned.1 {
            return Err(error);
        }
        withdraw_superseded_review_request(
            handles,
            state.state.as_ref(),
            project,
            task,
            &task_record,
            &assigned.0,
            &actor,
        );
        Ok(reviewer)
    })
}

pub(super) fn review_focus(task: &str, path: &str) -> Result<String, WeftonError> {
    let cwd = std::env::current_dir().map_err(io_failure)?;
    // An escaping or absolute path gets the corrected command when the
    // file lies in the project, else one sentence that says why not.
    // Every path in a printed command is shell-quoted.
    let as_path = std::path::Path::new(path);
    if as_path.is_absolute() {
        // Inside the current folder the relative form is named; anywhere
        // else the file name is, so the leader still gets a pasteable
        // command (the read itself stays boundary-checked). Only a
        // nameless path gets the bare sentence.
        let suggestion = as_path
            .strip_prefix(&cwd)
            .ok()
            .filter(|relative| !relative.as_os_str().is_empty())
            .map(|relative| relative.to_string_lossy().into_owned())
            .or_else(|| {
                as_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            });
        if let Some(suggestion) = suggestion {
            let assign =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task)
                    .flag("focus-file", &suggestion);
            return Err(failure(
                ErrorCode::Forbidden,
                &format!(
                    "cannot read --focus-file '{path}' (focus_path_unsafe): use a path relative to the current folder, e.g. {assign}"
                ),
                "focus_path_unsafe",
            ));
        }
        return Err(failure(
            ErrorCode::Forbidden,
            &format!(
                "cannot read --focus-file '{path}' (focus_path_unsafe): it names no file in the project; use a path relative to the current folder"
            ),
            "focus_path_unsafe",
        ));
    }
    if path.is_empty()
        || as_path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        if let Some(name) = as_path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
        {
            let assign =
                wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
                    .flag("task", task)
                    .flag("focus-file", name);
            return Err(failure(
                ErrorCode::Forbidden,
                &format!(
                    "cannot read --focus-file '{path}' (focus_path_unsafe): use a path relative to the current folder, e.g. {assign}"
                ),
                "focus_path_unsafe",
            ));
        }
        return Err(failure(
            ErrorCode::Forbidden,
            &format!(
                "cannot read --focus-file '{path}' (focus_path_unsafe): it names no file in the project; use a path relative to the current folder"
            ),
            "focus_path_unsafe",
        ));
    }
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&cwd)?;
    use wefton_state_ports::filesystem::FilesystemPort;
    let pin = filesystem.checked_path(&cwd, false)?;
    let identity = pin
        .identity()
        .ok_or_else(|| usage("cannot pin review focus directory"))?;
    let boundary = filesystem.acquire(&AcquisitionRequest {
        registered_source: cwd,
        authorized_identity: identity,
    })?;
    let focus = wefton_review::review_assign::read_focus_file(
        boundary.as_ref(),
        std::path::Path::new(path),
    );
    let closed = boundary.close();
    let value = focus?;
    closed?;
    pin.close()?;
    Ok(value)
}

#[cfg(all(test, windows))]
mod winlift_review {
    use super::*;

    #[test]
    fn record_refuses_missing_findings_and_a_wrong_signer() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing review findings.json");
        let context = GlobalContext {
            data_dir: dir.path().into(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "windows".into(),
        };
        for (actor, reason) in [
            ("agent:other", "review_signer_mismatch"),
            (
                "agent:agent_11111111111111111111111111111111",
                "review_findings_invalid",
            ),
        ] {
            let args = [
                "review",
                "record",
                "--task",
                "task",
                "--project",
                "project",
                "--reviewer",
                "agent_11111111111111111111111111111111",
                "--actor",
                actor,
                "--verdict",
                "PASS",
                "--findings-file",
                missing.to_str().unwrap(),
            ]
            .map(str::to_owned);
            let handler = crate::n01_commands::handlers()
                .into_iter()
                .find(|(group, _)| *group == "review")
                .unwrap()
                .1;
            let mut output = Vec::new();
            let error = handler(&args, &context, &mut output).unwrap_err();
            assert_eq!(error.details.get("reason"), Some(&text(reason)));
            assert!(output.is_empty());
        }
    }
}

/// One assignment as `review assign` does it: the part is reserved, the seat
/// assigned and the run bound in one command. A refusal that waits for a seat
/// leaves only the wish and its notice.
pub(crate) struct ByCommand<'a> {
    pub data_dir: &'a std::path::Path,
    pub state: &'a dyn wefton_state_ports::store::StatePorts,
    pub owner: &'a wefton_review::review_assign::ReviewCoordinator,
    pub sessions: &'a dyn wefton_feature_ports::sessions::SessionService,
    pub project: &'a str,
    pub task: &'a str,
    pub actor: &'a str,
    pub reviewer: &'a str,
    pub focus: Option<&'a str>,
    pub override_diversity: bool,
    pub audit_of: Option<&'a str>,
    pub part: Option<(&'a str, &'a str)>,
}

pub(crate) fn assign_by_command(
    command: &ByCommand<'_>,
) -> Result<(JsonValue, Option<WeftonError>), WeftonError> {
    use wefton_feature_ports::review::ReviewService;
    let ByCommand {
        data_dir,
        state,
        owner,
        sessions,
        project,
        task,
        actor,
        reviewer,
        focus,
        override_diversity,
        audit_of,
        part: named,
    } = *command;
    let project = project.to_string();
    let actor = actor.to_string();
    let reviewer = reviewer.to_string();
    let part = named.map(|(part, _)| part.to_string());
    let area = named.map(|(_, area)| area.to_string());
    let store = state.project_store(&project)?;
    let keeps = |error: &WeftonError| wefton_review::review_assign::refusal_keeps_effects(error);
    let done = wefton_review::review_assign::review_command(store, &project, task, true, || {
        if let (Some(part), Some(_)) = (part.as_deref(), area.as_deref()) {
            recover_reserved_review_parts(state, &project, task, &actor, owner, Some(part))?;
        }
        let mut reservation = if let (Some(part), Some(area)) = (part.as_deref(), area.as_deref()) {
            Some(reserve_review_part(
                state, &project, task, part, area, &reviewer,
            )?)
        } else {
            // A single (non-part) assign also completes any reserved
            // parts first, so no assignment is left without a manifest.
            recover_reserved_review_parts(state, &project, task, &actor, owner, None)?;
            None
        };
        let mut assigned = match &reservation {
            Some(reserved) if !reserved.newly_created => {
                match reuse_part_assignment(state, &project, task, &reviewer)? {
                    Some(reused) => reused,
                    None => match owner.assign_review(
                        task,
                        &actor,
                        &reviewer,
                        focus,
                        override_diversity,
                        audit_of,
                    ) {
                        Err(error) if keeps(&error) => {
                            return Ok((JsonValue::Null, Some(error)));
                        }
                        assigned => assigned?,
                    },
                }
            }
            _ => match owner.assign_review(
                task,
                &actor,
                &reviewer,
                focus,
                override_diversity,
                audit_of,
            ) {
                Err(error) if keeps(&error) => {
                    return Ok((JsonValue::Null, Some(error)));
                }
                assigned => assigned?,
            },
        };
        if reservation.is_some() {
            check_review_part_fault("after_assign")?;
        }
        if let Some(reserved) = &mut reservation {
            if let Some(task) = store.get("tasks", task)?
                && let Some(JsonValue::Object(parts)) = task.fields.get("reviewParts")
                && let Some(JsonValue::Object(entry)) = parts.get(&reserved.part)
                && let Some(JsonValue::String(run)) = entry.get("runId")
            {
                reserved.run_row_id = run.clone();
            }
            bind_review_run_for_part(
                state,
                &project,
                task,
                &actor,
                &mut assigned,
                &reserved.part,
                reserved.revision,
                &reserved.run_row_id,
            )?;
            check_review_part_fault("after_queue")?;
        } else {
            bind_review_run(state, &project, task, &actor, &mut assigned)?;
        }
        if let (Some(part), Some(area)) = (part.clone(), area.clone()) {
            let reserved = reservation.as_ref().expect("part reservation");
            finalize_review_part(
                state,
                &project,
                task,
                &part,
                &reserved.run_row_id,
                &assigned,
            )?;
            if let JsonValue::Object(fields) = &mut assigned {
                fields.insert("assignedPart".into(), JsonValue::String(part.clone()));
                fields.insert("assignedArea".into(), JsonValue::String(area.clone()));
                fields.insert(
                    "reason".into(),
                    JsonValue::String("review_part_assigned".into()),
                );
                fields.insert(
                        "message".into(),
                        JsonValue::String(
                            "review part assigned; all parts must settle before delivery / 已指派審查分區；所有分區完成後才能交付"
                                .into(),
                        ),
                    );
                if let Ok(store) = state.project_store(&project)
                    && let Ok(Some(latest)) = store.get("tasks", task)
                {
                    for key in [
                        wefton_review::review::parts::PARTS_FIELD,
                        wefton_review::review::parts::PARTS_REVISION_FIELD,
                    ] {
                        if let Some(value) = latest.fields.get(key) {
                            fields.insert(key.into(), value.clone());
                        }
                    }
                }
            }
        }
        crate::code_index_triggers::on_review_assigned(data_dir, &project, task, state);
        // The sent review request was noted in the composition's recorder when
        // it committed; the composition exit starts the runner for it, even
        // when a later step of this command fails. A refused assign notes
        // nothing and starts nothing.
        Ok((assigned, None))
    });
    if let Err(error) = &done
        && wefton_review::review_assign::waits_for_seat(error)
    {
        wefton_review::review_assign::keep_seat_wait(owner, task, &actor, &reviewer, named)?;
    }
    if let Err(error) = &done
        && let Err(unkept) =
            wefton_review::review_assign::keep_start_failure(owner, task, &actor, &reviewer, error)
    {
        wefton_foundation::eprintln_clean!(
            "review of {task} could not start and the reason could not be kept: {}",
            unkept.message
        );
    }
    let (mut assigned, refusal) = done?;
    if let JsonValue::Object(fields) = &mut assigned
        && let (Some(JsonValue::String(seat)), Some(JsonValue::String(message))) = (
            fields.get("reviewerAgentId"),
            fields.get("reviewRequestMessageId"),
        )
        && let wefton_feature_ports::sessions::SeatModelAnswer::Hold(reason) =
            sessions.reconcile_seat_model(&project, seat, Some(message))?
    {
        fields.insert("modelHold".into(), JsonValue::String(reason));
    }
    Ok((assigned, refusal))
}

fn same_vendor(value: &JsonValue) -> bool {
    match value {
        JsonValue::Object(fields) => {
            fields.get("independence") == Some(&JsonValue::String("same_vendor".into()))
                || fields.values().any(same_vendor)
        }
        JsonValue::Array(items) => items.iter().any(same_vendor),
        _ => false,
    }
}

pub(crate) fn print_unrun_checks(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: Option<&str>,
    task: &str,
    actor: Option<&str>,
) {
    let read = |project: &str| {
        let store = state.project_store(project).ok()?;
        let row = store.get("tasks", task).ok()??;
        let project = state.store().get("projects", project).ok()??;
        let policy = project.fields.get("policy").unwrap_or(&JsonValue::Null);
        wefton_feature_ports::task_wait::unrun_checks(store, policy, &row, actor)
    };
    let warning = match project {
        Some(project) => read(project),
        None => state
            .store()
            .list_page("projects", "", 1000)
            .ok()
            .and_then(|rows| rows.iter().find_map(|project| read(&project.id))),
    };
    if let Some(warning) = warning {
        wefton_foundation::eprintln_clean!("{warning}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_commands_name_the_actual_reviewer() {
        // Live 12-28: `review assign --reviewer r2` gave the review to
        // r1 but printed `review record --reviewer r2` for the seat that
        // did not get it. The request's seat wins; the requested seat
        // is only the fallback when the outcome lacks the request.
        let mut request = std::collections::BTreeMap::new();
        request.insert("to".to_string(), JsonValue::String("r1".into()));
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("review_request".to_string(), JsonValue::Object(request));
        let assigned = JsonValue::Object(fields);
        assert_eq!(assigned_reviewer(&assigned, "r2"), "r1");
        let bare = JsonValue::Object(std::collections::BTreeMap::new());
        assert_eq!(assigned_reviewer(&bare, "r2"), "r2");
        assert_eq!(assigned_reviewer(&JsonValue::Null, "r2"), "r2");
    }

    #[test]
    fn missing_reviewer_names_the_assign_command() {
        let message = missing_reviewer_message("task_1", "proj_1", "human:op");
        assert!(
            message.contains(
                "wefton review assign task_1 --project proj_1 --actor human:op --reviewer <agent-id>"
            ),
            "{message}"
        );
        assert!(!message.is_ascii(), "{message}");
        let message = missing_reviewer_message("task_1", "proj_1", "human:a;b $(c)");
        assert!(
            message.contains(" --actor 'human:a;b $(c)' --reviewer "),
            "{message}"
        );
    }

    #[test]
    fn short_assign_lines_name_the_wait_command() {
        let mut request = std::collections::BTreeMap::new();
        request.insert("to".to_string(), JsonValue::String("agent-1".into()));
        request.insert("name".to_string(), JsonValue::String("rev".into()));
        request.insert("runId".to_string(), JsonValue::String("run-1".into()));
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("review_request".to_string(), JsonValue::Object(request));
        let wait =
            "wefton wait --project proj_1 --actor human:op --agent agent-1 --for run --timeout 540";
        fields.insert("next".into(), JsonValue::String(wait.into()));
        let result = JsonValue::Object(fields);
        let lines = assign_short_lines(&result, "task_1").expect("short lines");
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("task_1") && lines[0].contains("agent-1"));
        assert_eq!(lines[1], format!("next: {wait}"));
    }
}
