use super::*;
use wefton_contracts::turn_text::FinalAnswer;
fn single_verdict(final_answer: &FinalAnswer, task_id: &str) -> Option<(String, String)> {
    let mut found: Option<(Verdict, String)> = None;
    for directive in review_directives_of(final_answer.text()) {
        if matches!(
            directive,
            ReviewDirective::Malformed {
                kind: DirectiveKind::Verdict,
                ..
            }
        ) {
            return None;
        }
        if let ReviewDirective::Verdict {
            verdict,
            task_id: named,
            summary,
            ..
        } = directive
        {
            if found.is_some() {
                return None;
            }
            if named.as_deref().is_some_and(|named| named != task_id) {
                return None;
            }
            found = Some((verdict, summary));
        }
    }
    found.map(|(verdict, summary)| {
        (
            match verdict {
                Verdict::Pass => "PASS",
                Verdict::Fail => "FAIL",
            }
            .to_string(),
            summary,
        )
    })
}

fn addresses_request(row: &wefton_state_ports::store::StoredRecord, request_id: &str) -> bool {
    match row.fields.get("addressed_message_ids") {
        Some(JsonValue::Array(ids)) => ids.iter().any(|id| match id {
            JsonValue::String(id) => id == request_id,
            _ => false,
        }),
        _ => false,
    }
}

fn active_reviewer<'a>(
    task: &'a wefton_state_ports::store::StoredRecord,
    request_id: &str,
) -> Option<&'a str> {
    let fields = &task.fields;
    let revision = match fields.get("reportRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok()?,
        _ => 1,
    };
    let exhausted = fields.get("reviewExhaustedRevision")
        == Some(&JsonValue::Number(JsonNumber::Unsigned(revision)));
    let request = JsonValue::String(request_id.into());
    if fields.get("reviewPartsRevision") == fields.get("reportRevision")
        && let Some(JsonValue::Object(parts)) = fields.get("reviewParts")
        && !parts.is_empty()
    {
        let (id, entry) = parts.iter().find_map(|(id, entry)| {
            if let JsonValue::Object(entry) = entry
                && entry.get("request") == Some(&request)
            {
                Some((id, entry))
            } else {
                None
            }
        })?;
        if fields.get("reviewPartsSuperseded") == fields.get("reportRevision")
            || matches!(fields.get("reviewPartVerdicts"),Some(JsonValue::Object(done)) if done.contains_key(id))
            || (exhausted
                && match fields.get("reviewExhaustedSets") {
                    Some(JsonValue::Array(sets)) => {
                        sets.contains(&JsonValue::String(format!("{revision}:{id}")))
                    }
                    _ => true,
                })
        {
            return None;
        }
        if let Some(JsonValue::String(r)) = entry.get("reviewer") {
            return Some(r);
        }
        return None;
    }
    if !exhausted
        && fields.get("reviewRequestMessageId") == Some(&request)
        && let Some(JsonValue::String(r)) = fields.get("reviewerAgentId")
    {
        return Some(r);
    }
    None
}

pub(super) fn review_request_superseded(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    project: &str,
    task_id: &str,
    request_id: &str,
) -> bool {
    let Ok(store) = state.project_store(project) else {
        return false;
    };
    let Ok(Some(task)) = store.get("tasks", task_id) else {
        return false;
    };
    task.fields.get("projectId") == Some(&JsonValue::String(project.to_owned()))
        && (task.fields.contains_key("reviewRequestMessageId")
            || task.fields.contains_key("reviewParts"))
        && active_reviewer(&task, request_id).is_none()
}

pub(super) fn timer_verdict_retry(
    state: &Arc<dyn wefton_state_ports::store::StatePorts>,
    review: &dyn wefton_feature_ports::review::ReviewService,
    project: &str,
    task_id: &str,
    request_id: &str,
) -> runner_svc::timers::VerdictRetry {
    use runner_svc::timers::VerdictRetry;
    if review_request_superseded(state, project, task_id, request_id) {
        return VerdictRetry::NoVerdict;
    }
    let Ok(store) = state.project_store(project) else {
        return VerdictRetry::Failed;
    };
    let task = match store.get("tasks", task_id) {
        Ok(Some(task)) => task,
        Ok(None) => return VerdictRetry::Failed,
        Err(_) => return VerdictRetry::Failed,
    };
    let Some(reviewer) = active_reviewer(&task, request_id)
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
    else {
        return VerdictRetry::NoVerdict;
    };
    let rows = match store.list("settled-replies", &|row| {
        row.fields.get("project_id") == Some(&JsonValue::String(project.to_string()))
            && row.fields.get("agent_id") == Some(&JsonValue::String(reviewer.clone()))
            && addresses_request(row, request_id)
    }) {
        Ok(rows) => rows,
        Err(_) => return VerdictRetry::Failed,
    };
    let latest = rows.iter().max_by(|left, right| left.id.cmp(&right.id));
    // The one decoder: only a final answer is read for a verdict. The
    // kept draft of a dead turn, the canned notice, and a row without the
    // mark all read as early and record nothing here.
    let Some(final_answer) = latest.and_then(|row| match row.fields.get("reply") {
        Some(JsonValue::String(reply)) => wefton_contracts::turn_text::TurnText::from_stored(
            reply.clone(),
            row.fields.get("early").and_then(|mark| match mark {
                JsonValue::Bool(mark) => Some(*mark),
                _ => None,
            }),
        )
        .final_answer(),
        _ => None,
    }) else {
        return VerdictRetry::NoVerdict;
    };
    let Some((verdict, summary)) = single_verdict(&final_answer, task_id) else {
        return VerdictRetry::NoVerdict;
    };
    match review.record_review(
        task_id,
        &format!("agent:{reviewer}"),
        &reviewer,
        &verdict,
        Some(&summary),
        Some(request_id),
    ) {
        Ok(_) => VerdictRetry::Recorded,
        Err(_) => VerdictRetry::Failed,
    }
}

#[test]
fn timer_freeze_is_owned_by_one_part() {
    let part = |id: &str, reviewer: &str| {
        JsonValue::Object(BTreeMap::from([
            ("request".into(), JsonValue::String(id.into())),
            ("reviewer".into(), JsonValue::String(reviewer.into())),
        ]))
    };
    let rev = JsonValue::Number(JsonNumber::Unsigned(1));
    let task = wefton_state_ports::store::StoredRecord {
        id: "task".into(),
        version: 1,
        fields: BTreeMap::from([
            ("reportRevision".into(), rev.clone()),
            ("reviewPartsRevision".into(), rev.clone()),
            ("reviewExhaustedRevision".into(), rev),
            (
                "reviewExhaustedSets".into(),
                JsonValue::Array(vec![JsonValue::String("1:p1".into())]),
            ),
            (
                "reviewParts".into(),
                JsonValue::Object(BTreeMap::from([
                    ("p1".into(), part("a", "first")),
                    ("p2".into(), part("b", "second")),
                ])),
            ),
        ]),
    };
    assert_eq!(active_reviewer(&task, "a"), None);
    assert_eq!(active_reviewer(&task, "b"), Some("second"));
    assert_eq!(active_reviewer(&task, "old"), None);
}
