use super::*;

pub(super) fn replay(
    store: &dyn StorePort,
    current: &StoredRecord,
    part_fields: &Fields,
    revision: u64,
    oid: &str,
) -> Result<Option<RecordOutcome>, WeftonError> {
    if let Some(JsonValue::Array(reviews)) = current.fields.get("reviews")
        && let Some(entry) = reviews.iter().filter_map(fields).find(|e| {
            unsigned(e, "reportRevision") == Some(revision)
                && e.get("partEvidence") == part_fields.get("reviewPartVerdicts")
                && (string(e, "reviewedOid") == Some(oid)
                    || (string(e, "repairCommit").is_some()
                        && string(e, "repairCommit") == string(e, "reviewedOid")))
        })
    {
        let id = string(entry, "id")
            .ok_or_else(|| request_error("review_event_missing", "Missing aggregate"))?;
        let get = |collection| {
            store
                .get(collection, id)?
                .ok_or_else(|| request_error("review_event_missing", "Missing aggregate"))
        };
        let stored = get(REVIEW_RECORDS_COLLECTION)?;
        let event = get("quality-events")?;
        if stored.fields.get("partEvidence") != entry.get("partEvidence") {
            return Err(request_error(
                "review_parts_conflict",
                "Conflicting aggregate",
            ));
        }
        return Ok(Some(RecordOutcome {
            recorded: Some((
                JsonValue::Object(stored.fields),
                JsonValue::Object(event.fields),
            )),
            task: wire(current),
            warnings: Vec::new(),
            patch_return: crate::review_record::repair::replayed(entry)
                .unwrap_or(PatchReturnOutcome::NoDiff(PatchSkip::Unchanged)),
        }));
    }
    Ok(None)
}

pub(super) fn reject_resolution(
    store: &dyn StorePort,
    current: &mut StoredRecord,
    resolution: Option<&str>,
    verdict: &Verdict,
    reviewed_oid: Option<&str>,
) -> Result<Option<AuditedChange>, WeftonError> {
    let mut terminal = None;
    if let Some(id) = resolution
        && *verdict == Verdict::Fail
    {
        let mut batch = store
            .get(crate::integration_queue::BATCHES, id)?
            .filter(|b| {
                string(&b.fields, "resolutionTask") == Some(&current.id)
                    && string(&b.fields, "state") == Some("reviewing")
                    && string(&b.fields, "stackedTip") == reviewed_oid
            })
            .ok_or_else(|| request_error("review_parts_conflict", "Invalid resolution binding"))?;
        batch.fields.insert("state".into(), text("superseded"));
        batch
            .fields
            .insert("holdReason".into(), text("resolution_rejected"));
        wefton_contracts::review_wait::end_review_wait(&mut current.fields);
        current.fields.insert("state".into(), text("CANCELLED"));
        terminal = Some(AuditedChange::Replace {
            collection: crate::integration_queue::BATCHES.into(),
            record: batch,
        });
    }
    Ok(terminal)
}

pub(super) fn check_scope(
    current: &StoredRecord,
    message: &StoredRecord,
    scoped: bool,
) -> Result<(), wefton_feature_ports::CheckError> {
    if let Some(scope) = current
        .fields
        .get("restackScope")
        .filter(|s| *s != &JsonValue::Null)
        && (!scoped
            || !matches!(message.fields.get("body"),Some(JsonValue::Object(body)) if body.get("restackScope")==Some(scope)))
    {
        return Err(wefton_feature_ports::CheckError::refused(
            current,
            request_error("review_scope_incomplete", "Restack scope changed"),
        ));
    }
    Ok(())
}

pub(super) fn check_part(
    current: &StoredRecord,
    message: &StoredRecord,
    part: &str,
) -> Result<(), wefton_feature_ports::CheckError> {
    let task = &current.fields;
    if wefton_feature_ports::review_freshness::coverage_complete(task)
        && let Some(entry) = task
            .get("reviewParts")
            .and_then(fields)
            .and_then(|p| p.get(part))
            .and_then(fields)
        && let Some(body) = message.fields.get("body").and_then(fields)
        && string(body, "reviewPart") == Some(part)
        && body.get("reviewOid") == task.get("reviewPartsOid")
        && body.get("reviewArea") == entry.get("area")
        && body.get("reviewFiles") == entry.get("files")
        && body.get("reviewRunId") == entry.get("runId")
        && body.get("reviewOverall") == entry.get("overall")
    {
        return Ok(());
    }
    Err(wefton_feature_ports::CheckError::refused(
        current,
        request_error(
            "review_scope_incomplete",
            "Part request does not cover the assigned scope",
        ),
    ))
}

/// Detachment is in the verdict CAS. File removal must wait for the real
/// commit so an interrupted write leaves the original review copy usable.
pub(super) fn cleanup(
    store: &dyn StorePort,
    recorder: &ReviewRecorder,
    current: &StoredRecord,
    review_id: &str,
    owns_copy: bool,
    aggregate: bool,
) {
    let mut copies = Vec::new();
    if owns_copy && let Some(copy) = current.fields.get("reviewCopy") {
        copies.push(copy.clone());
    }
    if aggregate {
        for copy in crate::review::parts::stored_copies(&current.fields) {
            if !copies.contains(&copy) {
                copies.push(copy)
            }
        }
    }
    let recorder = recorder.clone();
    let task = current.id.clone();
    let id = review_id.to_owned();
    store.after_commit(Box::new(move || {
        for value in copies {
            let result = parse_stored_copy(&value).and_then(|copy| {
                remove_review_copy(&recorder._copies, &copy, CopyRemovalReason::Verdict)
            });
            if let Err(error) = result
                && let Ok(store) = recorder
                    ._state
                    .project_store(review_copy_project_id(&recorder._copies))
            {
                let _ =
                    crate::review_record::repair::remember_cleanup_error(store, &task, &id, &error);
            }
        }
    }));
}
