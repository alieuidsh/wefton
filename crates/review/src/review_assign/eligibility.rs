use super::*;
use wefton_state_ports::store::StoredRecord;

/// The same conservative author identities govern eligibility and vendor choice.
pub(super) fn author_ids(
    task: &StoredRecord,
) -> Result<std::collections::BTreeSet<String>, wefton_foundation::core_error::WeftonError> {
    let invalid = || {
        err_with_reason(
            ErrorCode::InvalidInput,
            "invalid author history",
            "review_author_history_invalid",
        )
    };
    let mut authors = wefton_state_ports::assignee::review_authors(&task.fields)?;
    if let Some(JsonValue::String(id)) = task.fields.get("assignee")
        && !id.is_empty()
    {
        authors.insert(id.clone());
    }
    for name in ["integrationResolvers", "integrationAuthors"] {
        let items = match task.fields.get(name) {
            None if !task.fields.contains_key("resolutionBatch") => continue,
            Some(JsonValue::Array(items)) if items.len() <= 4096 => items,
            _ => return Err(invalid()),
        };
        for item in items {
            let JsonValue::String(actor) = item else {
                return Err(invalid());
            };
            if name == "integrationResolvers"
                && actor
                    .strip_prefix("human:")
                    .is_some_and(|s| !s.trim().is_empty())
            {
                continue;
            }
            let principal = actor.strip_prefix("agent:").unwrap_or(actor);
            let suffix = principal.strip_prefix("agent_").ok_or_else(invalid)?;
            if suffix.is_empty()
                || !suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err(invalid());
            }
            authors.insert(principal.to_owned());
        }
    }
    Ok(authors)
}

pub(super) fn independent(task: &StoredRecord, id: &str) -> bool {
    history(task, id) == Some(true)
}

pub(super) fn history(task: &StoredRecord, id: &str) -> Option<bool> {
    Some(!author_ids(task).ok()?.contains(id))
}

#[cfg(test)]
mod author_evidence_tests {
    #[test]
    fn unreadable_held_by_never_makes_a_reviewer_independent() {
        let task = wefton_state_ports::store::StoredRecord {
            id: "task".into(),
            version: 1,
            fields: [(
                "heldBy".into(),
                super::JsonValue::Array(vec![super::JsonValue::Null]),
            )]
            .into(),
        };
        assert!(!super::independent(&task, "agent_previous"));
    }
}
