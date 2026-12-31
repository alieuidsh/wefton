//! A bounded lift of pacing for one project and runtime. It never lifts an
//! exhausted window or a failure hold.
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord, StatePorts};

const COLLECTION: &str = "pacing-lifts";

fn millis(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn pacing_lifted(
    state: &dyn StatePorts,
    project: &str,
    runtime: &str,
    now: SystemTime,
) -> Result<bool, WeftonError> {
    let row = state.project_store(project)?.get(COLLECTION, runtime)?;
    Ok(row.is_some_and(|row| {
        matches!(row.fields.get("until_ms"),
            Some(JsonValue::Number(JsonNumber::Unsigned(until))) if *until > millis(now))
    }))
}

/// Records that pacing does not hold `runtime` for `project` until `until`.
pub fn lift_pacing(
    state: &dyn StatePorts,
    project: &str,
    runtime: &str,
    until: SystemTime,
    actor: &str,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    let fields = [
        (
            "until_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(millis(until))),
        ),
        ("actor".into(), JsonValue::String(actor.into())),
    ]
    .into();
    let change = match store.get(COLLECTION, runtime)? {
        Some(mut record) => {
            record.fields = fields;
            AuditedChange::Replace {
                collection: COLLECTION.into(),
                record,
            }
        }
        None => AuditedChange::Insert {
            collection: COLLECTION.into(),
            record: InsertRecord {
                id: runtime.into(),
                fields,
            },
        },
    };
    let id = format!("pacing-lift:{project}:{runtime}:{}", millis(until));
    let key = format!(
        "audit.obligation/{}",
        id.bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "runtime.pacing_lifted",
        &JsonValue::String(format!("runtime:{runtime}")),
        &JsonValue::String(project.into()),
        &JsonValue::Object(
            [
                ("outboxKey".into(), JsonValue::String(key.clone())),
                (
                    "until_ms".into(),
                    JsonValue::String(millis(until).to_string()),
                ),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    store.commit_audited_at_head(
        &[change],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    Ok(())
}
