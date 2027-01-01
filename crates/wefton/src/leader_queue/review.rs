use super::*;

#[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
pub(crate) fn inject_runner_waiting(
    report: &str,
    state: &dyn StatePorts,
    projects: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
) -> String {
    crate::app_entry::n01_status::inject_runner_waiting_with(
        report,
        state,
        projects,
        |store, id| runner_running(store, id, &context.data_dir),
        |id| {
            crate::next_commands::command_at_data_dir(
                start_runner(id, None),
                &context.data_dir,
                &context.data_source,
            )
        },
    )
}

pub(crate) fn start_runner(project: &str, actor: Option<&str>) -> String {
    let words: &[&str] = if cfg!(windows) {
        &["runner", "run", "--once"]
    } else {
        &["runner", "start"]
    };
    wefton_foundation::next_command::PrintedCommand::wefton(words)
        .flag("project", project)
        .opt_flag("actor", actor)
        .to_string()
}

/// A single observation of the same runner used by status for this project.
pub(crate) fn runner_running(
    store: &dyn StorePort,
    project: &str,
    data_dir: &std::path::Path,
) -> Result<bool, WeftonError> {
    #[cfg(target_os = "linux")]
    {
        let _ = data_dir;
        crate::app_entry::n01_status::observe_runner_daemon(store, project)
            .map(|view| view.daemon.is_some_and(|daemon| daemon.alive))
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let _ = store;
        crate::commands::runner::runner_windows::runner_lock_held(data_dir, project)
    }
    #[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
    {
        let _ = (store, project, data_dir);
        Ok(false)
    }
}

pub(crate) fn observed_review(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    data_dir: &std::path::Path,
) -> Result<wefton_feature_ports::task_wait::ReviewWait, WeftonError> {
    let situation = wefton_feature_ports::task_wait::review_situation(store, row)?;
    observed_refine(store, project, row, data_dir, situation, None)
}

/// The queue screen's entry: the observed review from the shared
/// review-state tables instead of reads per task, then the same live
/// runner refinement.
pub(crate) fn observed_review_indexed(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    data_dir: &std::path::Path,
    tables: &wefton_feature_ports::task_wait::ReviewStateTables,
) -> Result<wefton_feature_ports::task_wait::ReviewWait, WeftonError> {
    let situation = wefton_feature_ports::task_wait::review_situation_indexed(store, row, tables)?;
    observed_refine(store, project, row, data_dir, situation, Some(tables))
}

fn observed_refine(
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    data_dir: &std::path::Path,
    situation: wefton_feature_ports::task_wait::ReviewWait,
    tables: Option<&wefton_feature_ports::task_wait::ReviewStateTables>,
) -> Result<wefton_feature_ports::task_wait::ReviewWait, WeftonError> {
    use wefton_feature_ports::task_wait::ReviewWait;
    if let ReviewWait::Stalled { reviewer, request } = &situation {
        use wefton_feature_ports::task_wait as wait;
        let pending = wait::review_reply_pending(store, tables, request, reviewer, project)?;
        // The verdict can land between the screen's first read and
        // removal of the kept answer. Re-read only on that transition.
        if pending == Some(false) && wait::review_by_request(store, request)?.is_some() {
            return wait::review_situation(store, row);
        }
        return Ok(match pending {
            Some(true) if runner_running(store, project, data_dir)? => ReviewWait::Awaiting {
                reviewer: reviewer.clone(),
                request: request.clone(),
            },
            Some(true) => ReviewWait::NotRunning {
                reviewer: reviewer.clone(),
                runner_alive: false,
            },
            None => ReviewWait::ReviewUncertain {
                reviewer: reviewer.clone(),
                request: request.clone(),
            },
            Some(false) => situation,
        });
    }
    let ReviewWait::Awaiting {
        ref reviewer,
        ref request,
    } = situation
    else {
        return Ok(situation);
    };
    if request.is_empty() {
        return Ok(situation);
    }
    // A review still waiting for pickup (its request message is still
    // queued) stays a verify: pickup is the runner's job, not the
    // leader's. Only a taken wait consults the live runner.
    let queued = match tables {
        Some(tables) => {
            tables
                .request_row(request)
                .and_then(|row| field(row, "delivery_state"))
                == Some("QUEUED")
        }
        None => {
            let row = store.get("messages", request)?;
            row.as_ref().and_then(|row| field(row, "delivery_state")) == Some("QUEUED")
        }
    };
    if queued {
        return Ok(situation);
    }
    let runner_alive = runner_running(store, project, data_dir)?;
    let waiting = || ReviewWait::NotRunning {
        reviewer: reviewer.clone(),
        runner_alive,
    };
    if !runner_alive {
        return Ok(waiting());
    }
    let wefton_state_ports::store::Bounded::Complete(runs) = store.list_bounded(
        "runs",
        &|run| field(run, "requestMessageId") == Some(request.as_str()),
        256,
        100_000,
    )?
    else {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "runs cannot be read: scan limit exceeded".into(),
            details: Default::default(),
        });
    };
    let queued = runs
        .iter()
        .any(|r| matches!(field(r, "status"), Some("queued" | "pending")));
    let current = wefton_feature_ports::request::load(store, request)?;
    let queued = queued
        && current
            .as_ref()
            .is_none_or(|row| row.state == wefton_contracts::request::State::Queued);
    let running = current.as_ref().is_none_or(|row| !row.terminal())
        && turn_running(store, project, reviewer, request)?;
    if queued || running {
        Ok(ReviewWait::InProgress {
            reviewer: reviewer.clone(),
            since: field(row, "updatedAt").map(str::to_owned),
        })
    } else {
        Ok(waiting())
    }
}

pub(super) fn turn_running(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<bool, WeftonError> {
    wefton_agents::runner_svc::observe_request_turn(
        store,
        project,
        reviewer,
        request,
        &wefton_process::runtime_probe::LocalExecutableProbe,
        &wefton_process::native_runner_host(None)?,
        &wefton_process::tree_supervision::native_tree_supervisor(false),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reported_item(
    advice: &Advice,
    root: &dyn StorePort,
    store: &dyn StorePort,
    policy: &JsonValue,
    project: &str,
    row: &StoredRecord,
    actor: Option<&str>,
    main: &dyn Fn() -> Option<String>,
    tables: &wefton_feature_ports::task_wait::ReviewStateTables,
    rounds: Option<wefton_review::review::loop_sync::RoundBudget>,
    situation: wefton_feature_ports::task_wait::ReviewWait,
) -> Result<QueueItem, WeftonError> {
    let actor_flag = actor.filter(|actor| !actor.trim().is_empty() && *actor != "human:runner");
    let (mut text, next, state) = if let Some(budget) = rounds {
        let (used, limit) = (budget.used, budget.limit);
        if budget.extras_exhausted {
            let cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
                .arg(&row.id)
                .raw("--drop")
                .flag("reason", "rounds-exhausted")
                .flag("project", project)
                .opt_flag("actor", actor_flag)
                .to_string();
            let line = format!(
                "task {} REPORTED, all rework rounds used ({used}/{limit}). Next: `{cmd}` / 任務 {} 已回報，返工輪次已用盡（{used}/{limit}）。下一步：`{cmd}`",
                row.id, row.id
            );
            (
                line,
                Some(cmd),
                format!("REPORTED:rounds_exhausted:{limit}"),
            )
        } else {
            let cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
                .arg(&row.id)
                .flag("reason", "one-more-round")
                .flag("project", project)
                .opt_flag("actor", actor_flag)
                .to_string();
            let line = format!(
                "task {} REPORTED, rework round limit reached ({used}/{limit}). Next: `{cmd}` / 任務 {} 已回報，已達返工輪次上限（{used}/{limit}）。下一步：`{cmd}`",
                row.id, row.id
            );
            (line, Some(cmd), format!("REPORTED:needs_owner:{limit}"))
        }
    } else if crate::task_close::task_settlement::ready_to_close_on_main(
        root, store, project, row, &situation,
    ) {
        let cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "close"])
            .arg(&row.id)
            .flag("project", project)
            .opt_flag("actor", actor_flag)
            .to_string();
        let line = format!(
            "task {} REPORTED, already promoted on main. Next: `{cmd}` / 任務 {} 已回報並併入主分支。下一步：`{cmd}`",
            row.id, row.id
        );
        (line, Some(cmd), "REPORTED:promoted".to_string())
    } else if let Some((by, reason)) =
        wefton_feature_ports::messages::review_waiver_for_current(&row.fields)
        && let Some(oid) = main()
    {
        let cmd = wefton_foundation::next_command::command(
            &wefton_feature_ports::task_wait::promote_words(&row.id, project, actor_flag, &oid),
        );
        let line = format!(
            "task {} REPORTED, review waived by {by}: {reason}. Next: `{cmd}`",
            row.id
        );
        (line, Some(cmd), "REPORTED:waived".to_string())
    } else {
        let (line, cmd) = if matches!(
            situation,
            wefton_feature_ports::task_wait::ReviewWait::NoReviewer
        ) {
            advice.statement(&row.id, Some(row))
        } else {
            wefton_feature_ports::task_wait::review_statement(
                &situation,
                &row.id,
                Some(row),
                project,
                actor,
                main,
            )
        };
        let prefix = if matches!(&situation,wefton_feature_ports::task_wait::ReviewWait::Verdict { verdict,.. } if verdict=="PASS")
            && wefton_feature_ports::task_wait::delivery_step(row)
                == wefton_feature_ports::task_wait::DeliveryStep::PromoteWork
        {
            "REPORTED:land"
        } else {
            "REPORTED"
        };
        (line, cmd, format!("{prefix}:{}", situation_tag(&situation)))
    };
    if !matches!(
        situation,
        wefton_feature_ports::task_wait::ReviewWait::RepairConfirmation {
            leader_reason: Some(_),
            ..
        }
    ) {
        text = Screen::line(text);
    }
    if let Some(review) = wefton_feature_ports::task_wait::current_review_indexed(tables, row)?
        && let Some(notice) = wefton_feature_ports::task_wait::repair_refusal_notice(
            &review.fields,
            &row.id,
            project,
            actor,
            actor.is_some_and(|actor| actor.starts_with("agent:")),
        )
    {
        text.push_str(". ");
        text.push_str(&notice);
    }
    if let Some(warning) =
        wefton_feature_ports::task_wait::unrun_checks_indexed(store, policy, row, actor, tables)
    {
        text.push('\n');
        text.push_str(&warning);
    }
    if let Some(hold) =
        wefton_feature_ports::required_checks::not_run_here_promotion_hold(policy, &row.fields)
    {
        text.push('\n');
        text.push_str(&Screen::line(hold));
    }
    // Before any promotion the leader hears the same sentence the
    // reviewer and the record carry, one per unreviewed file. The
    // next command stays the promotion: a person can still promote
    // knowingly.
    for sentence in wefton_contracts::review_wait::unreviewed_sentences(&row.fields) {
        text.push_str(". ");
        text.push_str(&sentence);
    }
    let (since, since_ms) = task_since(row);
    Ok(QueueItem {
        kind: "reported",
        project: project.to_string(),
        task: Some(row.id.clone()),
        text,
        next,
        item_id: row.id.clone(),
        state,
        since,
        since_ms,
        more: 0,
        receipt: None,
    })
}

/// The stable tag of a reported task's review situation, for the open
/// hash: a new reviewer, request, run or verdict shows the task again.
fn situation_tag(situation: &wefton_feature_ports::task_wait::ReviewWait) -> String {
    use wefton_feature_ports::task_wait::ReviewWait;
    match situation {
        ReviewWait::RepairConfirmation {
            reviewer,
            leader_reason,
        } => {
            format!("repair:{reviewer}:{leader_reason:?}")
        }
        ReviewWait::NoReviewer => "noreviewer".to_string(),
        ReviewWait::JoinReviewPending => "joinreview".to_string(),
        ReviewWait::DeliveredUnreviewed(reason) => format!("unreviewed:{reason:?}"),
        ReviewWait::Awaiting { reviewer, request } => format!("awaiting:{reviewer}:{request}"),
        ReviewWait::InProgress { reviewer, .. } => format!("inprogress:{reviewer}"),
        ReviewWait::NotRunning {
            reviewer,
            runner_alive,
        } => format!("notrunning:{reviewer}:{runner_alive}"),
        ReviewWait::Verdict {
            reviewer,
            verdict,
            worker,
        } => format!("verdict:{reviewer}:{verdict}:{worker}"),
        ReviewWait::NoVerdict {
            reviewer,
            request,
            question_cause,
        } => format!("noverdict:{reviewer}:{request}:{question_cause}"),
        ReviewWait::VendorExhausted => "exhausted".to_string(),
        ReviewWait::Stalled { reviewer, request } => format!("stalled:{reviewer}:{request}"),
        ReviewWait::ReviewUncertain { reviewer, request } => {
            format!("reviewuncertain:{reviewer}:{request}")
        }
        ReviewWait::Interrupted { request, .. } => format!("interrupted:{request}"),
        ReviewWait::RunFailed { reviewer, run, .. } => format!("runfailed:{reviewer}:{run}"),
    }
}
