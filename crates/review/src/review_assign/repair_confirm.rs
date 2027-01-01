//! The published repair remains held until the answer to its one question.

use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::time::Duration;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{ContextPolicy, MessageType};
use wefton_feature_ports::review_freshness::{
    OPEN_REPAIRS, REPAIR_ANSWERS, REPAIR_CORRECTION, REPAIR_DEADLINE, REPAIR_LEADER,
    REPAIR_PENDING, REPAIR_RECHECK, REPAIR_WORKER, clear_repair_confirmation,
    repair_question_session, repair_tip,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditedChange, StorePort, StoredRecord, project_lock::ProjectLock,
};

use super::ReviewCoordinator;
use super::lifecycle::{string, text, unsigned};
use super::repair_apply::{review_entry, set_review};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirmation {
    Worker,
    Leader,
    NotRequired,
}

pub(super) fn pending_error() -> WeftonError {
    super::err_with_reason(
        ErrorCode::Conflict,
        "The reviewer's repair is awaiting confirmation / 審查者的修補正在等待確認",
        "repair_confirmation_pending",
    )
}

fn worker_available(worker: &StoredRecord, project: &str) -> bool {
    string(&worker.fields, "projectId") == Some(project)
        && !matches!(string(&worker.fields, "status"), Some("RETIRED" | "FAILED"))
        && !matches!(worker.fields.get("paused"), Some(JsonValue::Bool(true)))
        && !matches!(worker.fields.get("revoked"), Some(JsonValue::Bool(true)))
        && matches!(worker.fields.get("retiredAt"), None | Some(JsonValue::Null))
}

fn now_ms(now: std::time::SystemTime) -> u64 {
    wefton_state_ports::stall_zero_results::epoch_ms(now)
}

#[cfg(target_os = "linux")]
fn checkout_failure_reason() -> &'static str {
    "cannot fast-forward the worker worktree safely (check for uncommitted changes or a different branch) / 無法安全快轉工作者的工作樹，請檢查未提交的變更或分支"
}

#[cfg(not(target_os = "linux"))]
fn checkout_failure_reason() -> &'static str {
    "the worker worktree cannot be updated on this host / 無法在此主機上更新工作者的工作樹"
}

fn final_confirmation(
    store: &dyn StorePort,
    project: &str,
    request: &str,
    (agent, session): (&str, &str),
    by: Option<u64>,
) -> Result<Option<bool>, WeftonError> {
    let matching = |reply: &StoredRecord| {
        string(&reply.fields, "project_id") == Some(project)
            && string(&reply.fields, "agent_id") == Some(agent)
            && string(&reply.fields, "session_id") == Some(session)
            && (string(&reply.fields, "message_id") == Some(request)
                || matches!(reply.fields.get("addressed_message_ids"),
                    Some(JsonValue::Array(ids)) if ids.contains(&text(request))))
            && reply.fields.get("early") == Some(&JsonValue::Bool(false))
            && by.is_none_or(|by| {
                string(&reply.fields, "settled_at")
                    .and_then(wefton_foundation::runtime_time::parse_iso_time)
                    .is_some_and(|at| now_ms(at) <= by)
            })
    };
    let Some(answer) = store.get(REPAIR_ANSWERS, request)? else {
        return Ok(None);
    };
    let id = string(&answer.fields, "reply").ok_or_else(pending_error)?;
    Ok(store
        .get("settled-replies", id)?
        .filter(matching)
        .map(|row| {
            string(&row.fields, "reply").is_some_and(|reply| {
                reply.len() <= wefton_feature_ports::messages::MAX_SETTLEMENT_REPLY_BYTES
                    && reply.trim() == "CONFIRM"
            })
        }))
}

fn worker_session(
    store: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
    worker: &str,
) -> Result<Option<String>, WeftonError> {
    use wefton_feature_ports::launch_judge::{REPORT_RUNS, RUN_RECORDS};
    let Some(active) = store.get(wefton_feature_ports::sessions::RUNTIME_SESSIONS, worker)? else {
        return Ok(None);
    };
    let session =
        string(&active.fields, "runtimeSessionId").filter(|id| !id.is_empty() && id.len() <= 256);
    if let Some(JsonValue::Object(refs)) = task.fields.get(REPORT_RUNS)
        && let Some(run) = string(refs, worker)
    {
        // A report made by a hosted turn has a source. Never replace that
        // source with a different conversation on the same seat.
        let Some(source) = store.get(RUN_RECORDS, run)?.filter(|row| {
            string(&row.fields, "agentId") == Some(worker)
                && string(&row.fields, "projectId") == Some(project)
        }) else {
            return Ok(None);
        };
        return Ok(session
            .filter(|active| string(&source.fields, "runtimeSessionId") == Some(*active))
            .map(str::to_owned));
    }
    Ok(session.map(str::to_owned))
}

impl ReviewCoordinator {
    /// Finish the checked repair before a manual session returns. Leave the
    /// confirmation question, deadline and escalation to the ordinary sweep.
    pub(super) fn finish_hosted_repair(
        &self,
        store: &dyn StorePort,
        project: &str,
        task_id: &str,
        review: &str,
        checks: &super::RepairChecks,
    ) -> Result<(), WeftonError> {
        let task = super::lifecycle::task(store, project, task_id)?;
        if string(&task.fields, REPAIR_PENDING) != Some(review)
            || repair_tip(&task.fields).is_none()
        {
            return Ok(());
        }
        if string(&task.fields, REPAIR_RECHECK) == Some(review) {
            (checks.run)(project, task_id)?;
        }
        let lock = ProjectLock::acquire(store, project)?;
        let task = super::lifecycle::task(store, project, task_id)?;
        if string(&task.fields, REPAIR_PENDING) == Some(review)
            && self.repair_ready(project, &task)?
            && let Some(id) = string(&task.fields, REPAIR_WORKER)
            && string(&task.fields, "assignee") == Some(id)
            && let Some(worker) = store.get("agents", id)?
            && worker_available(&worker, project)
            && worker_session(store, project, &task, id)?.is_some()
        {
            self.checkout_repair(project, &task, &worker, review, checks.host_pid)?;
        }
        lock.release()
    }

    /// Resume publication and confirmation from the committed review, including
    /// a death after writing Git objects, after checkout, or after sending.
    pub fn recover_repair_confirmations(
        &self,
        store: &dyn StorePort,
        project: &str,
        now: std::time::SystemTime,
        host_pid: u32,
    ) -> Result<(), WeftonError> {
        let mut after = String::new();
        loop {
            let page = store.list_page(OPEN_REPAIRS, &after, 128)?;
            if page.is_empty() {
                break;
            }
            for entry in page {
                after.clone_from(&entry.id);
                let task = string(&entry.fields, "task").ok_or_else(pending_error)?;
                if !store.get("tasks", task)?.is_some_and(|row| {
                    string(&row.fields, REPAIR_PENDING) == Some(entry.id.as_str())
                }) {
                    // A crash before cleanup only leaves a stale ID. A new
                    // review of the same task has a different key.
                    store.delete(OPEN_REPAIRS, &entry.id, Some(entry.version))?;
                    continue;
                }
                if let Err(error) =
                    self.progress_repair_confirmation(store, project, task, now, host_pid)
                    && error.code != ErrorCode::Conflict
                {
                    wefton_foundation::eprintln_clean!(
                        "repair confirmation for {}: {:?} / 任務 {} 的修補確認發生錯誤",
                        task,
                        error.code,
                        task
                    );
                }
            }
        }
        Ok(())
    }

    pub fn progress_repair_confirmation(
        &self,
        store: &dyn StorePort,
        project: &str,
        task_id: &str,
        now: std::time::SystemTime,
        host_pid: u32,
    ) -> Result<(), WeftonError> {
        let task = super::lifecycle::task(store, project, task_id)?;
        let Some(id) = string(&task.fields, REPAIR_PENDING) else {
            return Ok(());
        };
        if string(&task.fields, "state") != Some("REPORTED") {
            store.update("tasks", task_id, Some(task.version), &mut |row| {
                clear_repair_confirmation(&mut row.fields);
                Ok(Some(row.clone()))
            })?;
            return Ok(());
        }
        if repair_tip(&task.fields).is_none() {
            return self.apply_repair(store, project, task_id, id);
        }

        let project_lock = ProjectLock::acquire(store, project)?;
        let mut task = super::lifecycle::task(store, project, task_id)?;
        if string(&task.fields, REPAIR_PENDING) != Some(id) || !self.repair_ready(project, &task)? {
            return Ok(());
        }
        if !crate::review_record::repair_settings(self.state.as_ref(), &task)?.confirm_repair {
            project_lock.release()?;
            return self.confirm_repair(
                store,
                project,
                task,
                id,
                "system:wefton",
                Confirmation::NotRequired,
            );
        }
        let review = review_entry(&task, id).ok_or_else(pending_error)?;
        let reviewer = string(review, "reviewerAgentId")
            .ok_or_else(pending_error)?
            .to_owned();
        let worker_id = string(&task.fields, REPAIR_WORKER)
            .ok_or_else(pending_error)?
            .to_owned();
        let request = format!("repair-confirm:{id}");
        let current = store.get("messages", &request)?;
        let deadline = unsigned(&task.fields, REPAIR_DEADLINE);
        if !task.fields.contains_key(REPAIR_LEADER) {
            // An answer already settled wins even if the seat is retired or
            // the timer fires before the runner next sees the answer.
            if string(&task.fields, "assignee") == Some(&worker_id)
                && let Some(session) = current.as_ref().and_then(repair_question_session)
                && final_confirmation(store, project, &request, (&worker_id, session), deadline)?
                    == Some(true)
            {
                project_lock.release()?;
                return self.confirm_repair(
                    store,
                    project,
                    task,
                    id,
                    &format!("agent:{worker_id}"),
                    Confirmation::Worker,
                );
            }

            let worker = store.get("agents", &worker_id)?.filter(|worker| {
                string(&task.fields, "assignee") == Some(&worker_id)
                    && worker_available(worker, project)
                    && current.as_ref().is_none_or(|request| {
                        wefton_state_ports::stall_zero::model_request_hold(worker, request)
                            .is_none()
                    })
            });
            let session = if worker.is_some() {
                worker_session(store, project, &task, &worker_id)?
            } else {
                None
            };
            let retrying = wefton_feature_ports::request::load(store, &request)?.is_some_and(|r| {
                !r.terminal() && r.state != wefton_contracts::request::State::Stopped
            });
            let leader_reason = if task.fields.contains_key(REPAIR_CORRECTION) {
                Some("second reviewer repair / 第二次審查修補")
            } else if worker.is_none() {
                Some("original worker is unavailable / 原工作者無法回覆")
            } else if deadline.is_some_and(|by| now_ms(now) >= by) {
                if current.is_none() {
                    Some(
                        "the confirmation question was never sent before the deadline. Check the worker's branch and uncommitted changes before applying the repair / 期限前未能送出確認問題。套用修補前請檢查工作者的分支及未提交的變更",
                    )
                } else {
                    Some("worker confirmation expired / 工作者確認已逾時")
                }
            } else if session.is_none()
                || current.as_ref().is_some_and(|row| {
                    repair_question_session(row) != session.as_deref()
                        || (!retrying && string(&row.fields, "delivery_state") == Some("FAILED"))
                        || matches!(
                            string(&row.fields, "delivery_state"),
                            Some("EXPIRED" | "WITHDRAWN")
                        )
                })
            {
                Some("the original conversation is unavailable / 原對話無法繼續")
            } else {
                None
            };
            let leader_reason = if leader_reason.is_none() && current.is_none() {
                let worker = worker.as_ref().ok_or_else(pending_error)?;
                if deadline.is_none() {
                    let by =
                        now_ms(now).saturating_add(wefton_contracts::stall_zero::ADMISSION_MAX_MS);
                    task = store
                        .update("tasks", task_id, Some(task.version), &mut |row| {
                            row.fields.insert(
                                REPAIR_DEADLINE.into(),
                                JsonValue::Number(JsonNumber::Unsigned(by)),
                            );
                            Ok(Some(row.clone()))
                        })?
                        .value;
                }
                if self.checkout_repair(project, &task, worker, id, host_pid)? {
                    project_lock.release()?;
                    return self.ask_worker(
                        project,
                        task_id,
                        (&reviewer, &worker_id),
                        request,
                        session.as_deref().ok_or_else(pending_error)?,
                    );
                }
                Some(checkout_failure_reason())
            } else {
                leader_reason
            };
            if let Some(reason) = leader_reason {
                task.fields.insert(REPAIR_LEADER.into(), text(reason));
                let mut changes = Vec::new();
                if let Some(message) = &current {
                    wefton_messages::request::commit_request(
                        store,
                        &project_lock,
                        message,
                        wefton_contracts::request::Event::Unwanted,
                        now_ms(now),
                        &mut changes,
                    )?;
                }
                changes.push(AuditedChange::Replace {
                    collection: "tasks".into(),
                    record: task.clone(),
                });
                store.commit_batch(&changes)?;
            } else {
                return Ok(());
            }
        }
        project_lock.release()?;

        if current
            .as_ref()
            .is_some_and(|row| string(&row.fields, "delivery_state") == Some("QUEUED"))
        {
            let _ = self.messages.withdraw_message(
                &request,
                &format!("agent:{reviewer}"),
                "repair confirmation transferred",
            );
        }
        let Some(leader) = self.agents.current_leader(project)? else {
            return Ok(());
        };
        let reason = string(&task.fields, REPAIR_LEADER).ok_or_else(pending_error)?;
        self.send_repair(
            project,
            task_id,
            (&reviewer, &leader),
            format!("repair-leader:{id}:{leader}"),
            &wefton_feature_ports::task_wait::repair_leader_statement(
                task_id, project, &reviewer, reason, None,
            )
            .0,
            MessageType::Info,
        )
    }

    fn repair_ready(&self, project: &str, task: &StoredRecord) -> Result<bool, WeftonError> {
        if string(&task.fields, "state") != Some("REPORTED")
            || task.fields.contains_key(REPAIR_RECHECK)
            || repair_tip(&task.fields).is_none()
        {
            return Ok(false);
        }
        let policy = self
            .state
            .store()
            .get("projects", project)?
            .and_then(|row| row.fields.get("policy").cloned())
            .unwrap_or(JsonValue::Null);
        Ok(wefton_feature_ports::required_checks::hold(&policy, &task.fields, project).is_none())
    }

    fn ask_worker(
        &self,
        project: &str,
        task: &str,
        (reviewer, worker): (&str, &str),
        request: String,
        session: &str,
    ) -> Result<(), WeftonError> {
        use wefton_feature_ports::review_freshness::{REPAIR_QUESTION, REPAIR_SESSION};
        let words = format!(
            "The reviewer repaired this. You know the work best. Is each change right, and does it break something next to it? Answer CONFIRM on its own, or commit your correction and report with TASK_REPORT {task}: COMPLETE tip=<commit> and the reason."
        );
        self.messages.send(&EnvelopeInput {
            project_id: project.into(),
            from: reviewer.into(),
            to: worker.into(),
            message_type: MessageType::Question,
            body: BTreeMap::from([
                ("kind".into(), text(REPAIR_QUESTION)),
                (REPAIR_SESSION.into(), text(session)),
                ("text".into(), text(&words)),
            ]),
            idempotency_key: request.clone(),
            task_id: Some(task.into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(true),
            message_id: Some(request),
            context_policy: Some(ContextPolicy::Continue),
        })?;
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    fn checkout_repair(
        &self,
        _project: &str,
        _task: &StoredRecord,
        _worker: &StoredRecord,
        _id: &str,
        _host_pid: u32,
    ) -> Result<bool, WeftonError> {
        Ok(false)
    }

    #[cfg(target_os = "linux")]
    fn checkout_repair(
        &self,
        project: &str,
        task: &StoredRecord,
        worker: &StoredRecord,
        id: &str,
        host_pid: u32,
    ) -> Result<bool, WeftonError> {
        use wefton_execution_ports::process::review_git_argv_extra;
        let Some(path) = super::lifecycle::worker_worktree(&worker.fields) else {
            return Ok(false);
        };
        let Some(tip) = repair_tip(&task.fields) else {
            return Ok(false);
        };
        let Some(branch) = wefton_messages::task_lifecycle::assigned_worktree_branch(worker) else {
            return Ok(false);
        };
        let store = self.state.project_store(project)?;
        let recorded = store
            .get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, id)?
            .ok_or_else(pending_error)?;
        let base = string(&recorded.fields, "reviewedOid").ok_or_else(pending_error)?;
        let whose = super::seat_repo_for(self, project, path);
        let fs = self.state.filesystem();
        let root = crate::review_copy::base_manifest::open_directory(fs, path)?;
        let admin = crate::review_copy::base_manifest::open_directory(fs, &path.join(".git"))?;
        let lock =
            wefton_feature_ports::agents::try_session_lock(project, &worker.id, host_pid, |req| {
                self.agents.wait_agent_lock(req, Duration::ZERO)
            })?;
        let env = BTreeMap::from([
            ("GIT_DIR".into(), ".git".into()),
            ("GIT_ALLOW_PROTOCOL".into(), String::new()),
            ("GIT_NO_LAZY_FETCH".into(), "1".into()),
        ]);
        let run = |args: &[&str]| {
            root.validate_for_launch()?;
            admin.validate_for_launch()?;
            if lock.lost() || !lock.is_held() {
                return Err(pending_error());
            }
            let argv = review_git_argv_extra(
                &[
                    "merge.autoStash=false",
                    "maintenance.auto=false",
                    "rerere.enabled=false",
                    "submodule.recurse=false",
                ],
                args,
            );
            let out = self.git.run_git_with_timeout(
                path,
                &argv,
                &env,
                Duration::from_secs(10),
                &whose,
            )?;
            root.validate_for_launch()?;
            admin.validate_for_launch()?;
            Ok(out)
        };
        let checked = (|| {
            let head = run(&["rev-parse", "--verify", "HEAD^{commit}"])?;
            let checked_out = run(&["symbolic-ref", "--quiet", "HEAD"])?;
            if head.exit_code != 0
                || checked_out.exit_code != 0
                || checked_out.stdout.strip_suffix(b"\n") != Some(branch.as_bytes())
            {
                return Ok(false);
            }
            let head = std::str::from_utf8(&head.stdout).unwrap_or_default().trim();
            if head != tip && head != base {
                return Ok(false);
            }
            // Repository-local filters or includes can make Git's checkout
            // remove a tracked file before a filter fails. Leave these
            // worktrees to their owner instead of running user checkout code.
            let config = run(&[
                "config",
                "--local",
                "--no-includes",
                "--name-only",
                "--get-regexp",
                "^(filter|include|includeif)\\.|^(core\\.sparsecheckout|extensions\\.worktreeconfig)$",
            ])?;
            if config.exit_code != 1 {
                return Ok(false);
            }
            let status = run(&[
                "status",
                "--porcelain=v1",
                "--untracked-files=no",
                "--ignore-submodules=none",
            ])?;
            if status.exit_code != 0 {
                return Err(pending_error());
            }
            if head == tip {
                return Ok(status.stdout.is_empty());
            }
            let out = if status.stdout.is_empty() {
                run(&[
                    "merge",
                    "--ff-only",
                    "--no-overwrite-ignore",
                    "--no-verify-signatures",
                    tip,
                ])?
            } else if run(&["diff-index", "--cached", "--quiet", tip, "--"])?.exit_code == 0
                && run(&["diff-files", "--quiet", "--ignore-submodules=none", "--"])?.exit_code == 0
            {
                // The first fast-forward wrote the index and files but died
                // before updating the branch. Finish its compare-and-swap.
                run(&["update-ref", "--no-deref", &branch, tip, base])?
            } else {
                return Ok(false);
            };
            if out.exit_code != 0 {
                return Err(pending_error());
            }
            let after = run(&["rev-parse", "--verify", "HEAD^{commit}"])?;
            Ok(after.exit_code == 0 && after.stdout.strip_suffix(b"\n") == Some(tip.as_bytes()))
        })();
        let released = lock.release();
        root.close()?;
        admin.close()?;
        released?;
        checked
    }

    pub(super) fn leader_confirm_repair(
        &self,
        store: &dyn StorePort,
        project: &str,
        task: &str,
        actor: &str,
        reviewer: &str,
    ) -> Result<JsonValue, WeftonError> {
        let lock = ProjectLock::acquire(store, project)?;
        let task = super::lifecycle::task(store, project, task)?;
        if wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_some_and(|pass| {
            string(pass, "repairConfirmedBy") == Some(actor)
                && string(pass, "reviewerAgentId") == Some(reviewer)
        }) {
            return Ok(super::lifecycle::wire(&task));
        }
        let leader = self.agents.current_leader(project)?;
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: leader.as_deref(),
        }) {
            return Err(super::err_with_reason(
                ErrorCode::Forbidden,
                "Only the project leader may confirm for the worker / 僅專案負責人可以代替工作者確認",
                "repair_confirmation_not_leader",
            ));
        }
        let id = string(&task.fields, REPAIR_PENDING)
            .ok_or_else(pending_error)?
            .to_owned();
        if !task.fields.contains_key(REPAIR_LEADER)
            || !self.repair_ready(project, &task)?
            || review_entry(&task, &id).and_then(|row| string(row, "reviewerAgentId"))
                != Some(reviewer)
        {
            return Err(pending_error());
        }
        let key = task.id.clone();
        lock.release()?;
        self.confirm_repair(store, project, task, &id, actor, Confirmation::Leader)?;
        Ok(super::lifecycle::wire(&super::lifecycle::task(
            store, project, &key,
        )?))
    }

    fn confirm_repair(
        &self,
        store: &dyn StorePort,
        project: &str,
        mut task: StoredRecord,
        review: &str,
        actor: &str,
        confirmation: Confirmation,
    ) -> Result<(), WeftonError> {
        // Charge the confirmation under the same task update. A correction
        // instead goes through task report, which already charges its turn.
        if confirmation == Confirmation::Worker {
            use wefton_messages::task_lifecycle::loopguard;
            let mut guard = loopguard::read(&task.fields);
            guard.hops_used = guard.hops_used.saturating_add(1);
            task.fields
                .insert(loopguard::FIELD.into(), loopguard::encode(&guard));
        }
        let reviewer = review_entry(&task, review)
            .and_then(|row| string(row, "reviewerAgentId"))
            .ok_or_else(pending_error)?
            .to_owned();
        let request = string(&task.fields, "reviewRequestMessageId")
            .filter(|id| crate::review::loop_sync::stable_review_id(id) == review)
            .ok_or_else(pending_error)?
            .to_owned();
        clear_repair_confirmation(&mut task.fields);
        if confirmation != Confirmation::NotRequired {
            set_review(&mut task, review, "repairConfirmedBy", actor);
        }
        let audit = super::lifecycle::obligation(
            actor,
            if confirmation != Confirmation::NotRequired {
                "task.repair_confirmed"
            } else {
                "task.repair_confirmation_not_required"
            },
            project,
            &task.id,
            review,
            BTreeMap::from([
                ("reviewId".into(), text(review)),
                ("reviewerAgentId".into(), text(&reviewer)),
                ("verdict".into(), text("PASS")),
            ]),
        )?;
        super::review_command(store, project, &task.id, false, || {
            let lock = ProjectLock::acquire(store, project)?;
            let current = super::lifecycle::task(store, project, &task.id)?;
            if current.version != task.version {
                return Err(pending_error());
            }
            self.advance_loop(
                project,
                store,
                &task.id,
                actor,
                &reviewer,
                wefton_review_rules::review_directives::Verdict::Pass,
                Some(&request),
            )?;
            let mut changes = crate::integration_queue::admission(store, project, &task)?;
            if let Some(message) = store.get("messages", &format!("repair-confirm:{review}"))? {
                wefton_messages::request::commit_request(
                    store,
                    &lock,
                    &message,
                    wefton_contracts::request::Event::Answered,
                    now_ms(self.clock.now()),
                    &mut changes,
                )?;
            }
            if cfg!(feature = "stall-zero-c") {
                use wefton_contracts::stall_zero::ResultKind;
                use wefton_state_ports::stall_zero::{CONSUMPTION, insert};
                let id = format!("verdict:{review}");
                let revision =
                    unsigned(&task.fields, "reportRevision").ok_or_else(pending_error)?;
                let result = wefton_state_ports::stall_zero_results::pending_result(
                    project,
                    &task.id,
                    id.clone(),
                    revision,
                    ResultKind::Verdict,
                    self.clock.now(),
                );
                changes.push(insert(CONSUMPTION, &id, &result)?);
            }
            changes.push(wefton_state_ports::store::AuditedChange::Replace {
                collection: "tasks".into(),
                record: task.clone(),
            });
            store.commit_audited_at_head(&changes, std::slice::from_ref(&audit))?;
            lock.release()
        })
    }
}
