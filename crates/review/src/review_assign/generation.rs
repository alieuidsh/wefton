use super::*;

/// Store the request and tried history in the same transaction as the new copy.
/// Explicit assignments clear only the generation they replace.
pub(super) fn bind(
    task: &mut Fields,
    revision: u64,
    part: Option<&str>,
    rotation: &mut Option<StoredRecord>,
    request: &str,
) {
    let key = format!("{revision}:{}", part.unwrap_or("_single"));
    if let Some(part) = part {
        for field in ["reviewExportReask", "reviewExportAttempts"] {
            if let Some(JsonValue::Object(entries)) = task.get_mut(field) {
                entries.remove(part);
            }
        }
    }
    let history = rotation.as_mut().and_then(|intent| {
        intent.fields.insert("new_request".into(), text(request));
        intent.fields.get("history").cloned()
    });
    if let JsonValue::Object(map) = task
        .entry("reviewTriedBySet".into())
        .or_insert_with(|| JsonValue::Object(Fields::new()))
    {
        map.retain(|k, _| k.starts_with(&format!("{revision}:")) && k != &key);
        if let Some(value) = &history {
            map.insert(key.clone(), value.clone());
        }
    }
    for (old, field) in [
        ("reviewTriedReviewers", "reviewers"),
        ("reviewTriedVendors", "vendors"),
    ] {
        task.remove(old);
        if part.is_none()
            && let Some(items) = history.as_ref().and_then(fields).and_then(|e| e.get(field))
        {
            task.insert(old.into(), items.clone());
        }
    }
    if let Some(JsonValue::Array(sets)) = task.get_mut("reviewExhaustedSets") {
        sets.retain(|s|matches!(s,JsonValue::String(k) if k.starts_with(&format!("{revision}:")) && k!=&key));
        if !sets.is_empty() {
            return;
        }
    }
    if part.is_none() {
        task.remove("reviewExhaustedSets");
    }
    task.remove("reviewExhaustedRevision");
    task.remove("reviewExhaustedParts");
}

pub(super) struct Selection {
    pub scope_part: Option<String>,
    pub scoped_request: AssignRequest,
    pub rotation: Option<StoredRecord>,
}

fn intent(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    name: &str,
    old: Option<&str>,
    from: Option<&str>,
    to: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    let Some(id) = old else { return Ok(None) };
    Ok(store.get("review-rotation-pending", id)?.filter(|row| {
        row.fields.get("done") != Some(&JsonValue::Bool(true))
            && string(&row.fields, "to_reviewer") == Some(to)
            && string(&row.fields, "task_id") == Some(&task.id)
            && string(&row.fields, "part") == Some(name)
            && string(&row.fields, "from_reviewer") == from
            && row.fields.get("revision") == task.fields.get("reportRevision")
            && row.fields.get("oid").is_none_or(|oid| {
                Some(oid)
                    == task
                        .fields
                        .get("reviewPartsOid")
                        .or_else(|| task.fields.get("tip"))
            })
    }))
}

pub(super) fn select(
    store: &dyn wefton_state_ports::store::StorePort,
    current: &StoredRecord,
    part: Option<&AssignmentPart<'_>>,
    request: &AssignRequest,
) -> Result<Selection, WeftonError> {
    let mut rotation = None;
    let mut scope_part = part.map(|p| p.part.to_owned());
    let mut scoped_request = request.clone();
    let reviewer = request.reviewer_agent_id.as_str();
    let revision = unsigned(&current.fields, "reportRevision").unwrap_or(1);
    if part.is_none()
        && unsigned(&current.fields, "reviewPartsRevision") == Some(revision)
        && let Some(JsonValue::Object(parts)) = current.fields.get("reviewParts")
    {
        let mut reserved = None;
        let mut assigned = None;
        let mut frozen = Vec::new();
        let mut rotating = None;
        for (name, value) in parts {
            let Some(entry) = fields(value) else { continue };
            if matches!(current.fields.get("reviewPartVerdicts"),Some(JsonValue::Object(v)) if v.contains_key(name))
            {
                continue;
            }
            let owner = string(entry, "reviewer");
            if owner == Some(reviewer) {
                if string(entry, "state") == Some("reserved") {
                    reserved = Some((name, entry));
                } else {
                    assigned = Some((name, entry));
                }
            }
            if let Some(row) = intent(
                store,
                current,
                name,
                string(entry, "request"),
                owner,
                reviewer,
            )? {
                rotating = Some((name, entry));
                rotation = Some(row);
                break;
            }
            if owner != Some(reviewer)
                && matches!(current.fields.get("reviewExhaustedSets"),Some(JsonValue::Array(v)) if v.contains(&text(&format!("{revision}:{name}"))))
            {
                frozen.push((name, entry));
            }
        }
        let exhausted = match frozen.as_slice() {
            [only] => Some(*only),
            _ => None,
        };
        if let Some((name, entry)) = rotating.or(reserved).or(exhausted).or(assigned) {
            scope_part = Some(name.clone());
            let area = string(entry, "area").unwrap_or("");
            let paths = match entry.get("files") {
                Some(JsonValue::Array(files)) => files
                    .iter()
                    .filter_map(|f| {
                        if let JsonValue::String(s) = f {
                            Some(format!("{s:?}"))
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => String::new(),
            };
            let overall = if entry.get("overall") == Some(&JsonValue::Bool(true))
                || (name == "p1" && !entry.contains_key("files"))
            {
                " Also review shared interfaces and end-to-end acceptance."
            } else {
                ""
            };
            let focus = format!(
                "Part {name} area {area}. Files: {paths}.{overall} {}",
                request.focus.as_deref().unwrap_or("")
            );
            if super::super::super::js_string_units(&focus)
                > super::super::super::FOCUS_JS_UNITS_MAX
            {
                return Err(err_with_reason(
                    ErrorCode::InvalidInput,
                    "Part focus too long",
                    "review_scope_incomplete",
                ));
            }
            scoped_request.focus = Some(focus);
        }
    }
    if scope_part.is_none() {
        if crate::review::parts::parts_manifest_present(&current.fields) {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "Name the exact review part and area",
                "review_parts_conflict",
            ));
        }
        rotation = intent(
            store,
            current,
            "_single",
            string(&current.fields, "reviewRequestMessageId"),
            string(&current.fields, "reviewerAgentId"),
            reviewer,
        )?;
    }
    Ok(Selection {
        scope_part,
        scoped_request,
        rotation,
    })
}

// A lost message may be repaired using the existing snapshot and request
// id. A delivered or exhausted generation must instead get a fresh binding.
pub(super) fn reusable(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    revision: u64,
    part: Option<&str>,
    id: &str,
) -> Result<bool, WeftonError> {
    let key = text(&format!("{revision}:{}", part.unwrap_or("_single")));
    if unsigned(&task.fields, "reviewExhaustedRevision") == Some(revision)
        || matches!(task.fields.get("reviewExhaustedSets"),Some(JsonValue::Array(v)) if v.contains(&key))
        || store
            .get("review-rotation-pending", id)?
            .is_some_and(|r| r.fields.get("done") != Some(&JsonValue::Bool(true)))
    {
        return Ok(false);
    }
    Ok(store
        .get("messages", id)?
        .is_none_or(|message| string(&message.fields, "delivery_state") == Some("QUEUED")))
}
