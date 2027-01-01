mod evidence;
use super::*;
fn export_failed(fields: &mut Fields, part: &str, gone: bool) {
    let attempts = fields
        .entry("reviewExportAttempts".into())
        .or_insert_with(|| JsonValue::Object(Fields::new()));
    let JsonValue::Object(attempts) = attempts else {
        return;
    };
    let count = unsigned(attempts, part)
        .unwrap_or(0)
        .saturating_add(1)
        .min(3);
    attempts.insert(part.into(), number(if gone { 3 } else { count }));
    if gone || count >= 3 {
        let revision = unsigned(fields, "reviewPartsRevision").unwrap_or(1);
        let key = text(&format!("{revision}:{part}"));
        let exhausted = fields
            .entry("reviewExhaustedSets".into())
            .or_insert_with(|| JsonValue::Array(Vec::new()));
        if let JsonValue::Array(sets) = exhausted
            && !sets.contains(&key)
        {
            sets.push(key);
        }
        let fact = match fields.get("reviewPartVerdicts") {
            Some(JsonValue::Object(entries)) => entries.get(part),
            _ => None,
        };
        let reask_id = super::stable_id("export", &format!("{revision}:{part}:{fact:?}"));
        let waiting = fields
            .entry("reviewExportReask".into())
            .or_insert_with(|| JsonValue::Object(Fields::new()));
        if let JsonValue::Object(waiting) = waiting {
            waiting.insert(part.into(), text(&reask_id));
        }
    }
}

fn retry_part_export(
    recorder: &ReviewRecorder,
    current: &StoredRecord,
    fields: &mut Fields,
    part: &crate::review::parts::PartEntry,
) -> Result<bool, WeftonError> {
    let missing = matches!(fields.get("reviewPartVerdicts"), Some(JsonValue::Object(entries)) if matches!(entries.get(&part.part), Some(JsonValue::Object(entry)) if !entry.contains_key("repairEvidence")));
    if !missing {
        return Ok(true);
    }
    if crate::review::parts::export_reask(fields, &part.part) {
        return Ok(false);
    }
    let export = super::super::repair::export_copy(recorder, current, part.copy.as_ref())?;
    if matches!(
        export,
        super::super::repair::Export::Infrastructure(_) | super::super::repair::Export::NoCopy
    ) {
        let gone = matches!(export, super::super::repair::Export::NoCopy);
        export_failed(fields, &part.part, gone);
        return Ok(false);
    }
    let mut repair = JsonValue::Object(Fields::new());
    super::super::repair::apply(&mut repair, &mut None, &export, &Verdict::Pass, false);
    if let JsonValue::Object(evidence) = &mut repair
        && let Some(JsonValue::Object(saved)) = evidence.get_mut("repair")
    {
        saved.retain(|key, _| {
            matches!(
                key.as_str(),
                "diff" | "diffSha256" | crate::review_assign::instruction_files::POLICY
            )
        });
    }
    if let Some(JsonValue::Object(entries)) = fields.get_mut("reviewPartVerdicts")
        && let Some(JsonValue::Object(entry)) = entries.get_mut(&part.part)
    {
        entry.insert("repairEvidence".into(), repair);
    }
    if let Some(JsonValue::Object(attempts)) = fields.get_mut("reviewExportAttempts") {
        attempts.remove(&part.part);
    }
    Ok(true)
}
pub(crate) fn record_under_review_lock(
    recorder: &ReviewRecorder,
    request: &RecordRequest,
    counted_as_pass: bool,
) -> Result<RecordOutcome, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    if request.actor.strip_prefix("agent:") != Some(request.reviewer_agent_id.as_str()) {
        return Err(CheckError::refused(
            &request.actor,
            err_with_reason(
                ErrorCode::Forbidden,
                "verdict must be signed by the assigned reviewer",
                "review_signer_mismatch",
            ),
        ));
    }
    let delivery = recorder.delivery.as_ref().ok_or_else(|| {
        err_with_reason(
            ErrorCode::Unsupported,
            "review delivery and clock are unavailable",
            "review_recorder_inputs_missing",
        )
    })?;
    let project = review_copy_project_id(&recorder._copies);
    let store = recorder._state.project_store(project)?;
    let project_guard = project_lock(store, project)?;
    let mut current = task(store, project, &request.task_id)?;
    let advisory = current.fields.contains_key("second_look_of");
    if string(&current.fields, "assignee") == Some(request.reviewer_agent_id.as_str()) {
        return Err(CheckError::refused(
            &current,
            err_with_reason(
                ErrorCode::Forbidden,
                "the reviewer must differ from the assignee",
                "reviewer_is_assignee",
            ),
        ));
    }
    let reviewer = reviewer(store, project, &current, &request.reviewer_agent_id)?;
    let author = worker(store, project, &current)?;
    let evidence = crate::runtime_evidence::Evidence::read(store, &author, &reviewer)?;
    let message = match_current(store, project, &current, request)?;
    if crate::review::parts::parts_manifest_present(&current.fields)
        && crate::review::parts::parts_state(&current.fields).is_none()
    {
        return Err(CheckError::refused(
            &current,
            request_error(
                "review_parts_incomplete",
                "review parts manifest is incomplete or invalid; all parts must be assigned before settlement / 審查分區清單不完整或無效；必須指派所有分區後才能結算",
            ),
        ));
    }
    let resolution = string(&current.fields, "resolutionBatch").map(str::to_owned);
    let scoped = crate::review_assign::scoped_restack_verdict(&current.fields);
    evidence::check_scope(&current, &message, scoped)?;
    let mut set_oid = None;
    let mut finishing_copy = None;
    let mut aggregated_override: Option<RecordRequest> = None;
    let mut aggregated_export = None;
    let mut any_counted_as_pass = counted_as_pass;
    let mut entry_source = recorder.entry_source;
    if let Some(state) = crate::review::parts::parts_state(&current.fields) {
        let matched = crate::review::parts::match_part(
            &state,
            &request.reviewer_agent_id,
            message.id.as_str(),
        )
        .ok_or_else(|| {
            CheckError::refused(
                &current,
                request_error("review_parts_conflict", "Unknown part request"),
            )
        })?;
        evidence::check_part(&current, &message, &matched.part)?;
        // Validate before acknowledging the part so its reviewer can correct named fields.
        use crate::review::feedback::finding_rule_changes;
        finding_rule_changes(&mut request.findings.clone(), project, &[], None, store)?;
        let oid = string(&current.fields, "reviewPartsOid")
            .or_else(|| string(&current.fields, "tip"))
            .ok_or_else(|| {
                CheckError::refused(
                    &current,
                    request_error("review_copy_missing", "Missing review OID"),
                )
            })?
            .to_owned();
        let part_verdict = match request.verdict {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
        };
        let part_summary = request.summary.clone().unwrap_or_default();
        let mut part_fields = current.fields.clone();
        part_fields.remove(wefton_feature_ports::review_intake_failure::FIELD);
        crate::review::parts::insert_verdict(
            &mut part_fields,
            &matched.part,
            part_verdict,
            &part_summary,
            &request.reviewer_agent_id,
            message.id.as_str(),
        );
        if let Some(JsonValue::Object(verdicts)) = part_fields.get_mut("reviewPartVerdicts")
            && let Some(JsonValue::Object(part)) = verdicts.get_mut(&matched.part)
        {
            part.insert("countedAsPass".into(), JsonValue::Bool(counted_as_pass));
            part.insert("entrySource".into(), text(entry_source));
        }
        if let Some(JsonValue::Object(verdicts)) = part_fields.get("reviewPartVerdicts") {
            any_counted_as_pass = verdicts.values().any(|part| {
                fields(part).and_then(|part| part.get("countedAsPass"))
                    == Some(&JsonValue::Bool(true))
            });
        }
        crate::review::parts_evidence::bind(
            &current.fields,
            &mut part_fields,
            &matched.part,
            &oid,
            request,
        )?;
        if crate::review::parts::export_reask(&current.fields, &matched.part) {
            let archived_replay = match (
                current.fields.get("reviewPreviousPartVerdicts"),
                part_fields.get("reviewPartVerdicts"),
            ) {
                (Some(JsonValue::Object(previous)), Some(JsonValue::Object(next))) => {
                    previous.get(&matched.part).is_some()
                        && previous.get(&matched.part) == next.get(&matched.part)
                }
                _ => false,
            };
            if archived_replay
                || current.fields.get("reviewPartVerdicts") == part_fields.get("reviewPartVerdicts")
            {
                project_guard.release()?;
                return Ok(RecordOutcome {
                    recorded: None,
                    task: wire(&current),
                    warnings: Vec::new(),
                    patch_return: PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
                });
            }
            for field in ["reviewExportReask", "reviewExportAttempts"] {
                if let Some(JsonValue::Object(entries)) = part_fields.get_mut(field) {
                    entries.remove(&matched.part);
                }
            }
            if let Some(JsonValue::Array(sets)) = part_fields.get_mut("reviewExhaustedSets") {
                let key = text(&format!("{}:{}", state.revision, matched.part));
                sets.retain(|value| value != &key);
            }
        }
        // A runner finishing a partial review must retain the original
        // channel of each verdict, including one entered on the host.
        if let Some(JsonValue::Object(verdicts)) = part_fields.get("reviewPartVerdicts") {
            entry_source = if verdicts
                .values()
                .filter_map(fields)
                .any(|part| string(part, "entrySource") == Some("host"))
            {
                "host"
            } else {
                "parts"
            };
        }
        let Some(updated_state) = crate::review::parts::parts_state(&part_fields) else {
            return Err(CheckError::refused(
                &part_fields,
                request_error("review_parts_invalid", "stored review parts are invalid"),
            ));
        };
        if let Some(outcome) =
            evidence::replay(store, &current, &part_fields, state.revision, &oid)?
        {
            return Ok(outcome);
        }
        let pending = crate::review::parts::pending_parts(&updated_state);
        if !pending.is_empty()
            && current.fields.get("reviewPartVerdicts") == part_fields.get("reviewPartVerdicts")
            && !matches!(part_fields.get("reviewPartVerdicts"), Some(JsonValue::Object(entries)) if entries.values().any(|entry| matches!(entry, JsonValue::Object(f) if !f.contains_key("repairEvidence"))))
        {
            return Ok(RecordOutcome {
                recorded: None,
                task: wire(&current),
                warnings: Vec::new(),
                patch_return: PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
            });
        }
        let had_part = matches!(current.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(entries)) if entries.contains_key(&matched.part))
            || (crate::review::parts::export_reask(&current.fields, &matched.part)
                && matches!(current.fields.get("reviewPreviousPartVerdicts"), Some(JsonValue::Object(entries)) if matches!(entries.get(&matched.part), Some(JsonValue::Object(entry)) if string(entry, "request") == Some(message.id.as_str()) && string(entry, "reviewer") == Some(request.reviewer_agent_id.as_str()))));
        let changed =
            current.fields.get("reviewPartVerdicts") != part_fields.get("reviewPartVerdicts");
        if !had_part || changed {
            let copy_oid = crate::review_copy::binding::reviewed_oid_for_copy(
                store,
                &current,
                matched.copy.as_ref().ok_or_else(|| {
                    CheckError::refused(
                        &current,
                        request_error("review_copy_missing", "Missing part copy"),
                    )
                })?,
                &reviewer.id,
                state.revision,
                &message.id,
            )?
            .ok_or_else(|| {
                CheckError::refused(
                    &current,
                    request_error("review_copy_missing", "Unverified part copy"),
                )
            })?;
            if copy_oid != oid {
                return Err(CheckError::refused(
                    &copy_oid,
                    crate::review_assign::drift(state.revision),
                ));
            }
        }
        if unsigned(&current.fields, "reviewPartsSuperseded") == Some(state.revision) {
            return Err(CheckError::refused(
                &state.revision,
                crate::review_assign::drift(state.revision),
            ));
        }
        match live_worker_tip(recorder, &author, &current)?.as_deref() {
            Some(live_oid) if live_oid == oid => {}
            Some(live_oid) => {
                return Err(CheckError::refused(
                    live_oid,
                    crate::review_assign::drift(state.revision),
                ));
            }
            None => {
                return Err(CheckError::Machine(err_with_reason(
                    ErrorCode::IoError,
                    "worker live tip could not be read",
                    "review_live_tip_unreadable",
                )));
            }
        }
        if !had_part || changed {
            if changed
                && let Some(JsonValue::Object(attempts)) =
                    part_fields.get_mut("reviewExportAttempts")
            {
                attempts.remove(&matched.part);
            }
            let read_only = request.read_only_review.unwrap_or(
                request.verdict == Verdict::Pass
                    && request.checks.as_ref().is_none_or(Vec::is_empty),
            );
            let export = if request.verdict == Verdict::Pass && !read_only && !counted_as_pass {
                super::super::repair::export_copy(recorder, &current, matched.copy.as_ref())?
            } else {
                super::super::repair::Export::NoCopy
            };
            let mut repair = JsonValue::Object(Fields::new());
            super::super::repair::apply(
                &mut repair,
                &mut None,
                &export,
                &request.verdict,
                read_only,
            );
            if let JsonValue::Object(evidence) = &mut repair
                && let Some(JsonValue::Object(saved)) = evidence.get_mut("repair")
            {
                saved.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "diff" | "diffSha256" | crate::review_assign::instruction_files::POLICY
                    )
                });
            }
            let missing = matches!(export, super::super::repair::Export::Infrastructure(_))
                || (request.verdict == Verdict::Pass
                    && !read_only
                    && !counted_as_pass
                    && matches!(export, super::super::repair::Export::NoCopy));
            if missing {
                export_failed(
                    &mut part_fields,
                    &matched.part,
                    matches!(export, super::super::repair::Export::NoCopy),
                );
            }
            if !missing
                && let Some(JsonValue::Object(attempts)) =
                    part_fields.get_mut("reviewExportAttempts")
            {
                attempts.remove(&matched.part);
            }
            if !missing
                && let Some(JsonValue::Object(verdicts)) = part_fields.get_mut("reviewPartVerdicts")
                && let Some(JsonValue::Object(entry)) = verdicts.get_mut(&matched.part)
            {
                entry.insert("repairEvidence".into(), repair);
            }
        }
        set_oid = Some(oid.clone());
        if !had_part || changed {
            for part in &state.parts {
                if request.verdict != Verdict::Fail && part.part != matched.part {
                    let _ = retry_part_export(recorder, &current, &mut part_fields, part)?;
                }
            }
            let mut pending_task = current.clone();
            pending_task.fields = part_fields;
            let stamped = task_timestamp(delivery.clock.now())?;
            pending_task.fields.insert("updatedAt".into(), stamped);
            let audit = obligation(
                &request.actor,
                "review.part_recorded",
                project,
                &current.id,
                &format!(
                    "{}:{}:{}",
                    message.id.as_str(),
                    matched.part,
                    super::stable_id(
                        "part",
                        &format!(
                            "{:?}:{:?}",
                            pending_task.fields.get("reviewPartVerdicts"),
                            pending_task.fields.get("reviewExportAttempts")
                        )
                    )
                ),
                [
                    ("part".into(), text(&matched.part)),
                    ("verdict".into(), text(part_verdict)),
                    (
                        "pending".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            pending.len() as u64,
                        )),
                    ),
                ]
                .into(),
            )?;
            let mut changes = vec![replace(pending_task.clone())];
            if matches!(
                string(&message.fields, "delivery_state"),
                Some("QUEUED" | "ROUTED" | "INJECTED")
            ) {
                let mut acknowledged = message.clone();
                acknowledged
                    .fields
                    .insert("delivery_state".into(), text("ACKNOWLEDGED"));
                acknowledged
                    .fields
                    .insert("outcome".into(), text("review_recorded"));
                changes.push(AuditedChange::Replace {
                    collection: "messages".into(),
                    record: acknowledged,
                });
            }
            wefton_messages::request::commit_request(
                store,
                &project_guard,
                &message,
                wefton_contracts::request::Event::Answered,
                wefton_state_ports::stall_zero_results::epoch_ms(delivery.clock.now()),
                &mut changes,
            )?;
            store.commit_audited_at_head(&changes, &[audit])?;
            let latest = task(store, project, &current.id)?;
            project_guard.release()?;
            return Ok(RecordOutcome {
                recorded: None,
                task: wire(&latest),
                warnings: Vec::new(),
                patch_return: PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
            });
        }
        // Missing repair evidence is work, not part of the signed verdict. Retry
        // it from the original review copy whenever settlement is driven again.
        let mut unavailable = false;
        if crate::review::parts::aggregate_verdict(&updated_state).as_deref() != Some("FAIL") {
            for part in &state.parts {
                if !retry_part_export(recorder, &current, &mut part_fields, part)? {
                    unavailable = true;
                }
            }
        }
        if !pending.is_empty() || unavailable {
            // Nothing new is known: writing it again would reuse the audit key.
            if part_fields == current.fields {
                project_guard.release()?;
                return Ok(RecordOutcome {
                    recorded: None,
                    task: wire(&current),
                    warnings: Vec::new(),
                    patch_return: PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
                });
            }
            let mut pending_task = current.clone();
            pending_task.fields = part_fields;
            pending_task
                .fields
                .insert("updatedAt".into(), task_timestamp(delivery.clock.now())?);
            let audit = obligation(
                &request.actor,
                "review.part_repair_exported",
                project,
                &current.id,
                &format!(
                    "{}:{}",
                    message.id.as_str(),
                    super::stable_id(
                        "part",
                        &format!(
                            "{:?}:{:?}",
                            pending_task.fields.get("reviewPartVerdicts"),
                            pending_task.fields.get("reviewExportAttempts")
                        )
                    )
                ),
                [("part".into(), text(&matched.part))].into(),
            )?;
            store.commit_audited_at_head(&[replace(pending_task)], &[audit])?;
            let latest = task(store, project, &current.id)?;
            project_guard.release()?;
            return Ok(RecordOutcome {
                recorded: None,
                task: wire(&latest),
                warnings: Vec::new(),
                patch_return: PatchReturnOutcome::NoDiff(PatchSkip::Unchanged),
            });
        }
        current.fields = part_fields;
        finishing_copy = matched.copy;
        let aggregated = crate::review::parts::aggregate_verdict(&updated_state)
            .unwrap_or_else(|| part_verdict.to_owned());
        let mut consolidated = crate::review::parts::consolidated_summary(&updated_state);
        let mut aggregated_request = request.clone();
        aggregated_request.verdict = if aggregated == "PASS" {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
        crate::review::parts_evidence::combine(
            &current.fields,
            &updated_state,
            &oid,
            &mut aggregated_request,
        )?;
        if aggregated_request.verdict == Verdict::Pass {
            match super::super::repair::aggregate(recorder, &author, &current, &oid) {
                Ok(export) => aggregated_export = Some(export),
                Err(reason)
                    if reason.contains(" conflicts with ")
                        || reason.contains("have repairs that do not apply") =>
                {
                    // Taken repairs changed the trees; their failed join has no approval.
                    aggregated_request.verdict = Verdict::Fail;
                    consolidated.push_str(&format!("\nRepair conflict / 修補衝突: {reason}. Resolve the repairs, report the joined commit, then have one reviewer review that exact tip. / 請整合修補並回報合併提交，再由一位審查者審查該提交。"));
                    aggregated_export = Some(super::super::repair::Export::NoCopy);
                }
                Err(reason) => {
                    return Err(CheckError::Machine(err_with_reason(
                        ErrorCode::IoError,
                        &format!("could not assemble part repairs: {reason}"),
                        "review_parts_repair_unavailable",
                    )));
                }
            }
        } else {
            aggregated_export = Some(super::super::repair::Export::NoCopy);
        }
        aggregated_request.summary = Some(consolidated);
        aggregated_override = Some(aggregated_request);
    }
    let request = aggregated_override.as_ref().unwrap_or(request);
    let body = fields(&message.fields["body"]).expect("validated request body");
    let request_id = message.id.as_str();
    let signer = request.actor.as_str();
    let settings = policy(recorder._state.as_ref(), project)?;
    let policy = PolicyReview::new(delivery.models.as_ref(), &settings)?.with_work(
        store,
        &author,
        &current.id,
    )?;
    let warning = policy.warning(&author, &reviewer);
    let warnings = warning.clone().into_iter().collect();
    let round = unsigned(&current.fields, "reworkRound")
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let max_rounds = crate::review::loop_sync::effective_max_rounds(
        recorder._state.as_ref(),
        project,
        &current,
    )?;
    let checks = request.checks.clone().unwrap_or_default();
    let verdict = request.verdict.clone();
    let read_only = advisory
        || request
            .read_only_review
            .unwrap_or(verdict == Verdict::Pass && checks.is_empty());
    let artifact = body
        .get("artifact")
        .cloned()
        .filter(|artifact| *artifact != JsonValue::Null);
    let review_id = stable_id("review", request_id);
    // One way to count the rounds: the round now being decided, from the
    // stored task and loop. A reopening FAIL starts a fresh cycle and is
    // limited only at limit 0; otherwise the stale flag sticks. Read-only,
    // so computing it for a PASS verdict too is harmless.
    let decision = crate::review::rework_round::ReworkRound::for_fail(
        store,
        &request.task_id,
        crate::review::rework_round::Failure::Review {
            review_id: &review_id,
        },
        max_rounds,
    )?;
    let mut review = StoredReview {
        id: review_id.clone(),
        reviewer_agent_id: reviewer.id.clone(),
        verdict: verdict.clone(),
        summary: request.summary.clone(),
        artifact,
        report_revision: unsigned(body, "reportRevision").unwrap_or(1),
        at: delivery.clock.now(),
        checks,
        read_only_review: read_only,
    };
    let copy_value = finishing_copy
        .as_ref()
        .or_else(|| current.fields.get("reviewCopy"))
        .filter(|value| **value != JsonValue::Null)
        .cloned();
    let parsed_copy = copy_value
        .as_ref()
        .map(crate::review_copy::binding::parse_stored_copy);
    let malformed_copy = parsed_copy.as_ref().is_some_and(|copy| match copy {
        Ok(copy) => copy.reviewer_agent_id.is_empty(),
        Err(_) => true,
    });
    let owns_copy = malformed_copy
        || parsed_copy.as_ref().is_some_and(|copy| {
            copy.as_ref()
                .is_ok_and(|copy| copy.reviewer_agent_id == request.reviewer_agent_id)
        });
    let patch;
    let replayed = check_replay(
        &review,
        any_counted_as_pass && verdict == Verdict::Pass,
        |collection, id| {
            let mut stored = store.get(collection, id)?;
            if let Some(row) = &mut stored
                && row.fields.get("resolutionDigest") == current.fields.get("resolutionDigest")
            {
                row.fields.remove("resolutionDigest");
            }
            Ok(stored)
        },
    )?;
    if replayed {
        let existing = store.get("quality-events", &review_id)?.ok_or_else(|| {
            err_with_reason(
                ErrorCode::IntegrityFailure,
                "stored review event is missing",
                "review_event_missing",
            )
        })?;
        let encoded = JsonValue::Array(
            request
                .findings
                .iter()
                .map(crate::review::ledger::encode_finding)
                .collect(),
        );
        if existing.fields.get("findings") != Some(&encoded) {
            let mut linked = request.findings.clone();
            if linked.iter().any(|finding| !finding.rule_id.is_empty()) {
                return Err(CheckError::refused(
                    &existing,
                    err_with_reason(
                        ErrorCode::Conflict,
                        "review findings conflict",
                        "review_findings_conflict",
                    ),
                ));
            }
            let changes = crate::review::feedback::finding_rule_changes(
                &mut linked,
                project,
                &[],
                string(&existing.fields, "event_id"),
                store,
            )?;
            if changes
                .iter()
                .any(|change| matches!(change, AuditedChange::Insert { .. }))
            {
                return Err(err_with_reason(
                    ErrorCode::IntegrityFailure,
                    "review feedback rule is missing",
                    "review_feedback_missing",
                )
                .into());
            }
            let linked = JsonValue::Array(
                linked
                    .iter()
                    .map(crate::review::ledger::encode_finding)
                    .collect(),
            );
            if existing.fields.get("findings") != Some(&linked) {
                return Err(CheckError::refused(
                    &linked,
                    err_with_reason(
                        ErrorCode::Conflict,
                        "review findings conflict",
                        "review_findings_conflict",
                    ),
                ));
            }
        }
    }
    let reviewed_oid = if set_oid.is_some() {
        set_oid.clone()
    } else if replayed {
        store
            .get(REVIEW_RECORDS_COLLECTION, &review_id)?
            .and_then(|row| string(&row.fields, "reviewedOid").map(str::to_owned))
    } else {
        crate::review_copy::binding::reviewed_oid(
            store,
            &current,
            &reviewer.id,
            review.report_revision,
            request_id,
        )?
    };
    if let Some(tip) = string(&current.fields, "tip").filter(|tip| !tip.is_empty()) {
        let tip = reviewed_oid.as_deref().unwrap_or(tip);
        for finding in &request.findings {
            for (_, _, sha) in &finding.provenance {
                if sha.len() < 7
                    || !sha.bytes().all(|b| b.is_ascii_hexdigit())
                    || !tip.starts_with(sha)
                {
                    return Err(CheckError::refused(
                        sha,
                        err_with_reason(
                            ErrorCode::InvalidInput,
                            "invalid review findings",
                            "review_findings_invalid",
                        ),
                    ));
                }
            }
        }
    }
    let live_tip = if advisory {
        reviewed_oid.clone()
    } else if set_oid.is_some() {
        set_oid
    } else {
        live_worker_tip(recorder, &author, &current).unwrap_or_default()
    };
    if replayed {
        patch = current.fields.get("reviews").and_then(|value| match value {
            JsonValue::Array(reviews) => reviews
                .iter()
                .filter_map(fields)
                .find(|entry| string(entry, "id") == Some(review_id.as_str()))
                .and_then(super::super::repair::replayed),
            _ => None,
        });
    } else {
        require_report(&current)?;
        let overridden =
            current.fields.get("reviewDiversityOverride") == Some(&JsonValue::Bool(true));
        let authors = crate::review_assign::lifecycle::authors(store, &author, &current)?;
        let independence = policy
            .independence_with_override(
                policy.closest_author(&authors, &reviewer),
                &reviewer,
                overridden,
                Some(RefusalContext {
                    task_id: &request.task_id,
                    project,
                }),
            )?
            .0
            .as_str();
        current
            .fields
            .insert("independence".into(), text(independence));
        if copy_value.is_none() {
            return Err(CheckError::refused(
                &current,
                request_error(
                    "review_copy_missing",
                    "the assigned review copy is unavailable",
                ),
            ));
        }
        round.checked_add(1).ok_or_else(|| {
            CheckError::refused(
                &round,
                request_error("review_round_invalid", "review round is out of range"),
            )
        })?;
        let next_round = decision.global();
        let limited = decision.is_limited();
        if !advisory && resolution.is_none() && !scoped && verdict == Verdict::Fail {
            current
                .fields
                .insert("lastReworkReviewId".into(), text(&review_id));
            // The decided round and base, for replays: a replay resends
            // exactly what was decided here, never counted anew. The seat
            // that held the task, for the swap retry: the seat move and its
            // marker commit together, so a moved seat without a marker
            // completes instead of swapping again.
            current
                .fields
                .insert("lastReworkRound".into(), number(u64::from(next_round)));
            current.fields.insert(
                "lastReworkBase".into(),
                number(u64::from(decision.cycle_base())),
            );
            current
                .fields
                .insert("lastReworkSeat".into(), text(&author.id));
            current.fields.insert(
                "lastReworkFindings".into(),
                text(request.summary.as_deref().unwrap_or("")),
            );
            current.fields.insert(
                "lastReworkReviewer".into(),
                JsonValue::Object(
                    [
                        ("agentId".into(), text(&reviewer.id)),
                        ("name".into(), nullable(string(&reviewer.fields, "name"))),
                    ]
                    .into(),
                ),
            );
            current
                .fields
                .insert("reworkLimitReached".into(), JsonValue::Bool(limited));
            // Every review FAIL advances the
            // ticket FAIL count the dispatcher ladder routes on, and names
            // the worker who must resume (1st), be replaced (2nd), or
            // yield the ticket to the leader (3rd). Legacy tickets without
            // tierFailCount derive the previous count from reworkRound.
            let previous_fails = unsigned(&current.fields, "tierFailCount")
                .unwrap_or(u64::from(round))
                .min(u64::from(u32::MAX));
            current.fields.insert(
                "tierFailCount".into(),
                number(previous_fails.saturating_add(1).min(u64::from(u32::MAX))),
            );
            current
                .fields
                .insert("tierLastWorker".into(), text(&author.id));
            if !limited {
                wefton_contracts::review_wait::end_review_wait(&mut current.fields);
                // A retired worker keeps its finished report: the verdict
                // above is final for this round, but the task is not
                // reopened for a seat that cannot receive the rework. It
                // stays REPORTED until the leader hands the rework to a
                // live worker; the decision pointers above keep replays
                // and the seal check on this same round.
                if string(&author.fields, "status") != Some("RETIRED") {
                    current.fields.insert("state".into(), text("IN_PROGRESS"));
                    current
                        .fields
                        .insert("reworkRound".into(), number(u64::from(next_round)));
                }
            }
        }
        // What a reviewer changed in the copy beside a FAIL is no repair.
        let export = if let Some(export) = aggregated_export.take() {
            export
        } else if malformed_copy {
            super::super::repair::malformed_copy()
        } else if read_only || !owns_copy || counted_as_pass || aggregated_override.is_some() {
            super::super::repair::Export::NoCopy
        } else {
            super::super::repair::export_copy(recorder, &current, copy_value.as_ref())?
        };
        if (scoped || resolution.is_some() || crate::review_assign::join_scoped(&current.fields))
            && verdict == Verdict::Pass
            && matches!(&export, super::super::repair::Export::Repair(_))
        {
            return Err(CheckError::refused(&current, unsupported_repair_scope()));
        }
        let mut stale = match live_tip.as_deref() {
            Some(tip) => {
                wefton_feature_ports::review_freshness::observe(&mut current, signer, tip)?
            }
            None => Vec::new(),
        };
        let mut reviews = match current.fields.remove("reviews") {
            Some(JsonValue::Array(items)) => items,
            _ => Vec::new(),
        };
        reviews.retain(|item| {
            fields(item).and_then(|item| string(item, "reviewerAgentId"))
                != Some(reviewer.id.as_str())
        });
        let at = task_timestamp(review.at)?;
        current.fields.insert("updatedAt".into(), at.clone());
        let mut review_entry = encode_stored_review(&review);
        review_entry.insert(
            "countedAsPass".into(),
            JsonValue::Bool(any_counted_as_pass && verdict == Verdict::Pass),
        );
        review_entry.insert("id".into(), text(&review_id));
        review_entry.insert("entrySource".into(), text(entry_source));
        review_entry.insert("independence".into(), text(independence));
        review_entry.insert("at".into(), at);
        review_entry.insert("reviewerAgentId".into(), text(&reviewer.id));
        review_entry.insert("reportRevision".into(), number(review.report_revision));
        review_entry.insert("readOnlyReview".into(), JsonValue::Bool(read_only));
        review_entry.insert("reviewedOid".into(), nullable(reviewed_oid.as_deref()));
        evidence.stamp(&mut review_entry);
        if aggregated_override.is_some()
            && let Some(parts) = current.fields.get("reviewPartVerdicts")
        {
            review_entry.insert("partEvidence".into(), parts.clone());
        }
        if let Some(d) = current.fields.get("resolutionDigest") {
            review_entry.insert("resolutionDigest".into(), d.clone());
        }
        let mut review_json = JsonValue::Object(review_entry);
        let mut artifact_binding = review.artifact.clone();
        super::super::repair::apply(
            &mut review_json,
            &mut artifact_binding,
            &export,
            &verdict,
            read_only,
        );
        if verdict == Verdict::Pass && matches!(&export, super::super::repair::Export::Repair(_)) {
            use wefton_feature_ports::review_freshness::{REPAIR_PENDING, REPAIR_WORKER};
            // Every repair must be published and rechecked. The mod decides
            // whether a worker answer is needed after those steps.
            current
                .fields
                .insert(REPAIR_PENDING.into(), text(&review_id));
            current
                .fields
                .insert(REPAIR_WORKER.into(), text(&author.id));
        }
        review.artifact = artifact_binding;
        patch = fields(&review_json).and_then(super::super::repair::replayed);
        reviews.push(review_json.clone());
        crate::review_assign::converge::remember(&mut current.fields, &review_id);
        current
            .fields
            .insert("reviews".into(), JsonValue::Array(reviews));
        let mut signed = SignedReview {
            review: review.clone(),
            project_id: project.into(),
            batch: None,
            task_id: Some(current.id.clone()),
            request_id: Some(request_id.into()),
            artifact_id: review
                .artifact
                .as_ref()
                .and_then(fields)
                .and_then(|artifact| string(artifact, "id"))
                .unwrap_or(request_id)
                .into(),
            loop_id: None,
            loop_kind: None,
            round,
            purpose: if advisory {
                ReviewPurpose::Evaluation
            } else {
                ReviewPurpose::Production
            },
            author: snapshot(&policy, &author),
            reviewer: snapshot(&policy, &reviewer),
            findings: request.findings.clone(),
            brief_had_acceptance_tests: AcceptanceTests::Unknown,
            diff_lines: None,
            diff_lines_reason: Some("diff_size_unavailable".into()),
            touched_file_count: None,
            snapshot_file_count: None,
            grader: Grader::Model,
            transcript_refs: Vec::new(),
            evidence_refs: vec![request_id.into()],
            audit_of: string(
                &current.fields,
                if advisory {
                    "sampleReview"
                } else {
                    "reviewAuditOf"
                },
            )
            .map(str::to_owned),
            author_alias: crate::review::run_ledger::sealed_alias(store, request_id)?,
        };
        let event_id = crate::review::ledger::verdict_event_id(&signed);
        let feedback_changes = if advisory {
            Vec::new()
        } else {
            crate::review::feedback::finding_rule_changes(
                &mut signed.findings,
                project,
                &[],
                Some(&event_id),
                store,
            )?
        };
        let [mut review_change, mut quality_change] = verdict_changes(
            &signed,
            independence,
            Some(&current.fields),
            selection(&author, "model").as_deref(),
        )?;
        // Chain the verdict in the same audited batch: the event row carries
        // its written hash, and the chain entry plus head commit atomically
        // with it, so a later deletion or edit is detectable from the first
        // row on.
        let chain_task = signed.task_id.clone().unwrap_or_else(|| current.id.clone());
        let mut chain_changes = Vec::new();
        if let AuditedChange::Insert { record, .. } = &mut quality_change {
            chain_changes.extend(crate::review::optimizer_stats::record(
                store, project, record,
            )?);
            let body_hash = crate::review::run_ledger::chain_body_hash(&record.fields)?;
            record
                .fields
                .insert("ledgerBodyHash".into(), text(&body_hash));
            let (links, _, _) = wefton_state_ports::store::ledger_chain::chain_changes(
                store,
                &chain_task,
                &[wefton_state_ports::store::ledger_chain::ChainLink {
                    kind: crate::review::run_ledger::KIND_VERDICT,
                    source_collection: "quality-events",
                    source_id: &signed.review.id,
                    body_hash: &body_hash,
                }],
            )?;
            chain_changes.extend(links);
        }
        if let (AuditedChange::Insert { record, .. }, JsonValue::Object(entry)) =
            (&mut review_change, &review_json)
        {
            evidence.stamp(&mut record.fields);
            for key in [
                "outcome",
                "repair",
                "repairRefused",
                "repairError",
                "patchSkip",
                "artifact",
                "reviewedOid",
                "partEvidence",
                "entrySource",
                "resolutionDigest",
                "countedAsPass",
            ] {
                if let Some(value) = entry.get(key) {
                    record.fields.insert(key.into(), value.clone());
                }
            }
        }
        if let Some(tip) = live_tip.as_deref() {
            stale.extend(wefton_feature_ports::review_freshness::observe(
                &mut current,
                signer,
                tip,
            )?);
        }
        let terminal = evidence::reject_resolution(
            store,
            &mut current,
            resolution.as_deref(),
            &verdict,
            reviewed_oid.as_deref(),
        )?;
        if scoped {
            let target = current
                .fields
                .get("restack")
                .and_then(fields)
                .and_then(|r| string(r, "target"))
                .ok_or_else(|| {
                    CheckError::refused(
                        &current,
                        request_error("review_scope_incomplete", "Missing restack target"),
                    )
                })?
                .to_owned();
            let pass = verdict == Verdict::Pass;
            current
                .fields
                .insert("restackScope".into(), JsonValue::Null);
            if pass {
                current.fields.insert("assignedBase".into(), text(&target));
            } else {
                wefton_contracts::review_wait::end_review_wait(&mut current.fields);
                current.fields.insert("state".into(), text("IN_PROGRESS"));
            }
            if let Some(JsonValue::Object(restack)) = current.fields.get_mut("restack") {
                restack.insert(
                    "state".into(),
                    text(if pass { "settled" } else { "pending" }),
                );
            }
        }
        if !scoped {
            // A reported join has no stored scope (its packet is derived
            // from the three ids): a PASS settles it like a scoped one,
            // a FAIL sends it back to pending for another join.
            let reported_join = matches!(
                current.fields.get("restack"),
                Some(JsonValue::Object(restack))
                    if string(restack, "kind") == Some("join")
                        && string(restack, "state") == Some("reported")
            );
            if reported_join {
                if verdict == Verdict::Pass {
                    let asked = current
                        .fields
                        .get("restack")
                        .and_then(fields)
                        .and_then(|restack| string(restack, "target"))
                        .unwrap_or_default()
                        .to_owned();
                    // Resolve the actual second parent by id. A displayed
                    // excerpt can be withheld or out of date.
                    let base = string(&current.fields, "tip")
                        .and_then(|tip| {
                            let git = recorder._copies._git.as_deref()?;
                            let cwd =
                                crate::review_assign::lifecycle::worker_worktree(&author.fields)?;
                            crate::review_assign::instruction_files::join_p2(
                                git,
                                cwd,
                                tip,
                                &recorder._copies.seat_repo(cwd),
                            )
                        })
                        .unwrap_or(asked);
                    if !base.is_empty() {
                        current.fields.insert("assignedBase".into(), text(&base));
                    }
                } else {
                    wefton_contracts::review_wait::end_review_wait(&mut current.fields);
                    current.fields.insert("state".into(), text("IN_PROGRESS"));
                }
                if let Some(JsonValue::Object(restack)) = current.fields.get_mut("restack") {
                    restack.insert(
                        "state".into(),
                        text(if verdict == Verdict::Pass {
                            "settled"
                        } else {
                            "pending"
                        }),
                    );
                }
            }
        }
        if advisory {
            current.fields.insert("state".into(), text("DONE"));
            wefton_contracts::review_wait::end_review_wait(&mut current.fields);
        }
        let mut changes = Vec::new();
        use crate::review_assign::second_look;
        use wefton_review_rules::second_look::{Comparison, compare};
        if advisory {
            changes.extend(second_look::release(store, &current, &reviewer.id)?);
        } else if verdict == Verdict::Pass
            && let Some(invite) = second_look::invite(
                recorder._state.as_ref(),
                project,
                &current,
                &review_id,
                review.at,
            )?
        {
            if let AuditedChange::Insert { record, .. } = &mut review_change {
                record.fields.insert(
                    "reviewerModel".into(),
                    nullable(selection(&reviewer, "model").as_deref()),
                );
            }
            changes.push(invite);
        }
        if advisory && compare(verdict == Verdict::Pass) == Comparison::Missed {
            let notice = Disagreement {
                id: &review_id,
                reviewer: &reviewer.id,
                at: review.at,
                summary: request.summary.as_deref().unwrap_or_default(),
                findings: &request.findings,
            };
            // The inbox retains every page in the verdict transaction.
            changes.push(notice.enqueue(store, project, &current)?);
        }
        if verdict == Verdict::Pass {
            changes.extend(crate::integration_queue::admission(
                store, project, &current,
            )?);
        } else if scoped
            && let Some(row) = store.get(crate::integration_queue::QUEUE, &current.id)?
        {
            changes.push(AuditedChange::Delete {
                collection: crate::integration_queue::QUEUE.into(),
                id: current.id.clone(),
                version: row.version,
            });
        }
        // Keep only the IDs needed to resume this repair. The task remains
        // authoritative even if a return or a new report races the sweep.
        if string(
            &current.fields,
            wefton_feature_ports::review_freshness::REPAIR_PENDING,
        ) == Some(&review_id)
        {
            changes.push(AuditedChange::Insert {
                collection: wefton_feature_ports::review_freshness::OPEN_REPAIRS.into(),
                record: wefton_state_ports::store::InsertRecord {
                    id: review_id.clone(),
                    fields: [("task".into(), text(&current.id))].into(),
                },
            });
        }
        let mut saved = current.clone();
        saved
            .fields
            .remove(wefton_feature_ports::review_intake_failure::FIELD);
        if owns_copy {
            saved.fields.insert("reviewCopy".into(), JsonValue::Null);
        }
        changes.extend([replace(saved), review_change, quality_change]);
        changes.extend(chain_changes);
        changes.extend(terminal);
        changes.extend(feedback_changes);
        if !advisory
            && cfg!(feature = "stall-zero-c")
            && !wefton_feature_ports::review_freshness::repair_confirmation_pending(&current.fields)
        {
            use wefton_contracts::stall_zero::{ResultDisposition, ResultKind};
            use wefton_state_ports::stall_zero::{CONSUMPTION, insert};
            use wefton_state_ports::stall_zero_results::{
                ResultSettlement, pending_result, stage_disposition,
            };
            let id = format!("verdict:{review_id}");
            let pending = pending_result(
                project,
                &current.id,
                id.clone(),
                review.report_revision,
                ResultKind::Verdict,
                review.at,
            );
            changes.push(insert(CONSUMPTION, &id, &pending)?);
            if verdict == Verdict::Fail
                && !limited
                && let Some(id) = string(&current.fields, "stallReportResult")
            {
                changes.extend(stage_disposition(
                    store,
                    ResultSettlement {
                        project,
                        task: &current.id,
                        revision: review.report_revision,
                        id,
                        actor: signer,
                        at: review.at,
                        disposition: ResultDisposition::Reworked,
                    },
                )?);
            }
        }
        if matches!(
            string(&message.fields, "delivery_state"),
            Some("QUEUED" | "ROUTED" | "INJECTED")
        ) {
            let mut acknowledged = message.clone();
            acknowledged
                .fields
                .insert("delivery_state".into(), text("ACKNOWLEDGED"));
            acknowledged
                .fields
                .insert("outcome".into(), text("review_recorded"));
            changes.push(AuditedChange::Replace {
                collection: "messages".into(),
                record: acknowledged,
            });
        }
        let data: Fields = [
            ("entrySource".into(), text(entry_source)),
            ("reviewId".into(), text(&review_id)),
            ("reviewerAgentId".into(), text(&reviewer.id)),
            ("independence".into(), text(independence)),
            ("reportRevision".into(), number(review.report_revision)),
            ("requestMessageId".into(), text(request_id)),
            ("artifactId".into(), text(&signed.artifact_id)),
            (
                "verdict".into(),
                text(if verdict == Verdict::Pass {
                    "PASS"
                } else {
                    "FAIL"
                }),
            ),
            ("readOnlyReview".into(), JsonValue::Bool(read_only)),
        ]
        .into();
        let mut audits = vec![obligation(
            signer,
            "task.review",
            project,
            &current.id,
            &review_id,
            data.clone(),
        )?];
        if let Some(warning) = &warning {
            let mut data = data.clone();
            data.insert("warning".into(), text(warning_name(warning)));
            audits.push(obligation(
                signer,
                "review.effort_warning",
                project,
                &current.id,
                &review_id,
                data,
            )?);
        }
        if verdict == Verdict::Fail && limited {
            audits.push(obligation(
                signer,
                "review.rework.limit_reached",
                project,
                &current.id,
                &review_id,
                data,
            )?);
        }
        wefton_messages::request::commit_request(
            store,
            &project_guard,
            &message,
            wefton_contracts::request::Event::Answered,
            wefton_state_ports::stall_zero_results::epoch_ms(delivery.clock.now()),
            &mut changes,
        )?;
        audits.extend(stale);
        let mut last_chain = None;
        let mut wrote = false;
        for _ in 0..wefton_state_ports::store::ledger_chain::CHAIN_WRITE_TRIES {
            match store.commit_audited_at_head(&changes, &audits) {
                Ok(_) => {
                    wrote = true;
                    break;
                }
                Err(error) if wefton_state_ports::store::ledger_chain::chain_contended(&error) => {
                    last_chain = Some(error);
                    changes.retain(|change| match change {
                        AuditedChange::Insert { collection, .. }
                        | AuditedChange::Replace { collection, .. }
                        | AuditedChange::Delete { collection, .. } => {
                            collection
                                != wefton_state_ports::store::ledger_chain::LEDGER_CHAIN_COLLECTION
                        }
                        AuditedChange::Fence { .. } => true,
                    });
                    let body_hash = changes.iter().find_map(|change| match change {
                        AuditedChange::Insert { collection, record }
                            if collection == "quality-events" =>
                        {
                            match record.fields.get("ledgerBodyHash") {
                                Some(JsonValue::String(hash)) => Some(hash.clone()),
                                _ => None,
                            }
                        }
                        _ => None,
                    });
                    if let Some(body_hash) = body_hash {
                        let (links, _, _) = wefton_state_ports::store::ledger_chain::chain_changes(
                            store,
                            &chain_task,
                            &[wefton_state_ports::store::ledger_chain::ChainLink {
                                kind: crate::review::run_ledger::KIND_VERDICT,
                                source_collection: "quality-events",
                                source_id: &signed.review.id,
                                body_hash: &body_hash,
                            }],
                        )?;
                        changes.extend(links);
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        if !wrote {
            return Err(last_chain.expect("chain write tries").into());
        }
    }
    let removal_error = super::super::repair::cleanup_error(&current, &review_id);
    if !replayed || removal_error.is_some() {
        evidence::cleanup(
            store,
            recorder,
            &current,
            &review_id,
            owns_copy,
            aggregated_override.is_some(),
        );
    }
    let latest = task(store, project, &current.id)?;
    let removal_error =
        removal_error.or_else(|| super::super::repair::cleanup_error(&latest, &review_id));
    project_guard.release()?;
    let limited = latest.fields.get("reworkLimitReached") == Some(&JsonValue::Bool(true));
    // A replayed FAIL still sends when its dispatch is missing: the first
    // send may have failed after the verdict was recorded, so the retry
    // recovers that pending send on the verdict's idempotency key — but only
    // while the task still waits for that rework. A settled replay (the
    // rework was reported, handed over, or promoted) sends nothing. The send
    // itself dedups on that key, so a replay that already sent returns the
    // existing message.
    if !advisory
        && resolution.is_none()
        && !scoped
        && review.verdict == Verdict::Fail
        && !limited
        && !wefton_feature_ports::required_checks::at_return_limit(&latest.fields)
        && (!replayed || crate::review_assign::task_awaits_rework(&latest.fields, &review_id))
    {
        // A replay resends the ORIGINAL decision: the global and base stored
        // when the verdict was recorded. Deciding again from the advanced
        // counters yields a bogus round one past it, over the limit whenever
        // the original filled the budget (a swap replay would "resend" a
        // limit notice that was never owed). Rows without a stored decision
        // restart the loop at the record entry, so it is always here.
        let resend = if replayed {
            crate::review_assign::decided_rework_round(&latest.fields, &review_id, max_rounds)
                .ok_or_else(|| {
                    err_with_reason(
                        ErrorCode::IntegrityFailure,
                        "a replayed FAIL has no stored decision",
                        "rework_decision_missing",
                    )
                })?
        } else {
            decision.clone()
        };
        let dispatch = send_rework(recorder, &latest, &message, &author, &review, &resend)?;
        let asked = matches!(
            dispatch,
            crate::review::rework_round::ReworkDispatch::AskedWorker { .. }
                | crate::review::rework_round::ReworkDispatch::SwappedWorker { .. }
                | crate::review::rework_round::ReworkDispatch::WorkerGone
        );
        let capacity = matches!(
            dispatch,
            crate::review::rework_round::ReworkDispatch::ToldLeader {
                reason: crate::review::rework_round::LeaderTellReason::CapacityUnavailable,
                ..
            }
        );
        if !asked && !capacity {
            return Err(err_with_reason(
                ErrorCode::IntegrityFailure,
                "a rework below the limit must ask the worker",
                "rework_dispatch_mismatch",
            )
            .into());
        }
    }
    let stored_review = store
        .get(REVIEW_RECORDS_COLLECTION, &review_id)?
        .ok_or_else(|| {
            err_with_reason(
                ErrorCode::IntegrityFailure,
                "stored review is missing",
                "review_record_missing",
            )
        })?;
    let stored_event = store.get("quality-events", &review_id)?.ok_or_else(|| {
        err_with_reason(
            ErrorCode::IntegrityFailure,
            "stored review event is missing",
            "review_event_missing",
        )
    })?;
    let mut event_fields = stored_event.fields;
    if replayed {
        let metadata = crate::review::ledger::outcome::read(&event_fields, &review.verdict);
        event_fields.extend(metadata);
    }
    Ok(RecordOutcome {
        recorded: Some((
            JsonValue::Object(stored_review.fields),
            JsonValue::Object(event_fields),
        )),
        task: wire(&latest),
        warnings,
        patch_return: removal_error.map_or_else(
            || {
                patch.unwrap_or(PatchReturnOutcome::NoDiff(
                    if review.verdict == Verdict::Pass {
                        PatchSkip::Pass
                    } else {
                        PatchSkip::NoCopy
                    },
                ))
            },
            PatchReturnOutcome::Infrastructure,
        ),
    })
}

fn unsupported_repair_scope() -> WeftonError {
    request_error(
        "review_repair_scope",
        "This review is bound to an exact part or integration commit. Restore the copy and review that commit, or report a FAIL with findings. / 這次審查綁定特定分區或整合提交。請還原副本並審查該提交，或回報 FAIL 並附上審查意見。",
    )
}

struct Disagreement<'a> {
    id: &'a str,
    reviewer: &'a str,
    at: std::time::SystemTime,
    summary: &'a str,
    findings: &'a [crate::review::ledger::Finding],
}

impl Disagreement<'_> {
    fn enqueue(
        &self,
        store: &dyn StorePort,
        project: &str,
        current: &StoredRecord,
    ) -> Result<AuditedChange, WeftonError> {
        let original_id = string(&current.fields, "second_look_of")
            .filter(|id| !id.is_empty() && *id != current.id)
            .ok_or_else(|| {
                request_error(
                    "advisory_original_missing",
                    "Advisory review has no original task",
                )
            })?;
        let original = task(store, project, original_id)?;
        let first =
            crate::review_assign::second_look::original_reviewer(store, current, &original)?
                .ok_or_else(|| {
                    request_error("advisory_pass_missing", "The original PASS is unavailable")
                })?;
        let mut report = format!(
            "Independent review disagreement for task {} / 任務獨立審查結果不一致. PASS by {} / 初審通過. FAIL by {} / 複審未通過. Findings / 發現: {}",
            original_id.escape_debug(),
            first.escape_debug(),
            self.reviewer.escape_debug(),
            self.summary
                .chars()
                .take(768)
                .collect::<String>()
                .escape_debug(),
        );
        for finding in self.findings {
            if report.len() >= 3000 {
                break;
            }
            let text: String = finding.text.chars().take(256).collect();
            report.push_str(&format!(
                "; {} {}",
                finding.severity.escape_debug(),
                text.escape_debug()
            ));
        }
        if report.len() > 3200 {
            report.truncate(report.floor_char_boundary(3200));
            report.push('…');
        }
        if string(&original.fields, "state") == Some("REPORTED")
            && !original.fields.contains_key("integratedBatch")
            && string(&original.fields, "tip") == string(&current.fields, "tip")
            && wefton_feature_ports::review_freshness::selected_pass(&original.fields)
                .is_some_and(|p| string(p, "id") == string(&current.fields, "sampleReview"))
            && let Some(leader) =
                wefton_state_ports::leader_inbox::leader_of_record(store, project)?
                    .or_else(|| string(&current.fields, "reviewRequestSenderId").map(str::to_owned))
        {
            let command =
                wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
                    .arg(original_id)
                    .flag("project", project)
                    .flag("actor", format!("agent:{leader}"))
                    .flag("reason", "Independent review findings");
            report.push_str(&format!(
                "\nTo return before promotion / 若要在合併前退回: `{command}`"
            ));
        }
        wefton_state_ports::leader_inbox::enqueue(
            store,
            project,
            wefton_state_ports::leader_inbox::Notice {
                id: format!("advisory-review:{}", self.id),
                kind: "advisory_review_disagreement".into(),
                agent: self.reviewer.into(),
                text: report,
                at_ms: wefton_state_ports::stall_zero_results::epoch_ms(self.at),
            },
        )
    }
}
