use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

use super::{AuditObligation, AuditedChange};

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid audited batch".to_string(),
        details: BTreeMap::new(),
    }
}

pub(crate) fn canonical(name: &str) -> &str {
    match name {
        "guidance_versions" => "guidance-versions",
        "guidance_heads" => "guidance-heads",
        "budget_reservations" => "budget-reservations",
        "review_copy_bindings" => "review-copy-bindings",
        "review_copy_sequences" => "review-copy-sequences",
        // The fix-loop resync commits here; storage already maps it.
        "review_fix_loops" => "review-fix-loops",
        other => other,
    }
}

pub(crate) fn collection_valid(name: &str) -> bool {
    let mut bytes = canonical(name).bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(crate) fn valid_obligation_key(key: &str) -> bool {
    let Some(hex) = key.strip_prefix("audit.obligation/") else {
        return false;
    };
    if hex.is_empty()
        || hex.len() % 2 != 0
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    let nibble = |b: u8| {
        if b.is_ascii_digit() {
            b - b'0'
        } else {
            b - b'a' + 10
        }
    };
    let (pairs, _) = hex.as_bytes().as_chunks::<2>();
    let decoded = pairs
        .iter()
        .map(|pair| (nibble(pair[0]) << 4) | nibble(pair[1]))
        .collect::<Vec<_>>();
    std::str::from_utf8(&decoded).is_ok()
}

fn valid_json(value: &JsonValue) -> bool {
    let mut stack = vec![(value, 0)];
    while let Some((value, depth)) = stack.pop() {
        if depth > 64 || matches!(value, JsonValue::Number(JsonNumber::Float(f)) if !f.is_finite())
        {
            return false;
        }
        match value {
            JsonValue::Object(fields) => stack.extend(fields.values().map(|v| (v, depth + 1))),
            JsonValue::Array(items) => stack.extend(items.iter().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    true
}

pub(crate) fn valid_event_value(value: &JsonValue, key: &str) -> bool {
    let JsonValue::Object(event) = value else {
        return false;
    };
    event.len() == 5
        && matches!(event.get("actor"), Some(JsonValue::String(_)))
        && matches!(event.get("action"), Some(JsonValue::String(_)))
        && event.contains_key("scope")
        && event.contains_key("correlationId")
        && matches!(event.get("data"), Some(JsonValue::Object(data))
            if matches!(data.get("outboxKey"), Some(JsonValue::String(stored)) if stored == key))
        && ["scope", "correlationId", "data"]
            .iter()
            .all(|field| event.get(*field).is_some_and(valid_json))
}

pub(crate) fn validate_audited_batch(
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
) -> Result<(), WeftonError> {
    for change in changes {
        let (first, second) = match change {
            AuditedChange::Insert { collection, .. }
            | AuditedChange::Replace { collection, .. }
            | AuditedChange::Delete { collection, .. } => (collection, None),
            AuditedChange::Fence {
                scope_collection,
                claim_collection,
                ..
            } => (scope_collection, Some(claim_collection)),
        };
        for collection in std::iter::once(first).chain(second) {
            if !collection_valid(collection) {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: format!("invalid collection name: {collection}"),
                    details: BTreeMap::new(),
                });
            }
        }
    }
    let mut targets = BTreeSet::new();
    let mut fenced = false;
    for change in changes {
        let (collection, id, version, fields) = match change {
            AuditedChange::Insert { collection, record } => {
                (collection, &record.id, None, Some(&record.fields))
            }
            AuditedChange::Replace { collection, record } => {
                if record.version.checked_add(1).is_none() {
                    return Err(invalid());
                }
                (
                    collection,
                    &record.id,
                    Some(record.version),
                    Some(&record.fields),
                )
            }
            AuditedChange::Delete {
                collection,
                id,
                version,
            } => (collection, id, Some(*version), None),
            AuditedChange::Fence {
                scope_collection,
                scope_id,
                claim_collection,
                identity,
            } => {
                if !collection_valid(scope_collection)
                    || !collection_valid(claim_collection)
                    || scope_id.is_empty()
                    || identity.attempt_id.is_empty()
                {
                    return Err(invalid());
                }
                fenced = true;
                continue;
            }
        };
        if !collection_valid(collection)
            || collection == "audit-obligations"
            || id.is_empty()
            || version == Some(0)
            || fields.is_some_and(|fields| {
                fields.contains_key("id")
                    || fields.contains_key("version")
                    || !fields.values().all(valid_json)
            })
            || !targets.insert((canonical(collection), id.as_str()))
        {
            return Err(invalid());
        }
    }
    // A batch that only checks a work fence still files its audit obligations
    // anchored to that check: a run-lease grant commits its lease separately,
    // in its own transaction, before it fences the launch.
    if (targets.is_empty() && !fenced) || obligations.is_empty() {
        return Err(invalid());
    }
    let mut keys = BTreeSet::new();
    let cursor = obligations[0].after_seq;
    for obligation in obligations {
        if !valid_obligation_key(&obligation.key)
            || obligation.after_seq == u64::MAX
            || obligation.after_seq != cursor
            || !keys.insert(&obligation.key)
            || !valid_event_value(
                crate::audit::sanitized_audit_event_value(&obligation.event),
                &obligation.key,
            )
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
