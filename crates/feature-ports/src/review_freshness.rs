use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditObligation, AuditedChange, StorePort, StoredRecord};

type Fields = BTreeMap<String, JsonValue>;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn string<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    match fields.get(key)? {
        JsonValue::String(value) => Some(value),
        _ => None,
    }
}

fn revision(fields: &Fields) -> Option<u64> {
    match fields.get("reportRevision")? {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn oid(value: &str) -> Option<String> {
    (value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

/// A PASS may satisfy required review only with eligible reviewer evidence.
/// Missing tier fields identify verdicts written before admission tracking.
pub fn pass_counts_toward_gate(record: &JsonValue) -> bool {
    let JsonValue::Object(row) = record else {
        return false;
    };
    string(row, "verdict") == Some("PASS")
        && !matches!(row.get("advisory"), Some(JsonValue::Bool(true)))
        && match row.get("reviewer_tier") {
            None => true,
            Some(JsonValue::String(tier)) => matches!(tier.as_str(), "verified" | "legacy"),
            _ => false,
        }
}

fn passes(fields: &Fields) -> impl DoubleEndedIterator<Item = &Fields> {
    let rows = match fields.get("reviews") {
        Some(JsonValue::Array(rows)) => rows.as_slice(),
        _ => &[],
    };
    rows.iter().filter_map(|value| match value {
        JsonValue::Object(row) if pass_counts_toward_gate(value) => Some(row),
        _ => None,
    })
}

fn object(v: Option<&JsonValue>) -> Option<&Fields> {
    if let Some(JsonValue::Object(m)) = v {
        Some(m)
    } else {
        None
    }
}
pub fn coverage_complete(task: &Fields) -> bool {
    let Some(JsonValue::Object(parts)) = task.get("reviewParts") else {
        return false;
    };
    let Some(JsonValue::Array(files)) = task.get("reviewPartsFiles") else {
        return !task.contains_key("reviewPartsFiles")
            && parts
                .values()
                .all(|v| object(Some(v)).is_some_and(|p| !p.contains_key("files")));
    };
    if parts
        .values()
        .filter(|v| object(Some(v)).and_then(|p| p.get("overall")) == Some(&JsonValue::Bool(true)))
        .count()
        != 1
    {
        return false;
    }
    let mut paths = std::collections::BTreeSet::new();
    for part in parts.values() {
        let Some(JsonValue::Array(assigned)) = object(Some(part)).and_then(|m| m.get("files"))
        else {
            return false;
        };
        if assigned.is_empty() {
            return false;
        }
        for f in assigned {
            let JsonValue::String(path) = f else {
                return false;
            };
            if path.is_empty() || !paths.insert(path) {
                return false;
            }
        }
    }
    files.len() == paths.len()
        && files
            .iter()
            .all(|f| matches!(f,JsonValue::String(p) if paths.remove(p)))
}

fn matches_parts(task: &Fields, row: &Fields) -> bool {
    if task.get("reviewPartsSuperseded") == task.get("reportRevision") {
        return false;
    }
    if task.get("reviewPartsRevision") != task.get("reportRevision") {
        return !row.contains_key("partEvidence");
    }
    let (Some(parts), Some(evidence), Some(tip)) = (
        object(task.get("reviewParts")),
        object(task.get("reviewPartVerdicts")),
        string(task, "reviewPartsOid"),
    ) else {
        return false;
    };
    (2..=4).contains(&parts.len())
        && parts.len() == evidence.len()
        && coverage_complete(task)
        && (string(row, "reviewedOid") == Some(tip)
            || (string(row, "repairCommit").is_some()
                && string(row, "reviewedOid") == string(row, "repairCommit")
                && string(task, "tip") == string(row, "repairCommit")))
        && row.get("partEvidence") == task.get("reviewPartVerdicts")
        && parts.iter().all(|(id, v)| {
            let (Some(p), Some(e)) = (object(Some(v)), object(evidence.get(id))) else {
                return false;
            };
            string(p, "state") != Some("reserved")
                && string(e, "verdict") == Some("PASS")
                // A refused proposal leaves the submitted tip approved; a taken repair changes it.
                && (string(row, "reviewedOid") != Some(tip)
                    || !object(e.get("repairEvidence")).is_some_and(|r| r.contains_key("repair")))
                && string(e, "reviewedOid") == Some(tip)
                && ["reviewer", "request"]
                    .iter()
                    .all(|k| string(p, k).is_some_and(|s| !s.is_empty() && Some(s) == string(e, k)))
        })
}

pub const REPAIR_PENDING: &str = "repairConfirmReview";
pub const REPAIR_WORKER: &str = "repairConfirmWorker";
pub const REPAIR_LEADER: &str = "repairConfirmLeader";
pub const REPAIR_DEADLINE: &str = "repairConfirmBy";
pub const REPAIR_CORRECTION: &str = "repairCorrectionRevision";
pub const REPAIR_CORRECTION_REVIEWER: &str = "repairCorrectionReviewer";
pub const REPAIR_RECHECK: &str = "repairRecheck";
pub const REPAIR_RETURN: &str = "repairReturnedReview";
pub const REVIEW_RECORDS_COLLECTION: &str = "review-records";

pub const OPEN_REPAIRS: &str = "open-repairs";
pub const REPAIR_ANSWERS: &str = "repair-answers";
pub const REPAIR_QUESTION: &str = "repair_confirmation";
pub const REPAIR_SESSION: &str = "repairRuntimeSessionId";

pub fn repair_question_session(message: &StoredRecord) -> Option<&str> {
    let body = object(message.fields.get("body"))?;
    (string(body, "kind") == Some(REPAIR_QUESTION))
        .then(|| string(body, REPAIR_SESSION))
        .flatten()
}

pub fn repair_confirmation_pending(fields: &Fields) -> bool {
    string(fields, REPAIR_PENDING).is_some()
}

pub fn repair_followup(fields: &Fields) -> bool {
    revision(fields).is_some_and(|revision| {
        crate::required_checks::number(fields, REPAIR_CORRECTION) == Some(revision)
    })
}

pub fn repair_confirmation_request(fields: &Fields) -> Option<String> {
    let review = string(fields, REPAIR_PENDING)?;
    (!fields.contains_key(REPAIR_LEADER)).then(|| format!("repair-confirm:{review}"))
}

pub fn clear_repair_confirmation(fields: &mut Fields) {
    for key in [
        REPAIR_PENDING,
        REPAIR_WORKER,
        REPAIR_LEADER,
        REPAIR_DEADLINE,
        REPAIR_RECHECK,
    ] {
        fields.remove(key);
    }
}

pub fn selected_pass(fields: &Fields) -> Option<&Fields> {
    if fields.contains_key("second_look_of") {
        return None;
    }
    if repair_confirmation_pending(fields)
        || fields.contains_key(REPAIR_RECHECK)
        || fields.contains_key(REPAIR_RETURN)
    {
        return None;
    }
    let rev = revision(fields)?;
    passes(fields)
        .rev()
        .find(|row| revision(row) == Some(rev) && matches_parts(fields, row))
        .filter(|row| {
            string(row, "outcome") != Some("pass_with_repair")
                || (string(row, "repairCommit").is_some()
                    && !row.contains_key("repairNotApplied")
                    && !row.contains_key("repairRejected"))
        })
}

pub fn repair_return_tip(fields: &Fields) -> Option<&str> {
    string(fields, REPAIR_RETURN)?;
    string(fields, "tip").filter(|tip| oid(tip).is_some())
}

/// The newest repair the host committed for this task, including after a
/// later worker report. The task's worker must keep it in its history.
pub fn repair_commit(fields: &Fields) -> Option<&str> {
    string(fields, "repairCommit").filter(|commit| oid(commit).is_some())
}

/// The task uses the repair as its report tip until the next worker report.
pub fn repair_tip(fields: &Fields) -> Option<&str> {
    repair_commit(fields).filter(|commit| string(fields, "tip") == Some(*commit))
}

pub fn repair_ref(task: &str) -> Option<String> {
    (!task.is_empty()
        && task.len() <= 128
        && task.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte)
        }))
    .then(|| format!("refs/wefton/repair/{task}"))
}

/// Both the turn prompt and a refused report must point at the same repair,
/// including when a leader chose a different base on return.
pub fn repair_merge_instructions(task: &str, fields: &Fields) -> Option<String> {
    let target = match repair_return_tip(fields) {
        Some(tip) => tip.to_owned(),
        None => {
            repair_commit(fields)?;
            repair_ref(task)?
        }
    };
    Some(format!(
        "git merge --ff-only {target}\nIf the branches have diverged, preserve your commits and merge {target} or rebase onto it. Resolve conflicts and check the result before reporting."
    ))
}

pub struct Freshness {
    pub reviewed: Option<String>,
    pub tip: Option<String>,
    pub invalidated_by: Option<String>,
}

impl Freshness {
    pub fn state(&self) -> &'static str {
        if self.invalidated_by.is_some()
            || matches!((&self.reviewed, &self.tip), (Some(a), Some(b)) if a != b)
        {
            "stale"
        } else if self.reviewed.is_some() && self.tip.is_some() {
            "fresh"
        } else {
            "unverifiable"
        }
    }

    pub fn require_fresh(&self) -> Result<(), WeftonError> {
        let stale = self.state() == "stale";
        if self.state() == "fresh" {
            return Ok(());
        }
        let mut details = BTreeMap::new();
        let message = if stale {
            details.insert("reason".into(), text("review_stale"));
            let reviewed = self.reviewed.as_deref().unwrap_or_default();
            let tip = self.tip.as_deref().unwrap_or_default();
            details.insert("reviewed".into(), text(reviewed));
            details.insert("tip".into(), text(tip));
            let mut message = format!("Review of {reviewed} is stale at {tip} / 審查已過期");
            if reviewed == tip
                && let Some(first) = &self.invalidated_by
            {
                details.insert("invalidatedBy".into(), text(first));
                message.push_str(&format!(" (invalidated by {first} / 失效提交 {first})"));
            }
            message
        } else {
            details.insert("reason".into(), text("review_unverifiable"));
            "Cannot verify the reviewed commit / 無法驗證審查提交".into()
        };
        Err(WeftonError {
            code: ErrorCode::Conflict,
            message,
            details,
        })
    }
}

fn invalidations(fields: &Fields) -> Option<&Fields> {
    match fields.get("reviewInvalidations") {
        Some(JsonValue::Object(rows)) => Some(rows),
        _ => None,
    }
}

/// Invalidations that cannot be read are not "none".
fn invalidations_unreadable(fields: &Fields) -> bool {
    !matches!(
        fields.get("reviewInvalidations"),
        None | Some(JsonValue::Null | JsonValue::Object(_))
    )
}

pub fn compare(fields: &Fields, live: Option<&str>) -> Freshness {
    let selected = selected_pass(fields);
    let reviewed = selected
        .filter(|row| string(row, "id").is_some_and(|id| !id.is_empty()))
        .and_then(|row| string(row, "reviewedOid"))
        .and_then(oid);
    let invalidated_by = reviewed.as_ref().and_then(|reviewed| {
        if invalidations_unreadable(fields) {
            return Some(reviewed.clone());
        }
        let id = string(selected?, "id")?;
        string(invalidations(fields)?, id).and_then(oid)
    });
    let tip = live.and_then(oid).or_else(|| {
        invalidated_by.as_ref()?;
        string(fields, "tip")
            .and_then(oid)
            .or_else(|| invalidated_by.clone())
    });
    Freshness {
        reviewed,
        tip,
        invalidated_by,
    }
}

pub fn observe(
    task: &mut StoredRecord,
    actor: &str,
    tip: &str,
) -> Result<Vec<AuditObligation>, WeftonError> {
    let Some(tip) = oid(tip) else {
        return Ok(Vec::new());
    };
    if string(&task.fields, "assignedBase") != Some(tip.as_str())
        || string(&task.fields, "tip").is_some_and(|old| old != tip)
        || repair_followup(&task.fields)
    {
        task.fields.remove("answerNoChange");
    }
    if invalidations_unreadable(&task.fields) {
        // Left as it is, so that the PASS stays stale.
        task.fields.insert("tip".into(), text(&tip));
        return Ok(Vec::new());
    }
    let mut invalidated = invalidations(&task.fields).cloned().unwrap_or_default();
    let mut audits = Vec::new();
    for row in passes(&task.fields) {
        let (Some(id), Some(rev), Some(reviewed)) = (
            string(row, "id"),
            revision(row),
            string(row, "reviewedOid").and_then(oid),
        ) else {
            continue;
        };
        if id.is_empty() || reviewed == tip || invalidated.contains_key(id) {
            continue;
        }
        let project = string(&task.fields, "projectId").unwrap_or_default();
        let scope = JsonValue::Object(BTreeMap::from([
            ("projectId".into(), text(project)),
            ("taskId".into(), text(&task.id)),
        ]));
        let key = format!(
            "audit.obligation/{}",
            format!("review.stale:{project}:{}:{id}", task.id)
                .bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        let data = JsonValue::Object(BTreeMap::from([
            ("taskId".into(), text(&task.id)),
            ("reviewId".into(), text(id)),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(rev)),
            ),
            ("reviewedOid".into(), text(&reviewed)),
            ("tip".into(), text(&tip)),
            ("outboxKey".into(), text(&key)),
        ]));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            "review.stale",
            &scope,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        invalidated.insert(id.into(), text(&tip));
        audits.push(AuditObligation {
            key,
            after_seq: 0,
            event,
        });
    }
    task.fields.insert("tip".into(), text(&tip));
    if !invalidated.is_empty() {
        task.fields
            .insert("reviewInvalidations".into(), JsonValue::Object(invalidated));
    }
    Ok(audits)
}

pub fn reconcile(
    store: &dyn StorePort,
    task: &mut StoredRecord,
    actor: &str,
    tip: Option<&str>,
) -> Result<Freshness, WeftonError> {
    if let Some(tip) = tip {
        // Worked on a copy: a failed write leaves the caller's task unchanged,
        // so that a retry sees the same work to do.
        let mut next = task.clone();
        let audits = observe(&mut next, actor, tip)?;
        if next.fields != task.fields && audits.is_empty() {
            *task = store
                .update("tasks", &task.id, Some(task.version), &mut |_| {
                    Ok(Some(next.clone()))
                })?
                .value;
        } else if !audits.is_empty() {
            store.commit_audited_at_head(
                &[AuditedChange::Replace {
                    collection: "tasks".into(),
                    record: next.clone(),
                }],
                &audits,
            )?;
            *task = store.get("tasks", &task.id)?.ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "Task disappeared / 找不到工作項目".into(),
                details: Default::default(),
            })?;
        }
    }
    Ok(compare(&task.fields, tip))
}

#[cfg(test)]
mod gate_tier_tests {
    use super::*;
    fn fields(reviews: Vec<JsonValue>) -> Fields {
        let mut f = Fields::new();
        f.insert(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        );
        f.insert("reviews".into(), JsonValue::Array(reviews));
        f
    }
    fn pass(tier: Option<&str>, advisory: bool) -> JsonValue {
        let mut row = Fields::new();
        row.insert("verdict".into(), text("PASS"));
        row.insert(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        );
        if let Some(tier) = tier {
            row.insert("reviewer_tier".into(), text(tier));
        }
        row.insert("advisory".into(), JsonValue::Bool(advisory));
        JsonValue::Object(row)
    }

    #[test]
    fn community_pass_does_not_satisfy_gate() {
        assert!(selected_pass(&fields(vec![pass(Some("community"), false)])).is_none());
        assert!(selected_pass(&fields(vec![pass(Some("verified"), true)])).is_none());
        assert!(selected_pass(&fields(vec![pass(Some("verified"), false)])).is_some());
        assert!(selected_pass(&fields(vec![pass(None, false)])).is_some());
        assert!(selected_pass(&fields(vec![pass(Some("legacy"), false)])).is_some());
        for tier in ["unknown", "", "signed", "other"] {
            assert!(selected_pass(&fields(vec![pass(Some(tier), false)])).is_none());
        }
        let mut row = pass(None, false);
        let JsonValue::Object(ref mut data) = row else {
            unreachable!()
        };
        data.insert("reviewer_tier".into(), JsonValue::Null);
        assert!(selected_pass(&fields(vec![row])).is_none());
    }
}
