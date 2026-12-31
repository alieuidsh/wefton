use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_projects::orch_refs::{
    RefSpec, RetiredRefs, StoredRef, check_ref_alias, handle_retired_refs, parse_ref_spec,
    ref_alias_max, ref_limit, refs_fix_command, refs_of,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

const NOT_MODELLED: &str = "fake port: operation not modelled by this test";

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: NOT_MODELLED.to_string(),
        details: BTreeMap::new(),
    }
}

fn not_found() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "no such record".to_string(),
        details: BTreeMap::new(),
    }
}

fn copy_record(record: &StoredRecord) -> StoredRecord {
    StoredRecord {
        id: record.id.clone(),
        version: record.version,
        fields: record.fields.clone(),
    }
}

struct FakeStore {
    collections: Mutex<BTreeMap<String, Vec<StoredRecord>>>,
    list_error: Option<WeftonError>,
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let collections = self.collections.lock().unwrap();
        Ok(collections
            .get(collection)
            .and_then(|rows| rows.iter().find(|r| r.id == id))
            .map(copy_record))
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if let Some(err) = &self.list_error {
            return Err(err.clone());
        }
        let collections = self.collections.lock().unwrap();
        Ok(collections
            .get(collection)
            .map(|rows| {
                rows.iter()
                    .filter(|r| predicate(r))
                    .map(copy_record)
                    .collect()
            })
            .unwrap_or_default())
    }

    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(unavailable())
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut collections = self.collections.lock().unwrap();
        let row = collections
            .get_mut(collection)
            .and_then(|rows| rows.iter_mut().find(|r| r.id == id))
            .ok_or_else(not_found)?;
        if let Some(replacement) = mutator(row)? {
            *row = replacement;
        }
        Ok(DurableCommit {
            value: copy_record(row),
        })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unavailable())
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(unavailable())
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unavailable())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unavailable())
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(unavailable())
    }
}

struct CountingAudit {
    appends: AtomicUsize,
}

impl AuditPort for CountingAudit {
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        self.appends.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }

    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unavailable())
    }

    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unavailable())
    }

    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unavailable())
    }

    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unavailable())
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
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unavailable())
    }

    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unavailable())
    }

    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(unavailable())
    }

    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(unavailable())
    }

    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Err(unavailable())
    }
}

struct NoCredentials;

impl CredentialPort for NoCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unavailable())
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unavailable())
    }
}

struct FakeState {
    store: FakeStore,
    audit: CountingAudit,
    filesystem: NoFilesystem,
    credentials: NoCredentials,
}

impl StatePorts for FakeState {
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

    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(unavailable())
    }
}

fn state_with(
    collections: Vec<(&str, Vec<StoredRecord>)>,
    list_error: Option<WeftonError>,
) -> FakeState {
    FakeState {
        store: FakeStore {
            collections: Mutex::new(
                collections
                    .into_iter()
                    .map(|(name, rows)| (name.to_string(), rows))
                    .collect(),
            ),
            list_error,
        },
        audit: CountingAudit {
            appends: AtomicUsize::new(0),
        },
        filesystem: NoFilesystem,
        credentials: NoCredentials,
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn ref_entry(agent_id: &str, alias: &str) -> JsonValue {
    let mut map = BTreeMap::new();
    map.insert("agentId".to_string(), text(agent_id));
    map.insert("alias".to_string(), text(alias));
    JsonValue::Object(map)
}

fn agent_record(
    id: &str,
    project_id: &str,
    status: &str,
    refs: Option<Vec<JsonValue>>,
) -> StoredRecord {
    let mut fields = BTreeMap::new();
    fields.insert("projectId".to_string(), text(project_id));
    fields.insert("status".to_string(), text(status));
    if let Some(items) = refs {
        fields.insert("refs".to_string(), JsonValue::Array(items));
    }
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields,
    }
}

fn record_with(fields: Vec<(&str, JsonValue)>) -> StoredRecord {
    StoredRecord {
        id: "agent_a1".to_string(),
        version: 1,
        fields: fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    }
}

fn stored(agent_id: &str, alias: &str) -> StoredRef {
    StoredRef {
        agent_id: agent_id.to_string(),
        alias: alias.to_string(),
    }
}

fn two_refs() -> Vec<StoredRef> {
    vec![stored("agent_b", "docs"), stored("agent_c", "src")]
}

fn holder_state() -> FakeState {
    state_with(
        vec![(
            "agents",
            vec![
                agent_record("agent_r", "proj_p1", "IDLE", None),
                agent_record(
                    "agent_a1",
                    "proj_p1",
                    "IDLE",
                    Some(vec![
                        ref_entry("agent_r", "docs"),
                        ref_entry("agent_b", "src"),
                    ]),
                ),
                agent_record("agent_b", "proj_p1", "IDLE", None),
                agent_record(
                    "agent_x",
                    "proj_p2",
                    "IDLE",
                    Some(vec![ref_entry("agent_r", "docs")]),
                ),
            ],
        )],
        None,
    )
}

fn no_holder_state() -> FakeState {
    state_with(
        vec![(
            "agents",
            vec![
                agent_record("agent_r", "proj_p1", "IDLE", None),
                agent_record("agent_b", "proj_p1", "IDLE", None),
            ],
        )],
        None,
    )
}

fn reason_of(error: &WeftonError) -> Option<JsonValue> {
    error.details.get("reason").cloned()
}

#[test]
fn f10_ref_limit_is_eight() {
    assert_eq!(ref_limit(), 8);
}

#[test]
fn f10_ref_alias_max_is_32() {
    assert_eq!(ref_alias_max(), 32);
}

#[test]
fn f10_alias_accepts_allowed_characters() {
    assert_eq!(check_ref_alias("Ref_1.v-2"), Ok("Ref_1.v-2".to_string()));
}

#[test]
fn f10_alias_accepts_one_and_32_chars() {
    assert_eq!(check_ref_alias("x"), Ok("x".to_string()));
    assert_eq!(check_ref_alias("xxx"), Ok("xxx".to_string()));
    let thirty_two = "a".repeat(32);
    assert_eq!(check_ref_alias(&thirty_two), Ok(thirty_two.clone()));
}

#[test]
fn f10_alias_rejects_33_chars() {
    let thirty_three = "a".repeat(33);
    let err = check_ref_alias(&thirty_three).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_alias_rejects_empty() {
    let err = check_ref_alias("").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_alias_rejects_single_dot() {
    let err = check_ref_alias(".").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_alias_rejects_double_dot() {
    let err = check_ref_alias("..").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_alias_accepts_three_dots() {
    assert_eq!(check_ref_alias("..."), Ok("...".to_string()));
}

#[test]
fn f10_alias_rejects_slash() {
    let err = check_ref_alias("docs/x").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_alias_rejects_non_ascii() {
    let err = check_ref_alias("參考").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_alias_rejects_trailing_newline() {
    let err = check_ref_alias("docs\n").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn f10_parse_spec_agent_only() {
    assert_eq!(
        parse_ref_spec("agent_x"),
        Ok(RefSpec {
            agent: "agent_x".to_string(),
            alias: None,
        })
    );
}

#[test]
fn f10_parse_spec_agent_and_alias() {
    assert_eq!(
        parse_ref_spec("agent_x:docs"),
        Ok(RefSpec {
            agent: "agent_x".to_string(),
            alias: Some("docs".to_string()),
        })
    );
}

#[test]
fn f10_parse_spec_rejects_empty_string() {
    let err = parse_ref_spec("").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_spec_invalid")));
}

#[test]
fn f10_parse_spec_rejects_empty_agent() {
    let err = parse_ref_spec(":docs").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_spec_invalid")));
}

#[test]
fn f10_parse_spec_rejects_empty_alias() {
    let err = parse_ref_spec("agent_x:").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_spec_invalid")));
}

#[test]
fn f10_parse_spec_splits_at_last_colon() {
    assert_eq!(
        parse_ref_spec("a:b:c"),
        Ok(RefSpec {
            agent: "a:b".to_string(),
            alias: Some("c".to_string()),
        })
    );
}

#[test]
fn f10_parse_spec_leaves_alias_unchecked() {
    assert_eq!(
        parse_ref_spec("agent_x:.."),
        Ok(RefSpec {
            agent: "agent_x".to_string(),
            alias: Some("..".to_string()),
        })
    );
}

#[test]
fn f10_refs_of_reads_stored_refs() {
    let record = record_with(vec![(
        "refs",
        JsonValue::Array(vec![
            ref_entry("agent_b", "docs"),
            ref_entry("agent_c", "src"),
        ]),
    )]);
    assert_eq!(
        refs_of(&record),
        vec![stored("agent_b", "docs"), stored("agent_c", "src")]
    );
}

#[test]
fn f10_refs_of_record_without_refs_is_empty() {
    let record = record_with(vec![("projectId", text("proj_p1"))]);
    assert_eq!(refs_of(&record), Vec::<StoredRef>::new());
}

#[test]
fn f10_refs_of_non_array_refs_is_empty() {
    let record = record_with(vec![("refs", text("x"))]);
    assert_eq!(refs_of(&record), Vec::<StoredRef>::new());
}

#[test]
fn f10_fix_command_keeps_other_refs() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &two_refs(), &["docs".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn f10_fix_command_clear_when_none_left() {
    assert_eq!(
        refs_fix_command(
            "agent_a1",
            "proj_p1",
            &[stored("agent_b", "docs")],
            &["docs".to_string()]
        ),
        "wefton agent refs set agent_a1 --project proj_p1 --clear --actor human:<name>"
    );
}

#[test]
fn f10_fix_command_unknown_alias_keeps_all() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn f10_retire_no_holders_no_audit() {
    let state = no_holder_state();
    assert_eq!(
        handle_retired_refs(&state, "proj_p1", "agent_r", "human:alex", false),
        Ok(Vec::<RetiredRefs>::new())
    );
    assert_eq!(state.audit.appends.load(Ordering::SeqCst), 0);
}

#[test]
fn e_alias_accepts_one_char() {
    assert_eq!(check_ref_alias("x"), Ok("x".to_string()));
}

#[test]
fn e_alias_accepts_two_chars() {
    assert_eq!(check_ref_alias("xy"), Ok("xy".to_string()));
}

#[test]
fn e_alias_accepts_31_chars() {
    let thirty_one = "a".repeat(31);
    assert_eq!(check_ref_alias(&thirty_one), Ok(thirty_one.clone()));
}

#[test]
fn e_alias_accepts_docs() {
    assert_eq!(check_ref_alias("docs"), Ok("docs".to_string()));
}

#[test]
fn e_alias_rejects_length_zero() {
    let err = check_ref_alias("").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn e_alias_rejects_whitespace_only() {
    let err = check_ref_alias("   ").unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&err), Some(text("ref_alias_invalid")));
}

#[test]
fn e_spec_whitespace_agent_kept() {
    assert_eq!(
        parse_ref_spec("   "),
        Ok(RefSpec {
            agent: "   ".to_string(),
            alias: None,
        })
    );
}

#[test]
fn e_spec_non_ascii_agent_kept() {
    assert_eq!(
        parse_ref_spec("參考:docs"),
        Ok(RefSpec {
            agent: "參考".to_string(),
            alias: Some("docs".to_string()),
        })
    );
}

#[test]
fn e_refs_of_no_fields_is_empty() {
    let record = record_with(vec![]);
    assert_eq!(refs_of(&record), Vec::<StoredRef>::new());
}

#[test]
fn e_refs_of_empty_array_is_empty() {
    let record = record_with(vec![("refs", JsonValue::Array(vec![]))]);
    assert_eq!(refs_of(&record), Vec::<StoredRef>::new());
}

#[test]
fn e_refs_of_empty_id_reads_refs() {
    let mut record = record_with(vec![(
        "refs",
        JsonValue::Array(vec![ref_entry("agent_b", "docs")]),
    )]);
    record.id = String::new();
    assert_eq!(refs_of(&record), vec![stored("agent_b", "docs")]);
}

#[test]
fn e_refs_of_blank_id_reads_refs() {
    let mut record = record_with(vec![(
        "refs",
        JsonValue::Array(vec![ref_entry("agent_b", "docs")]),
    )]);
    record.id = "   ".to_string();
    assert_eq!(refs_of(&record), vec![stored("agent_b", "docs")]);
}

#[test]
fn e_refs_of_ignores_extra_field() {
    let record = record_with(vec![
        ("refs", JsonValue::Array(vec![ref_entry("agent_b", "docs")])),
        ("note", text("extra")),
    ]);
    assert_eq!(refs_of(&record), vec![stored("agent_b", "docs")]);
}

#[test]
fn e_refs_of_non_ascii_alias_kept() {
    let record = record_with(vec![(
        "refs",
        JsonValue::Array(vec![ref_entry("agent_b", "參考")]),
    )]);
    assert_eq!(refs_of(&record), vec![stored("agent_b", "參考")]);
}

#[test]
fn e_refs_of_keeps_duplicates() {
    let record = record_with(vec![(
        "refs",
        JsonValue::Array(vec![
            ref_entry("agent_b", "docs"),
            ref_entry("agent_b", "docs"),
        ]),
    )]);
    assert_eq!(
        refs_of(&record),
        vec![stored("agent_b", "docs"), stored("agent_b", "docs")]
    );
}

#[test]
fn e_fix_agent_id_echo() {
    assert_eq!(
        refs_fix_command("agent_z9", "proj_p1", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_z9 --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_empty_agent_id_text() {
    assert_eq!(
        refs_fix_command("", "proj_p1", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set '' --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_blank_agent_id_text() {
    let agent = "   ";
    assert_eq!(
        refs_fix_command(agent, "proj_p1", &two_refs(), &["zzz".to_string()]),
        format!(
            "wefton agent refs set '{agent}' --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
        )
    );
}

#[test]
fn e_fix_unknown_agent_id_written() {
    assert_eq!(
        refs_fix_command("agent_zzz", "proj_p1", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_zzz --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_non_ascii_agent_id() {
    assert_eq!(
        refs_fix_command("agent_é", "proj_p1", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set 'agent_é' --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_project_id_echo() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p9", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p9 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_empty_project_id_text() {
    assert_eq!(
        refs_fix_command("agent_a1", "", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_a1 --project '' --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_blank_project_id_text() {
    let project = "   ";
    assert_eq!(
        refs_fix_command("agent_a1", project, &two_refs(), &["zzz".to_string()]),
        format!(
            "wefton agent refs set agent_a1 --project '{project}' --ref agent_b:docs --ref agent_c:src --actor human:<name>"
        )
    );
}

#[test]
fn e_fix_unknown_project_id_written() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_zzz", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_a1 --project proj_zzz --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_non_ascii_project_id() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_é", &two_refs(), &["zzz".to_string()]),
        "wefton agent refs set agent_a1 --project 'proj_é' --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_empty_refs_clears() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &[], &["docs".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p1 --clear --actor human:<name>"
    );
}

#[test]
fn e_fix_empty_alias_in_ref_kept() {
    assert_eq!(
        refs_fix_command(
            "agent_a1",
            "proj_p1",
            &[stored("agent_b", "")],
            &["zzz".to_string()]
        ),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b: --actor human:<name>"
    );
}

#[test]
fn e_fix_blank_alias_in_ref_kept() {
    let alias = "   ";
    assert_eq!(
        refs_fix_command(
            "agent_a1",
            "proj_p1",
            &[stored("agent_b", alias)],
            &["zzz".to_string()]
        ),
        format!(
            "wefton agent refs set agent_a1 --project proj_p1 --ref 'agent_b:{alias}' --actor human:<name>"
        )
    );
}

#[test]
fn e_fix_unknown_ref_agent_written() {
    assert_eq!(
        refs_fix_command(
            "agent_a1",
            "proj_p1",
            &[stored("agent_zzz", "docs")],
            &["zzz".to_string()]
        ),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_zzz:docs --actor human:<name>"
    );
}

#[test]
fn e_fix_refs_bound_7_8_9() {
    for count in [7usize, 8, 9] {
        let refs: Vec<StoredRef> = (1..=count)
            .map(|i| stored("agent_b", &format!("a{i}")))
            .collect();
        let flags: Vec<String> = (1..=count).map(|i| format!("--ref agent_b:a{i}")).collect();
        let expected = format!(
            "wefton agent refs set agent_a1 --project proj_p1 {} --actor human:<name>",
            flags.join(" ")
        );
        assert_eq!(
            refs_fix_command("agent_a1", "proj_p1", &refs, &["zzz".to_string()]),
            expected
        );
    }
}

#[test]
fn e_fix_non_ascii_ref_kept() {
    assert_eq!(
        refs_fix_command(
            "agent_a1",
            "proj_p1",
            &[stored("agent_b", "參考")],
            &["zzz".to_string()]
        ),
        "wefton agent refs set agent_a1 --project proj_p1 --ref 'agent_b:參考' --actor human:<name>"
    );
}

#[test]
fn e_fix_duplicate_refs_both_kept() {
    let refs = vec![stored("agent_b", "docs"), stored("agent_b", "docs")];
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &refs, &["zzz".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b:docs --ref agent_b:docs --actor human:<name>"
    );
}

#[test]
fn e_fix_empty_alias_keeps_all() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &two_refs(), &[String::new()]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_no_aliases_keeps_all() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &two_refs(), &[]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_blank_alias_keeps_all() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &two_refs(), &["   ".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_non_ascii_alias_keeps_all() {
    assert_eq!(
        refs_fix_command("agent_a1", "proj_p1", &two_refs(), &["參考".to_string()]),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_b:docs --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_fix_duplicate_aliases_removed_once() {
    assert_eq!(
        refs_fix_command(
            "agent_a1",
            "proj_p1",
            &two_refs(),
            &["docs".to_string(), "docs".to_string()]
        ),
        "wefton agent refs set agent_a1 --project proj_p1 --ref agent_c:src --actor human:<name>"
    );
}

#[test]
fn e_retire_prunes_holder_refs() {
    let state = holder_state();
    assert_eq!(
        handle_retired_refs(&state, "proj_p1", "agent_r", "human:alex", false),
        Ok(vec![RetiredRefs {
            agent_id: "agent_a1".to_string(),
            aliases: vec!["docs".to_string()],
        }])
    );
    let pruned = state.store().get("agents", "agent_a1").unwrap().unwrap();
    assert_eq!(
        pruned.fields.get("refs"),
        Some(&JsonValue::Array(vec![ref_entry("agent_b", "src")]))
    );
}

#[test]
fn e_retire_keeps_holder_refs() {
    let state = holder_state();
    assert_eq!(
        handle_retired_refs(&state, "proj_p1", "agent_r", "human:alex", true),
        Ok(vec![RetiredRefs {
            agent_id: "agent_a1".to_string(),
            aliases: vec!["docs".to_string()],
        }])
    );
    let kept = state.store().get("agents", "agent_a1").unwrap().unwrap();
    assert_eq!(
        kept.fields.get("refs"),
        Some(&JsonValue::Array(vec![
            ref_entry("agent_r", "docs"),
            ref_entry("agent_b", "src"),
        ]))
    );
}

#[test]
fn e_retire_empty_agents_is_empty() {
    let state = state_with(vec![("agents", Vec::new())], None);
    assert_eq!(
        handle_retired_refs(&state, "proj_p1", "agent_r", "human:alex", false),
        Ok(Vec::<RetiredRefs>::new())
    );
}

#[test]
fn e_retire_store_without_agents_is_empty() {
    let state = state_with(Vec::new(), None);
    assert_eq!(
        handle_retired_refs(&state, "proj_p1", "agent_r", "human:alex", false),
        Ok(Vec::<RetiredRefs>::new())
    );
}

#[test]
fn e_retire_store_error_propagates() {
    let mut state = holder_state();
    state.store.list_error = Some(WeftonError {
        code: ErrorCode::IoError,
        message: "store unavailable".to_string(),
        details: BTreeMap::new(),
    });
    let err = handle_retired_refs(&state, "proj_p1", "agent_r", "human:alex", false).unwrap_err();
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(err.message, "store unavailable");
}

#[test]
fn e_retire_project_id_text_forms() {
    let state = holder_state();
    for project in ["", "   ", "proj_zzz", "proj_é"] {
        assert_eq!(
            handle_retired_refs(&state, project, "agent_r", "human:alex", false),
            Ok(Vec::<RetiredRefs>::new())
        );
    }
}

#[test]
fn e_retire_agent_id_text_forms() {
    let state = holder_state();
    for agent in ["", "   ", "agent_zzz", "agent_é"] {
        assert_eq!(
            handle_retired_refs(&state, "proj_p1", agent, "human:alex", false),
            Ok(Vec::<RetiredRefs>::new())
        );
    }
}

#[test]
fn e_retire_actor_text_forms_no_holder() {
    let state = no_holder_state();
    for actor in ["", "   ", "human:é", "unknown_actor"] {
        assert_eq!(
            handle_retired_refs(&state, "proj_p1", "agent_r", actor, false),
            Ok(Vec::<RetiredRefs>::new())
        );
    }
    assert_eq!(state.audit.appends.load(Ordering::SeqCst), 0);
}
