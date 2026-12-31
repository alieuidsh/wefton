use super::{ErrorCode, JsonValue, WeftonError, turn_context_error};
use wefton_foundation::core_error::JsonNumber;
use wefton_state_ports::store::StorePort;

const COLLECTION: &str = "turn-dispatch-evidence";

fn key(session: &str, turn: &str, attempt: u32) -> String {
    format!(
        "{}:{}{}:{}:{attempt}",
        session.len(),
        session,
        turn.len(),
        turn
    )
}

pub(super) fn initial_change(
    session: &str,
    turn: &str,
    attempt: u32,
) -> wefton_state_ports::store::AuditedChange {
    use std::collections::BTreeMap;
    use wefton_state_ports::store::{AuditedChange, InsertRecord};
    AuditedChange::Insert {
        collection: COLLECTION.into(),
        record: InsertRecord {
            id: key(session, turn, attempt),
            fields: BTreeMap::from([
                ("session_id".into(), JsonValue::String(session.into())),
                ("turn_id".into(), JsonValue::String(turn.into())),
                (
                    "attempt".into(),
                    JsonValue::Number(JsonNumber::Unsigned(attempt.into())),
                ),
                ("state".into(), JsonValue::String("not_sent".into())),
            ]),
        },
    }
}

fn load_not_sent(
    store: &dyn StorePort,
    session: &str,
    turn: &str,
    attempt: u32,
) -> Result<wefton_state_ports::store::StoredRecord, WeftonError> {
    let missing = || turn_context_error(ErrorCode::Unsupported, "attempt_evidence_unavailable");
    if session.is_empty() || turn.is_empty() || attempt == 0 {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "attempt_evidence_invalid",
        ));
    }
    let record = store
        .get(COLLECTION, &key(session, turn, attempt))?
        .ok_or_else(missing)?;
    let string = |name: &str| match record.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if record.version == 0
        || string("session_id") != Some(session)
        || string("turn_id") != Some(turn)
        || record.fields.get("attempt")
            != Some(&JsonValue::Number(JsonNumber::Unsigned(attempt.into())))
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "attempt_evidence_invalid",
        ));
    }
    match string("state") {
        Some("not_sent") if !record.fields.contains_key("runtime_turn_ref") => Ok(record),
        Some("sending") if !record.fields.contains_key("runtime_turn_ref") => Err(
            turn_context_error(ErrorCode::Conflict, "dispatch_outcome_unknown"),
        ),
        Some("dispatched") if string("runtime_turn_ref").is_some_and(|value| !value.is_empty()) => {
            Err(turn_context_error(
                ErrorCode::Conflict,
                "attempt_already_dispatched",
            ))
        }
        _ => Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "attempt_evidence_invalid",
        )),
    }
}

pub(super) fn require_not_sent(
    store: &dyn StorePort,
    session: &str,
    turn: &str,
    attempt: u32,
) -> Result<(), WeftonError> {
    load_not_sent(store, session, turn, attempt).map(|_| ())
}

pub(super) fn mark_sending(
    store: &dyn StorePort,
    session: &str,
    turn: &str,
    attempt: u32,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    let mut record = load_not_sent(store, session, turn, attempt)?;
    record
        .fields
        .insert("state".into(), JsonValue::String("sending".into()));
    store.commit_batch(&[AuditedChange::Replace {
        collection: COLLECTION.into(),
        record,
    }])?;
    Ok(())
}

pub(super) fn mark_dispatched(
    store: &dyn StorePort,
    session: &str,
    turn: &str,
    attempt: u32,
    runtime_ref: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    if runtime_ref.is_empty() {
        return Err(turn_context_error(
            ErrorCode::Unsupported,
            "transport_accept_unconfirmed",
        ));
    }
    let mut row = store
        .get(COLLECTION, &key(session, turn, attempt))?
        .ok_or_else(|| {
            turn_context_error(ErrorCode::Unsupported, "attempt_evidence_unavailable")
        })?;
    if row.version == 0
        || row.fields.get("session_id") != Some(&JsonValue::String(session.into()))
        || row.fields.get("turn_id") != Some(&JsonValue::String(turn.into()))
        || row.fields.get("attempt")
            != Some(&JsonValue::Number(JsonNumber::Unsigned(attempt.into())))
        || row.fields.get("state") != Some(&JsonValue::String("sending".into()))
        || row.fields.contains_key("runtime_turn_ref")
    {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "dispatch_outcome_unknown",
        ));
    }
    row.fields
        .insert("state".into(), JsonValue::String("dispatched".into()));
    row.fields.insert(
        "runtime_turn_ref".into(),
        JsonValue::String(runtime_ref.into()),
    );
    store.commit_batch(&[AuditedChange::Replace {
        collection: COLLECTION.into(),
        record: row,
    }])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_command::turn_context::tests::FakeStore;
    use std::collections::BTreeMap;
    use wefton_state_ports::store::InsertRecord;

    #[test]
    fn missing_and_dispatched_refuse_but_not_sent_passes() {
        let store = FakeStore::default();
        let read = || require_not_sent(&store, "s", "t", 2);
        assert_eq!(read().unwrap_err().code, ErrorCode::Unsupported);
        let fields = BTreeMap::from([
            ("session_id".into(), JsonValue::String("s".into())),
            ("turn_id".into(), JsonValue::String("t".into())),
            ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(2))),
            ("state".into(), JsonValue::String("not_sent".into())),
        ]);
        let id = key("s", "t", 2);
        store
            .insert(
                COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields,
                },
            )
            .unwrap();
        assert!(read().is_ok());
        mark_sending(&store, "s", "t", 2).unwrap();
        let unknown = read().unwrap_err();
        assert_eq!(
            unknown.details.get("reason"),
            Some(&JsonValue::String("dispatch_outcome_unknown".into()))
        );
        assert_eq!(
            mark_dispatched(&store, "s", "t", 2, "").unwrap_err().code,
            ErrorCode::Unsupported
        );
        mark_dispatched(&store, "s", "t", 2, "runtime-turn").unwrap();
        assert_eq!(read().unwrap_err().code, ErrorCode::Conflict);
    }
}
