//! Who may change a project's review mode, and the record of each change.

use super::{
    Fields, PROJECTS, ProjectStore, authority_write, load, one, policy_of, refuse, replace_policy,
    require_settings_change, text,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditObligation, AuditedChange, StatePorts, StoredRecord};

const MODES: [&str; 3] = ["standard", "t3-only", "off"];

pub(super) fn commit(
    state: &dyn StatePorts,
    row: StoredRecord,
    actor: &str,
    action: &str,
    mut data: Fields,
) -> Result<(), WeftonError> {
    let label = format!("review-mode:{}:{}:{}", row.id, row.version, action);
    let hex: String = label
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let key = format!("audit.obligation/{hex}");
    data.insert("outboxKey".into(), text(&key));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &text(&format!("project:{}", row.id)),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    super::settle_audited_commit(state.store().commit_audited_at_head(
        &[AuditedChange::Replace {
            collection: PROJECTS.into(),
            record: row,
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    ))
}

pub(super) fn commit_open(
    store: &ProjectStore,
    actor: &str,
    record: wefton_state_ports::store::InsertRecord,
    mut data: Fields,
) -> Result<StoredRecord, WeftonError> {
    let label = format!("review-mode:{}:open", record.id);
    let hex: String = label
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let key = format!("audit.obligation/{hex}");
    data.insert("outboxKey".into(), text(&key));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "project.open",
        &text(&format!("project:{}", record.id)),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let id = record.id.clone();
    super::settle_audited_commit(store._state.store().commit_audited_at_head(
        &[AuditedChange::Insert {
            collection: PROJECTS.into(),
            record,
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    ))?;
    store._state.store().get(PROJECTS, &id)?.ok_or_else(|| {
        refuse(
            ErrorCode::NotFound,
            "project not found / 找不到專案",
            one("reason", text("project_not_found")),
        )
    })
}

/// Move the former limits review mode into the policy section once.
pub(super) fn migrate(
    store: &ProjectStore,
    record: StoredRecord,
) -> Result<StoredRecord, WeftonError> {
    migrate_review_mode(store._state.as_ref(), record)
}

pub use wefton_state_ports::store::review_mode_migration::migrate_review_mode;

/// Sets `policy.review.mode`. Only a person or the project's current leader
/// may change it; each change is in the audit record.
pub fn set_review_mode(
    store: &ProjectStore,
    actor: &str,
    project_id: &str,
    mode: &str,
) -> Result<(), WeftonError> {
    if !MODES.contains(&mode) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "invalid review.mode: expected standard, t3-only or off / review.mode 無效：應為 standard、t3-only 或 off",
            one("reason", text("review_mode_invalid")),
        ));
    }
    let record = load(store, project_id)?;
    let section = |policy: &Fields| match policy.get("review") {
        Some(JsonValue::Object(review)) => review.clone(),
        _ => Fields::new(),
    };
    let before = wefton_mods::effective_review(&JsonValue::Object(policy_of(&record))).mode;
    authority_write(store, || {
        require_settings_change(store, actor, project_id)?;
        let holder = store._agents.current_leader(project_id)?;
        if let Some(agent) = wefton_policy_rules::rbac::agent_id_of(actor)
            && holder.as_deref() != Some(agent.as_str())
        {
            return Err(wefton_policy_rules::lead::leader_required(
                "project review mode set",
                Some(project_id),
                holder.as_deref(),
            ));
        }
        let mut updated = record.clone();
        let mut policy = policy_of(&updated);
        let mut review = section(&policy);
        review.insert("mode".to_owned(), text(mode));
        review.remove("chosenAt");
        policy.insert("review".to_owned(), JsonValue::Object(review));
        replace_policy(&mut updated, policy)?;
        let data = Fields::from([
            ("before".to_owned(), text(&before)),
            ("after".to_owned(), text(mode)),
        ]);
        commit(
            store._state.as_ref(),
            updated,
            actor,
            "policy.review_mode_set",
            data,
        )
    })
}

/// Give a new project the review mode chosen for this user at setup. A project
/// that already names a mode keeps it.
pub fn apply_setup_review(
    store: &ProjectStore,
    actor: &str,
    project_id: &str,
    mode: &str,
) -> Result<(), WeftonError> {
    if !MODES.contains(&mode) {
        return Ok(());
    }
    let record = load(store, project_id)?;
    let record = migrate(store, record)?;
    let mut updated = record.clone();
    let mut policy = policy_of(&updated);
    let mut review = match policy.get("review") {
        Some(JsonValue::Object(review)) => review.clone(),
        _ => Fields::new(),
    };
    if review.contains_key("mode") {
        return Ok(());
    }
    review.insert("mode".to_owned(), text(mode));
    review.insert("chosenAt".to_owned(), text("setup"));
    policy.insert("review".to_owned(), JsonValue::Object(review));
    replace_policy(&mut updated, policy)?;
    let data = Fields::from([
        ("after".to_owned(), text(mode)),
        ("chosenAt".to_owned(), text("setup")),
    ]);
    authority_write(store, || {
        commit(
            store._state.as_ref(),
            updated,
            actor,
            "policy.review_mode_set",
            data,
        )
    })
}
