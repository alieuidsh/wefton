use crate::harness::CaseOnPanic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::gates::{GateOverride, GateSeverity, GateVerdict};
use wefton_service::gate_override::{
    RecordedOverride, gate_override_recorder, override_warning_line, record_override,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent, sanitized_audit_event_value,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

fn error(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "fake port".to_string(),
        details: BTreeMap::new(),
    }
}

struct NoStore;
impl StorePort for NoStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}

#[derive(Default)]
struct AuditState {
    appends: usize,
    events: Vec<JsonValue>,
    fail_next: bool,
}
struct FakeAudit(Arc<Mutex<AuditState>>);
impl AuditPort for FakeAudit {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.appends += 1;
        if std::mem::take(&mut state.fail_next) {
            return Err(error(ErrorCode::IoError));
        }
        let event = sanitized_audit_event_value(event).clone();
        state.events.push(event.clone());
        let JsonValue::Object(fields) = event else {
            return Err(error(ErrorCode::InvalidInput));
        };
        let string = |key: &str| match fields.get(key) {
            Some(JsonValue::String(value)) => value.clone(),
            _ => String::new(),
        };
        Ok(AuditRecord {
            seq: state.events.len() as u64,
            ts: SystemTime::UNIX_EPOCH,
            actor: string("actor"),
            action: string("action"),
            scope: fields.get("scope").cloned().unwrap_or(JsonValue::Null),
            correlation_id: fields
                .get("correlationId")
                .cloned()
                .unwrap_or(JsonValue::Null),
            data: fields.get("data").cloned().unwrap_or(JsonValue::Null),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _: &AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn archive(
        &self,
        _: &AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}

struct NoFilesystem;
impl FilesystemPort for NoFilesystem {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}
struct NoCredentials;
impl CredentialPort for NoCredentials {
    fn save(
        &self,
        _: &UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn acquire(
        &self,
        _: &CredentialReference,
        _: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}
struct FakeStatePorts {
    audit: FakeAudit,
    store: NoStore,
    filesystem: NoFilesystem,
    credentials: NoCredentials,
}
impl StatePorts for FakeStatePorts {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}
fn fixture() -> (
    wefton_service::gate_override::GateOverrideRecorder,
    Arc<Mutex<AuditState>>,
) {
    let shared = Arc::new(Mutex::new(AuditState::default()));
    let ports = FakeStatePorts {
        audit: FakeAudit(shared.clone()),
        store: NoStore,
        filesystem: NoFilesystem,
        credentials: NoCredentials,
    };
    (
        gate_override_recorder(
            Arc::new(ports),
            Arc::new(wefton_foundation::redact::held_value_registry()),
        ),
        shared,
    )
}
fn verdict() -> GateVerdict {
    GateVerdict {
        check_id: "lint".into(),
        severity: GateSeverity::Overridable,
        failed: true,
        reason: "r".into(),
    }
}
fn evidence() -> GateOverride {
    GateOverride {
        principal: "human:A".into(),
        rationale: "hotfix".into(),
        check_id: "lint".into(),
    }
}

#[test]
fn warning_line_cases() {
    struct Case {
        name: &'static str,
        rationale: &'static str,
        check_id: &'static str,
        audit_seq: u64,
        expected: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "f4_gate_override_warning_line_text",
            rationale: "hotfix approved",
            check_id: "lint",
            audit_seq: 7,
            expected: "warning OVERRIDDEN (lint): hotfix approved recorded as audit seq 7",
        },
        Case {
            name: "warning_with_empty_check_id",
            rationale: "hotfix",
            check_id: "",
            audit_seq: 7,
            expected: "warning OVERRIDDEN (): hotfix recorded as audit seq 7",
        },
        Case {
            name: "warning_with_whitespace_check_id",
            rationale: "hotfix",
            check_id: " ",
            audit_seq: 7,
            expected: "warning OVERRIDDEN ( ): hotfix recorded as audit seq 7",
        },
        Case {
            name: "warning_with_non_ascii_check_id",
            rationale: "hotfix",
            check_id: "café",
            audit_seq: 7,
            expected: "warning OVERRIDDEN (café): hotfix recorded as audit seq 7",
        },
        Case {
            name: "warning_with_zero_sequence",
            rationale: "hotfix",
            check_id: "lint",
            audit_seq: 0,
            expected: "warning OVERRIDDEN (lint): hotfix recorded as audit seq 0",
        },
        Case {
            name: "warning_with_unknown_check_id",
            rationale: "hotfix",
            check_id: "other",
            audit_seq: 7,
            expected: "warning OVERRIDDEN (other): hotfix recorded as audit seq 7",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let record = RecordedOverride {
            principal: "human:A".into(),
            rationale: case.rationale.into(),
            check_id: case.check_id.into(),
            audit_seq: case.audit_seq,
        };
        assert_eq!(
            override_warning_line(&record),
            case.expected,
            "case {}",
            case.name
        );
    }
}

#[test]
fn f4_gate_override_records_overridable_failure() {
    let (recorder, state) = fixture();
    let result = record_override(&recorder, "P", &verdict(), &evidence());
    assert_eq!(
        result,
        Ok(RecordedOverride {
            principal: "human:A".into(),
            rationale: "hotfix".into(),
            check_id: "lint".into(),
            audit_seq: 1
        })
    );
    let state = state.lock().unwrap();
    assert_eq!(state.appends, 1);
    assert_eq!(state.events.len(), 1);
}

#[test]
fn f4_gate_override_event_has_principal_rationale_check() {
    let (recorder, state) = fixture();
    let result = record_override(&recorder, "P", &verdict(), &evidence());
    assert_eq!(
        result,
        Ok(RecordedOverride {
            principal: "human:A".into(),
            rationale: "hotfix".into(),
            check_id: "lint".into(),
            audit_seq: 1
        })
    );
    let state = state.lock().unwrap();
    assert_eq!(state.appends, 1);
    assert_eq!(state.events.len(), 1);
    let JsonValue::Object(event) = &state.events[0] else {
        panic!("event must be an object")
    };
    assert_eq!(
        event.get("actor"),
        Some(&JsonValue::String("human:A".into()))
    );
    assert_eq!(
        event.get("action"),
        Some(&JsonValue::String("gate.override".into()))
    );
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data must be an object")
    };
    assert_eq!(
        data.get("principal"),
        Some(&JsonValue::String("human:A".into()))
    );
    assert_eq!(
        data.get("rationale"),
        Some(&JsonValue::String("hotfix".into()))
    );
    assert_eq!(data.get("checkId"), Some(&JsonValue::String("lint".into())));
}

#[test]
fn recorder_uses_supplied_state() {
    let (recorder, state) = fixture();
    let recorded = record_override(&recorder, "P", &verdict(), &evidence()).unwrap();
    assert_eq!(recorded.audit_seq, 1);
    assert_eq!(state.lock().unwrap().appends, 1);
}

#[test]
fn recorder_uses_supplied_registry() {
    let shared = Arc::new(Mutex::new(AuditState::default()));
    let ports = FakeStatePorts {
        audit: FakeAudit(shared.clone()),
        store: NoStore,
        filesystem: NoFilesystem,
        credentials: NoCredentials,
    };
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "fixture-private-value");
    let recorder = gate_override_recorder(Arc::new(ports), Arc::new(held));
    let evidence = GateOverride {
        rationale: "fixture-private-value".into(),
        ..evidence()
    };
    let recorded = record_override(&recorder, "P", &verdict(), &evidence).unwrap();
    assert_eq!(recorded.audit_seq, 1);
    let state = shared.lock().unwrap();
    assert_eq!(state.appends, 1);
    let JsonValue::Object(event) = &state.events[0] else {
        panic!("event must be an object")
    };
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data must be an object")
    };
    assert_eq!(
        data.get("rationale"),
        Some(&JsonValue::String("***".into()))
    );
}

#[test]
fn override_event_uses_project_scope() {
    let (recorder, state) = fixture();
    let recorded = record_override(&recorder, "P", &verdict(), &evidence()).unwrap();
    assert_eq!(recorded.audit_seq, 1);
    let state = state.lock().unwrap();
    assert_eq!(state.appends, 1);
    let JsonValue::Object(event) = &state.events[0] else {
        panic!("event must be an object")
    };
    assert_eq!(
        event.get("scope"),
        Some(&JsonValue::String("project:P".into()))
    );
}

#[test]
fn audit_append_error_is_propagated_without_success() {
    let (recorder, state) = fixture();
    state.lock().unwrap().fail_next = true;
    let failure = record_override(&recorder, "P", &verdict(), &evidence()).unwrap_err();
    assert_eq!(failure.code, ErrorCode::IoError);
    let state = state.lock().unwrap();
    assert_eq!(state.appends, 1);
    assert_eq!(state.events.len(), 0);
}

#[test]
fn overridable_with_blocking_example_reason_records() {
    let (recorder, state) = fixture();
    let verdict = GateVerdict {
        reason: "too many errors".into(),
        ..verdict()
    };
    assert_eq!(
        record_override(&recorder, "P", &verdict, &evidence()),
        Ok(RecordedOverride {
            principal: "human:A".into(),
            rationale: "hotfix".into(),
            check_id: "lint".into(),
            audit_seq: 1,
        })
    );
    assert_eq!(state.lock().unwrap().appends, 1);
}

fn scope_after_recording(project_id: &str) -> JsonValue {
    let (recorder, state) = fixture();
    record_override(&recorder, project_id, &verdict(), &evidence()).unwrap();
    let state = state.lock().unwrap();
    let JsonValue::Object(event) = &state.events[0] else {
        panic!("event must be an object")
    };
    event.get("scope").cloned().unwrap_or(JsonValue::Null)
}

#[test]
fn override_scope_with_empty_project_id() {
    assert_eq!(
        scope_after_recording(""),
        JsonValue::String("project:".into())
    );
}

#[test]
fn override_scope_with_whitespace_project_id() {
    assert_eq!(
        scope_after_recording(" "),
        JsonValue::String("project: ".into())
    );
}

#[test]
fn override_scope_with_non_ascii_project_id() {
    assert_eq!(
        scope_after_recording("café"),
        JsonValue::String("project:café".into())
    );
}

#[test]
fn override_scope_with_unknown_project_id() {
    assert_eq!(
        scope_after_recording("other"),
        JsonValue::String("project:other".into())
    );
}

fn recorded_for_check_id(check_id: &str) -> (RecordedOverride, usize) {
    let (recorder, state) = fixture();
    let verdict = GateVerdict {
        check_id: check_id.into(),
        ..verdict()
    };
    let evidence = GateOverride {
        check_id: check_id.into(),
        ..evidence()
    };
    let recorded = record_override(&recorder, "P", &verdict, &evidence).unwrap();
    let appends = state.lock().unwrap().appends;
    (recorded, appends)
}

#[test]
fn record_matching_empty_check_id() {
    let (recorded, appends) = recorded_for_check_id("");
    assert_eq!(recorded.check_id, "");
    assert_eq!(appends, 1);
}

#[test]
fn record_matching_whitespace_check_id() {
    let (recorded, appends) = recorded_for_check_id(" ");
    assert_eq!(recorded.check_id, " ");
    assert_eq!(appends, 1);
}

#[test]
fn record_matching_non_ascii_check_id() {
    let (recorded, appends) = recorded_for_check_id("café");
    assert_eq!(recorded.check_id, "café");
    assert_eq!(appends, 1);
}

#[test]
fn record_matching_unknown_check_id() {
    let (recorded, appends) = recorded_for_check_id("other");
    assert_eq!(recorded.check_id, "other");
    assert_eq!(appends, 1);
}

#[test]
fn f4_gate_override_blocking_refused_nothing_written() {
    let (recorder, state) = fixture();
    let verdict = GateVerdict {
        severity: GateSeverity::Blocking,
        reason: "too many errors".into(),
        ..verdict()
    };
    let error = record_override(&recorder, "P", &verdict, &evidence()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(error.message, "lint: too many errors");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("gate_blocked".into()))
    );
    assert_eq!(state.lock().unwrap().appends, 0);
}
