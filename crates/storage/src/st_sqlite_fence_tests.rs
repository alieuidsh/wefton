use super::*;
use std::time::Duration;
use wefton_contracts::platform_records::PlatformScope;
use wefton_state_ports::store::{InsertRecord, StorePort, work_claim::claim_fields};

#[test]
fn complete_fences_accept_only_the_current_claim_and_root() {
    let root = std::env::temp_dir().join(format!("wefton-fence-complete-{}", std::process::id()));
    let dir = root.join("projects/p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let identity = WorkIdentity {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "q1".into(),
        scope: PlatformScope {
            os: "test".into(),
            user_identity: "u".into(),
            data_dir_identity: root.to_string_lossy().into_owned(),
            project_id: Some("p1".into()),
        },
        reason_code: "test".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "r1".into(),
        session_id: "s1".into(),
        turn_id: None,
        attempt_id: "a".into(),
        request_message_ids: vec!["m".into()],
        task_ids: vec!["t".into()],
        runtime_id: "runtime".into(),
        mode: "test".into(),
        context_identity_ref: "c".into(),
        owner_epoch: 7,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    for (scopes, claims) in [
        ("work-scopes", "work-claims"),
        ("recovery-work-scope", "recovery-dispatch-claims"),
    ] {
        store
            .insert(
                scopes,
                &InsertRecord {
                    id: "p1/a1/r1".into(),
                    fields: BTreeMap::from([
                        (
                            "ownerEpoch".into(),
                            JsonValue::Number(JsonNumber::Unsigned(7)),
                        ),
                        ("activeAttemptId".into(), JsonValue::String("a".into())),
                    ]),
                },
            )
            .unwrap();
        store
            .insert(
                claims,
                &InsertRecord {
                    id: "a".into(),
                    fields: claim_fields(&identity),
                },
            )
            .unwrap();
        let mut db = super::super::sqlite_engine::open(&dir, Duration::ZERO, false)
            .unwrap()
            .unwrap();
        let verify = |db: &mut rusqlite::Connection, scope, claim, id: &WorkIdentity| {
            super::super::sqlite_engine::commit_in_transaction(
                db,
                super::super::sqlite_engine::Budget::new(Duration::ZERO),
                |tx| check(tx, &store, scope, "p1/a1/r1", claim, id),
            )
        };
        assert_eq!(verify(&mut db, scopes, claims, &identity), Ok(()));
        let mut stale = identity.clone();
        stale.task_ids.push("other".into());
        assert_eq!(verify(&mut db, scopes, claims, &stale), Err(lost()));
        let mut wrong_root = identity.clone();
        wrong_root.scope.data_dir_identity.push_str("-wrong");
        assert_eq!(
            verify(&mut db, scopes, claims, &wrong_root),
            Err(unavailable())
        );
        assert_eq!(
            verify(&mut db, scopes, "wrong-claims", &identity),
            Err(unavailable())
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
#[test]
fn fence_accepts_verbatim_prefixed_local_drive_identity() {
    let root = std::env::temp_dir().join(format!("wefton-fence-verbatim-{}", std::process::id()));
    let dir = root.join("projects/p1");
    let store = super::super::open_file_store(super::super::FileStoreOptions {
        dir: dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let identity = WorkIdentity {
        interface_revision: "1".into(),
        schema_version: 1,
        request_id: "q1".into(),
        scope: PlatformScope {
            os: "test".into(),
            user_identity: "u".into(),
            data_dir_identity: format!(r"\\?\{}", root.to_string_lossy()),
            project_id: Some("p1".into()),
        },
        reason_code: "test".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "r1".into(),
        session_id: "s1".into(),
        turn_id: None,
        attempt_id: "a".into(),
        request_message_ids: vec!["m".into()],
        task_ids: vec!["t".into()],
        runtime_id: "runtime".into(),
        mode: "test".into(),
        context_identity_ref: "c".into(),
        owner_epoch: 7,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    store
        .insert(
            "work-scopes",
            &InsertRecord {
                id: "p1/a1/r1".into(),
                fields: BTreeMap::from([
                    (
                        "ownerEpoch".into(),
                        JsonValue::Number(JsonNumber::Unsigned(7)),
                    ),
                    ("activeAttemptId".into(), JsonValue::String("a".into())),
                ]),
            },
        )
        .unwrap();
    store
        .insert(
            "work-claims",
            &InsertRecord {
                id: "a".into(),
                fields: claim_fields(&identity),
            },
        )
        .unwrap();
    let mut db = super::super::sqlite_engine::open(&dir, Duration::ZERO, false)
        .unwrap()
        .unwrap();
    let accepted = super::super::sqlite_engine::commit_in_transaction(
        &mut db,
        super::super::sqlite_engine::Budget::new(Duration::ZERO),
        |tx| {
            check(
                tx,
                &store,
                "work-scopes",
                "p1/a1/r1",
                "work-claims",
                &identity,
            )
        },
    );
    assert_eq!(accepted, Ok(()));
    let mut wrong_root = identity.clone();
    wrong_root.scope.data_dir_identity.push_str("-wrong");
    let refused = super::super::sqlite_engine::commit_in_transaction(
        &mut db,
        super::super::sqlite_engine::Budget::new(Duration::ZERO),
        |tx| {
            check(
                tx,
                &store,
                "work-scopes",
                "p1/a1/r1",
                "work-claims",
                &wrong_root,
            )
        },
    );
    assert_eq!(refused, Err(unavailable()));
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
