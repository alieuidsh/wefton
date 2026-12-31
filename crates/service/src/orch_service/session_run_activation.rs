use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "authorization activation is unavailable".into(),
        details: [(
            "reason".into(),
            JsonValue::String("authorization_unavailable".into()),
        )]
        .into_iter()
        .collect(),
    }
}

pub(super) fn staged_default(role: &wefton_policy_rules::rbac::AgentRole) -> Option<&'static str> {
    match role {
        wefton_policy_rules::rbac::AgentRole::Leader => {
            Some(wefton_policy_rules::rbac::SESSION_RUN_ACTION)
        }
        wefton_policy_rules::rbac::AgentRole::Worker
        | wefton_policy_rules::rbac::AgentRole::Reviewer
        | wefton_policy_rules::rbac::AgentRole::Researcher
        | wefton_policy_rules::rbac::AgentRole::Dispatcher
        | wefton_policy_rules::rbac::AgentRole::Integrator => None,
    }
}

pub(super) fn prepare(record: &StoredRecord) -> Result<StoredRecord, WeftonError> {
    if record.id != "current" || record.version == 0 {
        return Err(unavailable());
    }
    let revision = match record.fields.get("authorizationRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) if *value > 0 => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value > 0 => *value as u64,
        _ => return Err(unavailable()),
    };
    let Some(next) = revision.checked_add(1) else {
        return Err(unavailable());
    };
    if !matches!(record.fields.get("roleGrants"), Some(JsonValue::Object(_)))
        || !matches!(record.fields.get("nativeWriters"), Some(JsonValue::Array(items)) if items.is_empty())
        || !matches!(record.fields.get("nativeLaunchIntents"), Some(JsonValue::Array(items)) if items.is_empty())
        || !matches!(
            record.fields.get("nativeFence"),
            Some(JsonValue::Bool(false))
        )
    {
        return Err(unavailable());
    }
    let mut candidate = record.clone();
    candidate.fields.insert(
        "authorizationRevision".into(),
        JsonValue::Number(JsonNumber::Unsigned(next)),
    );
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record() -> StoredRecord {
        StoredRecord {
            id: "current".into(),
            version: 9,
            fields: [
                (
                    "authorizationRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(7)),
                ),
                (
                    "roleGrants".into(),
                    JsonValue::Object(
                        [
                            (
                                "worker".into(),
                                JsonValue::Array(vec![JsonValue::String("session.run".into())]),
                            ),
                            ("leader".into(), JsonValue::Array(vec![])),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                ),
                ("nativeWriters".into(), JsonValue::Array(vec![])),
                ("nativeLaunchIntents".into(), JsonValue::Array(vec![])),
                ("nativeFence".into(), JsonValue::Bool(false)),
                ("extension".into(), JsonValue::String("retained".into())),
            ]
            .into_iter()
            .collect(),
        }
    }
    #[test]
    fn candidate_default_is_leader_only() {
        use wefton_policy_rules::rbac::AgentRole;
        assert_eq!(staged_default(&AgentRole::Leader), Some("session.run"));
        assert_eq!(staged_default(&AgentRole::Worker), None);
        assert_eq!(staged_default(&AgentRole::Reviewer), None);
    }
    #[test]
    fn prepares_one_revision_without_changing_snapshot_or_grants() {
        let original = record();
        let result = prepare(&original).unwrap();
        assert_eq!(result.id, "current");
        assert_eq!(result.version, 9);
        assert_eq!(
            result.fields.get("authorizationRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(8)))
        );
        assert_eq!(
            original.fields.get("authorizationRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(7)))
        );
        for key in [
            "roleGrants",
            "nativeWriters",
            "nativeLaunchIntents",
            "nativeFence",
            "extension",
        ] {
            assert_eq!(result.fields.get(key), original.fields.get(key));
        }
    }
    #[test]
    fn refuses_exhausted_missing_and_unsettled_state() {
        let mut cases = Vec::new();
        let mut value = record();
        value.fields.insert(
            "authorizationRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        );
        cases.push(value);
        let mut value = record();
        value.fields.remove("roleGrants");
        cases.push(value);
        let mut value = record();
        value.fields.insert(
            "nativeWriters".into(),
            JsonValue::Array(vec![JsonValue::Null]),
        );
        cases.push(value);
        let mut value = record();
        value.fields.insert(
            "nativeLaunchIntents".into(),
            JsonValue::Array(vec![JsonValue::Null]),
        );
        cases.push(value);
        let mut value = record();
        value
            .fields
            .insert("nativeFence".into(), JsonValue::Bool(true));
        cases.push(value);
        let mut value = record();
        value.version = 0;
        cases.push(value);
        for value in cases {
            let err = prepare(&value).unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden);
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("authorization_unavailable".into()))
            );
        }
    }
    #[test]
    fn refuses_bad_missing_and_wrong_type_revisions_and_required_native_fields() {
        for revision in [
            None,
            Some(JsonValue::Number(JsonNumber::Unsigned(0))),
            Some(JsonValue::Number(JsonNumber::Signed(0))),
            Some(JsonValue::Number(JsonNumber::Signed(-1))),
            Some(JsonValue::Number(JsonNumber::Float(7.0))),
            Some(JsonValue::String("7".into())),
            Some(JsonValue::Null),
        ] {
            let mut value = record();
            match revision {
                Some(revision) => {
                    value
                        .fields
                        .insert("authorizationRevision".into(), revision);
                }
                None => {
                    value.fields.remove("authorizationRevision");
                }
            }
            let error = prepare(&value).unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("authorization_unavailable".into()))
            );
        }
        let mut wrong_id = record();
        wrong_id.id = "other".into();
        assert!(prepare(&wrong_id).is_err());
        for key in ["nativeWriters", "nativeLaunchIntents", "nativeFence"] {
            let mut value = record();
            value.fields.remove(key);
            let error = prepare(&value).unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("authorization_unavailable".into()))
            );
        }
    }
}
