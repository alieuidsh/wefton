//! Publish the verified stack with a two-ref Git transaction. The publishing
//! row is the recovery journal between Git and the project database.
use super::super::checkout::{self, transaction};
use super::super::{
    PROMOTE_DRIVER_HOLD_REASON, is_driver_refusal_error, is_oid, main_moved_for, reviewed_mismatch,
};
use super::*;
use wefton_review::integration_queue as queue;
use wefton_state_ports::store::{AuditObligation, AuditedChange, ReadRow};
fn text(t: &str) -> JsonValue {
    JsonValue::String(t.into())
}

pub(super) fn response(
    project: &str,
    batch: &str,
    tip: &str,
    expected: &str,
    note: Option<&str>,
    summary: &str,
) -> String {
    result_body(
        project,
        BTreeMap::from_iter(
            note.map(|note| ("note".into(), text(note)))
                .into_iter()
                .chain([
                    ("batch".into(), text(&queue::batch_id(batch))),
                    ("tip".into(), text(tip)),
                    ("checkSummary".into(), text(summary)),
                    ("state".into(), text("promoted")),
                    (
                        "reason".into(),
                        // Main already holding the tip is a success of its
                        // own, with its own reason: the batch is promoted
                        // and there was nothing to move.
                        text(if tip == expected {
                            "already_promoted"
                        } else {
                            "batch_promoted"
                        }),
                    ),
                ]),
        ),
    )
}

/// The one note a promotion's answer carries: the worktree's own sentence
/// first (already there, or what was left alone), then the instruction
/// members, then the unchecked sentence. `finalize` persists it and the
/// JSON answer returns the persisted bytes, so the committed record and
/// the answer cannot differ.
pub(super) fn full_note(
    worktree: Option<&str>,
    instruction: Option<&str>,
    unchecked: Option<&str>,
) -> Option<String> {
    let said: Vec<&str> = [worktree, instruction, unchecked]
        .into_iter()
        .flatten()
        .collect();
    (!said.is_empty()).then(|| said.join("\n"))
}
/// Each member of the batch that changes an instruction file or a file that programs run by
/// themselves, named once more; also the review of a resolved conflict, whose text no member
/// reported.
pub(super) fn instruction_notes(
    state: &dyn StatePorts,
    project: &str,
    batch: &str,
) -> Result<Vec<String>, WeftonError> {
    let store = state.project_store(project)?;
    let Some(record) = store.get(queue::BATCHES, batch)? else {
        return Ok(Vec::new());
    };
    let mut said = Vec::new();
    let resolved = field(&record, "resolutionTask").map(str::to_owned);
    for id in strings_field(&record, "members")
        .into_iter()
        .chain(resolved)
    {
        if let Some(task) = store.get("tasks", &id)? {
            said.extend(member_instruction_notes(&task));
        }
    }
    Ok(said)
}

pub(in super::super) fn member_instruction_notes(
    task: &StoredRecord,
) -> impl Iterator<Item = String> {
    use wefton_contracts::review_wait::{instruction_note, unreviewed_sentences};
    instruction_note(&task.fields)
        .into_iter()
        .chain(unreviewed_sentences(&task.fields))
        .map(move |note| format!("{} {note}", task.id))
}

/// The same for a command's answer, by the batch's name.
pub(super) fn instruction_notes_for(
    state: &dyn StatePorts,
    project: &str,
    batch_name: &str,
) -> Result<Option<String>, WeftonError> {
    let reference = if batch_name.starts_with("refs/") {
        batch_name.to_owned()
    } else {
        format!("refs/heads/integration/{batch_name}")
    };
    let Some(batch) = queue::load_batch(state, project, &reference)? else {
        return Ok(None);
    };
    let said = instruction_notes(state, project, &batch.id)?;
    Ok((!said.is_empty()).then(|| said.join("\n")))
}
fn skip_reason(evidence: &JsonValue) -> Option<&str> {
    use wefton_feature_ports::required_checks::{object, string};
    string(object(evidence)?, "notReviewed")
}

pub(in super::super) fn unreviewed_note(batch: &StoredRecord) -> Option<String> {
    let Some(JsonValue::Object(bindings)) = batch.fields.get("publishingMembers") else {
        return None;
    };
    let notes: Vec<_> = bindings
        .iter()
        .filter_map(|(id, binding)| {
            let JsonValue::Array(binding) = binding else {
                return None;
            };
            Some(format!(
                "{id} not reviewed: {}",
                skip_reason(binding.get(3)?)?
            ))
        })
        .collect();
    (!notes.is_empty()).then(|| notes.join("\n"))
}

pub(in super::super) fn unreviewed_note_for(
    state: &dyn StatePorts,
    project: &str,
    batch: &str,
) -> Result<Option<String>, WeftonError> {
    let store = state.project_store(project)?;
    let id = queue::batch_id(batch);
    Ok(store
        .get(queue::BATCHES, &id)?
        .as_ref()
        .and_then(unreviewed_note))
}

fn member_binding(
    task: &StoredRecord,
    row: &StoredRecord,
    evidence: JsonValue,
) -> Result<Vec<JsonValue>, WeftonError> {
    Ok(vec![
        text(&task.id),
        task.fields
            .get("reportRevision")
            .cloned()
            .unwrap_or(JsonValue::Null),
        text(field(task, "tip").ok_or_else(reviewed_mismatch)?),
        evidence,
        row.fields
            .get("sequence")
            .cloned()
            .ok_or_else(reviewed_mismatch)?,
    ])
}
fn finalize(
    state: &dyn StatePorts,
    p: &str,
    b: &StoredRecord,
    tip: &str,
    expected: &str,
    notice: Option<&str>,
    _owner: super::OwnerCap,
) -> Result<(), WeftonError> {
    let store = state.project_store(p)?;
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        let current = store
            .get(queue::BATCHES, &b.id)?
            .ok_or_else(reviewed_mismatch)?;
        if field(&current, "state") == Some("promoted")
            && field(&current, "stackedTip") == Some(tip)
        {
            return Ok(());
        }
        if field(&current, "state") != Some("publishing")
            || [
                "intentVersion",
                "stackedTip",
                "promotedFrom",
                "promotionKey",
                "publishingMembers",
            ]
            .into_iter()
            .any(|field| current.fields.get(field) != b.fields.get(field))
        {
            return Err(reviewed_mismatch());
        }
        let unreviewed = unreviewed_note(&current);
        let mut changed = instruction_notes(state, p, &current.id)?;
        changed.extend(unreviewed.clone());
        let changed = (!changed.is_empty()).then(|| changed.join("\n"));
        let note = full_note(
            notice,
            changed.as_deref(),
            super::unchecked::note_of(&current).as_deref(),
        );
        let (changes, summary) =
            closing_batch(state, p, store, &current, tip, expected, note.as_deref())?;
        if let Some(note) = unreviewed {
            let key = format!("review.promote_unreviewed:{p}:{}", current.id);
            let key = format!(
                "audit.obligation/{}",
                key.bytes().map(|b| format!("{b:02x}")).collect::<String>()
            );
            let event = wefton_state_ports::audit::sanitize_audit_event(
                "system:wefton",
                "review.promote_unreviewed",
                &JsonValue::Object(BTreeMap::from([
                    ("projectId".into(), text(p)),
                    ("batch".into(), text(&current.id)),
                ])),
                &JsonValue::Null,
                &JsonValue::Object(BTreeMap::from([
                    ("outboxKey".into(), text(&key)),
                    ("note".into(), text(&note)),
                    ("checkSummary".into(), text(&summary)),
                ])),
                &wefton_foundation::redact::held_value_registry(),
            )?;
            attempt.write(store.commit_audited_at_head(
                &changes,
                &[AuditObligation {
                    key,
                    after_seq: 0,
                    event,
                }],
            ))?;
            return Ok(());
        }
        // The first notice depends on the inbox still being absent, just as
        // replacing an existing inbox depends on its version matching.
        let absent: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                AuditedChange::Insert { collection, record } => Some(ReadRow {
                    collection: collection.clone(),
                    id: record.id.clone(),
                    version: None,
                }),
                _ => None,
            })
            .collect();
        attempt.write(store.commit_batch_reading(&absent, &changes))?;
        Ok(())
    })
}

/// The open review rows of one promoted member that carry no recorded
/// verdict: their review was replaced (a re-review after a FAIL, a moved
/// reviewer) and their run still stands queued, which would force the
/// later close to take `--force`. Settled with the promotion: runs
/// become `superseded`, pending outbox rows `retired` (recovery's own
/// word). Finished reviews keep their rows; non-review runs are never
/// touched. Bounded scans; over the limit the rows stay as they are and
/// the close keeps its old escape.
fn settle_dangling_reviews(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<AuditedChange>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(Vec::new());
    };
    let mut changes = Vec::new();
    let review_message = |request: &str| -> Result<bool, WeftonError> {
        Ok(store.get("messages", request)?.is_some_and(|message| {
            field(&message, "project_id") == Some(project)
                && field(&message, "task_id") == Some(task_id)
                && matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&JsonValue::String("review_request".into())))
        }))
    };
    if let Bounded::Complete(runs) = store.list_bounded(
        "runs",
        &|run| {
            field(run, "projectId") == Some(project)
                && field(run, "taskId") == Some(task_id)
                && matches!(run.fields.get("status"), Some(JsonValue::String(status)) if status.eq_ignore_ascii_case("queued") || status.eq_ignore_ascii_case("running"))
        },
        256,
        20_000,
    )? {
        for mut run in runs {
            let Some(request) = field(&run, "requestMessageId").map(str::to_owned) else {
                continue;
            };
            if !review_message(&request)? {
                continue;
            }
            if wefton_feature_ports::task_wait::review_request_finished(
                store, &task, project, task_id, &request,
            )? {
                continue;
            }
            run.fields.insert("status".into(), text("superseded"));
            changes.push(AuditedChange::Replace {
                collection: "runs".into(),
                record: run,
            });
        }
    }
    if let Bounded::Complete(rows) = store.list_bounded(
        "review-outbox",
        &|row| {
            field(row, "projectId") == Some(project)
                && field(row, "task") == Some(task_id)
                && field(row, "state") == Some("pending")
        },
        256,
        20_000,
    )? {
        for mut row in rows {
            let request = field(&row, "request").unwrap_or(row.id.as_str()).to_owned();
            if wefton_feature_ports::task_wait::review_request_finished(
                store, &task, project, task_id, &request,
            )? {
                continue;
            }
            row.fields.insert("state".into(), text("retired"));
            changes.push(AuditedChange::Replace {
                collection: "review-outbox".into(),
                record: row,
            });
        }
    }
    Ok(changes)
}

/// Everything a finished promotion writes, including the leader's notice.
#[allow(clippy::too_many_arguments)]
fn closing_batch(
    state: &dyn StatePorts,
    p: &str,
    store: &dyn wefton_state_ports::store::StorePort,
    b: &StoredRecord,
    tip: &str,
    expected: &str,
    note: Option<&str>,
) -> Result<(Vec<AuditedChange>, String), WeftonError> {
    let mut changes = Vec::new();
    let Some(JsonValue::Object(bindings)) = b.fields.get("publishingMembers") else {
        return Err(reviewed_mismatch());
    };
    let record = super::unchecked::record_of(b);
    let mut promoted = Vec::new();
    let mut summary = crate::check_summary::Promotion::default();
    for id in strings_field(b, "members") {
        let (Some(mut task), Some(row)) = (store.get("tasks", &id)?, store.get(queue::QUEUE, &id)?)
        else {
            continue;
        };
        let Some(JsonValue::Array(saved)) = bindings.get(&id) else {
            continue;
        };
        let Some(evidence) = saved
            .get(3)
            .filter(|value| skip_reason(value).is_some())
            .cloned()
            .or_else(|| {
                wefton_feature_ports::review_freshness::selected_pass(&task.fields)?
                    .get("id")
                    .cloned()
            })
        else {
            continue;
        };
        let current = member_binding(&task, &row, evidence)?;
        // Older receipts carried a sixth, mutable queue version.
        if !matches!(saved.len(), 5 | 6) || saved[..5] != current {
            continue;
        }
        task.fields.insert("integratedBatch".into(), text(&b.id));
        if let Some(record) = &record {
            task.fields.insert(
                "promotedUnchecked".into(),
                JsonValue::Object(record.clone()),
            );
        }
        summary.member(&task, tip);
        promoted.push(id.clone());
        changes.push(AuditedChange::Replace {
            collection: "tasks".into(),
            record: task,
        });
        changes.push(AuditedChange::Delete {
            collection: queue::QUEUE.into(),
            id,
            version: row.version,
        });
    }
    // Promotion completes the resolution once. Only superseded batches
    // cancel it through resolve::retire.
    if let Some(mut task) = resolve::resolution_task(state, p, b)? {
        wefton_messages::task_lifecycle::finish_resolution(
            state.store(),
            store,
            &mut task,
            crate::close_sequence::check_landing,
        )?;
        changes.push(AuditedChange::Replace {
            collection: "tasks".into(),
            record: task,
        });
    }
    // A replaced review whose run still stands open would force the later
    // `task close --force` (live 12-28): settled here, in the promotion's
    // own commit, for every member the promotion took.
    for id in &promoted {
        changes.extend(settle_dangling_reviews(store, p, id)?);
    }
    for mut owed in queue::list_owed(state, p, Some(&b.id))? {
        owed.fields.insert("promotedMain".into(), text(tip));
        changes.push(AuditedChange::Replace {
            collection: queue::OWED.into(),
            record: owed,
        });
    }
    let summary = if promoted.len() == bindings.len() && !promoted.is_empty() {
        summary.finish(store, b, tip, None)
    } else {
        "check evidence unavailable".into()
    };
    if let Some(key) = field(b, "promotionKey") {
        let mut row = store.get(IDEMPOTENCY, key)?.ok_or_else(reviewed_mismatch)?;
        if !row.fields.contains_key("response") {
            row.fields.insert(
                "response".into(),
                text(&response(p, &b.id, tip, expected, note, &summary)),
            );
            row.fields.insert("success".into(), JsonValue::Bool(true));
            changes.push(AuditedChange::Replace {
                collection: IDEMPOTENCY.into(),
                record: row,
            });
        }
    }
    // The leader is told by the system, in the same commit as the promotion. A
    // notice that cannot be written is left out; the task keeps the record.
    let policy = state
        .store()
        .get("projects", p)?
        .and_then(|row| row.fields.get("policy").cloned())
        .unwrap_or(JsonValue::Null);
    let mut said: Vec<String> = super::unchecked::note_of(b).into_iter().collect();
    said.extend(instruction_notes(state, p, &b.id)?);
    said.extend(unreviewed_note(b));
    let owed = receipt::owed_elsewhere(&policy).unwrap_or_default();
    if !owed.is_empty() {
        said.push(format!(
            "owed for another platform, not run here: {0} / 由其他平台補做、此處未執行：{0}",
            owed.join(", ")
        ));
    }
    let ignored = receipt::ignored_owed(&policy);
    if !ignored.is_empty() {
        said.push(format!(
            "required checks that owedChecks names for this platform still run in the batch: {0} / owedChecks 為本平台列出的必要檢查仍在整批中執行：{0}",
            ignored.join(", ")
        ));
    }
    let mut done = b.clone();
    done.fields.insert("state".into(), text("promoted"));
    done.fields.remove("publicationVersion");
    done.fields.remove(transaction::WRITER_FIELD);
    done.fields.remove(transaction::LOCKS_FIELD);
    if !said.is_empty() {
        match wefton_state_ports::leader_inbox::enqueue(
            store,
            p,
            wefton_state_ports::leader_inbox::Notice {
                id: format!("promoted-unchecked:{}", b.id),
                kind: if matches!(b.fields.get("unchecked"), Some(JsonValue::Object(_))) {
                    "promoted_unchecked".into()
                } else {
                    "promoted_note".into()
                },
                agent: String::new(),
                text: format!(
                    "Task {0} / 任務 {0}: {1}\n{summary}",
                    promoted.join(", "),
                    said.join(" ")
                ),
                at_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|d| u64::try_from(d.as_millis()).ok())
                    .unwrap_or(0),
            },
        ) {
            Ok(notice) => changes.push(notice),
            Err(error) => {
                done.fields
                    .insert("noticeNotSent".into(), text(&error.message));
            }
        }
    }
    changes.push(AuditedChange::Replace {
        collection: queue::BATCHES.into(),
        record: done,
    });
    Ok((changes, summary))
}

pub(super) fn reconcile_project_promotions(
    state: &dyn StatePorts,
    p: &str,
    repo: &Repo,
    git: &Git<'_>,
    owner: super::OwnerCap,
) -> Result<(), WeftonError> {
    for batch in queue::active_batches(state, p)? {
        if field(&batch, "state") != Some("publishing") {
            continue;
        }
        if u64_field(&batch, "intentVersion") != Some(batch.version) {
            return Err(reviewed_mismatch());
        }
        let tip = field(&batch, "stackedTip").ok_or_else(reviewed_mismatch)?;
        let reference = field(&batch, "integrationRef").ok_or_else(reviewed_mismatch)?;
        let _claimed = checkout::try_promote_lock(git, repo)?.ok_or_else(|| {
            refusal(
                "batch_promoting",
                "A promotion is running. Check status again shortly.",
                "推進正在執行。請稍後再查詢狀態。",
            )
        })?;
        transaction::recover_ref_transaction(&batch, git, repo, reference)?;
        let main = repo
            .main_commit(git)
            .map_err(|_| transaction::publication_uncertain(repo))?;
        // After the Git transaction succeeds, finish the previously verified
        // intent even if policy, logs or the integration ref change later.
        let worktree = field(&batch, "checkoutPath").map(std::path::Path::new);
        if let Some(path) = worktree
            && let Err(mut error) = super::super::checkout::recover_checkout(
                repo,
                git,
                path,
                field(&batch, "checkoutGitDir").ok_or_else(reviewed_mismatch)?,
                field(&batch, "base").ok_or_else(reviewed_mismatch)?,
                tip,
                &main,
                owner,
            )
        {
            if let Some(notice) =
                checkout::remaining_transaction_lock(git, repo, reference, worktree)
            {
                error.message.push(' ');
                error.message.push_str(&notice);
            }
            return Err(error);
        }
        if main == tip || git.ok(&repo.path, &["merge-base", "--is-ancestor", tip, &main]) {
            // Persist the recovery answer before returning it to a caller.
            let notice = checkout::remaining_transaction_lock(git, repo, reference, worktree);
            finalize(
                state,
                p,
                &batch,
                tip,
                field(&batch, "promotedFrom").unwrap_or(""),
                notice.as_deref(),
                owner,
            )?;
            continue;
        }
        if field(&batch, "base") != Some(&main) {
            let branch = repo.main_branch();
            let zh = wefton_feature_ports::main_ref::zh_branch(branch);
            return Err(refusal(
                "publication_uncertain",
                &format!("Cannot verify publication on current {branch}."),
                &format!("無法確認在目前{zh}上的發佈狀態。"),
            ));
        }
        let project = state
            .store()
            .get("projects", p)?
            .ok_or_else(repo_unavailable)?;
        let unchanged = plan::validate(state, &project, repo, git, &batch, Some(tip))?;
        if unchanged {
            let intact = git.commit_ref(&repo.path, reference).as_deref() == Some(tip)
                && receipt::verify(state, &project, &batch, tip).is_ok();
            resolve::save_batch_fields(
                state,
                p,
                &batch,
                BTreeMap::from([
                    (
                        "state".into(),
                        text(if intact { "ready" } else { "superseded" }),
                    ),
                    (
                        "holdReason".into(),
                        text(if intact {
                            "promotion_interrupted"
                        } else {
                            "batch_snapshot_changed"
                        }),
                    ),
                    ("publicationVersion".into(), JsonValue::Null),
                    (transaction::WRITER_FIELD.into(), JsonValue::Null),
                    (transaction::LOCKS_FIELD.into(), JsonValue::Null),
                ]),
            )?;
        }
    }
    Ok(())
}

/// The moved tip, plus what the person's folder still holds when a
/// checked-out main is dirty afterwards (named in the success answer).
#[allow(clippy::too_many_arguments)]
pub(crate) fn promote_batch(
    state: &dyn StatePorts,
    p: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    name: &str,
    expected: &str,
    expect_tip: Option<&str>,
    version: u64,
    task: Option<&str>,
    request: Option<(&Request, &str)>,
    owner: super::OwnerCap,
) -> Result<(String, Option<String>), WeftonError> {
    let reference = if name.starts_with("refs/") {
        name.to_owned()
    } else {
        format!("refs/heads/integration/{name}")
    };
    if !reference.starts_with("refs/heads/integration/") || !Git::branch_candidate(&reference) {
        return Err(reviewed_mismatch());
    }
    let batch = queue::load_batch(state, &p.id, &reference)?.ok_or_else(|| {
        if task.is_some() {
            reviewed_mismatch()
        } else {
            refusal(
                "integrate_batch_unknown",
                "Batch is unknown.",
                "批次不存在。",
            )
        }
    })?;
    let tip = field(&batch, "stackedTip")
        .filter(|s| is_oid(s))
        .ok_or_else(reviewed_mismatch)?;
    // The first publishing version is the public recovery point. The
    // writer and lock checkpoints advance only the internal row revision.
    let publishing = field(&batch, "state") == Some("publishing");
    if batch.version != version
        && !(publishing && u64_field(&batch, "publicationVersion") == Some(version))
    {
        return Err(refusal(
            "batch_version_mismatch",
            "Batch version changed.",
            "批次版本已變更。",
        ));
    }
    if !publishing {
        reconcile_project_promotions(state, &p.id, repo, git, owner)?;
    }
    let probes = Git::batch_probes(repo, git, &reference, expected, tip)?;
    let main_ref = repo.main_ref();
    let main_branch = repo.main_branch();
    if probes.main.as_deref() != Some(expected)
        && task.is_some()
        && field(&batch, "state") != Some("publishing")
        && let Err(error) = super::super::checkout::check_main(repo, git, expected, tip)
    {
        // After a Wall 0 hold the person's own merge may have landed: let
        // the checkout step below confirm it instead of failing here.
        let held_for_driver = field(&batch, "state") == Some("held")
            && field(&batch, "holdReason") == Some(PROMOTE_DRIVER_HOLD_REASON)
            && probes.main.as_deref() == Some(tip);
        if !held_for_driver {
            if field(&batch, "state") == Some("ready") {
                plan::validate(state, p, repo, git, &batch, Some(tip))?;
            }
            return Err(error);
        }
    }
    if task.is_some_and(|id| strings_field(&batch, "members") != [id])
        || (task.is_none() && expect_tip.is_none())
        || expect_tip.is_some_and(|s| s != tip)
        || field(&batch, "base") != Some(expected)
    {
        return Err(reviewed_mismatch());
    }
    if field(&batch, "state") == Some("publishing") {
        reconcile_project_promotions(state, &p.id, repo, git, owner)?;
        if queue::load_batch(state, &p.id, &reference)?
            .is_some_and(|b| field(&b, "state") == Some("promoted"))
        {
            return Ok((tip.to_owned(), None));
        }
        return Err(main_moved_for(main_branch));
    }
    // A Wall 0 hold retries like a ready batch once the person did the
    // refused step themselves.
    let held_for_driver = field(&batch, "state") == Some("held")
        && field(&batch, "holdReason") == Some(PROMOTE_DRIVER_HOLD_REASON);
    if field(&batch, "state") != Some("ready") && !held_for_driver {
        return Err(reviewed_mismatch());
    }
    // ...except the snapshot's base check: when the person's own merge
    // already landed, main holding the tip IS the goal state, and the
    // checkout step below still confirms the worktree matches it.
    let person_merged = held_for_driver && probes.main.as_deref() == Some(tip);
    if !person_merged {
        plan::require(state, p, repo, git, &batch, Some(tip))?;
    }
    receipt::verify(state, p, &batch, tip)?;
    let resolved = probes
        .integration
        .or_else(|| git.commit_ref(&repo.path, &reference));
    if resolved.as_deref() != Some(tip) {
        return Err(reviewed_mismatch());
    }
    let ancestor = probes
        .ancestry
        .unwrap_or_else(|| git.ok(&repo.path, &["merge-base", "--is-ancestor", expected, tip]));
    if !ancestor {
        return Err(super::super::checkout::not_fast_forward());
    }
    if git.branch_in_use(&repo.path, &reference)? {
        return Err(reviewed_mismatch());
    }
    // A linked worktree mid-rebase of main holds the promote even when main
    // is checked out nowhere (or elsewhere): its detached HEAD hides it from
    // the checkout scan, but moving main would break the person's rebase.
    super::super::checkout::rebasing_main_hold(git, repo)?;
    let worktree = if git.checked_out_here(&repo.path, main_ref)? {
        Some(repo.path.clone())
    } else {
        probes.listed_main
    };
    if worktree.is_none() {
        // The probe already resolved the git dir; scan that directory for
        // locks instead of resolving it again.
        let dir = probes.detached_git_dir.as_deref().unwrap_or(&repo.path);
        if let Some(kind) = git.worktree_busy(dir)? {
            return Err(super::super::checkout::worktree_busy(
                super::super::checkout::display_path(&repo.path)?,
                kind,
            ));
        }
    }
    repo.check()?;
    // Every member passes the same required-checks gate as a single
    // promote, under the caller's project lock (promote_guard /
    // machine::lock, already held across this call); the first member
    // without it stops the batch and is named.
    let policy = p.fields.get("policy").unwrap_or(&JsonValue::Null);
    let members = strings_field(&batch, "members");
    let store = state.project_store(&p.id)?;
    let mut bindings = BTreeMap::new();
    // What is owed for another platform cannot have run here.
    let elsewhere = receipt::owed_elsewhere(policy)?;
    for id in members {
        let task = store.get("tasks", &id)?.ok_or_else(reviewed_mismatch)?;
        if let Err(error) = wefton_feature_ports::required_checks::require_except(
            policy,
            &task.fields,
            &p.id,
            &elsewhere,
        ) {
            let mut details = error.details.clone();
            details.insert("taskId".into(), JsonValue::String(id.clone()));
            return Err(WeftonError {
                code: error.code,
                message: format!("{} for task {id}", error.message),
                details,
            });
        }
        let row = store
            .get(queue::QUEUE, &id)?
            .ok_or_else(reviewed_mismatch)?;
        let evidence = plan::promotion_evidence(&task).ok_or_else(reviewed_mismatch)?;
        let binding = member_binding(&task, &row, evidence)?;
        bindings.insert(id, JsonValue::Array(binding));
    }
    let (path, admin) = if let Some(path) = &worktree {
        (
            text(path.to_str().ok_or_else(repo_unavailable)?),
            text(
                &git.stdout(path, &["rev-parse", "--absolute-git-dir"])
                    .ok_or_else(repo_unavailable)?,
            ),
        )
    } else {
        (JsonValue::Null, JsonValue::Null)
    };
    let mut publishing = super::machine::checkpoint(
        state,
        &p.id,
        &batch,
        request,
        BTreeMap::from([
            ("state".into(), text("publishing")),
            ("publishingMembers".into(), JsonValue::Object(bindings)),
            ("checkoutPath".into(), path),
            ("checkoutGitDir".into(), admin),
            (
                "promotionKey".into(),
                request.map_or(JsonValue::Null, |(r, _)| text(&r.key)),
            ),
            (
                "intentVersion".into(),
                JsonValue::Number(JsonNumber::Unsigned(version + 1)),
            ),
            ("promotedFrom".into(), text(expected)),
            (
                "publicationVersion".into(),
                JsonValue::Number(JsonNumber::Unsigned(version + 1)),
            ),
            (transaction::WRITER_FIELD.into(), JsonValue::Null),
            (transaction::LOCKS_FIELD.into(), JsonValue::Null),
        ]),
        vec![],
    )?;
    if held_for_driver {
        // The retry cleared the Wall 0 hold by starting.
        publishing = resolve::save_batch_fields(
            state,
            &p.id,
            &publishing,
            BTreeMap::from([
                ("holdReason".into(), JsonValue::Null),
                ("holdNote".into(), JsonValue::Null),
            ]),
        )?;
    }
    let mut record = |writer: &str, locks| {
        publishing = resolve::save_batch_fields(
            state,
            &p.id,
            &publishing,
            BTreeMap::from([
                (transaction::WRITER_FIELD.into(), text(writer)),
                (transaction::LOCKS_FIELD.into(), locks),
                (
                    "intentVersion".into(),
                    JsonValue::Number(JsonNumber::Unsigned(publishing.version + 1)),
                ),
            ]),
        )?;
        Ok(())
    };
    let published = if let Some(path) = &worktree {
        checkout::promote_checked_out(&reference, repo, git, path, expected, tip, &mut record)
            .map(|(_, notice)| notice)
    } else {
        checkout::promote_bare(git, repo, &reference, expected, tip, &mut record)
    };
    let notice = match published {
        Ok(notice) => notice,
        Err(error) if transaction::is_publication_uncertain(&error) => return Err(error),
        Err(error) => {
            let _ = reconcile_project_promotions(state, &p.id, repo, git, owner);
            // The ref moved after all: the record now says promoted, so the
            // answer says the same instead of reporting a failure. When it
            // did not move, the batch is rolled back and the error stands.
            if queue::load_batch(state, &p.id, &reference)?
                .is_some_and(|b| field(&b, "state") == Some("promoted"))
            {
                let notice = worktree.as_ref().and_then(|path| {
                    let display = super::super::checkout::display_path(path).ok()?;
                    super::super::checkout::left_alone_notice(git, path, display)
                });
                return Ok((tip.to_owned(), notice));
            }
            if is_driver_refusal_error(&error) {
                // Nothing moved and the task is not lost: hold the batch
                // with the person's next step, so status shows it like
                // every other thing that waits for a person. A retry after
                // the person's own step goes on.
                if let Ok(Some(current)) = queue::load_batch(state, &p.id, &reference) {
                    let _ = resolve::save_batch_fields(
                        state,
                        &p.id,
                        &current,
                        BTreeMap::from([
                            ("state".into(), text("held")),
                            ("holdReason".into(), text(PROMOTE_DRIVER_HOLD_REASON)),
                            ("holdNote".into(), text(&error.message)),
                        ]),
                    );
                }
            }
            return Err(error);
        }
    };
    if !git.ok(&repo.path, &["merge-base", "--is-ancestor", tip, main_ref]) {
        return Err(main_moved_for(main_branch));
    }
    finalize(
        state,
        &p.id,
        &publishing,
        tip,
        expected,
        notice.as_deref(),
        owner,
    )?;
    Ok((tip.to_owned(), notice))
}

#[cfg(test)]
mod instruction_note_tests {
    use super::{instruction_notes, instruction_notes_for};
    use wefton_state_ports::store::StoredRecord;
    use wefton_testkit::state::FakeStatePorts;

    fn record(
        id: &str,
        fields: Vec<(&str, wefton_foundation::core_error::JsonValue)>,
    ) -> StoredRecord {
        StoredRecord {
            id: id.into(),
            version: 1,
            fields: fields
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        }
    }

    fn text_list(items: &[&str]) -> wefton_foundation::core_error::JsonValue {
        wefton_foundation::core_error::JsonValue::Array(
            items
                .iter()
                .map(|item| wefton_foundation::core_error::JsonValue::String((*item).into()))
                .collect(),
        )
    }

    #[test]
    fn promote_names_instruction_file_members_once() {
        let state = FakeStatePorts::new();
        state.store.seed(
            "integration-batches",
            record(
                "nightly",
                vec![
                    (
                        "integrationRef",
                        super::text("refs/heads/integration/nightly"),
                    ),
                    ("members", text_list(&["t1", "t2"])),
                ],
            ),
        );
        state.store.seed(
            "tasks",
            record(
                "t1",
                vec![("instructionFileChanges", text_list(&["CLAUDE.md"]))],
            ),
        );
        state.store.seed("tasks", record("t2", vec![]));
        let said = instruction_notes(&state, "p", "nightly").unwrap();
        assert_eq!(said.len(), 1);
        assert!(said[0].starts_with("t1 "), "{}", said[0]);
        assert!(said[0].contains("CLAUDE.md"), "{}", said[0]);
        // A task the store does not know is skipped, not an error.
        assert!(
            instruction_notes(&state, "p", "missing")
                .unwrap()
                .is_empty()
        );
        let answer = instruction_notes_for(&state, "p", "nightly")
            .unwrap()
            .unwrap();
        assert!(answer.contains("t1"), "{answer}");
        assert!(answer.contains("CLAUDE.md"), "{answer}");
        assert!(
            instruction_notes_for(&state, "p", "missing")
                .unwrap()
                .is_none()
        );
    }
}
