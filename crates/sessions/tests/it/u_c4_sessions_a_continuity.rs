use crate::continuity_scope;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use wefton_execution_ports::transport::RuntimeWriteAccess;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::continuity::{
    ContinuityReason, RuntimeIdentityField, RuntimeSessionExpected, RuntimeSessionRecord, clear,
    compare, get, hash_id, is_expired, match_fields, put, record_expiry_ms,
    runtime_sessions_collection,
};
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StorePort, StoredRecord, VersionedPatch,
};

const NOW_MS: u64 = 1_792_670_400_000;

fn now() -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_millis(NOW_MS)
}

fn record(overrides: RecordOverrides) -> RuntimeSessionRecord {
    RuntimeSessionRecord {
        role_prompt_sent: true,
        transport: overrides.transport.unwrap_or_else(|| "acp".into()),
        runtime_session_id: overrides
            .runtime_session_id
            .unwrap_or_else(|| "sess-1".into()),
        plugin_version: overrides.plugin_version.unwrap_or(Some("1.0.0".into())),
        model: overrides.model.unwrap_or(Some("model-a".into())),
        effort: overrides.effort.unwrap_or(None),
        write_access: overrides.write_access.unwrap_or(RuntimeWriteAccess::Read),
        cwd: overrides
            .cwd
            .unwrap_or_else(|| std::path::PathBuf::from("D:/work/wt")),
        instructions_digest: overrides
            .instructions_digest
            .unwrap_or_else(|| "digest-1".into()),
        updated_at: overrides
            .updated_at
            .unwrap_or_else(|| "2026-10-22T12:00:00.000Z".into()),
    }
}

#[derive(Default)]
struct RecordOverrides {
    transport: Option<String>,
    runtime_session_id: Option<String>,
    plugin_version: Option<Option<String>>,
    model: Option<Option<String>>,
    effort: Option<Option<String>>,
    write_access: Option<RuntimeWriteAccess>,
    cwd: Option<std::path::PathBuf>,
    instructions_digest: Option<String>,
    updated_at: Option<String>,
}

fn expected(overrides: ExpectedOverrides) -> RuntimeSessionExpected {
    RuntimeSessionExpected {
        transport: overrides.transport.unwrap_or_else(|| "acp".into()),
        plugin_version: overrides.plugin_version.unwrap_or(Some("1.0.0".into())),
        model: overrides.model.unwrap_or(Some("model-a".into())),
        effort: overrides.effort.unwrap_or(None),
        write_access: overrides.write_access.unwrap_or(RuntimeWriteAccess::Read),
        cwd: overrides
            .cwd
            .unwrap_or_else(|| std::path::PathBuf::from("D:/work/wt")),
    }
}

#[derive(Default)]
struct ExpectedOverrides {
    transport: Option<String>,
    plugin_version: Option<Option<String>>,
    model: Option<Option<String>>,
    effort: Option<Option<String>>,
    write_access: Option<RuntimeWriteAccess>,
    cwd: Option<std::path::PathBuf>,
}

fn conflict_err() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "version mismatch".into(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
struct CasStore {
    data: Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>,
}

impl CasStore {
    fn get_rec(&self, collection: &str, id: &str) -> Option<StoredRecord> {
        self.data
            .lock()
            .ok()
            .and_then(|d| d.get(collection).and_then(|c| c.get(id)).cloned())
    }

    fn del_rec(&self, collection: &str, id: &str) -> bool {
        self.data
            .lock()
            .ok()
            .and_then(|mut d| d.get_mut(collection).map(|c| c.remove(id).is_some()))
            .unwrap_or(false)
    }
}

impl StorePort for CasStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self.get_rec(collection, id))
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let data = self.data.lock().map_err(|_| conflict_err())?;
        Ok(data.get(collection).map_or_else(Vec::new, |coll| {
            coll.values().filter(|r| predicate(r)).cloned().collect()
        }))
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut data = self.data.lock().map_err(|_| conflict_err())?;
        let records = data.entry(collection.to_string()).or_default();
        if records.contains_key(&record.id) {
            return Err(conflict_err());
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(stored.id.clone(), stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut data = self.data.lock().map_err(|_| conflict_err())?;
        let records = data.entry(collection.to_string()).or_default();
        let mut current = records.get(id).cloned().ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".into(),
            details: BTreeMap::new(),
        })?;
        if expected_version.is_some_and(|expected| current.version != expected) {
            return Err(conflict_err());
        }
        let next = mutator(&mut current)?.unwrap_or(current);
        let stored = StoredRecord {
            id: next.id,
            version: next.version.saturating_add(1),
            fields: next.fields,
        };
        records.insert(stored.id.clone(), stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit {
            value: self.del_rec(collection, id),
        })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(vec![])
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Ok(Box::new(continuity_scope::TestLock))
    }
}

struct RefusingStore;

impl StorePort for RefusingStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(Some(StoredRecord {
            id: "agent_d".into(),
            version: 7,
            fields: BTreeMap::new(),
        }))
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(vec![])
    }

    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(conflict_err())
    }

    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(conflict_err())
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit { value: true })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(vec![])
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Ok(Box::new(continuity_scope::TestLock))
    }
}

#[test]
fn compare_matching_record() {
    let rec = record(RecordOverrides::default());
    let exp = expected(ExpectedOverrides::default());
    let result = compare(Some(&rec), &exp, now());
    assert!(result.ok);
    assert_eq!(result.reason, None);
}

#[test]
fn compare_mismatch_transport() {
    let over = ExpectedOverrides {
        transport: Some("serve".into()),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(
            RuntimeIdentityField::Transport
        ))
    );
}

#[test]
fn compare_mismatch_plugin_version() {
    let over = ExpectedOverrides {
        plugin_version: Some(Some("2.0.0".into())),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(
            RuntimeIdentityField::PluginVersion
        ))
    );
}

#[test]
fn compare_mismatch_model() {
    let over = ExpectedOverrides {
        model: Some(Some("model-b".into())),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Model))
    );
}

#[test]
fn compare_mismatch_effort() {
    let over = ExpectedOverrides {
        effort: Some(Some("high".into())),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(
            RuntimeIdentityField::Effort
        ))
    );
}

#[test]
fn compare_mismatch_write_access() {
    let over = ExpectedOverrides {
        write_access: Some(RuntimeWriteAccess::Write),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(
            RuntimeIdentityField::WriteAccess
        ))
    );
}

#[test]
fn compare_mismatch_cwd() {
    let over = ExpectedOverrides {
        cwd: Some(std::path::PathBuf::from("D:/elsewhere")),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Cwd))
    );
}

#[test]
fn compare_first_mismatch() {
    let over = ExpectedOverrides {
        model: Some(Some("model-b".into())),
        cwd: Some(std::path::PathBuf::from("D:/elsewhere")),
        ..Default::default()
    };
    let result = compare(
        Some(&record(RecordOverrides::default())),
        &expected(over),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Model))
    );
}

#[test]
fn compare_null_effort() {
    let rec = RecordOverrides {
        effort: Some(Some("high".into())),
        ..Default::default()
    };
    let result = compare(
        Some(&record(rec)),
        &expected(ExpectedOverrides::default()),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(
        result.reason,
        Some(ContinuityReason::FieldMismatch(
            RuntimeIdentityField::Effort
        ))
    );
}

#[test]
fn compare_no_record() {
    let result = compare(None, &expected(ExpectedOverrides::default()), now());
    assert!(!result.ok);
    assert_eq!(result.reason, Some(ContinuityReason::NoRecord));
}

#[test]
fn compare_empty_session_id() {
    let rec = RecordOverrides {
        runtime_session_id: Some(String::new()),
        ..Default::default()
    };
    let result = compare(
        Some(&record(rec)),
        &expected(ExpectedOverrides::default()),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(result.reason, Some(ContinuityReason::NoRecord));
}

#[test]
fn expiry_exact_seven_days() {
    let rec = RecordOverrides {
        updated_at: Some("2026-10-15T12:00:00.000Z".into()),
        ..Default::default()
    };
    assert_eq!(record_expiry_ms(), 604_800_000);
    assert!(!is_expired(&record(rec), now()));
}

#[test]
fn expiry_preserves_fractional_milliseconds() {
    let rec = RecordOverrides {
        updated_at: Some("2026-10-15T12:00:00.001Z".into()),
        ..Default::default()
    };
    assert!(!is_expired(&record(rec), now() + Duration::from_millis(1)));
}

struct ExpiryCase {
    name: &'static str,
    updated_at: &'static str,
}

const EXPIRY_CASES: &[ExpiryCase] = &[
    ExpiryCase {
        name: "expiry_seven_days_plus_one_ms",
        updated_at: "2026-10-15T11:59:59.999Z",
    },
    ExpiryCase {
        name: "expiry_invalid_timestamp",
        updated_at: "yesterday",
    },
    ExpiryCase {
        name: "edge_expiry_empty_timestamp",
        updated_at: "",
    },
    ExpiryCase {
        name: "edge_expiry_whitespace_timestamp",
        updated_at: "   ",
    },
    ExpiryCase {
        name: "edge_expiry_non_ascii_timestamp",
        updated_at: "昨日",
    },
    ExpiryCase {
        name: "expiry_invalid_hour",
        updated_at: "2026-10-22T99:00:00.000Z",
    },
    ExpiryCase {
        name: "expiry_invalid_minute",
        updated_at: "2026-10-22T12:99999:00.000Z",
    },
    ExpiryCase {
        name: "expiry_invalid_signed_part",
        updated_at: "2026-10-22T+5:00:00.000Z",
    },
    ExpiryCase {
        name: "expiry_overflowing_timestamp_is_expired",
        updated_at: "999999999999999-10-15T12:00:00.000Z",
    },
    ExpiryCase {
        name: "expiry_overflowing_hour_is_expired",
        updated_at: "2026-10-15T9223372036854775807:00:00.000Z",
    },
    ExpiryCase {
        name: "expiry_invalid_second",
        updated_at: "2026-10-22T12:00:60.000Z",
    },
];

#[test]
fn expiry_edge_timestamps_are_expired() {
    for case in EXPIRY_CASES {
        let rec = RecordOverrides {
            updated_at: Some(case.updated_at.to_string()),
            ..Default::default()
        };
        assert!(is_expired(&record(rec), now()), "case {}", case.name);
    }
}

#[test]
fn edge_expiry_one_ms_below() {
    let rec = RecordOverrides {
        updated_at: Some("2026-10-15T12:00:00.001Z".into()),
        ..Default::default()
    };
    assert!(!is_expired(&record(rec), now()));
}

#[test]
fn hash_id_sha256_prefix() {
    let id = "sess-secret-42";
    let hash = hash_id(id);
    assert!(
        hash.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_uppercase())
    );
    assert_eq!(hash.len(), 12);
    assert_eq!(hash, "c1c416dc7d18");
    assert!(!hash.contains(id));
}

#[test]
fn store_replace_and_clear() {
    let store = CasStore::default();
    let agent_a = "agent_a";
    let agent_b = "agent_b";
    assert!(get(&store, agent_a).unwrap().is_none());
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        agent_a,
        &record(RecordOverrides::default()),
    )
    .unwrap();
    let first = get(&store, agent_a).unwrap().unwrap();
    assert_eq!(first.0.runtime_session_id, "sess-1");
    assert_eq!(first.1, 1);
    let replace = RecordOverrides {
        runtime_session_id: Some("sess-2".into()),
        ..Default::default()
    };
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        agent_a,
        &record(replace),
    )
    .unwrap();
    let second = get(&store, agent_a).unwrap().unwrap();
    assert_eq!(second.0.runtime_session_id, "sess-2");
    assert_eq!(second.1, 2);
    assert!(get(&store, agent_b).unwrap().is_none());
    assert!(clear(&continuity_scope::ScopedState(&store), Some("p1"), agent_a).unwrap());
    assert!(get(&store, agent_a).unwrap().is_none());
    assert!(!clear(&continuity_scope::ScopedState(&store), Some("p1"), agent_a).unwrap());
    assert_eq!(runtime_sessions_collection(), "runtime-sessions");
}

#[test]
fn store_concurrent_puts() {
    let store = Arc::new(CasStore::default());
    let handles: Vec<_> = (1..=4)
        .map(|n| {
            let store = Arc::clone(&store);
            thread::spawn(move || {
                let over = RecordOverrides {
                    runtime_session_id: Some(format!("sess-{n}")),
                    ..Default::default()
                };
                put(
                    &continuity_scope::ScopedState(store.as_ref()),
                    Some("p1"),
                    "agent_c",
                    &record(over),
                )
                .unwrap();
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let stored = get(store.as_ref(), "agent_c").unwrap().unwrap();
    assert!(matches!(
        stored.0.runtime_session_id.as_str(),
        "sess-1" | "sess-2" | "sess-3" | "sess-4"
    ));
    assert_eq!(stored.1, 4);
}

#[test]
fn store_conflict_exhaustion() {
    let store = RefusingStore;
    let err = put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "agent_d",
        &record(RecordOverrides::default()),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
}

#[test]
fn compare_matching_high_effort() {
    let rec = RecordOverrides {
        effort: Some(Some("high".into())),
        ..Default::default()
    };
    let over = ExpectedOverrides {
        effort: Some(Some("high".into())),
        ..Default::default()
    };
    let result = compare(Some(&record(rec)), &expected(over), now());
    assert!(result.ok);
    assert_eq!(result.reason, None);
}

#[test]
fn compare_expired_record() {
    let rec = RecordOverrides {
        updated_at: Some("2026-10-14T12:00:00.000Z".into()),
        ..Default::default()
    };
    let result = compare(
        Some(&record(rec)),
        &expected(ExpectedOverrides::default()),
        now(),
    );
    assert!(!result.ok);
    assert_eq!(result.reason, Some(ContinuityReason::Expired));
}

#[test]
fn edge_record_expiry_constant() {
    assert_eq!(record_expiry_ms(), 604_800_000);
}

#[test]
fn edge_runtime_sessions_collection() {
    assert_eq!(runtime_sessions_collection(), "runtime-sessions");
}

#[test]
fn edge_match_fields_order() {
    assert_eq!(
        match_fields(),
        vec![
            RuntimeIdentityField::Transport,
            RuntimeIdentityField::PluginVersion,
            RuntimeIdentityField::Model,
            RuntimeIdentityField::Effort,
            RuntimeIdentityField::WriteAccess,
            RuntimeIdentityField::Cwd,
        ]
    );
}

#[test]
fn edge_store_get_record() {
    let store = CasStore::default();
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "agent_a",
        &record(RecordOverrides::default()),
    )
    .unwrap();
    let (stored, version) = get(&store, "agent_a").unwrap().unwrap();
    assert_eq!(stored.runtime_session_id, "sess-1");
    assert_eq!(version, 1);
}

#[test]
fn edge_store_get_absent_agent() {
    let store = CasStore::default();
    assert!(get(&store, "agent_b").unwrap().is_none());
}

#[test]
fn edge_store_clear() {
    let store = CasStore::default();
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "agent_a",
        &record(RecordOverrides::default()),
    )
    .unwrap();
    assert!(
        clear(
            &continuity_scope::ScopedState(&store),
            Some("p1"),
            "agent_a"
        )
        .unwrap()
    );
    assert!(
        !clear(
            &continuity_scope::ScopedState(&store),
            Some("p1"),
            "agent_a"
        )
        .unwrap()
    );
}

#[test]
fn expiry_invalid_february_day() {
    let rec = RecordOverrides {
        updated_at: Some("2026-02-31T12:00:00.000Z".into()),
        ..Default::default()
    };
    assert!(is_expired(
        &record(rec),
        UNIX_EPOCH + Duration::from_secs(1_769_904_000)
    ));
}

#[test]
fn expiry_valid_leap_day() {
    let rec = RecordOverrides {
        updated_at: Some("2024-02-29T12:00:00.999Z".into()),
        ..Default::default()
    };
    let then = UNIX_EPOCH + Duration::from_secs(1_709_208_000);
    assert!(!is_expired(&record(rec), then));
}

#[test]
fn expiry_february_control() {
    let rec = RecordOverrides {
        updated_at: Some("2026-01-25T00:00:00.000Z".into()),
        ..Default::default()
    };
    let then = UNIX_EPOCH + Duration::from_secs(1_769_904_000);
    assert!(!is_expired(&record(rec), then));
}

fn golden_fields(write_access: JsonValue) -> BTreeMap<String, JsonValue> {
    let mut fields: BTreeMap<String, JsonValue> = BTreeMap::new();
    fields.insert("transport".into(), JsonValue::String("cli".into()));
    fields.insert("runtimeSessionId".into(), JsonValue::String("s1".into()));
    fields.insert("pluginVersion".into(), JsonValue::String("1".into()));
    fields.insert("model".into(), JsonValue::Null);
    fields.insert("effort".into(), JsonValue::Null);
    fields.insert("writeAccess".into(), write_access);
    fields.insert("cwd".into(), JsonValue::String("/work".into()));
    fields.insert("instructionsDigest".into(), JsonValue::String("abc".into()));
    fields.insert(
        "updatedAt".into(),
        JsonValue::String("2026-11-13T04:00:00.000Z".into()),
    );
    fields
}

#[test]
fn e36_runtime_session_js_form() {
    let store = CasStore::default();
    let rec = record(RecordOverrides::default());
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "a1",
        &rec,
    )
    .unwrap();
    let stored = store.get_rec("runtime-sessions", "a1").unwrap();
    let mut keys: Vec<String> = stored.fields.keys().cloned().collect();
    keys.sort();
    let expected_keys = vec![
        "cwd",
        "effort",
        "instructionsDigest",
        "model",
        "pluginVersion",
        "rolePromptSent",
        "runtimeSessionId",
        "transport",
        "updatedAt",
        "writeAccess",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    assert!(keys == expected_keys, "stored keys");
    assert!(
        stored.fields["writeAccess"] == JsonValue::String("read".into()),
        "writeAccess"
    );
    assert!(
        stored.fields["transport"] == JsonValue::String("acp".into()),
        "transport"
    );
    assert!(
        stored.fields["runtimeSessionId"] == JsonValue::String("sess-1".into()),
        "runtimeSessionId"
    );
    assert!(
        stored.fields["pluginVersion"] == JsonValue::String("1.0.0".into()),
        "pluginVersion"
    );
    assert!(
        stored.fields["model"] == JsonValue::String("model-a".into()),
        "model"
    );
    assert!(stored.fields["effort"] == JsonValue::Null, "effort");
    assert!(
        stored.fields["cwd"] == JsonValue::String("D:/work/wt".into()),
        "cwd"
    );
    assert!(
        stored.fields["instructionsDigest"] == JsonValue::String("digest-1".into()),
        "instructionsDigest"
    );
    assert!(
        stored.fields["updatedAt"] == JsonValue::String("2026-10-22T12:00:00.000Z".into()),
        "updatedAt"
    );
}

#[test]
fn e36_runtime_session_js_golden_read() {
    let store = CasStore::default();
    let fields = golden_fields(JsonValue::String("read".into()));
    store
        .insert(
            "runtime-sessions",
            &InsertRecord {
                id: "a1".into(),
                fields,
            },
        )
        .unwrap();
    let got = get(&store, "a1").unwrap().unwrap();
    assert!(got.0.write_access == RuntimeWriteAccess::Read, "wa");
    assert!(got.0.transport == "cli", "t");
    assert!(got.0.runtime_session_id == "s1", "rsi");
    assert!(got.0.plugin_version == Some("1".into()), "pv");
    assert!(got.0.model.is_none(), "model");
    assert!(got.0.effort.is_none(), "effort");
    assert!(got.0.cwd == std::path::Path::new("/work"), "cwd");
    assert!(got.0.instructions_digest == "abc", "id");
    assert!(got.0.updated_at == "2026-11-13T04:00:00.000Z", "ua");
}

#[test]
fn e36_runtime_session_js_null_refused() {
    let store = CasStore::default();
    let fields = golden_fields(JsonValue::Null);
    store
        .insert(
            "runtime-sessions",
            &InsertRecord {
                id: "a1".into(),
                fields,
            },
        )
        .unwrap();
    assert!(get(&store, "a1").unwrap().is_none(), "null wa");
}

#[test]
fn e36_runtime_session_js_form_write_control() {
    let store = CasStore::default();
    let rec = record(RecordOverrides {
        write_access: Some(RuntimeWriteAccess::Write),
        ..Default::default()
    });
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "a1",
        &rec,
    )
    .unwrap();
    let stored = store.get_rec("runtime-sessions", "a1").unwrap();
    assert!(
        stored.fields["writeAccess"] == JsonValue::String("write".into()),
        "writeAccess"
    );
    let got = get(&store, "a1").unwrap().unwrap();
    assert!(got.0.write_access == RuntimeWriteAccess::Write, "wa write");
}
