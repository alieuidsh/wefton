//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_service::core_context_policy as policy;
use wefton_session_rules::context::{ContextDecisionReason, ContextRequest, PriorContext};
use wefton_state_ports::{
    audit, credentials, filesystem,
    store::{self, StorePort},
};

type Result<T> = std::result::Result<T, WeftonError>;

fn refused<T>() -> Result<T> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: String::new(),
        details: BTreeMap::new(),
    })
}

fn conflict(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: message.to_owned(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
struct HashStore {
    records: Mutex<BTreeMap<(String, String), store::StoredRecord>>,
    fail_next_update: Mutex<bool>,
}

impl HashStore {
    fn fail_next_update(&self) {
        *self.fail_next_update.lock().unwrap() = true;
    }
}

impl store::StorePort for HashStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<store::StoredRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(collection.to_owned(), id.to_owned()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), _)| name == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_owned(), record.id.clone());
        if records.contains_key(&key) {
            return Err(conflict("duplicate record id"));
        }
        let row = store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(key, row.clone());
        Ok(store::DurableCommit { value: row })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        if std::mem::replace(&mut *self.fail_next_update.lock().unwrap(), false) {
            return Err(conflict("injected update conflict"));
        }
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_owned(), id.to_owned());
        let Some(current) = records.get(&key).cloned() else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "record not found".to_owned(),
                details: BTreeMap::new(),
            });
        };
        if expected_version.is_some_and(|version| version != current.version) {
            return Err(conflict("record version conflict"));
        }
        let mut draft = current;
        let next = mutator(&mut draft)?.unwrap_or(draft);
        let row = store::StoredRecord {
            version: next.version + 1,
            ..next
        };
        records.insert(key, row.clone());
        Ok(store::DurableCommit { value: row })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        refused()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<store::DurableCommit<bool>> {
        refused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        refused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        refused()
    }
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        refused()
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        refused()
    }
}

#[derive(Default)]
struct UnreachedPorts;

impl store::StatePorts for UnreachedPorts {
    fn store(&self) -> &dyn store::StorePort {
        self
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        self
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        refused()
    }
}

impl audit::AuditPort for UnreachedPorts {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        refused()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        refused()
    }
    fn append(
        &self,
        _: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        refused()
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        refused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        refused()
    }
}

impl store::StorePort for UnreachedPorts {
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        refused()
    }
    fn get(&self, _: &str, _: &str) -> Result<Option<store::StoredRecord>> {
        refused()
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        refused()
    }
    fn insert(
        &self,
        _: &str,
        _: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        refused()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        refused()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        refused()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<store::DurableCommit<bool>> {
        refused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        refused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        refused()
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        refused()
    }
}

impl filesystem::FilesystemPort for UnreachedPorts {
    fn allocate_disposable_copy(
        &self,
        _: &filesystem::AcquisitionRequest,
        _: &std::path::Path,
        _: &std::path::Path,
    ) -> Result<filesystem::DisposableCopy> {
        refused()
    }
    fn entry_stat(&self, _: &std::path::Path) -> Result<filesystem::EntryStat> {
        refused()
    }
    fn real_path(&self, _: &std::path::Path) -> Result<std::path::PathBuf> {
        refused()
    }
    fn readable_dir(&self, _: &std::path::Path) -> Result<bool> {
        refused()
    }
    fn checked_path(
        &self,
        _: &std::path::Path,
        _: bool,
    ) -> Result<Box<dyn filesystem::PinnedEntry>> {
        refused()
    }
    fn acquire(
        &self,
        _: &filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn filesystem::FilesystemBoundary>> {
        refused()
    }
}

impl credentials::CredentialPort for UnreachedPorts {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<store::DurableCommit<credentials::CredentialReference>> {
        refused()
    }
    fn acquire(
        &self,
        _: &credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn credentials::CredentialLease>> {
        refused()
    }
}

#[derive(Default)]
struct HashState {
    store: HashStore,
    unreached: UnreachedPorts,
}

impl store::StatePorts for HashState {
    fn store(&self) -> &dyn store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        &self.unreached
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        &self.unreached
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        &self.unreached
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        refused()
    }
}

fn request(
    explicit: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    task_id: Option<&str>,
    prior: PriorContext,
    reviewer: bool,
) -> ContextRequest {
    ContextRequest {
        explicit,
        task_id: task_id.map(str::to_owned),
        prior,
        reviewer,
        dispatched: None,
    }
}

fn prior(task: Option<&str>, turns: u64, closed: bool) -> PriorContext {
    PriorContext {
        task_id: task.map(str::to_owned),
        turn_count: turns,
        topic_closed: closed,
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    }
}

use wefton_contracts::proto_vocab::ContextPolicy;

#[test]
fn decision_table_through_service_function() {
    let table = [
        (
            request(None, None, prior(None, 0, false), true),
            ContextPolicy::Fresh,
            ContextDecisionReason::ReviewerFresh,
        ),
        (
            request(
                Some(ContextPolicy::Compact),
                None,
                prior(None, 9, false),
                false,
            ),
            ContextPolicy::Compact,
            ContextDecisionReason::Explicit,
        ),
        (
            request(None, Some("task-1"), prior(Some("task-1"), 2, false), false),
            ContextPolicy::Continue,
            ContextDecisionReason::SameTask,
        ),
        (
            request(None, Some("task-2"), prior(Some("task-1"), 2, false), false),
            ContextPolicy::Fresh,
            ContextDecisionReason::NewTask,
        ),
        (
            request(None, None, prior(None, 0, true), false),
            ContextPolicy::Continue,
            ContextDecisionReason::DefaultContinue,
        ),
        (
            request(None, None, prior(Some("old"), 0, false), false),
            ContextPolicy::Continue,
            ContextDecisionReason::DefaultContinue,
        ),
    ];
    for (item, policy, reason) in table {
        let decision = policy::context_decision(&item).expect("decision is served");
        assert_eq!(decision.policy, policy, "policy for {reason:?}");
        assert_eq!(decision.reason, reason, "reason code");
    }
}

#[test]
fn reason_codes_are_stable() {
    use ContextDecisionReason as Reason;
    let codes = [
        (Reason::ReviewerFresh, "reviewer-fresh"),
        (Reason::Explicit, "explicit"),
        (Reason::SameTask, "same-task"),
        (Reason::NewTask, "new-task"),
        (Reason::Dispatcher, "dispatcher"),
        (Reason::DefaultContinue, "default-continue"),
    ];
    for (reason, code) in codes {
        assert_eq!(policy::decision_reason_code(&reason), code);
    }
    assert_eq!(policy::policy_text(&ContextPolicy::Continue), "continue");
    assert_eq!(policy::policy_text(&ContextPolicy::Compact), "compact");
    assert_eq!(policy::policy_text(&ContextPolicy::Fresh), "fresh");
}

#[test]
fn invalid_policy_value_is_a_bilingual_usage_error() {
    let error =
        policy::parse_policy_text("rebase", &no_env).expect_err("unknown policy is refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("context_policy_invalid".to_owned()))
    );
    assert_eq!(
        policy::pick_in(
            "en",
            "--context must be one of continue, compact, fresh",
            "--context 必須是 continue、compact 或 fresh 其中之一"
        )
        .as_str(),
        "--context must be one of continue, compact, fresh"
    );
    assert_eq!(
        policy::pick_in(
            "zh-TW",
            "--context must be one of continue, compact, fresh",
            "--context 必須是 continue、compact 或 fresh 其中之一"
        )
        .as_str(),
        "--context 必須是 continue、compact 或 fresh 其中之一"
    );
}

#[test]
fn prior_and_explicit_round_trip_per_agent() {
    let ports = HashState::default();
    let first = prior(Some("task-1"), 4, false);
    policy::write_context_state(&ports, "agent-a", &first, &no_env).expect("prior is stored");
    policy::write_explicit_policy(&ports, "agent-a", Some(&ContextPolicy::Compact), &no_env)
        .expect("explicit choice is stored");
    assert_eq!(
        policy::read_context_state(&ports, "agent-a", &no_env).expect("prior is served"),
        first
    );
    assert_eq!(
        policy::read_explicit_policy(&ports, "agent-a", &no_env).expect("explicit is served"),
        Some(ContextPolicy::Compact)
    );
    let second = prior(Some("task-2"), 5, true);
    policy::write_context_state(&ports, "agent-a", &second, &no_env).expect("prior is replaced");
    assert_eq!(
        policy::read_context_state(&ports, "agent-a", &no_env).expect("replaced prior is served"),
        second
    );
    assert_eq!(
        policy::read_explicit_policy(&ports, "agent-a", &no_env)
            .expect("explicit survives prior rewrite"),
        Some(ContextPolicy::Compact)
    );
    assert_eq!(
        policy::read_context_state(&ports, "agent-b", &no_env)
            .expect("another agent is unaffected"),
        prior(None, 0, false)
    );
    assert_eq!(
        policy::read_explicit_policy(&ports, "agent-b", &no_env)
            .expect("another agent has no explicit"),
        None
    );
}

#[test]
fn clearing_unknown_agent_stores_nothing() {
    let ports = HashState::default();
    policy::write_explicit_policy(&ports, "ghost", None, &no_env)
        .expect("clear of nothing is a noop");
    assert!(
        ports
            .store
            .list(
                &policy::context_state_collection().expect("collection name is served"),
                &|_| true
            )
            .expect("stored rows list")
            .is_empty(),
        "no record is created by a noop clear"
    );
}

#[test]
fn clearing_explicit_preserves_prior_turns() {
    let ports = HashState::default();
    let kept = prior(Some("task-9"), 8, false);
    policy::write_context_state(&ports, "agent-a", &kept, &no_env).expect("prior is stored");
    policy::write_explicit_policy(&ports, "agent-a", Some(&ContextPolicy::Fresh), &no_env)
        .expect("explicit choice is stored");
    policy::write_explicit_policy(&ports, "agent-a", None, &no_env)
        .expect("explicit choice is cleared");
    assert_eq!(
        policy::read_explicit_policy(&ports, "agent-a", &no_env)
            .expect("cleared explicit is served"),
        None
    );
    assert_eq!(
        policy::read_context_state(&ports, "agent-a", &no_env).expect("prior survives the clear"),
        kept
    );
}

#[test]
fn conflicting_write_retries_and_lands() {
    let ports = HashState::default();
    policy::write_context_state(&ports, "agent-a", &prior(Some("task-1"), 1, false), &no_env)
        .expect("initial prior is stored");
    ports.store.fail_next_update();
    policy::write_context_state(&ports, "agent-a", &prior(Some("task-1"), 2, false), &no_env)
        .expect("conflicted write retries to success");
    assert_eq!(
        policy::read_context_state(&ports, "agent-a", &no_env)
            .expect("retried prior is served")
            .turn_count,
        2
    );
}

#[test]
fn unreadable_store_refuses_without_the_first_release_reason() {
    let ports = UnreachedPorts;
    for error in [
        policy::read_context_state(&ports, "agent-1", &no_env)
            .expect_err("unreadable read is refused"),
        policy::read_explicit_policy(&ports, "agent-1", &no_env)
            .expect_err("unreadable read is refused"),
        policy::write_context_state(&ports, "agent-1", &prior(None, 1, false), &no_env)
            .expect_err("unreadable write is refused"),
        policy::write_explicit_policy(&ports, "agent-1", Some(&ContextPolicy::Compact), &no_env)
            .expect_err("unreadable write is refused"),
    ] {
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("context_store_unavailable".to_owned()))
        );
        assert_ne!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "context_policy_not_in_first_release".to_owned()
            ))
        );
    }
}

#[test]
fn corrupt_record_fails_closed() {
    let ports = HashState::default();
    ports
        .store
        .insert(
            policy::context_state_collection()
                .expect("collection name is served")
                .as_str(),
            &store::InsertRecord {
                id: "agent-a".to_owned(),
                fields: BTreeMap::from([(
                    "priorTurnCount".to_owned(),
                    JsonValue::String("many".to_owned()),
                )]),
            },
        )
        .expect("corrupt fixture is stored");
    let error = policy::read_context_state(&ports, "agent-a", &no_env)
        .expect_err("corrupt state is refused");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("context_state_corrupt".to_owned()))
    );
}

#[test]
fn invalid_agent_id_is_refused() {
    let ports = HashState::default();
    for agent in ["", "has\0nul", "has\nnewline", &"a".repeat(257)] {
        let error =
            policy::read_context_state(&ports, agent, &no_env).expect_err("bad agent is refused");
        assert_eq!(error.code, ErrorCode::InvalidInput, "agent {agent:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("context_agent_invalid".to_owned())),
            "agent {agent:?}"
        );
    }
}

#[test]
fn error_language_follows_injected_env_not_process_env() {
    fn check(vars: &[(&str, &str)], expected: &str) {
        let error = policy::parse_policy_text("rebase", &env_of(vars))
            .expect_err("unknown policy is refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("context_policy_invalid".to_owned()))
        );
        assert_eq!(error.message.as_str(), expected);
    }
    let english = "--context must be one of continue, compact, fresh";
    let chinese = "--context 必須是 continue、compact 或 fresh 其中之一";
    check(&[("WEFTON_LANG", "zh-TW")], chinese);
    check(&[("WEFTON_LANG", "en")], english);
    check(&[("LANG", "zh_TW.UTF-8")], chinese);
    check(&[("WEFTON_LANG", "en"), ("LANG", "zh_TW")], english);
    check(&[], english);
    let ports = HashState::default();
    let error = policy::read_context_state(&ports, "", &env_of(&[("WEFTON_LANG", "zh-TW")]))
        .expect_err("bad agent is refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message.as_str(), "用於上下文狀態的代理 ID 無效");
}
