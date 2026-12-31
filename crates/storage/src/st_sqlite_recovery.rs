use std::collections::{BTreeMap, BTreeSet};

use rusqlite::OptionalExtension;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
#[cfg(test)]
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::audit::{AuditRecord, sanitized_audit_event_value};
use wefton_state_ports::store::{AuditObligation, AuditedChange, DurableCommit, StoredRecord};

use super::{StorageStatePorts, sqlite_audited, sqlite_crud, sqlite_engine};

fn unconfirmed(keys: &[String]) -> WeftonError {
    sqlite_audited::refused(
        ErrorCode::IoError,
        "audit commit unconfirmed",
        "audit_commit_unconfirmed",
        JsonValue::String("unconfirmed".to_string()),
        keys.to_vec(),
    )
}

fn event_matches(record: &AuditRecord, obligation: &AuditObligation) -> bool {
    let event = JsonValue::Object(BTreeMap::from([
        ("actor".to_string(), JsonValue::String(record.actor.clone())),
        (
            "action".to_string(),
            JsonValue::String(record.action.clone()),
        ),
        ("scope".to_string(), record.scope.clone()),
        ("correlationId".to_string(), record.correlation_id.clone()),
        ("data".to_string(), record.data.clone()),
    ]));
    crate::st_audit_log::canonical_json(&event)
        == crate::st_audit_log::canonical_json(sanitized_audit_event_value(&obligation.event))
}

impl StorageStatePorts {
    #[allow(dead_code)]
    pub(crate) fn recover_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        let changes = sqlite_audited::canonical_plan(&self._store, changes, obligations)?;
        let keys: Vec<String> = obligations.iter().map(|item| item.key.clone()).collect();
        let fail = || unconfirmed(&keys);
        let dir = &self._store._options.dir;
        let root = if dir
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "projects")
        {
            dir.parent().and_then(|p| p.parent())
        } else {
            Some(dir.as_path())
        }
        .ok_or_else(fail)?;
        if !root.is_absolute()
            || crate::st_audit_log::bound_file(&self._audit).parent() != Some(root)
        {
            return Err(fail());
        }
        // Barrier lock files only, never sqlite writes; pinned when the store is.
        let barrier_store = match self._store.must_exist_pin() {
            Some(pin) => super::open_pinned_file_store(
                pin,
                super::FileStoreOptions {
                    dir: root.to_path_buf(),
                    lock_timeout: self._store._options.lock_timeout,
                    max_cache_bytes: 0,
                },
            ),
            None => super::open_file_store(super::FileStoreOptions {
                dir: root.to_path_buf(),
                lock_timeout: self._store._options.lock_timeout,
                max_cache_bytes: 0,
            }),
        };
        let retry = wefton_state_ports::store::reservation::Reservation::new(
            &barrier_store,
            self._store._options.lock_timeout,
        );
        let plan = sqlite_audited::reservation::Plan {
            store: &barrier_store,
            path: &root.join("locks/audit-obligations.lock"),
            relative: dir.strip_prefix(root).map_err(|_| fail())?,
            retry: retry.clone(),
        };
        let Some(mut db) = sqlite_engine::open(dir, retry.remaining(), false)? else {
            return Err(fail());
        };
        let mut planned = Vec::new();
        let mut sources = Vec::new();
        for change in &changes {
            let (collection, id, version, operation, after) = match change {
                AuditedChange::Insert { collection, record } => (
                    collection,
                    &record.id,
                    1,
                    "insert",
                    Some(StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        fields: record.fields.clone(),
                    }),
                ),
                AuditedChange::Replace { collection, record } => {
                    let mut after = record.clone();
                    after.version = after.version.checked_add(1).ok_or_else(fail)?;
                    (
                        collection,
                        &record.id,
                        after.version,
                        "replace",
                        Some(after),
                    )
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => (collection, id, *version, "delete", None),
                AuditedChange::Fence { .. } => continue,
            };
            let collection = sqlite_crud::route(&self._store, collection)?;
            sources.push(JsonValue::Object(BTreeMap::from([
                (
                    "collection".to_string(),
                    JsonValue::String(collection.to_string()),
                ),
                ("id".to_string(), JsonValue::String(id.clone())),
                (
                    "version".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(version)),
                ),
                (
                    "operation".to_string(),
                    JsonValue::String(operation.to_string()),
                ),
            ])));
            planned.push((collection.to_string(), id.clone(), operation, after));
        }
        let mut bodies = Vec::new();
        for (ordinal, item) in obligations.iter().enumerate() {
            let body = JsonValue::Object(BTreeMap::from([
                ("key".to_string(), JsonValue::String(item.key.clone())),
                (
                    "after_seq".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(item.after_seq)),
                ),
                ("batch_key".to_string(), JsonValue::String(keys[0].clone())),
                (
                    "batch_keys".to_string(),
                    JsonValue::Array(keys.iter().cloned().map(JsonValue::String).collect()),
                ),
                (
                    "ordinal".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(ordinal as u64)),
                ),
                ("sources".to_string(), JsonValue::Array(sources.clone())),
                (
                    "event".to_string(),
                    sanitized_audit_event_value(&item.event).clone(),
                ),
            ]));
            bodies.push(crate::st_audit_log::canonical_json(&body));
        }
        let sqlite_audited::reservation::Reserved {
            tx,
            audit,
            barrier: _barrier,
        } = plan.reserve(&mut db, Some(&self._audit), None)?;
        let mut head = audit.ok_or_else(fail)?.pin()?;
        for (collection, id, _, after) in &planned {
            let actual = sqlite_crud::row(&tx, collection, id)?.map(|(row, _)| row);
            let matches = match (actual.as_ref(), after.as_ref()) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.id == b.id
                        && a.version == b.version
                        && crate::st_audit_log::canonical_json(&JsonValue::Object(a.fields.clone()))
                            == crate::st_audit_log::canonical_json(&JsonValue::Object(
                                b.fields.clone(),
                            ))
                }
                _ => false,
            };
            if !matches {
                return Err(fail());
            }
        }
        let mut remaining_keys = Vec::new();
        let mut remaining_bodies = Vec::new();
        for (key, body) in keys.iter().zip(&bodies) {
            let present: Option<(i64, String, i64)> = tx.query_row(
                "SELECT version,body,protected_pending FROM records WHERE collection='audit-obligations' AND id=?1",
                [key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional().map_err(sqlite_engine::sqlite_error)?;
            match present {
                Some((1, actual, 1)) if actual == *body => {
                    remaining_keys.push(key.clone());
                    remaining_bodies.push(body.clone());
                }
                None => {}
                _ => return Err(fail()),
            }
        }
        if remaining_keys.is_empty() {
            return Err(fail());
        }
        let mut expected = BTreeSet::new();
        for (collection, id, _, _) in &planned {
            for key in &remaining_keys {
                expected.insert((collection.clone(), id.clone(), key.clone()));
            }
        }
        let mut actual = BTreeSet::new();
        {
            let mut query = tx.prepare("SELECT collection,record_id,obligation_key FROM pending_sources WHERE batch_key=?1")
                .map_err(sqlite_engine::sqlite_error)?;
            let rows = query
                .query_map([&keys[0]], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(sqlite_engine::sqlite_error)?;
            for row in rows {
                actual.insert(row.map_err(sqlite_engine::sqlite_error)?);
            }
        }
        if actual != expected {
            return Err(fail());
        }
        if head.tail < obligations[0].after_seq {
            return Err(fail());
        }
        let mut previous = obligations[0].after_seq;
        let mut missing = false;
        for obligation in obligations {
            let found = head.find(&obligation.key)?;
            if found.len() > 1 {
                return Err(fail());
            }
            if let Some(row) = found.first() {
                if missing || row.seq <= previous || !event_matches(row, obligation) {
                    return Err(fail());
                }
                previous = row.seq;
            } else {
                if !remaining_keys.contains(&obligation.key) {
                    return Err(fail());
                }
                missing = true;
            }
        }
        let events: Vec<_> = obligations
            .iter()
            .map(|item| (item.key.clone(), item.event.clone()))
            .collect();
        let confirmed = head.append(&events, false).map_err(|_| fail())?;
        if confirmed.len() != obligations.len()
            || confirmed.iter().any(|seq| *seq <= obligations[0].after_seq)
            || confirmed.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(fail());
        }
        Self::clear_in(&tx, &planned, &keys[0], &remaining_keys, &remaining_bodies)
            .map_err(|cause| sqlite_engine::with_sqlite_details(fail(), cause))?;
        tx.commit().map_err(|e| {
            sqlite_engine::with_sqlite_details(fail(), sqlite_engine::sqlite_error(e))
        })?;
        Ok(DurableCommit { value: () })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use wefton_state_ports::audit::sanitize_audit_event;
    use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, FilesystemPort,
        PinnedEntry,
    };
    use wefton_state_ports::store::{InsertRecord, StorePort};

    fn unavailable() -> WeftonError {
        sqlite_audited::input_error("test adapter unused")
    }
    struct Unused;
    impl FilesystemPort for Unused {
        fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
            Err(unavailable())
        }
        fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
            Err(unavailable())
        }
        fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
            Err(unavailable())
        }
        fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            Err(unavailable())
        }
        fn acquire(
            &self,
            _: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            Err(unavailable())
        }
        fn allocate_disposable_copy(
            &self,
            _: &AcquisitionRequest,
            _: &Path,
            _: &Path,
        ) -> Result<DisposableCopy, WeftonError> {
            Err(unavailable())
        }
    }
    impl CredentialPort for Unused {
        fn save(
            &self,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
            _: &[u8],
        ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
            Err(unavailable())
        }
        fn acquire(
            &self,
            _: &CredentialReference,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
        ) -> Result<Box<dyn CredentialLease>, WeftonError> {
            Err(unavailable())
        }
    }

    #[test]
    fn project_store_checks_registration_before_selecting_store() {
        use wefton_state_ports::store::StatePorts;
        let root =
            std::env::temp_dir().join(format!("wefton-project-select-{}", std::process::id()));
        let state = super::super::storage_state_ports(
            super::super::open_file_store(super::super::FileStoreOptions {
                dir: root.clone(),
                lock_timeout: Duration::ZERO,
                max_cache_bytes: 0,
            }),
            crate::st_audit_log::open_audit_log(crate::st_audit_log::AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout: Duration::ZERO,
                max_segment_bytes: 4096,
            }),
            Box::new(Unused),
            Box::new(Unused),
        );
        for id in ["", "../outside", "/absolute", "p1", "project_../../outside"] {
            let error = match state.project_store(id) {
                Ok(_) => panic!("invalid id accepted"),
                Err(error) => error,
            };
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(error.message, "project not found");
            assert_eq!(
                error.details,
                [("id".to_string(), JsonValue::String(id.to_string()))].into()
            );
        }
        let valid = "project_0123456789abcdef0123456789abcdef";
        let error = match state.project_store(valid) {
            Ok(_) => panic!("unknown store accepted"),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.message, "project not found");
        assert_eq!(
            error.details,
            [("id".to_string(), JsonValue::String(valid.to_string()))].into()
        );
        assert!(!root.exists());
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: valid.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let selected = state.project_store(valid).unwrap();
        selected
            .insert(
                "example",
                &InsertRecord {
                    id: "one".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        assert!(root.join("projects").join(valid).join("wefton.db").exists());
        assert!(
            state
                .project_store(valid)
                .unwrap()
                .get("example", "one")
                .unwrap()
                .is_some()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_refuses_format_upgrade_after_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let dir = root.join("projects/p1");
        let options = super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        };
        let audit = crate::st_audit_log::open_audit_log(crate::st_audit_log::AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_242_880,
        });
        let mut store = super::super::open_file_store(options);
        store.audit = Some(audit.clone());
        let changes = [AuditedChange::Insert {
            collection: "tasks".into(),
            record: InsertRecord {
                id: "task".into(),
                fields: Default::default(),
            },
        }];
        let key = "audit.obligation/61";
        let event = sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Object(BTreeMap::from([(
                "outboxKey".into(),
                JsonValue::String(key.into()),
            )])),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        let obligations = [AuditObligation {
            key: key.into(),
            after_seq: 0,
            event,
        }];
        sqlite_audited::run_with_fault(&store, &changes, &obligations, true, false).unwrap_err();
        let reopened =
            super::super::storage_state_ports(store, audit, Box::new(Unused), Box::new(Unused));
        sqlite_engine::format_test::upgrade_before_next_write(&dir);
        let error = reopened
            .recover_audited(&changes, &obligations)
            .unwrap_err();
        assert!(
            wefton_foundation::core_error::is_schema_write_refusal(&error),
            "{error:?}"
        );
        assert!(
            reopened
                ._store
                .get("audit-obligations", key)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn real_writer_reopen_recovers_ambiguity_and_refuses_corruption() {
        for mode in ["sync", "commit", "source", "manifest"] {
            let root =
                std::env::temp_dir().join(format!("wefton-recovery-{mode}-{}", std::process::id()));
            assert_eq!(
                std::fs::create_dir_all(root.join("locks")).map_err(|e| e.kind()),
                Ok(())
            );
            let options = super::super::FileStoreOptions {
                dir: root.join("projects").join("p1"),
                lock_timeout: Duration::ZERO,
                max_cache_bytes: 0,
            };
            let audit_options = crate::st_audit_log::AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout: Duration::ZERO,
                max_segment_bytes: 5_242_880,
            };
            let audit = crate::st_audit_log::open_audit_log(audit_options.clone());
            let mut store = super::super::open_file_store(options.clone());
            store.audit = Some(audit);
            let key = "audit.obligation/61".to_string();
            let data = JsonValue::Object(BTreeMap::from([(
                "outboxKey".to_string(),
                JsonValue::String(key.clone()),
            )]));
            let event = match sanitize_audit_event(
                "human",
                "test",
                &JsonValue::Null,
                &JsonValue::Null,
                &data,
                &wefton_foundation::redact::held_value_registry(),
            ) {
                Ok(event) => event,
                Err(error) => panic!("sanitize: {error:?}"),
            };
            let changes = [AuditedChange::Insert {
                collection: "tasks".to_string(),
                record: InsertRecord {
                    id: "t1".to_string(),
                    fields: BTreeMap::from([(
                        "name".to_string(),
                        JsonValue::String("original".to_string()),
                    )]),
                },
            }];
            let obligations = [AuditObligation {
                key: key.clone(),
                after_seq: 0,
                event,
            }];
            let result = sqlite_audited::run_with_fault(
                &store,
                &changes,
                &obligations,
                mode == "sync",
                mode != "sync",
            );
            let error = match result {
                Err(error) => error,
                Ok(_) => panic!("ambiguity accepted"),
            };
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(error.details.len(), 3);
            if mode == "sync" {
                assert_eq!(error.message, "audit pending");
                assert!(
                    matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "audit_pending")
                );
                assert!(matches!(
                    error.details.get("committed"),
                    Some(JsonValue::Bool(true))
                ));
            } else {
                assert_eq!(error.message, "audit commit unconfirmed");
                assert!(
                    matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "audit_commit_unconfirmed")
                );
                assert!(
                    matches!(error.details.get("committed"), Some(JsonValue::String(s)) if s == "unconfirmed")
                );
            }
            assert!(
                matches!(error.details.get("keys"), Some(JsonValue::Array(keys)) if keys.len() == 1 && matches!(&keys[0], JsonValue::String(s) if s == &key))
            );
            if mode == "source" || mode == "manifest" {
                let db = match sqlite_engine::open(&options.dir, Duration::ZERO, false) {
                    Ok(Some(db)) => db,
                    other => panic!("open: {other:?}"),
                };
                let (sql, id) = if mode == "source" {
                    (
                        "UPDATE records SET body='{}' WHERE collection='tasks' AND id=?1",
                        "t1",
                    )
                } else {
                    (
                        "UPDATE records SET body='{}' WHERE collection='audit-obligations' AND id=?1",
                        key.as_str(),
                    )
                };
                assert_eq!(db.execute(sql, [id]).ok(), Some(1));
            }
            let reopened = super::super::storage_state_ports(
                super::super::open_file_store(options.clone()),
                crate::st_audit_log::open_audit_log(audit_options),
                Box::new(Unused),
                Box::new(Unused),
            );
            let recovered = reopened.recover_audited(&changes, &obligations);
            if mode == "source" || mode == "manifest" {
                let error = match recovered {
                    Err(error) => error,
                    Ok(_) => panic!("corruption accepted"),
                };
                assert_eq!(error.code, ErrorCode::IoError);
                assert_eq!(error.message, "audit commit unconfirmed");
                assert_eq!(error.details.len(), 3);
                assert!(
                    matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "audit_commit_unconfirmed")
                );
                assert!(
                    matches!(error.details.get("committed"), Some(JsonValue::String(s)) if s == "unconfirmed")
                );
                assert!(
                    matches!(error.details.get("keys"), Some(JsonValue::Array(keys)) if keys.len() == 1 && matches!(&keys[0], JsonValue::String(s) if s == &key))
                );
                assert!(!root.join("audit.jsonl").exists());
                let pending = match reopened._store.get("audit-obligations", &key) {
                    Ok(Some(row)) => row,
                    other => panic!("pending: {other:?}"),
                };
                assert_eq!(pending.id, key);
                assert_eq!(pending.version, 1);
            } else {
                match recovered {
                    Ok(_) => {}
                    Err(error) => panic!("recover: {error:?}"),
                }
                assert!(matches!(
                    reopened._store.get("audit-obligations", &key),
                    Ok(None)
                ));
                let row = match reopened._store.get("tasks", "t1") {
                    Ok(Some(row)) => row,
                    other => panic!("read: {other:?}"),
                };
                assert_eq!(row.id, "t1");
                assert_eq!(row.version, 1);
                assert_eq!(row.fields.len(), 1);
                assert!(
                    matches!(row.fields.get("name"), Some(JsonValue::String(s)) if s == "original")
                );
                let history = match reopened._audit.read_since(0, &mut |_| {}) {
                    Ok(rows) => rows,
                    Err(error) => panic!("history: {error:?}"),
                };
                assert_eq!(history.len(), 1);
                assert_eq!(history[0].seq, 1);
                assert_eq!(history[0].action, "test");
                assert_eq!(history[0].prev_hash, crate::st_audit_log::genesis_hash());
                let second = match reopened.recover_audited(&changes, &obligations) {
                    Err(error) => error,
                    Ok(_) => panic!("all-cleared retry accepted"),
                };
                assert_eq!(second.code, ErrorCode::IoError);
                assert_eq!(second.message, "audit commit unconfirmed");
                assert_eq!(second.details.len(), 3);
                assert!(
                    matches!(second.details.get("reason"), Some(JsonValue::String(s)) if s == "audit_commit_unconfirmed")
                );
            }
            assert_eq!(std::fs::remove_dir_all(root).map_err(|e| e.kind()), Ok(()));
        }
    }
    #[test]
    fn audited_alias_and_fence_use_canonical_names() {
        let root = std::env::temp_dir().join(format!("wefton-fence-alias-{}", std::process::id()));
        assert_eq!(
            std::fs::create_dir_all(root.join("locks")).map_err(|e| e.kind()),
            Ok(())
        );
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.join("projects").join("p1"),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        store.audit = Some(crate::st_audit_log::open_audit_log(
            crate::st_audit_log::AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout: Duration::ZERO,
                max_segment_bytes: 5_242_880,
            },
        ));
        let identity = wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "q1".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "u".into(),
                data_dir_identity: "d".into(),
                project_id: Some("p1".into()),
            },
            reason_code: "test".into(),
            project_id: "p1".into(),
            agent_id: "a1".into(),
            run_id: "r1".into(),
            session_id: "s1".into(),
            turn_id: None,
            attempt_id: "a".into(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "runtime".into(),
            mode: "test".into(),
            context_identity_ref: "c".into(),
            owner_epoch: 7,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".into(),
            JsonValue::String("audit.obligation/61".into()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let obligations = [AuditObligation {
            key: "audit.obligation/61".into(),
            after_seq: 0,
            event,
        }];
        let mutation = AuditedChange::Insert {
            collection: "recovery_work_scope".into(),
            record: InsertRecord {
                id: "p1/a1/r1".into(),
                fields: BTreeMap::new(),
            },
        };
        let changes = [
            AuditedChange::Fence {
                scope_collection: "recovery_work_scope".into(),
                scope_id: "p1/a1/r1".into(),
                claim_collection: "recovery_dispatch_claims".into(),
                identity,
            },
            mutation.clone(),
        ];
        let error = match store.commit_audited(&changes, &obligations) {
            Err(error) => error,
            Ok(_) => panic!("fence unexpectedly admitted"),
        };
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "audit fence unavailable");
        assert_eq!(error.details.len(), 3);
        assert!(
            matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "audit_fence_unavailable")
        );
        assert!(matches!(
            error.details.get("committed"),
            Some(JsonValue::Bool(false))
        ));
        assert!(
            matches!(error.details.get("keys"), Some(JsonValue::Array(keys)) if keys.is_empty())
        );
        assert!(matches!(
            store.get("recovery-work-scope", "p1/a1/r1"),
            Ok(None)
        ));
        match store.commit_audited(&[mutation], &obligations) {
            Ok(_) => {}
            Err(error) => panic!("alias commit: {error:?}"),
        }
        let row = match store.get("recovery-work-scope", "p1/a1/r1") {
            Ok(Some(row)) => row,
            other => panic!("read: {other:?}"),
        };
        assert_eq!(row.id, "p1/a1/r1");
        assert_eq!(row.version, 1);
        assert_eq!(row.fields.len(), 0);
        assert_eq!(std::fs::remove_dir_all(root).map_err(|e| e.kind()), Ok(()));
    }
}
