use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const PARTS_FIELD: &str = "reviewParts";
pub const PART_VERDICTS_FIELD: &str = "reviewPartVerdicts";
pub const PARTS_REVISION_FIELD: &str = "reviewPartsRevision";
pub const MAX_PARTS: usize = 4;
pub const MAX_PART_ID_LEN: usize = 32;
pub const MAX_AREA_LEN: usize = 64;
// Reserve-first ordering. A part is inserted as `reserved`
// before any assignment or run exists, then moved to `queued` after both
// succeed. Entries without a state predate R3 and count as queued.
pub const PART_STATE_FIELD: &str = "state";
pub const PART_STATE_RESERVED: &str = "reserved";
pub const PART_STATE_QUEUED: &str = "queued";
pub const PART_RUN_ID_FIELD: &str = "runId";
pub const PART_RESERVED_AT_FIELD: &str = "reservedAt";
pub const PART_RELEASED_FIELD: &str = "reviewPartsReleased";

fn reason_error(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub fn validate_part_id(part: &str) -> Result<(), WeftonError> {
    if part.is_empty() || part.len() > MAX_PART_ID_LEN {
        return Err(reason_error(
            "review_part_invalid",
            "review part id must be 1-32 characters / 審查部分編號必須為 1-32 個字元",
        ));
    }
    if !part
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(reason_error(
            "review_part_invalid",
            "review part id must use letters, digits, - or _ / 審查部分編號僅可使用英數字、- 或 _",
        ));
    }
    if part.bytes().any(|b| b == 0 || b.is_ascii_control()) {
        return Err(reason_error(
            "review_part_invalid",
            "review part id is invalid / 審查部分編號無效",
        ));
    }
    Ok(())
}

pub fn validate_area(area: &str) -> Result<(), WeftonError> {
    if area.is_empty() || area.len() > MAX_AREA_LEN {
        return Err(reason_error(
            "review_area_invalid",
            "review area must be 1-64 characters / 審查範圍必須為 1-64 個字元",
        ));
    }
    if area.bytes().any(|b| b == 0 || b.is_ascii_control()) {
        return Err(reason_error(
            "review_area_invalid",
            "review area is invalid / 審查範圍無效",
        ));
    }
    Ok(())
}

fn unsigned(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key)? {
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v)) => Some(*v),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(v)) => {
            u64::try_from(*v).ok()
        }
        _ => None,
    }
}

fn string<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key)? {
        JsonValue::String(v) => Some(v),
        _ => None,
    }
}

fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(fields) => Some(fields),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartEntry {
    pub part: String,
    pub area: String,
    pub reviewer: String,
    pub request: String,
    pub copy_dir: Option<String>,
    pub copy: Option<JsonValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartsState {
    pub revision: u64,
    pub parts: Vec<PartEntry>,
    pub verdicts: BTreeMap<String, (String, String)>,
}

/// True when a non-empty parts manifest is stored for the current revision,
/// even if it is incomplete (fewer than two entries) or malformed. Used to
/// fail closed instead of falling through to single-review settlement.
pub fn parts_manifest_present(fields: &BTreeMap<String, JsonValue>) -> bool {
    let revision = match unsigned(fields, PARTS_REVISION_FIELD) {
        Some(revision) => revision,
        None => return false,
    };
    let current = unsigned(fields, "reportRevision").unwrap_or(1);
    if revision != current {
        return false;
    }
    matches!(
        fields.get(PARTS_FIELD),
        Some(JsonValue::Object(parts)) if !parts.is_empty()
    )
}

/// The verdict remains a fact, while this part waits for a fresh review copy.
pub(crate) fn export_reask(fields: &BTreeMap<String, JsonValue>, part: &str) -> bool {
    matches!(fields.get("reviewExportReask"), Some(JsonValue::Object(parts)) if parts.contains_key(part))
}

pub fn parts_state(fields: &BTreeMap<String, JsonValue>) -> Option<PartsState> {
    let revision = unsigned(fields, PARTS_REVISION_FIELD)?;
    let current = unsigned(fields, "reportRevision").unwrap_or(1);
    if revision != current {
        return None;
    }
    let parts_value = fields.get(PARTS_FIELD)?;
    let parts_obj = object(parts_value)?;
    if parts_obj.is_empty() || parts_obj.len() > MAX_PARTS {
        return None;
    }
    let allow_unassigned = fields.contains_key("reviewPartsFiles")
        && wefton_feature_ports::review_freshness::coverage_complete(fields);
    let mut parts = Vec::new();
    for (part_id, entry) in parts_obj {
        let entry = object(entry)?;
        if entry_state(entry) == PART_STATE_RESERVED {
            return None;
        }
        let area = string(entry, "area")?.to_owned();
        let reviewer = string(entry, "reviewer")?.to_owned();
        let request = string(entry, "request")?.to_owned();
        let copy_dir = string(entry, "copyDir").map(str::to_owned);
        let copy = entry
            .get("copy")
            .filter(|v| !matches!(v, JsonValue::Null))
            .cloned();
        if part_id.is_empty()
            || area.is_empty()
            || ((reviewer.is_empty() || request.is_empty())
                && !(allow_unassigned && reviewer.is_empty() && request.is_empty()))
        {
            return None;
        }
        parts.push(PartEntry {
            part: part_id.clone(),
            area,
            reviewer,
            request,
            copy_dir,
            copy,
        });
    }
    parts.sort_by(|a, b| a.part.cmp(&b.part));
    if parts.len() < 2 {
        return None;
    }
    let mut verdicts = BTreeMap::new();
    if let Some(JsonValue::Object(obj)) = fields.get(PART_VERDICTS_FIELD) {
        for (part_id, entry) in obj {
            let Some(entry) = object(entry) else { continue };
            let (Some(verdict), summary) = (
                string(entry, "verdict"),
                string(entry, "summary").unwrap_or_default(),
            ) else {
                continue;
            };
            if matches!(verdict, "PASS" | "FAIL") && !export_reask(fields, part_id) {
                verdicts.insert(part_id.clone(), (verdict.to_owned(), summary.to_owned()));
            }
        }
    }
    Some(PartsState {
        revision,
        parts,
        verdicts,
    })
}

pub(crate) fn has_verdict(fields: &BTreeMap<String, JsonValue>, part: &str) -> bool {
    matches!(fields.get(PART_VERDICTS_FIELD), Some(JsonValue::Object(done)) if done.contains_key(part))
}

/// The task-level request belongs to the most recent assignment. For
/// split reviews only the reviewer's own unambiguous request can stand
/// in for an omitted --request, including when replaying a verdict.
pub(crate) fn part_request(
    fields: &BTreeMap<String, JsonValue>,
    reviewer: &str,
    explicit: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    if let Some(request) = explicit {
        return Ok(Some(request.to_owned()));
    }
    let Some(state) = parts_state(fields) else {
        return Ok(None);
    };
    let mut assigned = state
        .parts
        .into_iter()
        .filter(|part| part.reviewer == reviewer);
    let first = assigned.next();
    if assigned.next().is_some() {
        return Err(reason_error(
            "review_request_mismatch",
            "this reviewer has multiple parts, specify --request / 此審查者有多個分區，請指定 --request",
        ));
    }
    Ok(first.map(|part| part.request))
}

pub fn match_part(state: &PartsState, reviewer: &str, request: &str) -> Option<PartEntry> {
    state
        .parts
        .iter()
        .find(|entry| !request.is_empty() && entry.reviewer == reviewer && entry.request == request)
        .cloned()
}

pub fn pending_parts(state: &PartsState) -> Vec<String> {
    state
        .parts
        .iter()
        .filter(|entry| !state.verdicts.contains_key(&entry.part))
        .map(|entry| entry.part.clone())
        .collect()
}

pub fn aggregate_verdict(state: &PartsState) -> Option<String> {
    if pending_parts(state).is_empty() {
        if state
            .verdicts
            .values()
            .any(|(verdict, _)| verdict == "FAIL")
        {
            Some("FAIL".into())
        } else {
            Some("PASS".into())
        }
    } else {
        None
    }
}

pub fn consolidated_summary(state: &PartsState) -> String {
    let mut items: Vec<_> = state.verdicts.iter().collect();
    items.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::from("consolidated review");
    for (part, (verdict, summary)) in items {
        let trimmed: String = summary.chars().take(400).collect();
        out.push_str(&format!("\n[{part} {verdict}] {trimmed}"));
        if out.len() > 1800 {
            break;
        }
    }
    out.chars().take(2000).collect()
}

pub fn stored_copies(fields: &BTreeMap<String, JsonValue>) -> Vec<JsonValue> {
    match fields.get(PARTS_FIELD) {
        Some(JsonValue::Object(parts)) => parts
            .values()
            .filter_map(|entry| match entry {
                JsonValue::Object(entry) => entry.get("copy").cloned(),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn insert_part(
    fields: &mut BTreeMap<String, JsonValue>,
    revision: u64,
    part: &str,
    area: &str,
    reviewer: &str,
    request: &str,
    copy: Option<&JsonValue>,
) -> Result<(), WeftonError> {
    insert_part_scoped(
        fields,
        revision,
        part,
        area,
        reviewer,
        request,
        copy,
        &[],
        0,
    )
}

/// Scoped variant that also stores the verified file list (bounded) and line
/// weight for automatic coverage manifests. Manual `--part` callers use
/// [`insert_part`] with empty scope.
#[allow(clippy::too_many_arguments)]
pub fn insert_part_scoped(
    fields: &mut BTreeMap<String, JsonValue>,
    revision: u64,
    part: &str,
    area: &str,
    reviewer: &str,
    request: &str,
    copy: Option<&JsonValue>,
    files: &[String],
    lines: u64,
) -> Result<(), WeftonError> {
    validate_part_id(part)?;
    validate_area(area)?;
    let mut parts = match fields.get(PARTS_FIELD) {
        Some(JsonValue::Object(existing)) => existing.clone(),
        Some(JsonValue::Null) | None => BTreeMap::new(),
        _ => {
            return Err(reason_error(
                "review_parts_invalid",
                "stored review parts are invalid / 已儲存的審查分區無效",
            ));
        }
    };
    if let Some(stored) = unsigned(fields, PARTS_REVISION_FIELD)
        && stored != revision
    {
        parts.clear();
        fields.remove("reviewPartsFiles");
        fields.remove("reviewPartsOid");
        fields.remove("reviewPartsSuperseded");
        fields.remove(PART_VERDICTS_FIELD);
    }
    let mut entry = BTreeMap::new();
    if matches!(parts.get(part),Some(JsonValue::Object(old)) if old.get("overall")==Some(&JsonValue::Bool(true)))
    {
        entry.insert("overall".into(), JsonValue::Bool(true));
    }
    entry.insert("area".into(), JsonValue::String(area.into()));
    entry.insert("reviewer".into(), JsonValue::String(reviewer.into()));
    entry.insert("request".into(), JsonValue::String(request.into()));
    entry.insert(
        PART_STATE_FIELD.into(),
        JsonValue::String(PART_STATE_QUEUED.into()),
    );
    if files.len() > 10_000 || files.iter().any(|file| file.is_empty() || file.len() > 512) {
        return Err(reason_error(
            "review_scope_incomplete",
            "review scope cannot be represented / 無法完整表示審查範圍",
        ));
    }
    if !files.is_empty() {
        let complete: Vec<JsonValue> = files.iter().cloned().map(JsonValue::String).collect();
        entry.insert("files".into(), JsonValue::Array(complete));
        entry.insert(
            "lines".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(lines)),
        );
    }
    if let Some(copy @ JsonValue::Object(_)) = copy {
        entry.insert("copy".into(), copy.clone());
        if let JsonValue::Object(copy) = copy
            && let Some(JsonValue::String(dir)) = copy.get("dir")
        {
            entry.insert("copyDir".into(), JsonValue::String(dir.clone()));
        }
    }
    parts.insert(part.into(), JsonValue::Object(entry));
    if parts.len() > MAX_PARTS {
        return Err(reason_error(
            "review_parts_invalid",
            "too many review parts / 審查分區過多",
        ));
    }
    fields.insert(PARTS_FIELD.into(), JsonValue::Object(parts));
    fields.insert(
        PARTS_REVISION_FIELD.into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            revision,
        )),
    );
    Ok(())
}

/// Deterministic run-row id for a review part, so queueing is idempotent:
/// a retry finds the existing run row instead of creating a second run.
pub fn part_run_row_id(task_id: &str, part: &str, revision: u64) -> String {
    format!("reviewpart-{task_id}-{part}-r{revision}")
}

fn duplicate_part_error() -> WeftonError {
    // Same message the read-only prevalidation used, now raised inside the
    // reservation transaction.
    WeftonError {
        code: ErrorCode::InvalidInput,
        message:
            "review part id is already assigned for this revision / 此修訂已指派相同的審查分區編號"
                .into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("review_part_duplicate".into()),
        )]),
    }
}

fn stored_parts(
    fields: &BTreeMap<String, JsonValue>,
) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    match fields.get(PARTS_FIELD) {
        Some(JsonValue::Object(existing)) => Ok(existing.clone()),
        Some(JsonValue::Null) | None => Ok(BTreeMap::new()),
        _ => Err(reason_error(
            "review_parts_invalid",
            "stored review parts are invalid / 已儲存的審查分區無效",
        )),
    }
}

fn entry_state(entry: &BTreeMap<String, JsonValue>) -> &str {
    match entry.get(PART_STATE_FIELD) {
        Some(JsonValue::String(state)) if state == PART_STATE_RESERVED => PART_STATE_RESERVED,
        _ => PART_STATE_QUEUED,
    }
}

/// Reserve-first insert (step 1). Runs inside one store
/// transaction: validates, refuses duplicates, and inserts the part as
/// `reserved` before any assignment or run exists. Returns true when the
/// reservation was newly created, false when this part is already reserved
/// for the same reviewer and area (idempotent retry, caller re-drives it).
#[allow(clippy::too_many_arguments)]
pub fn reserve_part(
    fields: &mut BTreeMap<String, JsonValue>,
    revision: u64,
    part: &str,
    area: &str,
    reviewer: &str,
    run_row_id: &str,
    reserved_at_ms: u64,
) -> Result<bool, WeftonError> {
    validate_part_id(part)?;
    validate_area(area)?;
    let mut parts = stored_parts(fields)?;
    if let Some(stored) = unsigned(fields, PARTS_REVISION_FIELD)
        && stored != revision
    {
        parts.clear();
        fields.remove("reviewPartsFiles");
        fields.remove("reviewPartsOid");
        fields.remove("reviewPartsSuperseded");
        fields.remove(PART_VERDICTS_FIELD);
        fields.remove("reviewExportAttempts");
        fields.remove("reviewExportReask");
        fields.remove("reviewExhaustedSets");
        fields.remove("reviewPreviousPartVerdicts");
        fields.remove(PART_RELEASED_FIELD);
    }
    // Check before both a fresh reservation and a replacement. A replay
    // of the same reservation must still be able to finish it.
    if parts.iter().any(|(other, entry)| {
        other != part
            && !has_verdict(fields, other)
            && object(entry).and_then(|row| string(row, "reviewer")) == Some(reviewer)
    }) {
        return Err(reason_error(
            "reviewer_invalid",
            "a reviewer may have only one open part / 每位審查者一次只能負責一個未完成的審查分區",
        ));
    }
    let frozen = matches!(fields.get("reviewExhaustedSets"),Some(JsonValue::Array(sets)) if sets.contains(&JsonValue::String(format!("{revision}:{part}"))));
    // The same part and area may pass to another reviewer before a
    // verdict. Reuse the replacement path, including its fresh run id.
    if let Some(JsonValue::Object(entry)) = parts.get_mut(part)
        && (frozen || entry_state(entry) == PART_STATE_QUEUED)
    {
        let reask = export_reask(fields, part);
        if string(entry, "area") != Some(area)
            || (!reask && string(entry, "reviewer") == Some(reviewer))
            || (!reask
                && matches!(fields.get(PART_VERDICTS_FIELD),Some(JsonValue::Object(done)) if done.contains_key(part)))
            || unsigned(fields, "reviewPartsSuperseded") == Some(revision)
            || string(fields, "reviewPartsOid").is_none()
        {
            return Err(duplicate_part_error());
        }
        if reask {
            let prior = match fields.get_mut(PART_VERDICTS_FIELD) {
                Some(JsonValue::Object(done)) => done.remove(part),
                _ => None,
            };
            if let Some(prior) = prior {
                let history = fields
                    .entry("reviewPreviousPartVerdicts".into())
                    .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
                if let JsonValue::Object(history) = history {
                    history.insert(part.into(), prior);
                }
            }
            for field in ["reviewExportReask", "reviewExportAttempts"] {
                if let Some(JsonValue::Object(entries)) = fields.get_mut(field) {
                    entries.remove(part);
                }
            }
        }
        entry.insert("reviewer".into(), JsonValue::String(reviewer.into()));
        entry.insert("replacement".into(), JsonValue::Bool(true));
        entry.insert("state".into(), JsonValue::String("reserved".into()));
        fields.insert(PARTS_FIELD.into(), JsonValue::Object(parts));
        return Ok(true);
    }
    if let Some(JsonValue::Object(existing)) = parts.get(part) {
        if entry_state(existing) == PART_STATE_QUEUED {
            return Err(duplicate_part_error());
        }
        let same_reviewer = string(existing, "reviewer") == Some(reviewer);
        let same_area = string(existing, "area") == Some(area);
        if same_reviewer && same_area {
            return Ok(false);
        }
        return Err(duplicate_part_error());
    }
    if fields.contains_key("reviewPartsFiles")
        || matches!(fields.get(PART_VERDICTS_FIELD),Some(JsonValue::Object(m)) if !m.is_empty())
    {
        return Err(reason_error(
            "review_parts_conflict",
            "Review membership is frozen",
        ));
    }
    let mut entry = BTreeMap::new();
    entry.insert("area".into(), JsonValue::String(area.into()));
    entry.insert("reviewer".into(), JsonValue::String(reviewer.into()));
    entry.insert(
        PART_RUN_ID_FIELD.into(),
        JsonValue::String(run_row_id.into()),
    );
    entry.insert(
        PART_RESERVED_AT_FIELD.into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            reserved_at_ms,
        )),
    );
    entry.insert(
        PART_STATE_FIELD.into(),
        JsonValue::String(PART_STATE_RESERVED.into()),
    );
    parts.insert(part.into(), JsonValue::Object(entry));
    if parts.len() > MAX_PARTS {
        return Err(reason_error(
            "review_parts_invalid",
            "too many review parts / 審查分區過多",
        ));
    }
    fields.insert(PARTS_FIELD.into(), JsonValue::Object(parts));
    fields.insert(
        PARTS_REVISION_FIELD.into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            revision,
        )),
    );
    Ok(true)
}

/// State move `reserved` -> `queued` (step 3). The first insert
/// is always the reservation; this call only completes it. Idempotent: a
/// part already queued with the same reviewer and request is a no-op.
pub fn finalize_part(
    fields: &mut BTreeMap<String, JsonValue>,
    revision: u64,
    part: &str,
    reviewer: &str,
    request: &str,
    copy: Option<&JsonValue>,
    run_row_id: &str,
) -> Result<(), WeftonError> {
    let mut parts = stored_parts(fields)?;
    if let Some(stored) = unsigned(fields, PARTS_REVISION_FIELD)
        && stored != revision
    {
        return Err(reason_error(
            "review_parts_invalid",
            "stored review parts are invalid / 已儲存的審查分區無效",
        ));
    }
    let Some(JsonValue::Object(existing)) = parts.get(part).cloned() else {
        return Err(reason_error(
            "review_parts_invalid",
            "stored review parts are invalid / 已儲存的審查分區無效",
        ));
    };
    if unsigned(fields, "reportRevision").is_some_and(|rev| rev != revision)
        || string(&existing, "reviewer") != Some(reviewer)
        || string(&existing, PART_RUN_ID_FIELD) != Some(run_row_id)
    {
        return Err(duplicate_part_error());
    }
    if entry_state(&existing) == PART_STATE_QUEUED {
        let same_reviewer = string(&existing, "reviewer") == Some(reviewer);
        let same_request = string(&existing, "request") == Some(request);
        if same_reviewer && same_request {
            return Ok(());
        }
        return Err(duplicate_part_error());
    }
    let mut entry = existing;
    entry.insert("reviewer".into(), JsonValue::String(reviewer.into()));
    entry.insert("request".into(), JsonValue::String(request.into()));
    entry.insert(
        PART_RUN_ID_FIELD.into(),
        JsonValue::String(run_row_id.into()),
    );
    entry.insert(
        PART_STATE_FIELD.into(),
        JsonValue::String(PART_STATE_QUEUED.into()),
    );
    entry.remove(PART_RESERVED_AT_FIELD);
    entry.remove("holdReason");
    if let Some(copy @ JsonValue::Object(_)) = copy {
        entry.insert("copy".into(), copy.clone());
        if let JsonValue::Object(copy) = copy
            && let Some(JsonValue::String(dir)) = copy.get("dir")
        {
            entry.insert("copyDir".into(), JsonValue::String(dir.clone()));
        }
    }
    parts.insert(part.into(), JsonValue::Object(entry));
    fields.insert(PARTS_FIELD.into(), JsonValue::Object(parts));
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedPart {
    pub part: String,
    pub area: String,
    pub reviewer: String,
    pub run_row_id: String,
    pub reserved_at_ms: u64,
}

/// Reserved entries for the current revision. A stale manifest (stored
/// revision differs) reports none; the next reserve clears it.
pub fn reserved_parts(fields: &BTreeMap<String, JsonValue>) -> Vec<ReservedPart> {
    let current = unsigned(fields, "reportRevision").unwrap_or(1);
    if unsigned(fields, PARTS_REVISION_FIELD) != Some(current) {
        return Vec::new();
    }
    let Some(JsonValue::Object(parts)) = fields.get(PARTS_FIELD) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (part_id, entry) in parts {
        let JsonValue::Object(entry) = entry else {
            continue;
        };
        if entry_state(entry) != PART_STATE_RESERVED {
            continue;
        }
        let (Some(area), Some(reviewer), Some(run_row_id)) = (
            string(entry, "area"),
            string(entry, "reviewer"),
            string(entry, PART_RUN_ID_FIELD),
        ) else {
            continue;
        };
        let reserved_at_ms = match entry.get(PART_RESERVED_AT_FIELD) {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
                u64::try_from(*n).unwrap_or(0)
            }
            _ => 0,
        };
        out.push(ReservedPart {
            part: part_id.clone(),
            area: area.to_owned(),
            reviewer: reviewer.to_owned(),
            run_row_id: run_row_id.to_owned(),
            reserved_at_ms,
        });
    }
    out.sort_by(|a, b| a.part.cmp(&b.part));
    out
}

/// Keep an unavailable area in the required set until the leader can
/// arrange another reviewer. Only mark the original reserved run.
pub fn hold_reserved_part(
    fields: &mut BTreeMap<String, JsonValue>,
    reserved: &ReservedPart,
) -> Result<(), WeftonError> {
    let mut parts = stored_parts(fields)?;
    if let Some(JsonValue::Object(entry)) = parts.get_mut(&reserved.part)
        && entry_state(entry) == PART_STATE_RESERVED
        && string(entry, PART_RUN_ID_FIELD) == Some(&reserved.run_row_id)
        && string(entry, "reviewer") == Some(&reserved.reviewer)
    {
        entry.insert(
            "holdReason".into(),
            JsonValue::String("review_part_leader_hold".into()),
        );
        fields.insert(PARTS_FIELD.into(), JsonValue::Object(parts));
    }
    Ok(())
}

pub fn insert_verdict(
    fields: &mut BTreeMap<String, JsonValue>,
    part: &str,
    verdict: &str,
    summary: &str,
    reviewer: &str,
    request: &str,
) {
    let mut verdicts = match fields.get(PART_VERDICTS_FIELD) {
        Some(JsonValue::Object(existing)) => existing.clone(),
        _ => BTreeMap::new(),
    };
    let mut entry = BTreeMap::new();
    entry.insert("verdict".into(), JsonValue::String(verdict.into()));
    entry.insert(
        "summary".into(),
        JsonValue::String(summary.chars().take(1000).collect()),
    );
    entry.insert("reviewer".into(), JsonValue::String(reviewer.into()));
    entry.insert("request".into(), JsonValue::String(request.into()));
    verdicts.insert(part.into(), JsonValue::Object(entry));
    fields.insert(PART_VERDICTS_FIELD.into(), JsonValue::Object(verdicts));
}

#[cfg(test)]
mod scope_coverage_tests {
    use super::*;

    #[test]
    fn reused_reviewer_needs_an_explicit_part_request() {
        let mut fields = BTreeMap::new();
        insert_part(&mut fields, 1, "p1", "docs", "r", "first", None).unwrap();
        insert_verdict(&mut fields, "p1", "PASS", "ok", "r", "first");
        insert_part(&mut fields, 1, "p2", "lib", "r", "second", None).unwrap();
        assert!(part_request(&fields, "r", None).is_err());
        assert_eq!(
            part_request(&fields, "r", Some("first"))
                .unwrap()
                .as_deref(),
            Some("first")
        );
    }

    #[test]
    fn new_revision_discards_old_part_export_history() {
        let mut fields = BTreeMap::new();
        reserve_part(&mut fields, 1, "p1", "docs", "reviewer", "run", 0).unwrap();
        fields.insert(
            "reviewExhaustedSets".into(),
            JsonValue::Array(vec![JsonValue::String("1:p1".into())]),
        );
        fields.insert(
            "reviewPreviousPartVerdicts".into(),
            JsonValue::Object(BTreeMap::new()),
        );
        reserve_part(&mut fields, 2, "p1", "docs", "reviewer", "run2", 0).unwrap();
        assert!(!fields.contains_key("reviewExhaustedSets"));
        assert!(!fields.contains_key("reviewPreviousPartVerdicts"));
    }

    #[test]
    fn vacant_part_needs_complete_automatic_coverage() {
        let mut fields = BTreeMap::new();
        for (part, area, seat, request) in [("p1", "docs", "r", "req"), ("p2", "lib", "", "")] {
            insert_part_scoped(
                &mut fields,
                1,
                part,
                area,
                seat,
                request,
                None,
                &[area.into()],
                1,
            )
            .unwrap();
        }
        let Some(JsonValue::Object(parts)) = fields.get_mut(PARTS_FIELD) else {
            panic!()
        };
        let Some(JsonValue::Object(first)) = parts.get_mut("p1") else {
            panic!()
        };
        first.insert("overall".into(), JsonValue::Bool(true));
        assert!(parts_state(&fields).is_none());
        let files = ["docs", "lib"].map(|name| JsonValue::String(name.into()));
        fields.insert("reviewPartsFiles".into(), JsonValue::Array(files.to_vec()));
        let state = parts_state(&fields).expect("covered vacancy remains pending");
        assert_eq!(pending_parts(&state), ["p1", "p2"]);
        let Some(JsonValue::Object(parts)) = fields.get_mut(PARTS_FIELD) else {
            panic!()
        };
        let Some(JsonValue::Object(second)) = parts.get_mut("p2") else {
            panic!()
        };
        second.insert("request".into(), JsonValue::String("orphan".into()));
        assert!(parts_state(&fields).is_none());
    }

    #[test]
    fn stored_scope_keeps_every_file() {
        let mut fields = BTreeMap::new();
        let files: Vec<String> = (0..201).map(|i| format!("src/{i}.rs")).collect();
        insert_part_scoped(
            &mut fields,
            1,
            "p1",
            "src",
            "reviewer",
            "request",
            None,
            &files,
            201,
        )
        .unwrap();
        let Some(JsonValue::Object(parts)) = fields.get(PARTS_FIELD) else {
            panic!("parts")
        };
        let Some(JsonValue::Object(part)) = parts.get("p1") else {
            panic!("part")
        };
        let Some(JsonValue::Array(stored)) = part.get("files") else {
            panic!("files")
        };
        assert_eq!(stored.len(), files.len());
    }
}
