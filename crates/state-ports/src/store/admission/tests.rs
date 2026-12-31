use super::*;
use crate::audit::relay::tests::{event, malformed_event};
use crate::store::{InsertRecord, StoredRecord};
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::WorkIdentity;

fn obligation(key: &str) -> AuditObligation {
    AuditObligation {
        key: key.into(),
        after_seq: 0,
        event: event(key),
    }
}

fn insert(collection: &str, id: &str) -> AuditedChange {
    AuditedChange::Insert {
        collection: collection.into(),
        record: InsertRecord {
            id: id.into(),
            fields: BTreeMap::new(),
        },
    }
}

fn replace(collection: &str, id: &str, version: u64) -> AuditedChange {
    AuditedChange::Replace {
        collection: collection.into(),
        record: StoredRecord {
            id: id.into(),
            version,
            fields: BTreeMap::new(),
        },
    }
}

fn delete(collection: &str, id: &str, version: u64) -> AuditedChange {
    AuditedChange::Delete {
        collection: collection.into(),
        id: id.into(),
        version,
    }
}

fn identity() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "q1".into(),
        scope: PlatformScope {
            os: "synthetic".into(),
            user_identity: "u1".into(),
            data_dir_identity: "root1".into(),
            project_id: Some("p1".into()),
        },
        reason_code: "result".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "r1".into(),
        session_id: "s1".into(),
        turn_id: None,
        attempt_id: "A".into(),
        request_message_ids: Vec::new(),
        task_ids: vec!["t1".into()],
        runtime_id: "runtime1".into(),
        mode: "work".into(),
        context_identity_ref: "context1".into(),
        owner_epoch: 7,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

fn fence(scope_collection: &str, scope_id: &str, claim_collection: &str) -> AuditedChange {
    AuditedChange::Fence {
        scope_collection: scope_collection.into(),
        scope_id: scope_id.into(),
        claim_collection: claim_collection.into(),
        identity: identity(),
    }
}

fn payload(name: &str, value: JsonValue) -> AuditedChange {
    AuditedChange::Insert {
        collection: "tasks".into(),
        record: InsertRecord {
            id: "t1".into(),
            fields: BTreeMap::from([(name.into(), value)]),
        },
    }
}

#[test]
fn admission_rejects_invalid_batches() {
    let event = obligation("audit.obligation/6531");
    let valid = insert("tasks", "t1");
    let mut cases = vec![
        ("empty mutating set", vec![], vec![event.clone()]),
        ("empty obligations", vec![valid.clone()], vec![]),
        (
            "fence without obligations",
            vec![fence("work-scopes", "p1/a1/r1", "work-claims")],
            vec![],
        ),
        (
            "duplicate target",
            vec![valid.clone(), replace("tasks", "t1", 7)],
            vec![event.clone()],
        ),
        (
            "duplicate key",
            vec![valid.clone()],
            vec![event.clone(), event.clone()],
        ),
        (
            "replace overflow",
            vec![replace("tasks", "t1", u64::MAX)],
            vec![event.clone()],
        ),
        (
            "zero replace version",
            vec![replace("tasks", "t1", 0)],
            vec![event.clone()],
        ),
        (
            "zero delete version",
            vec![delete("tasks", "t1", 0)],
            vec![event.clone()],
        ),
        (
            "invalid insert collection",
            vec![insert("../tasks", "t1")],
            vec![event.clone()],
        ),
        (
            "invalid replace collection",
            vec![replace("Tasks", "t1", 1)],
            vec![event.clone()],
        ),
        (
            "invalid delete collection",
            vec![delete("tasks/other", "t1", 1)],
            vec![event.clone()],
        ),
        (
            "empty collection",
            vec![insert("", "t1")],
            vec![event.clone()],
        ),
        (
            "empty insert id",
            vec![insert("tasks", "")],
            vec![event.clone()],
        ),
        (
            "empty replace id",
            vec![replace("tasks", "", 1)],
            vec![event.clone()],
        ),
        (
            "empty delete id",
            vec![delete("tasks", "", 1)],
            vec![event.clone()],
        ),
        (
            "protected collection",
            vec![insert("audit-obligations", "key")],
            vec![event.clone()],
        ),
        (
            "invalid scope collection",
            vec![valid.clone(), fence("../scope", "s1", "claims")],
            vec![event.clone()],
        ),
        (
            "invalid claim collection",
            vec![valid.clone(), fence("scopes", "s1", "../claims")],
            vec![event.clone()],
        ),
        (
            "empty scope id",
            vec![valid.clone(), fence("scopes", "", "claims")],
            vec![event.clone()],
        ),
        (
            "id in body",
            vec![payload("id", JsonValue::String("override".into()))],
            vec![event.clone()],
        ),
        (
            "version in body",
            vec![payload(
                "version",
                JsonValue::Number(JsonNumber::Unsigned(1)),
            )],
            vec![event.clone()],
        ),
        (
            "nonfinite body",
            vec![payload(
                "value",
                JsonValue::Number(JsonNumber::Float(f64::NAN)),
            )],
            vec![event.clone()],
        ),
        (
            "alias duplicate target",
            vec![
                insert("guidance_versions", "g1"),
                replace("guidance-versions", "g1", 1),
            ],
            vec![event.clone()],
        ),
    ];
    let mut no_attempt = fence("scopes", "s1", "claims");
    if let AuditedChange::Fence { identity, .. } = &mut no_attempt {
        identity.attempt_id.clear();
    }
    cases.push((
        "empty claim id",
        vec![valid.clone(), no_attempt],
        vec![event.clone()],
    ));
    let mut empty_key = event.clone();
    empty_key.key.clear();
    cases.push(("empty obligation key", vec![valid.clone()], vec![empty_key]));
    for key in [
        "other/6531",
        "audit.obligation/",
        "audit.obligation/6",
        "audit.obligation/GG",
        "audit.obligation/6A",
        "audit.obligation/ff",
    ] {
        cases.push((
            "malformed general key",
            vec![valid.clone()],
            vec![obligation(key)],
        ));
    }
    let mut changed_key = event.clone();
    changed_key.key = "audit.obligation/6532".into();
    cases.push(("event key mismatch", vec![valid.clone()], vec![changed_key]));
    let mut cursor = event.clone();
    cursor.after_seq = u64::MAX;
    cases.push(("cursor overflow", vec![valid.clone()], vec![cursor]));
    let mut other_cursor = obligation("audit.obligation/6532");
    other_cursor.after_seq = 1;
    cases.push((
        "mixed batch cursors",
        vec![valid.clone()],
        vec![event.clone(), other_cursor],
    ));

    let JsonValue::Object(base) = crate::audit::sanitized_audit_event_value(&event.event) else {
        panic!("fixture event");
    };
    for name in ["actor", "action", "scope", "correlationId", "data"] {
        let mut fields = base.clone();
        fields.remove(name);
        let mut malformed = event.clone();
        malformed.event = malformed_event(&JsonValue::Object(fields));
        cases.push(("missing event field", vec![valid.clone()], vec![malformed]));
    }
    for (name, value) in [
        ("actor", JsonValue::Null),
        ("action", JsonValue::Bool(false)),
        ("data", JsonValue::String("scalar".into())),
        ("data", JsonValue::Object(BTreeMap::new())),
    ] {
        let mut fields = base.clone();
        fields.insert(name.into(), value);
        let mut malformed = event.clone();
        malformed.event = malformed_event(&JsonValue::Object(fields));
        cases.push((
            "malformed event field",
            vec![valid.clone()],
            vec![malformed],
        ));
    }
    let mut fields = base.clone();
    fields.insert("unexpected".into(), JsonValue::Bool(true));
    let mut extra = event.clone();
    extra.event = malformed_event(&JsonValue::Object(fields));
    cases.push(("extra event field", vec![valid.clone()], vec![extra]));
    let mut deep = JsonValue::Null;
    for _ in 0..65 {
        deep = JsonValue::Array(vec![deep]);
    }
    cases.push((
        "unrepresentable depth",
        vec![payload("value", deep)],
        vec![event.clone()],
    ));
    cases.push((
        "invalid insert collection",
        vec![replace("tasks", "t1", 0), insert("../tasks", "t2")],
        vec![event.clone()],
    ));
    let public = crate::store::validate_audited_batch;
    for (name, changes, obligations) in cases {
        let message = match name {
            "invalid insert collection" => "invalid collection name: ../tasks",
            "invalid replace collection" => "invalid collection name: Tasks",
            "invalid delete collection" => "invalid collection name: tasks/other",
            "empty collection" => "invalid collection name: ",
            "invalid scope collection" => "invalid collection name: ../scope",
            "invalid claim collection" => "invalid collection name: ../claims",
            _ => "invalid audited batch",
        };
        assert_eq!(
            public(&changes, &obligations),
            validate_audited_batch(&changes, &obligations)
        );
        assert_eq!(
            validate_audited_batch(&changes, &obligations),
            Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: message.into(),
                details: BTreeMap::new(),
            }),
            "{name}"
        );
    }
    assert_eq!(
        public(std::slice::from_ref(&valid), std::slice::from_ref(&event)),
        Ok(())
    );
    assert_eq!(
        validate_audited_batch(
            std::slice::from_ref(&valid),
            &[obligation("audit.obligation/c3a9")]
        ),
        Ok(())
    );
    assert_eq!(
        validate_audited_batch(
            &[
                valid,
                replace("tasks", "t2", 7),
                delete("tasks", "t3", 2),
                fence("work-scopes", "p1/a1/r1", "work-claims"),
            ],
            std::slice::from_ref(&event)
        ),
        Ok(())
    );
    // A fence-only batch files its obligations anchored to the fence check.
    assert_eq!(
        validate_audited_batch(&[fence("work-scopes", "p1/a1/r1", "work-claims")], &[event]),
        Ok(())
    );
}
