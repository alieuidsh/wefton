use crate::r13b_agents as agents;
#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;
use review_copy_fakes::{
    FakeClock, FakeGit, FakeState, FreshDir, git, git_commit, git_head, make_state, pin_data_root,
    rm, setup_git_tree, setup_tree,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review_assign::{
    AssignOutcome, AssignRequest, ReviewCoordinator, assign_review, check_assign_diversity,
    review_coordinator,
};
use wefton_review::review_copy::archive_copy::review_copies_with_git;
use wefton_review::review_record::{RecordRequest, ReviewRecorder, record_review, review_recorder};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, StatePorts,
    StorePort, StoredRecord, validate_audited_batch,
};
const PROJECT: &str = "test-project";
const TASK: &str = "task_1";
const HUMAN: &str = "human:alex";
const LEAD: &str = "agent:lead";

type Fields = BTreeMap<String, JsonValue>;

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn fail(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

struct NoGit;
impl wefton_execution_ports::process::GitRunPort for NoGit {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        Err(fail(ErrorCode::Unsupported, "unused git runner"))
    }
}

/// The no-leader fixture's git: canned answers for the three commands the
/// review copy path issues, with no process. That fixture never reaches git
/// (it tests the start-failure notice), so the canning is scaffolding only.
struct StopGit;

/// The one commit the stop worktree holds (any fixed valid id; blanked in
/// compares) and the blob of its one file (`a.txt`, one byte `x`): the `git
/// hash-object` of that content, which the copy path re-verifies.
const STOP_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const STOP_BLOB: &str = "c1b0730e0133447badcfd47fd144e254807b06e1";

impl wefton_execution_ports::process::GitRunPort for StopGit {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        use wefton_execution_ports::process::GitRunOutput;
        let mut command = usize::from(
            args.first()
                .is_some_and(|arg| arg == "--no-replace-objects"),
        );
        while args.get(command).is_some_and(|arg| arg == "-c") {
            command += 2;
        }
        if args.get(command).is_some_and(|arg| arg == "--no-pager") {
            command += 1;
        }
        let ok = |stdout: Vec<u8>| GitRunOutput {
            exit_code: 0,
            stdout,
            stderr: Vec::new(),
        };
        match args.get(command).map(String::as_str) {
            Some("rev-parse") => Ok(ok(format!("{STOP_HEAD}\n").into_bytes())),
            // Three shapes: the copy listing (with `-l` sizes), the
            // instruction tree (no sizes), and the name-only change list.
            Some("ls-tree") if args.iter().any(|arg| arg == "--name-only") => {
                Ok(ok(b"a.txt\0".to_vec()))
            }
            Some("ls-tree") if args.iter().any(|arg| arg == "-l") => Ok(ok(format!(
                "100644 blob {STOP_BLOB} 1\ta.txt\0"
            )
            .into_bytes())),
            Some("ls-tree") => Ok(ok(format!("100644 blob {STOP_BLOB}\ta.txt\0").into_bytes())),
            Some("cat-file") => {
                let mut stdout = Vec::new();
                for line in _input.unwrap_or_default().split(|byte| *byte == b'\n') {
                    if line.is_empty() {
                        continue;
                    }
                    if line == STOP_BLOB.as_bytes() {
                        stdout.extend_from_slice(format!("{STOP_BLOB} blob 1\n").as_bytes());
                        stdout.push(b'x');
                        stdout.push(b'\n');
                    } else {
                        stdout.extend_from_slice(line);
                        stdout.extend_from_slice(b" missing\n");
                    }
                }
                Ok(ok(stdout))
            }
            Some(other) => Err(fail(
                ErrorCode::InvalidInput,
                &format!("unexpected stop git {other}"),
            )),
            None => Err(fail(ErrorCode::InvalidInput, "empty stop git argv")),
        }
    }
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

#[derive(Default)]
struct MemStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    audits: Mutex<Vec<AuditObligation>>,
    commit_failures: Mutex<usize>,
    /// Store writes since arming; the stop loop faults the n-th.
    writes: std::sync::atomic::AtomicUsize,
    /// When nonzero, the write count that ends the process with an unwinding
    /// error instead of writing. Zero disables the fault.
    fail_at_write: std::sync::atomic::AtomicUsize,
}

impl MemStore {
    /// Count one store write, ending the process at the armed write. The
    /// fault fires before the write and before any lock, so the store keeps
    /// exactly the writes before it and no lock is poisoned.
    fn note_write(&self) {
        let n = self
            .writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if n == self.fail_at_write.load(std::sync::atomic::Ordering::SeqCst) {
            panic!("stop at write {n}");
        }
    }

    /// Arm the fault for the n-th write from now (1-based); 0 disarms.
    fn arm_stop_at(&self, n: usize) {
        self.writes.store(0, std::sync::atomic::Ordering::SeqCst);
        self.fail_at_write
            .store(n, std::sync::atomic::Ordering::SeqCst);
    }
}

impl MemStore {
    fn seed(&self, collection: &str, id: &str, fields: JsonValue) {
        let JsonValue::Object(fields) = fields else {
            panic!("seed fields must be an object")
        };
        self.insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .expect("seed row");
    }

    /// The next `n` commits through this store fail before writing
    /// anything, so a stop test can stop the one commit and retry it.
    fn fail_next_commits(&self, n: usize) {
        *self.commit_failures.lock().expect("failures") = n;
    }

    fn apply(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        validate_audited_batch(changes, obligations)?;
        let mut failures = self.commit_failures.lock().expect("failures");
        if *failures > 0 {
            *failures -= 1;
            return Err(fail(ErrorCode::IoError, "injected commit failure"));
        }
        drop(failures);
        let mut rows = self.rows.lock().expect("rows");
        let mut next = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next.contains_key(&key) {
                        return Err(fail(ErrorCode::Conflict, "duplicate insert"));
                    }
                    next.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    let current = next
                        .get(&key)
                        .ok_or_else(|| fail(ErrorCode::NotFound, "replace target missing"))?;
                    if current.version != record.version {
                        return Err(fail(ErrorCode::Conflict, "replace version conflict"));
                    }
                    let mut stored = record.clone();
                    stored.version += 1;
                    next.insert(key, stored);
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    if next.get(&key).map(|row| row.version) != Some(*version) {
                        return Err(fail(ErrorCode::Conflict, "delete version conflict"));
                    }
                    next.remove(&key);
                }
                AuditedChange::Fence { .. } => {
                    return Err(fail(ErrorCode::Unsupported, "fence unsupported"));
                }
            }
        }
        *rows = next;
        self.audits
            .lock()
            .expect("audits")
            .extend(obligations.iter().cloned());
        Ok(DurableCommit { value: () })
    }
}

struct MemLock;

impl AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

/// Puts the rows back when a command ends without its commit, by an error or
/// by a stop, as the store of the product does.
struct Uncommitted<'a> {
    store: &'a MemStore,
    rows: BTreeMap<(String, String), StoredRecord>,
    audits: Vec<AuditObligation>,
    hooks: usize,
    committed: bool,
}

thread_local! {
    /// What the open command wants done after its commit, and its depth.
    static AFTER: std::cell::RefCell<Vec<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(Vec::new()) };
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Drop for Uncommitted<'_> {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
        if !self.committed {
            AFTER.with_borrow_mut(|after| after.truncate(self.hooks));
            *self.store.rows.lock().expect("rows") = std::mem::take(&mut self.rows);
            *self.store.audits.lock().expect("audits") = std::mem::take(&mut self.audits);
        }
    }
}

impl StorePort for MemStore {
    fn run_project_command(
        &self,
        _project: &str,
        _review: bool,
        _decides: Option<&[&str]>,
        op: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        let mut open = Uncommitted {
            store: self,
            rows: self.rows.lock().expect("rows").clone(),
            audits: self.audits.lock().expect("audits").clone(),
            hooks: AFTER.with_borrow(Vec::len),
            committed: false,
        };
        DEPTH.set(DEPTH.get() + 1);
        op()?;
        open.committed = true;
        drop(open);
        if DEPTH.get() == 0 {
            for action in AFTER.take() {
                action();
            }
        }
        Ok(())
    }
    fn after_commit(&self, action: Box<dyn FnOnce()>) {
        if DEPTH.get() == 0 {
            action();
        } else {
            AFTER.with_borrow_mut(|after| after.push(action));
        }
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .expect("rows")
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .expect("rows")
            .iter()
            .filter(|((name, _), row)| name == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.note_write();
        let mut rows = self.rows.lock().expect("rows");
        let key = (collection.to_string(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(fail(ErrorCode::Conflict, "duplicate insert"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.note_write();
        let mut rows = self.rows.lock().expect("rows");
        let key = (collection.to_string(), id.to_string());
        let current = rows
            .get(&key)
            .cloned()
            .ok_or_else(|| fail(ErrorCode::NotFound, "update target missing"))?;
        if expected_version.is_some_and(|expected| expected != current.version) {
            return Err(fail(ErrorCode::Conflict, "update version conflict"));
        }
        let mut draft = current.clone();
        let mut result = mutator(&mut draft)?.unwrap_or(draft);
        result.id = id.to_string();
        result.version = current.version + 1;
        rows.insert(key, result.clone());
        Ok(DurableCommit { value: result })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(fail(ErrorCode::Unsupported, "update_many unsupported"))
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.note_write();
        let mut rows = self.rows.lock().expect("rows");
        let key = (collection.to_string(), id.to_string());
        if let (Some(expected), Some(row)) = (expected_version, rows.get(&key))
            && row.version != expected
        {
            return Err(fail(ErrorCode::Conflict, "delete version conflict"));
        }
        Ok(DurableCommit {
            value: rows.remove(&key).is_some(),
        })
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.note_write();
        self.apply(changes, obligations)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.note_write();
        // Like a real batch commit: apply the changes without the audited
        // batch obligations check (callers that need a fallback keep probing
        // for Unsupported, so this must succeed or refuse as unsupported).
        let mut rows = self.rows.lock().expect("rows");
        let mut next = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next.contains_key(&key) {
                        return Err(fail(ErrorCode::Conflict, "duplicate insert"));
                    }
                    next.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    let current = next
                        .get(&key)
                        .ok_or_else(|| fail(ErrorCode::NotFound, "replace target missing"))?;
                    if current.version != record.version {
                        return Err(fail(ErrorCode::Conflict, "replace version conflict"));
                    }
                    let mut stored = record.clone();
                    stored.version += 1;
                    next.insert(key, stored);
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    if next.get(&key).map(|row| row.version) != Some(*version) {
                        return Err(fail(ErrorCode::Conflict, "delete version conflict"));
                    }
                    next.remove(&key);
                }
                AuditedChange::Fence { .. } => {
                    return Err(fail(ErrorCode::Unsupported, "fence unsupported"));
                }
            }
        }
        *rows = next;
        Ok(DurableCommit { value: () })
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.note_write();
        self.apply(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(MemLock))
    }
}

struct Ports {
    base: Arc<FakeState>,
    store: MemStore,
}

impl StatePorts for Ports {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.base.as_ref().audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.base.as_ref().filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.as_ref().credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        if project_id == PROJECT {
            Ok(&self.store)
        } else {
            Err(fail(ErrorCode::NotFound, "project not found"))
        }
    }
}

fn stub<T>() -> Result<T, WeftonError> {
    Err(fail(ErrorCode::Unsupported, "stub"))
}

struct FakeMessages {
    ports: Arc<Ports>,
    require_part_binding: std::sync::atomic::AtomicBool,
    fail_at_send: std::sync::atomic::AtomicUsize,
    bump_revision_after_first: std::sync::atomic::AtomicBool,
    sends: std::sync::atomic::AtomicUsize,
    /// Mirror production: `from` and `to` must name non-retired roster rows.
    validate_roster: std::sync::atomic::AtomicBool,
}

#[rustfmt::skip]
impl wefton_feature_ports::messages::MessageService for FakeMessages {
    fn tasks(&self, _p: &str) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> { stub() }
    fn queued_tasks(&self, _p: &str) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> { stub() }
    fn eligibility(&self, _p: &str, _b: &[String], _e: &str) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> { stub() }
    fn accept_notice(&self, _c: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> { stub() }
    fn receipt(&self, _k: &wefton_contracts::usage_outcome_records::UsageNoticeKey) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> { stub() }
    fn escalate_wake(&self, _i: &wefton_contracts::usage_outcome_records::WakeEscalationIntent) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> { stub() }
    fn settle(&self, _t: &str) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> { stub() }
    fn send_notice_envelope(&self, input: &wefton_contracts::proto_envelope::EnvelopeInput) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        if let Some(id) = &input.message_id
            && self.ports.store.get("messages-archive", id)?.is_some()
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "idempotency key reused with different content".into(),
                details: BTreeMap::from([("reason".into(), s(wefton_contracts::proto_envelope::IDEMPOTENCY_KEY_REUSED))]),
            });
        }
        self.send(input)
    }
    fn send(&self, input: &wefton_contracts::proto_envelope::EnvelopeInput) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        let envelope = wefton_contracts::proto_envelope::create_envelope(input.clone())?;
        let store = &self.ports.store;
        if self.validate_roster.load(std::sync::atomic::Ordering::SeqCst) {
            for id in [&envelope.from, &envelope.to] {
                let row = store.get("agents", id)?;
                let retired = matches!(&row, Some(row) if matches!(row.fields.get("status"), Some(JsonValue::String(status)) if status.eq_ignore_ascii_case("retired")));
                if row.is_none() || retired {
                    return Err(fail(ErrorCode::NotFound, "agent not found in project"));
                }
            }
        }
        if self.require_part_binding.load(std::sync::atomic::Ordering::SeqCst) {
            let task = store.get("tasks", TASK)?.expect("task");
            let valid = matches!(task.fields.get("reviewParts"), Some(JsonValue::Object(parts)) if parts.values().any(|value| matches!(value, JsonValue::Object(entry) if entry.get("reviewer") == Some(&s(&envelope.to)) && entry.get("request") == Some(&s(&envelope.message_id)))));
            assert!(valid, "review part must be bound before message dispatch");
        }
        let send = self.sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if send == self.fail_at_send.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(fail(ErrorCode::IoError, "injected send failure"));
        }
        if store.get("messages", &envelope.message_id)?.is_none() {
            let task = envelope.task_id.clone().or_else(|| match envelope.body.get("taskId") {
                Some(JsonValue::String(task)) => Some(task.clone()),
                _ => None,
            });
            store.seed("messages", &envelope.message_id, obj(vec![
                ("project_id", s(&envelope.project_id)),
                ("from", s(&envelope.from)),
                ("to", s(&envelope.to)),
                ("task_id", task.as_deref().map_or(JsonValue::Null, s)),
                ("type", s("QUESTION")),
                ("body", JsonValue::Object(envelope.body.clone())),
                ("delivery_state", s("QUEUED")),
            ]));
        }
        if send == 1 && self.bump_revision_after_first.load(std::sync::atomic::Ordering::SeqCst) {
            store.update("tasks", TASK, None, &mut |task| {
                task.fields.insert("reportRevision".into(), JsonValue::Number(JsonNumber::Unsigned(2)));
                Ok(None)
            })?;
        }
        Ok(envelope)
    }
    fn get_task(&self, _t: &str) -> Result<JsonValue, WeftonError> { stub() }
    fn create_task(&self, _p: &str, _a: &str, _d: &str, _c: &[String], _x: &[String], _g: Option<&str>) -> Result<JsonValue, WeftonError> { stub() }
    fn hand_task_to_seat(&self, _p: &str, _t: &str, _seat: &str, _marker: &wefton_feature_ports::messages::SwapMarker) -> Result<Option<String>, WeftonError> {
        // Test seats never hold open work: the seat move, the swap marker,
        // and the owner epoch commit together like the real one. No earlier
        // branch exists in the fixture, so the marker carries none.
        self.ports.store.update("tasks", _t, None, &mut |row| {
            let moved = !matches!(row.fields.get("assignee"), Some(JsonValue::String(old)) if old == _seat);
            wefton_state_ports::assignee::set_holder(
                &mut row.fields,
                _seat,
                JsonValue::Null,
                None,
            )?;
            row.fields.insert("reworkWorkerSwappedFrom".into(), s(&_marker.from));
            row.fields.insert(
                "reworkWorkerSwapRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(_marker.swap_round))),
            );
            row.fields.insert("reworkWorkerSwapReviewId".into(), s(&_marker.review_id));
            row.fields.remove("reworkWorkerSwapEarlier");
            row.fields.remove("reworkWorkerSwapUnavailable");
            if moved {
                let epoch = match row.fields.get("ownerEpoch") {
                    Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
                    _ => 0,
                };
                row.fields.insert(
                    "ownerEpoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(epoch + 1)),
                );
            }
            Ok(Some(row.clone()))
        })?;
        Ok(None)
    }
    fn delegate_task(&self, _t: &str, _a: &str, _g: &str) -> Result<JsonValue, WeftonError> { stub() }
    fn report_task(&self, _t: &str, _a: &str, _r: &[JsonValue], _c: &[JsonValue], _s: Option<&str>) -> Result<JsonValue, WeftonError> { stub() }
    fn cancel_task(&self, _t: &str, _a: &str) -> Result<JsonValue, WeftonError> { stub() }
    fn list_tasks(&self, _p: &str) -> Result<Vec<JsonValue>, WeftonError> { stub() }
    fn inbox(&self, _g: &str, _c: u64, _l: u32) -> Result<JsonValue, WeftonError> { stub() }
    fn queue(&self, _g: &str, _a: &str, _c: u64, _l: u32) -> Result<JsonValue, WeftonError> { stub() }
    fn advance_delivery(&self, _m: &str, _a: &str, _t: wefton_contracts::proto_vocab::DeliveryState, _o: Option<&str>) -> Result<JsonValue, WeftonError> { stub() }
    fn withdraw_message(&self, _m: &str, _a: &str, _r: &str) -> Result<JsonValue, WeftonError> { stub() }
    fn say_agent(&self, _r: &wefton_feature_ports::messages::SayRequest) -> Result<JsonValue, WeftonError> { stub() }
    fn wait_for_events(&self, _r: &wefton_feature_ports::messages::WaitRequest) -> Result<JsonValue, WeftonError> { stub() }
}

struct FakeModels;

#[rustfmt::skip]
impl wefton_feature_ports::models::ModelService for FakeModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> { Ok(Vec::new()) }
    fn spawn_model_policy(&self) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
        // A runtime counts by the model its reviewer would be started with.
        let mut assignments: BTreeMap<String, BTreeMap<String, wefton_feature_ports::models::SpawnAssignment>> =
            ["anthropic", "google", "openai"].into_iter().map(|vendor| {
            let cell = wefton_feature_ports::models::SpawnAssignment { model: model_of(vendor).into(), effort: None };
            (format!("{vendor}.cli"), BTreeMap::from([("reviewer".to_owned(), cell)]))
        }).collect();
        // Multi-vendor runtimes count by their assigned reviewer model.
        for (runtime, model) in [
            ("github.copilot", "claude-opus"),
            ("pi.pi", "kimi-k3.1-pro"),
        ] {
            assignments.insert(
                runtime.to_owned(),
                BTreeMap::from([(
                    "reviewer".to_owned(),
                    wefton_feature_ports::models::SpawnAssignment { model: model.into(), effort: None },
                )]),
            );
        }
        Ok(wefton_feature_ports::models::SpawnModelPolicy { catalog: Vec::new(), assignments })
    }
    fn provider_identity(&self, _p: &str) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> { stub() }
    fn route(&self, _m: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> { stub() }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> { stub() }
    fn sync(&self, _r: &wefton_feature_ports::models::SyncRequest) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> { stub() }
    fn model_policy(&self, _p: Option<&str>) -> Result<JsonValue, WeftonError> { stub() }
}

/// The set-up runtimes are the rows of `fake-runtimes`.
struct FakePlugins {
    ports: Arc<Ports>,
}

#[rustfmt::skip]
impl wefton_feature_ports::plugins::PluginService for FakePlugins {
    fn manifest_inventory(&self) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        Ok(self.ports.store.list("fake-runtimes", &|_| true)?.into_iter().map(|row| wefton_feature_ports::plugins::ManifestEntry {
            id: row.id, state: wefton_contracts::proto_vocab::PluginState::Ready, path: None,
            plugin_version: String::new(), digest: String::new(), command: None, serve: false,
            report_tested_at: None, report_status: None, fixture: false, manifest: JsonValue::Null,
        }).collect())
    }
    fn approve(&self, _p: &str) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> { stub() }
    fn probe(&self, _p: &str) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> { stub() }
}

/// Signed out: the runtimes with a row in `fake-signed-out`.
struct FakeSignIn {
    ports: Arc<Ports>,
}

impl wefton_execution_ports::runtime_sign_in::RuntimeSignInPort for FakeSignIn {
    fn signed_out(&self, runtime: &str) -> bool {
        matches!(
            self.ports.store.get("fake-signed-out", runtime),
            Ok(Some(_))
        )
    }
}

struct Fixture {
    _base: FreshDir,
    ports: Arc<Ports>,
    messages: Arc<FakeMessages>,
    coordinator: ReviewCoordinator,
    data: PathBuf,
    work: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        rm(&self.data);
        rm(&self.work);
    }
}

/// A model of the vendor's own: the maker is told from the model.
fn model_of(vendor: &str) -> &'static str {
    match vendor {
        "anthropic" => "claude-opus",
        "google" => "gemini-4-neon",
        "xai" => "grok-4",
        _ => "gpt-6",
    }
}

fn agent_row(role: &str, status: &str, vendor: &str, model: &str) -> JsonValue {
    obj(vec![
        ("projectId", s(PROJECT)),
        ("role", s(role)),
        ("status", s(status)),
        ("vendor", s(vendor)),
        ("modelId", s(model)),
        ("runtimePluginId", s(&format!("{vendor}.cli"))),
        ("effort", s("high")),
    ])
}

fn fixture(diversity: Option<&str>, reviewers: &[(&str, &str)]) -> Fixture {
    fixture_with_git(
        diversity,
        reviewers,
        Arc::new(NoGit) as Arc<dyn wefton_execution_ports::process::GitRunPort>,
    )
}

fn fixture_with_git(
    diversity: Option<&str>,
    reviewers: &[(&str, &str)],
    git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> Fixture {
    fixture_with_ports(diversity, reviewers, git, Arc::new(FakeGit))
}

fn fixture_with_ports(
    diversity: Option<&str>,
    reviewers: &[(&str, &str)],
    git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
    copies_git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> Fixture {
    let (base, data, work) = setup_git_tree(&[("a.txt", "x")]);
    fixture_from_dirs(
        diversity,
        reviewers,
        git,
        copies_git,
        base,
        data,
        work,
        Some("lead"),
    )
}

/// No leader seat: the leader agent is missing and no one leads.
fn fixture_without_leader(diversity: Option<&str>, reviewers: &[(&str, &str)]) -> Fixture {
    let (base, data, work) = setup_tree(&[("a.txt", "x")]);
    std::fs::create_dir_all(work.join(".git")).expect("stop .git marker");
    fixture_from_dirs(
        diversity,
        reviewers,
        Arc::new(NoGit) as Arc<dyn wefton_execution_ports::process::GitRunPort>,
        Arc::new(StopGit) as Arc<dyn wefton_execution_ports::process::GitRunPort>,
        base,
        data,
        work,
        None,
    )
}

/// The stop loop's fixture: a real one-file repository, read through the
/// review's own door like production. Same stores, same seeds, same product
/// entries as `fixture`.
fn fixture_fast(diversity: Option<&str>, reviewers: &[(&str, &str)]) -> Fixture {
    let (base, data, work) = setup_git_tree(&[("a.txt", "x")]);
    fixture_from_dirs(
        diversity,
        reviewers,
        Arc::new(NoGit) as Arc<dyn wefton_execution_ports::process::GitRunPort>,
        Arc::new(FakeGit),
        base,
        data,
        work,
        Some("lead"),
    )
}

/// The stop loop's git template, made once per loop: every run copies it
/// instead of running git again. Same repo, same commit, fresh paths per
/// run; the snapshots blank the paths already.
struct StopTemplate {
    _base: FreshDir,
    work: PathBuf,
}

fn stop_git_template() -> StopTemplate {
    let (base, _data, work) = setup_git_tree(&[("a.txt", "x")]);
    StopTemplate { _base: base, work }
}

/// Like [`fixture_fast`], but the work tree is a copy of the loop's
/// template, not a fresh `git init`: verdicts read the same committed
/// file through the same door.
fn fixture_fast_from_template(
    template: &StopTemplate,
    diversity: Option<&str>,
    reviewers: &[(&str, &str)],
) -> Fixture {
    let (base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&work).expect("fixture work dir");
    copy_dir_all(&template.work, &work);
    fixture_from_dirs(
        diversity,
        reviewers,
        Arc::new(NoGit) as Arc<dyn wefton_execution_ports::process::GitRunPort>,
        Arc::new(FakeGit),
        base,
        data,
        work,
        Some("lead"),
    )
}

/// Recursive copy of a small fixture tree. A symlink fails loudly: git
/// plants none in this template, and a silent skip would fake the repo.
fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).expect("copy fixture dir");
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read fixture dir") {
            let entry = entry.expect("fixture entry");
            let target = dst.join(entry.path().strip_prefix(src).expect("fixture prefix"));
            let kind = entry.file_type().expect("fixture kind");
            if kind.is_dir() {
                std::fs::create_dir_all(&target).expect("copy fixture dir");
                stack.push(entry.path());
            } else if kind.is_symlink() {
                panic!(
                    "fixture template holds a symlink: {}",
                    entry.path().display()
                );
            } else {
                std::fs::copy(entry.path(), &target).expect("copy fixture file");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fixture_from_dirs(
    diversity: Option<&str>,
    reviewers: &[(&str, &str)],
    git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
    copies_git: Arc<dyn wefton_execution_ports::process::GitRunPort>,
    base: FreshDir,
    data: PathBuf,
    work: PathBuf,
    leader: Option<&str>,
) -> Fixture {
    pin_data_root(&data);
    let ports = Arc::new(Ports {
        base: make_state(),
        store: MemStore::default(),
    });
    let review = match diversity {
        Some(value) => obj(vec![("diversity", s(value))]),
        None => obj(vec![]),
    };
    let store = &ports.store;
    store.seed(
        "projects",
        PROJECT,
        obj(vec![
            ("policy", obj(vec![("review", review)])),
            ("repo", s(&work.to_string_lossy())),
        ]),
    );
    let mut worker = agent_row("worker", "BUSY", "openai", "gpt-5.6-terra");
    if let JsonValue::Object(fields) = &mut worker {
        fields.insert("worktree".into(), s(&work.to_string_lossy()));
    }
    store.seed("agents", "worker", worker);
    if let Some(lead) = leader {
        store.seed(
            "agents",
            lead,
            agent_row("leader", "IDLE", "openai", "gpt-5.6-sol"),
        );
    }
    for (id, vendor) in reviewers {
        let model = if *vendor == "openai" {
            "gpt-5.6-sol"
        } else {
            model_of(vendor)
        };
        store.seed("agents", id, agent_row("reviewer", "IDLE", vendor, model));
    }
    store.seed(
        "tasks",
        TASK,
        obj(vec![
            ("projectId", s(PROJECT)),
            ("creator", s("lead")),
            ("assignee", s("worker")),
            ("state", s("REPORTED")),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
        ]),
    );
    let state: Arc<dyn StatePorts> = ports.clone();
    let messages = Arc::new(FakeMessages {
        ports: ports.clone(),
        require_part_binding: std::sync::atomic::AtomicBool::new(false),
        fail_at_send: std::sync::atomic::AtomicUsize::new(0),
        bump_revision_after_first: std::sync::atomic::AtomicBool::new(false),
        sends: std::sync::atomic::AtomicUsize::new(0),
        validate_roster: std::sync::atomic::AtomicBool::new(false),
    });
    let copies = Arc::new(review_copies_with_git(
        state.clone(),
        PROJECT.to_string(),
        Arc::new(FakeClock),
        copies_git,
    ));
    let coordinator = review_coordinator(
        state,
        Arc::new(agents::FakeAgents {
            agents: BTreeMap::new(),
            leader: leader.map(str::to_string),
            members: BTreeMap::new(),
        }),
        messages.clone(),
        copies,
        Arc::new(FakeModels),
        Arc::new(FakePlugins {
            ports: ports.clone(),
        }),
        Arc::new(FakeClock),
        git,
        Arc::new(FakeSignIn {
            ports: ports.clone(),
        }),
    );
    Fixture {
        _base: base,
        ports,
        messages,
        coordinator,
        data,
        work,
    }
}

fn assign(
    fx: &Fixture,
    actor: &str,
    reviewer: &str,
    override_diversity: bool,
) -> Result<AssignOutcome, WeftonError> {
    assign_review(
        &fx.coordinator,
        &AssignRequest {
            task_id: TASK.to_string(),
            actor: actor.to_string(),
            reviewer_agent_id: reviewer.to_string(),
            focus: None,
            override_diversity,
            audit_of: None,
            exact_reviewer: false,
        },
    )
}

fn task(fx: &Fixture) -> StoredRecord {
    fx.ports
        .store
        .get("tasks", TASK)
        .expect("task read")
        .expect("task exists")
}

fn field(record: &StoredRecord, key: &str) -> JsonValue {
    record.fields.get(key).cloned().unwrap_or(JsonValue::Null)
}

fn audits(fx: &Fixture) -> Vec<(String, Fields)> {
    fx.ports
        .store
        .audits
        .lock()
        .expect("audits")
        .iter()
        .map(|obligation| {
            let JsonValue::Object(event) =
                wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event)
            else {
                panic!("audit event is an object")
            };
            let action = match event.get("action") {
                Some(JsonValue::String(action)) => action.clone(),
                _ => String::new(),
            };
            let data = match event.get("data") {
                Some(JsonValue::Object(data)) => data.clone(),
                _ => Fields::new(),
            };
            (action, data)
        })
        .collect()
}

fn count(fx: &Fixture, action: &str) -> usize {
    audits(fx).iter().filter(|(name, _)| name == action).count()
}

fn substitution_notices(outcome: &AssignOutcome) -> Vec<&String> {
    outcome
        .notices
        .iter()
        .filter(|notice| notice.starts_with("review.reviewer_substituted"))
        .collect()
}

fn assigned_to(outcome: &AssignOutcome) -> String {
    outcome
        .review_request
        .as_ref()
        .expect("review request sent")
        .to
        .clone()
}

fn recorder(fx: &Fixture) -> ReviewRecorder {
    let state: Arc<dyn StatePorts> = fx.ports.clone();
    let copies = Arc::new(review_copies_with_git(
        state.clone(),
        PROJECT.to_string(),
        Arc::new(FakeClock),
        Arc::new(FakeGit),
    ));
    review_recorder(
        state,
        Arc::new(agents::FakeAgents {
            agents: BTreeMap::new(),
            leader: Some("lead".to_string()),
            members: BTreeMap::new(),
        }),
        copies,
    )
    .with_delivery(
        fx.messages.clone(),
        Arc::new(FakeModels),
        Arc::new(FakeClock),
    )
}

fn pass_by_rev_x() -> RecordRequest {
    RecordRequest {
        task_id: TASK.to_string(),
        actor: "agent:rev-x".to_string(),
        reviewer_agent_id: "rev-x".to_string(),
        verdict: Verdict::Pass,
        summary: Some("fine".to_string()),
        artifact: None,
        request_message_id: None,
        checks: None,
        findings: Vec::new(),
        read_only_review: None,
    }
}

#[path = "pm1_assign/repair.rs"]
mod repair;

#[cfg(target_os = "linux")]
#[path = "pm1_assign/request_text.rs"]
mod request_text;

#[cfg(target_os = "linux")]
#[path = "pm1_assign/linked_seat.rs"]
mod linked_seat;

#[path = "pm1_assign/assignment.rs"]
mod assignment;
#[path = "pm1_assign/partition.rs"]
mod partition;

#[path = "pm1_assign/tiers.rs"]
mod tiers;

fn fallback_notices(outcome: &AssignOutcome) -> Vec<&String> {
    outcome
        .notices
        .iter()
        .filter(|notice| notice.starts_with("review.same_vendor_fallback"))
        .collect()
}

/// another vendor is the default: a same-vendor
/// request is replaced by an idle cross-vendor reviewer.
#[test]
fn default_substitutes_cross_vendor_reviewer() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-y");
    assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-y"));
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
    assert_eq!(substitution_notices(&outcome).len(), 1);
}

/// the leader's flag keeps the requested
/// reviewer although another vendor could, and is recorded.
#[test]
fn override_keeps_requested_and_is_recorded() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let outcome = assign(&fx, HUMAN, "rev-x", true).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-x"));
    assert_eq!(
        field(&task(&fx), "reviewDiversityOverride"),
        JsonValue::Bool(true)
    );
    assert_eq!(count(&fx, "review.diversity_override"), 1);
    assert!(substitution_notices(&outcome).is_empty());
}

/// an explicit off assigns the requested reviewer when no other
/// vendor's seat is free, and still announces a same-vendor
/// assignment. A free seat of another vendor is taken first, whatever
/// the answer is.
#[test]
fn explicit_off_keeps_but_announces() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(fallback_notices(&outcome).len(), 1);
    // Off keeps the vendor out of the decision: the requested seat
    // stays even with a free seat of another vendor beside it.
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
}

fn notices_to_lead(fx: &Fixture, about: &str) -> usize {
    fx.ports
        .store
        .list("messages", &|row| {
            matches!(row.fields.get("to"), Some(JsonValue::String(to)) if to == "lead")
                && format!("{:?}", row.fields.get("body")).contains(about)
        })
        .expect("messages list")
        .len()
}

fn set_up(fx: &Fixture, runtime: &str) {
    fx.ports.store.seed("fake-runtimes", runtime, obj(vec![]));
}

fn seat(fx: &Fixture, id: &str, vendor: &str, status: &str) {
    fx.ports.store.seed(
        "agents",
        id,
        agent_row("reviewer", status, vendor, model_of(vendor)),
    );
}

fn vendor_hold(runtime: &str) -> wefton_usage::runtime_holds::HoldKey {
    wefton_usage::runtime_holds::HoldKey::for_model(runtime, None).expect("hold key")
}

fn hold_vendor(fx: &Fixture, runtime: &str) {
    wefton_usage::runtime_holds::set(
        &fx.ports.store,
        wefton_usage::runtime_holds::RuntimeHold {
            key: vendor_hold(runtime),
            set_at: 1,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota { reset_at: None },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .expect("hold recorded");
}

fn refused_to_wait(fx: &Fixture, reviewer: &str) {
    let error = assign(fx, LEAD, reviewer, false).expect_err("never a silent same-vendor review");
    assert_eq!(reason(&error), "review_waits_for_other_vendor", "{error:?}");
    assert!(
        error.message.contains("--override-diversity"),
        "{}",
        error.message
    );
}

/// The review waits for the vendor question's answer: the refusal
/// names what is missing, the two commands, and what allowing means.
fn refused_for_answer(fx: &Fixture, reviewer: &str) -> WeftonError {
    let error = assign(fx, LEAD, reviewer, false).expect_err("the review waits for the answer");
    assert_eq!(reason(&error), "review_waits_for_other_vendor", "{error:?}");
    for needle in [
        "may a vendor review its own work",
        "wefton settings set review.diversity prefer",
        "wefton login",
        "not independent",
    ] {
        assert!(error.message.contains(needle), "{}", error.message);
    }
    error
}

/// Answer the vendor question mid-test, as `wefton settings set
/// review.diversity <value>` would store it.
fn answer(fx: &Fixture, value: &str) {
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                obj(vec![("review", obj(vec![("diversity", s(value))]))]),
            );
            Ok(Some(row.clone()))
        })
        .expect("answer recorded");
}

#[test]
fn an_unanswered_vendor_question_waits_and_tells_the_leader_once() {
    for diversity in [None, Some("auto")] {
        let fx = fixture(diversity, &[("rev-x", "openai"), ("rev-z", "openai")]);
        // A second runtime of the same vendor changes nothing.
        set_up(&fx, "openai.cli");
        // The review waits for the answer, never falling back silently.
        refused_for_answer(&fx, "rev-x");
        refused_for_answer(&fx, "rev-z");
        assert!(!task(&fx).fields.contains_key("reviewerAgentId"));
        assert_eq!(count(&fx, "review.assigned"), 0, "{diversity:?}");
        // The leader hears the question once.
        assert_eq!(
            notices_to_lead(&fx, "may a vendor review its own work"),
            1,
            "{diversity:?}"
        );
        assert_eq!(
            notices_to_lead(&fx, "wefton settings set review.diversity prefer"),
            1,
            "{diversity:?}"
        );
        // The answer, given while the review waits, lets it proceed
        // with the same vendor, announced.
        answer(&fx, "prefer");
        let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned after the answer");
        assert_eq!(assigned_to(&outcome), "rev-x", "{diversity:?}");
        assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
        assert_eq!(
            field(&task(&fx), "reviewSameVendorFallback"),
            JsonValue::Bool(true)
        );
    }
}

#[test]
fn a_refused_vendor_question_holds_the_review_with_its_reason() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    set_up(&fx, "openai.cli");
    let error = assign(&fx, LEAD, "rev-x", false).expect_err("held");
    // Held, not refused: the wish stays and the runner starts the
    // review by itself when another vendor can review.
    assert_eq!(reason(&error), "review_waits_for_other_vendor", "{error:?}");
    assert!(
        error
            .message
            .contains("stays waiting until another vendor can review"),
        "{error:?}"
    );
    assert!(
        error.message.contains("review.diversity=require"),
        "{error:?}"
    );
    assert!(!task(&fx).fields.contains_key("reviewerAgentId"));
    assert!(task(&fx).fields.contains_key("reviewSeatWait"));
    assert_eq!(
        notices_to_lead(&fx, "stays waiting until another vendor can review"),
        1
    );
    // A second vendor's free seat is taken, with no new answer needed.
    set_up(&fx, "anthropic.cli");
    seat(&fx, "rev-y", "anthropic", "IDLE");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned across vendors");
    assert_eq!(assigned_to(&outcome), "rev-y");
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
}

#[test]
fn a_task_that_changed_seats_across_vendors_waits_naming_the_covered_vendors() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    // Both vendors are set up and signed in.
    set_up(&fx, "openai.cli");
    set_up(&fx, "anthropic.cli");
    // The task changed seats across vendors: first an anthropic worker,
    // now the openai one.
    fx.ports.store.seed(
        "agents",
        "old-worker",
        agent_row("worker", "IDLE", "anthropic", model_of("anthropic")),
    );
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "handovers".into(),
                JsonValue::Array(vec![obj(vec![
                    ("fromSeat", s("old-worker")),
                    ("toSeat", s("worker")),
                ])]),
            );
            Ok(Some(row.clone()))
        })
        .expect("handover recorded");
    let error = refused_for_answer(&fx, "rev-x");
    // Not "no other vendor's runtime is set up": both vendors are set
    // up, but both already wrote on this task.
    assert!(
        !error
            .message
            .contains("no other vendor's runtime is set up"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("already wrote on this task"),
        "{}",
        error.message
    );
    assert_eq!(
        notices_to_lead(&fx, "no other vendor's runtime is set up"),
        0
    );
    assert_eq!(notices_to_lead(&fx, "already wrote on this task"), 1);
    // The answer lets it proceed with the same vendor.
    answer(&fx, "prefer");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned after the answer");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
}

/// An author whose vendor is unknown
/// vetoes nobody. With authors of openai and an unverified runtime and
/// ready openai+anthropic, anthropic never wrote and counts as another
/// vendor: the review waits for its seat instead of a "covered" notice.
#[test]
fn break_leadwords_unknown_author_does_not_veto_other_vendor() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    set_up(&fx, "openai.cli");
    set_up(&fx, "anthropic.cli");
    fx.ports.store.seed(
        "agents",
        "old-worker",
        agent_row("worker", "IDLE", "unverified.acme", ""),
    );
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "handovers".into(),
                JsonValue::Array(vec![obj(vec![
                    ("fromSeat", s("old-worker")),
                    ("toSeat", s("worker")),
                ])]),
            );
            Ok(Some(row.clone()))
        })
        .expect("handover recorded");
    refused_to_wait(&fx, "rev-x");
    assert_eq!(notices_to_lead(&fx, "already wrote on this task"), 0);
}

/// The "covered" notice names only vendors
/// that really wrote on the task, and an author whose vendor is unknown
/// is named as unknown.
#[test]
fn break_leadwords_covered_names_only_writers_and_unknown() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    set_up(&fx, "openai.cli");
    set_up(&fx, "anthropic.cli");
    fx.ports.store.seed(
        "agents",
        "old-worker",
        agent_row("worker", "IDLE", "anthropic", model_of("anthropic")),
    );
    fx.ports.store.seed(
        "agents",
        "older-worker",
        agent_row("worker", "IDLE", "unverified.acme", ""),
    );
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "handovers".into(),
                JsonValue::Array(vec![
                    obj(vec![
                        ("fromSeat", s("older-worker")),
                        ("toSeat", s("old-worker")),
                    ]),
                    obj(vec![("fromSeat", s("old-worker")), ("toSeat", s("worker"))]),
                ]),
            );
            Ok(Some(row.clone()))
        })
        .expect("handovers recorded");
    let error = refused_for_answer(&fx, "rev-x");
    assert!(
        error.message.contains("already wrote on this task"),
        "{}",
        error.message
    );
    assert!(error.message.contains("unknown"), "{}", error.message);
    assert_eq!(notices_to_lead(&fx, "already wrote on this task"), 1);
    assert_eq!(notices_to_lead(&fx, "unknown"), 1);
}

#[test]
fn another_vendor_set_up_without_a_seat_makes_the_task_wait_with_one_notice() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-z", "openai")]);
    set_up(&fx, "anthropic.cli");
    refused_to_wait(&fx, "rev-x");
    let first = fx.ports.store.list("messages", &|_| true).unwrap();
    assert_eq!(first.len(), 1);
    let notice = &first[0];
    fx.ports.store.seed(
        "messages-archive",
        &notice.id,
        JsonValue::Object(notice.fields.clone()),
    );
    fx.ports.store.delete("messages", &notice.id, None).unwrap();
    refused_to_wait(&fx, "rev-z");
    assert!(!task(&fx).fields.contains_key("reviewerAgentId"));
    assert_eq!(count(&fx, "review.assigned"), 0);
    assert_eq!(notices_to_lead(&fx, "--override-diversity"), 0);
    assert_eq!(
        fx.ports
            .store
            .get("messages-archive", &notice.id)
            .unwrap()
            .unwrap()
            .fields,
        notice.fields
    );
}

#[test]
fn the_leader_may_name_the_same_vendor_and_others_may_not() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    set_up(&fx, "anthropic.cli");
    let error = assign(&fx, "agent:worker", "rev-x", true).expect_err("the author");
    assert_eq!(error.code, ErrorCode::Forbidden);
    let outcome = assign(&fx, LEAD, "rev-x", true).expect("the leader allows it");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(
        field(&task(&fx), "reviewDiversityOverride"),
        JsonValue::Bool(true)
    );
    assert_eq!(count(&fx, "review.diversity_override"), 1);
}

#[test]
fn a_plan_that_says_the_same_vendor_says_it_to_the_assignment() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    wefton_feature_ports::review::ReviewService::assign_review_exact(
        &fx.coordinator,
        TASK,
        HUMAN,
        "rev-x",
        true,
    )
    .expect("the planned reviewer");
    assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-x"));
    assert_eq!(
        field(&task(&fx), "reviewDiversityOverride"),
        JsonValue::Bool(true)
    );
}

#[test]
fn a_held_or_busy_seat_of_another_vendor_gets_the_review_to_wait_on() {
    for held in [true, false] {
        let fx = fixture(None, &[("rev-x", "openai")]);
        // The other vendor works (its runtime is set up); its seat is
        // what the review waits for.
        set_up(&fx, "anthropic.cli");
        if held {
            seat(&fx, "rev-y", "anthropic", "IDLE");
            hold_vendor(&fx, "anthropic.cli");
        } else {
            seat(&fx, "rev-y", "anthropic", "BUSY");
        }
        let outcome = assign(&fx, LEAD, "rev-x", false).expect("queued");
        assert_eq!(assigned_to(&outcome), "rev-y", "held={held}");
        assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
        assert_eq!(notices_to_lead(&fx, "starts by itself"), 1);
    }
}

#[test]
fn a_free_seat_of_another_vendor_goes_before_a_held_one() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    seat(&fx, "rev-b", "anthropic", "IDLE");
    seat(&fx, "rev-g", "google", "IDLE");
    hold_vendor(&fx, "anthropic.cli");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-g");
    assert_eq!(notices_to_lead(&fx, "starts by itself"), 0);
}

#[test]
fn review_assignment_skips_a_reviewer_held_on_its_reported_model() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    seat(&fx, "rev-b", "anthropic", "IDLE");
    seat(&fx, "rev-g", "google", "IDLE");
    fx.ports.store.seed(
        wefton_feature_ports::launch_judge::RUN_RECORDS,
        "reviewer-turn",
        obj(vec![
            ("agentId", s("rev-b")),
            ("runtimeId", s("anthropic.cli")),
            ("action", s("send_turn")),
            ("tokensModel", s("reported-claude")),
            ("at", s("2026-01-01T00:00:00Z")),
        ]),
    );
    let pool = wefton_contracts::model_ids::SeatPool::new(
        "anthropic.cli",
        None,
        Some("reported-claude"),
        None,
    );
    let store = &fx.ports.store;
    wefton_usage::runtime_holds::set(
        store,
        wefton_usage::runtime_holds::RuntimeHold {
            key: wefton_usage::runtime_holds::HoldKey::of_seat(store, &pool).unwrap(),
            set_at: 1,
            reason: "quota".into(),
            kind: wefton_usage::runtime_holds::HoldKind::Quota { reset_at: None },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-g");
}

#[test]
fn the_reviewer_differs_from_every_author_of_the_work() {
    let fx = fixture(None, &[("rev-y", "anthropic"), ("rev-x", "openai")]);
    set_up(&fx, "google.cli");
    fx.ports.store.seed(
        "agents",
        "earlier",
        agent_row("worker", "IDLE", "anthropic", "claude-opus"),
    );
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |record| {
            record.fields.insert(
                "handovers".into(),
                JsonValue::Array(vec![obj(vec![("fromSeat", s("earlier"))])]),
            );
            Ok(Some(record.clone()))
        })
        .expect("handover recorded");
    refused_to_wait(&fx, "rev-y");
    seat(&fx, "rev-g", "google", "IDLE");
    let outcome = assign(&fx, LEAD, "rev-y", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-g");
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
}

#[test]
fn additional_seat_notice_failure_keeps_the_review_queued_once() {
    let fx = fixture(Some("prefer"), &[("rev-x", "openai")]);
    set_up(&fx, "openai.cli");
    set_up(&fx, "anthropic.cli");
    fx.messages
        .fail_at_send
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("review queued");
    assert!(
        outcome
            .notices
            .iter()
            .any(|line| line.contains("notice could not be sent"))
    );
    let sent = outcome.review_request.expect("sent to the reviewer");
    assert_eq!(sent.to, "rev-x");
    assert_eq!(notices_to_lead(&fx, "To review across vendors"), 0);
    for _ in 0..2 {
        let retry = assign(&fx, LEAD, "rev-x", false).expect("retry advice");
        assert!(retry.review_request.is_none());
        assert_eq!(
            field(&task(&fx), "reviewRequestMessageId"),
            s(&sent.message_id)
        );
        assert_eq!(notices_to_lead(&fx, "To review across vendors"), 1);
    }
}

#[test]
fn off_fallback_skips_an_idle_former_holder() {
    let fx = fixture(
        Some("off"),
        &[
            ("rev-a", "anthropic"),
            ("rev-b", "google"),
            ("rev-x", "xai"),
        ],
    );
    fx.ports
        .store
        .seed("fake-signed-out", "xai.cli", obj(vec![]));
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields
                .insert("heldBy".into(), JsonValue::Array(vec![s("rev-a")]));
            Ok(Some(row.clone()))
        })
        .unwrap();

    let outcome = assign(&fx, LEAD, "rev-x", false).expect("independent replacement");
    assert_eq!(assigned_to(&outcome), "rev-b");
    assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-b"));
}

#[test]
fn held_by_former_holder_is_never_offered_as_reviewer() {
    let fx = fixture(None, &[("rev-y", "anthropic"), ("rev-g", "google")]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |record| {
            record
                .fields
                .insert("heldBy".into(), JsonValue::Array(vec![s("rev-y")]));
            Ok(Some(record.clone()))
        })
        .expect("history recorded");
    let rejected = assign(&fx, HUMAN, "rev-y", true)
        .expect_err("former holder must be refused even with override");
    assert_eq!(rejected.code, ErrorCode::Forbidden);
    let outcome = assign(&fx, LEAD, "rev-g", false).expect("independent seat");
    assert_eq!(assigned_to(&outcome), "rev-g");
}

#[test]
fn a_grok_seat_with_no_stamped_vendor_is_still_its_makers() {
    let fx = fixture(None, &[]);
    for (id, role) in [("worker", "worker"), ("rev-x", "reviewer")] {
        let mut row = agent_row(role, "IDLE", "xai", "grok-4");
        if let JsonValue::Object(fields) = &mut row {
            fields.remove("vendor");
            fields.insert("runtimePluginId".into(), s("xai.grok"));
            fields.insert("worktree".into(), s(&fx.work.to_string_lossy()));
        }
        let JsonValue::Object(seat) = row else {
            unreachable!()
        };
        if id == "worker" {
            fx.ports
                .store
                .update("agents", id, None, &mut |record| {
                    record.fields = seat.clone();
                    Ok(Some(record.clone()))
                })
                .expect("worker seat");
        } else {
            fx.ports.store.seed("agents", id, JsonValue::Object(seat));
        }
    }
    refused_for_answer(&fx, "rev-x");
    answer(&fx, "prefer");
    assign(&fx, LEAD, "rev-x", false).expect("one vendor only, answered");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
}

#[test]
fn a_signed_out_second_vendor_waits_for_the_answer_and_the_leader_is_told_how_to_return() {
    for seat_exists in [false, true] {
        let fx = fixture(None, &[("rev-x", "openai")]);
        set_up(&fx, "xai.grok");
        if seat_exists {
            seat(&fx, "rev-y", "xai", "IDLE");
            fx.ports
                .store
                .update("agents", "rev-y", None, &mut |record| {
                    record
                        .fields
                        .insert("runtimePluginId".into(), s("xai.grok"));
                    Ok(Some(record.clone()))
                })
                .expect("seat runtime");
        }
        fx.ports
            .store
            .seed("fake-signed-out", "xai.grok", obj(vec![]));
        let reviewer = if seat_exists { "rev-y" } else { "rev-x" };
        let error = refused_for_answer(&fx, reviewer);
        assert!(
            error.message.contains("xai.grok is signed out"),
            "seat={seat_exists}: {}",
            error.message
        );
        assert!(
            error.message.contains("wefton login grok"),
            "seat={seat_exists}: {}",
            error.message
        );
        assert_eq!(notices_to_lead(&fx, "wefton login grok"), 1);
        // The answer lets it proceed with the same vendor.
        answer(&fx, "prefer");
        let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned after the answer");
        assert_eq!(assigned_to(&outcome), "rev-x", "seat={seat_exists}");
        assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
    }
}

#[test]
fn a_second_vendor_signing_in_later_reviews_across_vendors() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    set_up(&fx, "xai.grok");
    fx.ports
        .store
        .seed("fake-signed-out", "xai.grok", obj(vec![]));
    refused_for_answer(&fx, "rev-x");
    // The second vendor signs in and seats a reviewer: the waiting
    // review goes across vendors, with no answer needed.
    fx.ports
        .store
        .delete("fake-signed-out", "xai.grok", None)
        .expect("sign in");
    seat(&fx, "rev-y", "xai", "IDLE");
    fx.ports
        .store
        .update("agents", "rev-y", None, &mut |record| {
            record
                .fields
                .insert("runtimePluginId".into(), s("xai.grok"));
            record.fields.insert("modelId".into(), s("grok-4"));
            Ok(Some(record.clone()))
        })
        .expect("seat runtime");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned across vendors");
    assert_eq!(assigned_to(&outcome), "rev-y");
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
}

/// A signed-out Copilot or pi is not another vendor: the review waits
/// for the answer instead, with or without a seat of it, and the
/// leader learns how to bring it back.
#[test]
fn a_signed_out_copilot_or_pi_waits_for_the_answer() {
    for (runtime, login) in [
        ("github.copilot", "wefton login copilot"),
        // pi signs in per provider, so only the generic form fits.
        ("pi.pi", "wefton login <name>"),
    ] {
        for seat_exists in [false, true] {
            let fx = fixture(None, &[("rev-x", "openai")]);
            set_up(&fx, runtime);
            if seat_exists {
                seat(&fx, "rev-y", "xai", "IDLE");
                fx.ports
                    .store
                    .update("agents", "rev-y", None, &mut |record| {
                        record.fields.insert("runtimePluginId".into(), s(runtime));
                        Ok(Some(record.clone()))
                    })
                    .expect("seat runtime");
            }
            fx.ports.store.seed("fake-signed-out", runtime, obj(vec![]));
            let reviewer = if seat_exists { "rev-y" } else { "rev-x" };
            let error = refused_for_answer(&fx, reviewer);
            assert!(
                error.message.contains(login),
                "{runtime} seat={seat_exists}: {}",
                error.message
            );
            assert_eq!(notices_to_lead(&fx, login), 1, "{runtime} login hint");
            answer(&fx, "prefer");
            let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned after the answer");
            assert_eq!(
                assigned_to(&outcome),
                "rev-x",
                "{runtime} seat={seat_exists}"
            );
            assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
        }
    }
}

/// A runtime whose vendor cannot be told (no model assigned) is not
/// another vendor either: the review waits for the answer, never for
/// the runtime.
#[test]
fn a_vendor_that_cannot_be_told_waits_for_the_answer() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    set_up(&fx, "google.agy");
    fx.ports
        .store
        .seed("fake-signed-out", "google.agy", obj(vec![]));
    refused_for_answer(&fx, "rev-x");
    answer(&fx, "prefer");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned after the answer");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
}

#[test]
fn a_wait_is_kept_on_the_task_and_time_never_ends_it() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    set_up(&fx, "anthropic.cli");
    refused_to_wait(&fx, "rev-x");
    let JsonValue::Object(wish) = field(&task(&fx), "reviewSeatWait") else {
        panic!("no wish on the task");
    };
    assert_eq!(wish.get("reason"), Some(&s("no seat of another vendor")));
    assert!(wish.contains_key("since"));
    assert_eq!(notices_to_lead(&fx, "--runtime anthropic.cli --seat"), 1);
    // Age the wish to the epoch: without an answer the review still
    // waits, and nothing is assigned silently.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |record| {
            let Some(JsonValue::Object(wish)) = record.fields.get_mut("reviewSeatWait") else {
                unreachable!()
            };
            wish.insert("since".into(), JsonValue::Number(JsonNumber::Unsigned(0)));
            Ok(Some(record.clone()))
        })
        .expect("aged");
    refused_to_wait(&fx, "rev-x");
    assert!(!task(&fx).fields.contains_key("reviewerAgentId"));
    assert!(task(&fx).fields.contains_key("reviewSeatWait"));
    // The answer ends the wait: the same vendor takes it, announced.
    answer(&fx, "prefer");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("the same vendor takes it");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
    assert!(!task(&fx).fields.contains_key("reviewSeatWait"));
}

/// After yes, another vendor is taken again as soon as one can
/// review (the answer never switches the preference off for good).
#[test]
fn after_yes_another_vendor_is_taken_again() {
    let fx = fixture(Some("prefer"), &[("rev-x", "openai")]);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("same vendor reviews");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
    // Another vendor appears with a free seat: the next review of the
    // same task goes across vendors, with no new answer needed.
    set_up(&fx, "anthropic.cli");
    seat(&fx, "rev-y", "anthropic", "IDLE");
    report_again(&fx, 2, "changed");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned across vendors");
    assert_eq!(assigned_to(&outcome), "rev-y");
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
}

/// The question is told once, and the seat command is told too:
/// a new kind is told once, the same kind never twice.
#[test]
fn a_new_kind_of_notice_is_told_after_the_question() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    refused_for_answer(&fx, "rev-x");
    assert_eq!(notices_to_lead(&fx, "may a vendor review its own work"), 1);
    assert_eq!(notices_to_lead(&fx, "--runtime anthropic.cli --seat"), 0);
    // Another vendor is set up: the seat command is a new kind, told
    // once, while the question is not repeated.
    set_up(&fx, "anthropic.cli");
    refused_to_wait(&fx, "rev-x");
    assert_eq!(notices_to_lead(&fx, "--runtime anthropic.cli --seat"), 1);
    assert_eq!(notices_to_lead(&fx, "may a vendor review its own work"), 1);
    refused_to_wait(&fx, "rev-x");
    assert_eq!(notices_to_lead(&fx, "--runtime anthropic.cli --seat"), 1);
}

#[path = "pm1_assign/finding_locations.rs"]
mod finding_locations;
#[path = "pm1_assign/rework_rounds.rs"]
mod rework_rounds;

fn verdict(
    fx: &Fixture,
    reviewer: &str,
    verdict: &str,
    summary: &str,
) -> Result<JsonValue, WeftonError> {
    wefton_feature_ports::review::ReviewService::record_review(
        &fx.coordinator,
        TASK,
        &format!("agent:{reviewer}"),
        reviewer,
        verdict,
        Some(summary),
        None,
    )
}

fn loop_row(fx: &Fixture) -> StoredRecord {
    fx.ports
        .store
        .get("review_fix_loops", TASK)
        .expect("loop read")
        .expect("loop row")
}

/// The worker reports again, at a new commit.
fn report_again(fx: &Fixture, revision: u64, content: &str) {
    std::fs::write(fx.work.join("a.txt"), content).unwrap();
    for args in [vec!["add", "-A"], vec!["commit", "-q", "-m", "next"]] {
        assert!(
            std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.invalid",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .current_dir(&fx.work)
                .status()
                .unwrap()
                .success()
        );
    }
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("REPORTED"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
}

#[test]
fn a_failed_reassignment_keeps_the_working_copy() {
    let fx = fixture(Some("off"), &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let before = field(&task(&fx), "reviewCopy");
    let JsonValue::Object(copy) = &before else {
        panic!("copy")
    };
    let Some(JsonValue::String(dir)) = copy.get("dir") else {
        panic!("dir")
    };
    // The second copy cannot be made: the commit now holds more than the limit.
    std::fs::write(fx.work.join("a.txt"), "more than one byte").unwrap();
    let committed = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-a",
            "-m",
            "next",
        ])
        .current_dir(&fx.work)
        .status()
        .unwrap();
    assert!(committed.success());
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        ("copy_max_bytes", JsonValue::Number(JsonNumber::Unsigned(1))),
                    ]),
                )]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(assign(&fx, LEAD, "rev-y", false).is_err());
    assert!(std::path::Path::new(dir).is_dir(), "the first copy is gone");
    assert_eq!(field(&task(&fx), "reviewCopy"), before);
}

/// A first assign whose copy cannot be made (over the 1-byte limit): the kept
/// wish's pause (`nextAt` minus `since`) and try count.
fn failed_start_pause(start_retry_s: Option<u64>) -> (u64, u64) {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    std::fs::write(fx.work.join("a.txt"), "more than one byte").unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-a",
                "-m",
                "next"
            ])
            .current_dir(&fx.work)
            .status()
            .unwrap()
            .success()
    );
    let review = obj(vec![
        ("diversity", s("off")),
        ("copy_max_bytes", JsonValue::Number(JsonNumber::Unsigned(1))),
    ]);
    let mut policy = vec![("review", review)];
    if let Some(seconds) = start_retry_s {
        policy.push((
            "limits",
            obj(vec![(
                "review",
                obj(vec![(
                    "start_retry_s",
                    JsonValue::Number(JsonNumber::Unsigned(seconds)),
                )]),
            )]),
        ));
    }
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("policy".into(), obj(policy.clone()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(assign(&fx, LEAD, "rev-x", false).is_err());
    let JsonValue::Object(wish) = field(&task(&fx), "reviewSeatWait") else {
        panic!("no kept wish")
    };
    let number = |key: &str| match wish.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        other => panic!("{key} is no count: {other:?}"),
    };
    (number("nextAt") - number("since"), number("tries"))
}

#[test]
fn a_failed_start_waits_the_projects_start_retry_s() {
    assert_eq!(failed_start_pause(Some(1)), (1_000, 1));
}

#[test]
fn a_failed_start_waits_a_minute_without_the_setting() {
    assert_eq!(failed_start_pause(None), (60_000, 1));
}

#[test]
fn a_reassignment_that_has_to_wait_keeps_the_working_copy() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    answer(&fx, "prefer");
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let before = field(&task(&fx), "reviewCopy");
    let JsonValue::Object(copy) = &before else {
        panic!("copy")
    };
    let Some(JsonValue::String(dir)) = copy.get("dir") else {
        panic!("dir")
    };
    // Another vendor appears while the question is unanswered:
    // asking again now waits for its seat.
    answer(&fx, "auto");
    set_up(&fx, "anthropic.cli");
    refused_to_wait(&fx, "rev-x");
    assert!(task(&fx).fields.contains_key("reviewSeatWait"));
    assert!(std::path::Path::new(dir).is_dir(), "the first copy is gone");
    assert_eq!(field(&task(&fx), "reviewCopy"), before);
}

#[test]
fn a_fail_after_a_pass_at_a_new_commit_is_tracked_again() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, "rev-x", "PASS", "good").expect("pass");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    report_again(&fx, 2, "changed");
    assign(&fx, LEAD, "rev-x", false).expect("assigned again");
    verdict(&fx, "rev-x", "FAIL", "broken again").expect("fail");
    assert_eq!(field(&loop_row(&fx), "status"), s("open"));
    let JsonValue::Object(verdicts) = field(&loop_row(&fx), "verdicts") else {
        panic!("verdicts")
    };
    assert_eq!(verdicts.len(), 1, "{verdicts:?}");
}

#[test]
fn a_reopened_cycle_keeps_one_budget_in_the_task_and_the_loop() {
    // The task-side budget and the fix loop must agree after a
    // reopen: the new cycle restarts the budget in both places, and the
    // cycle can actually proceed afterwards.
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        (
                            "max_rework_rounds",
                            JsonValue::Number(JsonNumber::Unsigned(2)),
                        ),
                    ]),
                )]),
            );
            Ok(Some(row.clone()))
        })
        .expect("policy");
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, "rev-x", "FAIL", "broken").expect("fail0");
    report_again(&fx, 2, "reworked");
    assign(&fx, LEAD, "rev-x", false).expect("assigned2");
    verdict(&fx, "rev-x", "FAIL", "broken again").expect("fail1");
    report_again(&fx, 3, "reworked again");
    assign(&fx, LEAD, "rev-x", false).expect("assigned3");
    verdict(&fx, "rev-x", "PASS", "good").expect("pass");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    report_again(&fx, 4, "changed more");
    assign(&fx, LEAD, "rev-x", false).expect("assigned4");
    verdict(&fx, "rev-x", "FAIL", "broken once more").expect("fail reopens");
    assert_eq!(field(&loop_row(&fx), "status"), s("open"));
    assert_eq!(
        field(&task(&fx), "reworkLimitReached"),
        JsonValue::Bool(false),
        "task says the budget is spent while the reopened loop is open: {:?}",
        task(&fx).fields,
    );
    report_again(&fx, 5, "fixed");
    assign(&fx, LEAD, "rev-x", false).expect("assigned5");
    verdict(&fx, "rev-x", "PASS", "good again").expect("pass2 records");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
}

#[test]
fn a_second_fail_after_a_reopen_does_not_stop_recording() {
    // FAIL, rework, PASS (above round 0), reopen, FAIL, rework, FAIL,
    // rework, PASS -- every verdict records, through assign/record.
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    // Five rounds so the sequence never touches the capacity
    // escalation; the test is about the reopen skew, not capacity.
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        (
                            "max_rework_rounds",
                            JsonValue::Number(JsonNumber::Unsigned(5)),
                        ),
                    ]),
                )]),
            );
            Ok(Some(row.clone()))
        })
        .expect("policy");
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, "rev-x", "FAIL", "broken").expect("fail0");
    report_again(&fx, 2, "reworked");
    assign(&fx, LEAD, "rev-x", false).expect("assigned2");
    verdict(&fx, "rev-x", "PASS", "good").expect("pass");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    report_again(&fx, 3, "changed more");
    assign(&fx, LEAD, "rev-x", false).expect("assigned3");
    verdict(&fx, "rev-x", "FAIL", "broken again").expect("fail1 reopens");
    assert_eq!(field(&loop_row(&fx), "status"), s("open"));
    report_again(&fx, 4, "changed again");
    assign(&fx, LEAD, "rev-x", false).expect("assigned4");
    verdict(&fx, "rev-x", "FAIL", "still broken").expect("fail2 records");
    report_again(&fx, 5, "fixed at last");
    assign(&fx, LEAD, "rev-x", false).expect("assigned5");
    verdict(&fx, "rev-x", "PASS", "good again").expect("pass2 records");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
}

#[test]
fn recording_under_the_review_lock_also_advances_the_repair_loop() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    verdict(&fx, "rev-x", "FAIL", "broken").expect("fail");
    report_again(&fx, 2, "repaired");
    assign(&fx, LEAD, "rev-x", false).expect("assigned again");
    fx.coordinator
        .record_review_under_review_lock(
            TASK,
            "agent:rev-x",
            "rev-x",
            "PASS",
            Some("good"),
            None,
            Vec::new(),
        )
        .expect("pass");
    assert_eq!(field(&loop_row(&fx), "status"), s("passed"));
    assert_eq!(field(&loop_row(&fx), "syncPending"), JsonValue::Null);
}

#[test]
fn an_owner_notice_that_was_not_sent_is_sent_later_once() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let before = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages")
        .len();
    let pending = obj(vec![
        ("reason", s("deadline_expired")),
        ("used", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("limit", JsonValue::Number(JsonNumber::Unsigned(3))),
        ("evidence", s("e1")),
        ("round", JsonValue::Number(JsonNumber::Unsigned(1))),
    ]);
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("owner_notice_pending", pending),
        ]),
    );
    let messages = FakeMessages {
        ports: fx.ports.clone(),
        require_part_binding: std::sync::atomic::AtomicBool::new(false),
        fail_at_send: std::sync::atomic::AtomicUsize::new(0),
        bump_revision_after_first: std::sync::atomic::AtomicBool::new(false),
        sends: std::sync::atomic::AtomicUsize::new(0),
        validate_roster: std::sync::atomic::AtomicBool::new(false),
    };
    for _ in 0..2 {
        wefton_review::review::loop_sync::retry_owner_notices(&fx.ports.store, &messages, PROJECT)
            .expect("retry");
    }
    assert_eq!(
        field(&loop_row(&fx), "owner_notice_pending"),
        JsonValue::Null
    );
    let sent = fx
        .ports
        .store
        .list("messages", &|_| true)
        .expect("messages");
    assert_eq!(sent.len(), before + 1, "{sent:?}");
}

fn scope_field<'a>(scope: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match scope {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

fn notices_to(fx: &Fixture, to: &str, about: &str) -> Vec<StoredRecord> {
    fx.ports
        .store
        .list("messages", &|row| {
            matches!(row.fields.get("to"), Some(JsonValue::String(got)) if got == to)
                && format!("{:?}", row.fields.get("body")).contains(about)
        })
        .expect("messages list")
}

/// A114: without a leader seat the assignee still hears of a kept failure.
#[test]
fn copytruth_a114_failed_start_without_leader_tells_assignee() {
    let fx = fixture_without_leader(None, &[]);
    wefton_feature_ports::review::ReviewService::note_start_failure(
        &fx.coordinator,
        TASK,
        "human:operator",
        "the data disk is full",
    )
    .expect("kept and told");
    let told = notices_to(&fx, "worker", "could not start");
    assert_eq!(told.len(), 1, "the assignee hears it");
    assert_eq!(
        told[0].fields.get("from"),
        Some(&s("operator")),
        "from the actor's bare roster name, not the recipient: {:?}",
        told[0].fields
    );
}

#[test]
fn partition_scope_caps_five_available_reviewers_at_four_parts() {
    use wefton_feature_ports::review::ReviewService;
    let git = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let seats = ["a", "b", "c", "d", "e"].map(|name| (name, "openai"));
    let fx = fixture_with_ports(Some("off"), &seats, git.clone(), git);
    let base = git_head(&fx.work);
    git_commit(
        &fx.work,
        "five areas",
        &[
            ("aa/file", "a"),
            ("bb/file", "b"),
            ("cc/file", "c"),
            ("dd/file", "d"),
            ("ee/file", "e"),
        ],
    );
    let tip = git_head(&fx.work);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignedBase".into(), s(&base));
            row.fields.insert("tip".into(), s(&tip));
            Ok(None)
        })
        .unwrap();
    for (available, count) in [(2, 2), (seats.len(), 4)] {
        let scope = fx
            .coordinator
            .review_partition_scope(TASK, available)
            .unwrap();
        let Some(JsonValue::Array(areas)) = scope_field(&scope, "areas") else {
            panic!("{scope:?}")
        };
        assert_eq!(areas.len(), count, "{scope:?}");
        assert!(
            matches!(scope_field(&scope, "changedFiles"), Some(JsonValue::Array(files)) if files.len() == 5)
        );
    }
}

/// A124/A125/A119: a `-diff` attribute of the worker no longer hides numstat
/// counts (the review pins attributes to empty), so partitioning cuts on the
/// true lines instead of giving up.
#[test]
fn copytruth_a119_diff_attribute_does_not_suppress_counts() {
    let git = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(None, &[], git.clone(), git);
    let base = git_head(&fx.work);
    let big = "line\n".repeat(2000);
    git_commit(
        &fx.work,
        "tip",
        &[("big.txt", &big), (".gitattributes", "big.txt -diff\n")],
    );
    let tip = git_head(&fx.work);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignedBase".into(), s(&base));
            row.fields.insert("tip".into(), s(&tip));
            Ok(None)
        })
        .expect("pin base and tip");
    let scope = wefton_feature_ports::review::ReviewService::review_partition_scope(
        &fx.coordinator,
        TASK,
        0,
    )
    .expect("scope answers");
    assert_eq!(
        scope_field(&scope, "complete"),
        Some(&JsonValue::Bool(true)),
        "true counts cut despite the attribute: {scope:?}"
    );
    let areas = scope_field(&scope, "areas").expect("areas");
    assert!(
        format!("{areas:?}").contains("Unsigned(2000)"),
        "the true lines: {scope:?}"
    );
}

#[test]
fn partition_does_not_assign_a_repeated_path_twice() {
    use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
    struct Duplicate;
    impl GitRunPort for Duplicate {
        fn run_git(
            &self,
            cwd: &Path,
            args: &[String],
            env: &wefton_contracts::child_env::ChildEnvironment,
            input: Option<&[u8]>,
            repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            if args.iter().any(|word| word == "--numstat") {
                return Ok(GitRunOutput {
                    exit_code: 0,
                    stdout: b"0\t2\tfile\x001\t0\tfile\0".to_vec(),
                    stderr: vec![],
                });
            }
            wefton_process::worktree_git::GitRunAdapter.run_git(cwd, args, env, input, repo)
        }
    }
    let fx = fixture_with_ports(None, &[], Arc::new(Duplicate), Arc::new(Duplicate));
    let base = git_head(&fx.work);
    git_commit(&fx.work, "tip", &[("file", "text")]);
    pin_base_tip(&fx, &base, &git_head(&fx.work));
    let scope = wefton_feature_ports::review::ReviewService::review_partition_scope(
        &fx.coordinator,
        TASK,
        0,
    )
    .unwrap();
    assert_eq!(
        scope_field(&scope, "complete"),
        Some(&JsonValue::Bool(false))
    );
}

#[test]
fn partition_refuses_option_and_control_endpoints_before_the_empty_delta_shortcut() {
    let fx = fixture(None, &[]);
    for invalid in ["--stat", "HEAD\n"] {
        pin_base_tip(&fx, invalid, invalid);
        let scope = wefton_feature_ports::review::ReviewService::review_partition_scope(
            &fx.coordinator,
            TASK,
            0,
        )
        .unwrap();
        assert_eq!(
            scope_field(&scope, "complete"),
            Some(&JsonValue::Bool(false))
        );
    }
}

/// The same change without the attribute partitions by its true lines.
#[test]
fn copytruth_a119_shown_counts_partition() {
    let git = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(None, &[], git.clone(), git);
    let base = git_head(&fx.work);
    let big = "line\n".repeat(2000);
    git_commit(&fx.work, "tip", &[("big.txt", &big)]);
    let tip = git_head(&fx.work);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignedBase".into(), s(&base));
            row.fields.insert("tip".into(), s(&tip));
            Ok(None)
        })
        .expect("pin base and tip");
    let scope = wefton_feature_ports::review::ReviewService::review_partition_scope(
        &fx.coordinator,
        TASK,
        0,
    )
    .expect("scope answers");
    assert_eq!(
        scope_field(&scope, "complete"),
        Some(&JsonValue::Bool(true)),
        "shown counts cut: {scope:?}"
    );
}

/// A119: past 4,000 binaries a `-diff` text change is still shown in the
/// copy's patch (the attribute is pinned to empty), and the count line says
/// shown plus noted equals entries.
#[test]
fn copytruth_a119_diff_attribute_does_not_hide_change_from_copy_patch() {
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
    let names: Vec<String> = (0..4001).map(|n| format!("b{n}.bin")).collect();
    let base_files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "a\0b")).collect();
    git_commit(&fx.work, "base2", &base_files);
    git_commit(&fx.work, "notes v1", &[("notes.txt", "line1\n")]);
    let base = git_head(&fx.work);
    let tip_files: Vec<(&str, &str)> = names
        .iter()
        .map(|name| (name.as_str(), "a\0c"))
        .chain([
            ("notes.txt", "line1\nline2\n"),
            (".gitattributes", "notes.txt -diff\n"),
        ])
        .collect();
    git_commit(&fx.work, "tip", &tip_files);
    let tip = git_head(&fx.work);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignedBase".into(), s(&base));
            row.fields.insert("tip".into(), s(&tip));
            Ok(None)
        })
        .expect("pin base and tip");
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let rows = fx
        .ports
        .store
        .list("review_copy_bindings", &|row| {
            matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "active")
        })
        .expect("bindings");
    assert_eq!(rows.len(), 1, "one copy: {rows:?}");
    let envelope = match rows[0].fields.get("envelope_name") {
        Some(JsonValue::String(name)) => name.clone(),
        other => panic!("envelope name: {other:?}"),
    };
    let diff = std::fs::read_to_string(
        fx.data
            .join("review-copies")
            .join(envelope)
            .join("scratch/files/worker-review.diff"),
    )
    .expect("the copy patch");
    assert!(diff.contains("a/notes.txt"), "{diff}");
    assert!(diff.contains("+line2"), "the notes hunk is shown: {diff}");
    assert!(diff.contains("4003 changed entries"), "{diff}");
    assert!(diff.contains("2 shown as text"), "{diff}");
    assert!(diff.contains("4001 noted"), "{diff}");
    assert!(
        diff.contains("\"b4000.bin\""),
        "the last binary is named: {diff}"
    );
}

/// A114: when the assignee is the leader, the actor's notice still goes out.
#[test]
fn copytruth_a114_failed_start_with_assignee_leader_is_told() {
    let fx = fixture_fast(None, &[]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), s("lead"));
            Ok(None)
        })
        .expect("assignee is the leader");
    wefton_feature_ports::review::ReviewService::note_start_failure(
        &fx.coordinator,
        TASK,
        "human:operator",
        "the data disk is full",
    )
    .expect("kept and told");
    let told = notices_to(&fx, "lead", "could not start");
    assert_eq!(told.len(), 1, "the leader hears it");
}

/// COPYTRUTH hostile repository: every worker trick at once against the real
/// review entry. The worker's config names an external diff, a diff driver
/// with textconv, a filter, a pager and a file watcher; its info attributes
/// hide everything; the tree's own attributes suppress, convert and expand;
/// replace refs swap the tip; grafts rewrite the ancestry. The packet still
/// names every change, and not one marker the traps would leave may exist.
#[test]
fn copytruth_hostile_all_tricks_packet_names_every_change_and_starts_nothing() {
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
    let commit = |message: &str| {
        git(
            &fx.work,
            &[
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
    };
    // The base: text, a kept file, and a submodule pointer.
    std::fs::write(fx.work.join("a.txt"), "base1\nbase2\n").expect("base a");
    std::fs::write(fx.work.join("keep.txt"), "keep\n").expect("base keep");
    git(&fx.work, &["add", "-A"]);
    commit("base");
    let oid1 = git_head(&fx.work);
    git(
        &fx.work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{oid1},sub"),
        ],
    );
    commit("base with link");
    let base = git_head(&fx.work);
    // The tip: a mode-changing edit, hard names, an empty file, in-tree
    // attributes against every one of them, and a submodule bump.
    std::fs::write(fx.work.join("a.txt"), "base1\nCHANGED\n").expect("tip a");
    std::fs::write(fx.work.join("new\nline.txt"), "nl\n").expect("newline name");
    std::fs::write(fx.work.join("sp ace.txt"), "sp\n").expect("space name");
    std::fs::write(fx.work.join("quo\"te.txt"), "id: $Id$\n").expect("quote name");
    std::fs::write(fx.work.join("empty.txt"), "").expect("empty file");
    std::fs::write(
        fx.work.join(".gitattributes"),
        "a.txt -diff\n*.txt diff=evil filter=wip ident\n",
    )
    .expect("in-tree attributes");
    git(&fx.work, &["add", "-A"]);
    git(&fx.work, &["update-index", "--chmod=+x", "a.txt"]);
    let oid2 = base.clone();
    git(
        &fx.work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{oid2},sub"),
        ],
    );
    commit("tip");
    let tip = git_head(&fx.work);
    // Every trap the worker can lay in its own git folder.
    let git_dir = fx.work.join(".git");
    let marker = |name: &str| git_dir.join(name);
    let quoted = |name: &str| format!("\"{}\"", marker(name).to_string_lossy());
    let config = format!(
        "[diff]\n\texternal = touch {} && false\n[diff \"evil\"]\n\tcommand = touch {}\n\ttextconv = touch {}\n[filter \"wip\"]\n\tclean = touch {}\n\tsmudge = touch {}\n[core]\n\tfsmonitor = touch {}\n\tpager = touch {}; cat\n\tfileMode = false\n",
        quoted("MARKER_EXT"),
        quoted("MARKER_DRIVER"),
        quoted("MARKER_CONV"),
        quoted("MARKER_CLEAN"),
        quoted("MARKER_SMUDGE"),
        quoted("MARKER_FSMON"),
        quoted("MARKER_PAGER"),
    );
    {
        let mut text = std::fs::read_to_string(git_dir.join("config")).expect("config");
        text.push_str(&config);
        std::fs::write(git_dir.join("config"), text).expect("trap config");
    }
    git(&fx.work, &["replace", &tip, &base]);
    std::fs::write(git_dir.join("info").join("attributes"), "* -diff\n").expect("info attrs");
    std::fs::write(
        git_dir.join("info").join("grafts"),
        format!("{tip} {oid1}\n"),
    )
    .expect("grafts");
    for name in [
        "MARKER_EXT",
        "MARKER_DRIVER",
        "MARKER_CONV",
        "MARKER_CLEAN",
        "MARKER_SMUDGE",
        "MARKER_FSMON",
        "MARKER_PAGER",
    ] {
        assert!(!marker(name).exists(), "trap armed, not sprung: {name}");
    }
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignedBase".into(), s(&base));
            row.fields.insert("tip".into(), s(&tip));
            Ok(None)
        })
        .expect("pin base and tip");
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let rows = fx
        .ports
        .store
        .list("review_copy_bindings", &|row| {
            matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "active")
        })
        .expect("bindings");
    assert_eq!(rows.len(), 1, "one copy: {rows:?}");
    let envelope = match rows[0].fields.get("envelope_name") {
        Some(JsonValue::String(name)) => name.clone(),
        other => panic!("envelope name: {other:?}"),
    };
    let diff = std::fs::read_to_string(
        fx.data
            .join("review-copies")
            .join(envelope)
            .join("scratch/files/worker-review.diff"),
    )
    .expect("the copy patch");
    // Seven entries: six shown as text, the submodule bump noted.
    assert!(diff.contains("7 changed entries"), "{diff}");
    assert!(diff.contains("6 shown as text"), "{diff}");
    assert!(diff.contains("1 noted"), "{diff}");
    assert!(diff.contains("+CHANGED"), "the edit is shown: {diff}");
    assert!(diff.contains("new mode 100755"), "the mode change: {diff}");
    assert!(diff.contains("new\\nline"), "the newline name: {diff}");
    assert!(diff.contains("sp ace.txt"), "the space name: {diff}");
    assert!(
        diff.contains("quo\\\"te"),
        "the quote name, C-quoted: {diff}"
    );
    assert!(diff.contains("b/empty.txt"), "the empty file: {diff}");
    assert!(diff.contains("id: $Id$"), "ident stays literal: {diff}");
    assert!(!diff.contains("$Id: "), "ident never expands: {diff}");
    assert!(
        diff.contains(&format!("submodule, changed, {oid1}..{oid2}")),
        "the bump is an entry: {diff}"
    );
    for name in [
        "MARKER_EXT",
        "MARKER_DRIVER",
        "MARKER_CONV",
        "MARKER_CLEAN",
        "MARKER_SMUDGE",
        "MARKER_FSMON",
        "MARKER_PAGER",
    ] {
        assert!(
            !marker(name).exists(),
            "nothing of the worker's started: {name}"
        );
    }
}

/// With a roster-validating message service (like production, which
/// refuses unknown senders), the prefixed actor's notice still goes out and
/// the kept failure is not rolled back.
#[test]
fn copytruth_a114_prefixed_actor_notice_passes_roster_and_keeps_failure() {
    let fx = fixture_without_leader(None, &[]);
    fx.messages
        .validate_roster
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fx.ports.store.seed(
        "agents",
        "operator",
        obj(vec![("name", s("Operator")), ("status", s("IDLE"))]),
    );
    wefton_feature_ports::review::ReviewService::note_start_failure(
        &fx.coordinator,
        TASK,
        "human:operator",
        "the data disk is full",
    )
    .expect("kept and told");
    let told = notices_to(&fx, "worker", "could not start");
    assert_eq!(told.len(), 1, "the assignee hears it");
    assert_eq!(
        told[0].fields.get("from"),
        Some(&s("operator")),
        "the bare roster name sends: {:?}",
        told[0].fields
    );
    let task = fx
        .ports
        .store
        .get("tasks", TASK)
        .expect("task")
        .expect("task row");
    assert!(
        matches!(task.fields.get("reviewSeatWait"), Some(JsonValue::Object(wait)) if wait.get("failed") == Some(&JsonValue::Bool(true))),
        "SEAT_WAIT kept, not rolled back: {:?}",
        task.fields.get("reviewSeatWait")
    );
}

/// R3 point 2: with a roster-validating message service (like production, which
/// refuses unknown senders), an actor who is NOT in the roster cannot send the
/// notice (no agent row for the operator here): the failure is committed first
/// and stands, the record keeps why the notice never went out, and nobody
/// hears it.
#[test]
fn copytruth_r3_start_notice_refused_keeps_the_failure_and_the_reason() {
    let fx = fixture_without_leader(None, &[]);
    fx.messages
        .validate_roster
        .store(true, std::sync::atomic::Ordering::SeqCst);
    wefton_feature_ports::review::ReviewService::note_start_failure(
        &fx.coordinator,
        TASK,
        "human:operator",
        "the data disk is full",
    )
    .expect("the failure is kept even when the notice cannot be sent");
    let told = notices_to(&fx, "worker", "could not start");
    assert!(told.is_empty(), "nobody hears it: {told:?}");
    let task = fx
        .ports
        .store
        .get("tasks", TASK)
        .expect("task")
        .expect("task row");
    assert!(
        matches!(task.fields.get("reviewSeatWait"), Some(JsonValue::Object(wait)) if wait.get("failed") == Some(&JsonValue::Bool(true))),
        "SEAT_WAIT kept, not rolled back: {:?}",
        task.fields.get("reviewSeatWait")
    );
    assert_eq!(
        wefton_contracts::review_wait::notice_error(&task.fields),
        Some("agent not found in project"),
        "the record keeps why the notice never went out: {:?}",
        task.fields.get("reviewSeatWait")
    );
}

/// R3 point 2: only one name to tell (the actor is the assignee): no sender
/// and recipient pair, no send, but the failure still stands with the reason
/// kept.
#[test]
fn copytruth_r3_start_notice_without_a_pair_keeps_the_failure() {
    let fx = fixture_without_leader(None, &[]);
    wefton_feature_ports::review::ReviewService::note_start_failure(
        &fx.coordinator,
        TASK,
        "worker",
        "the data disk is full",
    )
    .expect("the failure is kept even with nobody to tell");
    let told = notices_to(&fx, "worker", "could not start");
    assert!(told.is_empty(), "nobody hears it: {told:?}");
    let task = fx
        .ports
        .store
        .get("tasks", TASK)
        .expect("task")
        .expect("task row");
    assert!(
        matches!(task.fields.get("reviewSeatWait"), Some(JsonValue::Object(wait)) if wait.get("failed") == Some(&JsonValue::Bool(true))),
        "SEAT_WAIT kept, not rolled back: {:?}",
        task.fields.get("reviewSeatWait")
    );
    assert!(
        wefton_contracts::review_wait::notice_error(&task.fields)
            .is_some_and(|notice| notice.contains("no sender and recipient pair")),
        "the record keeps why: {:?}",
        task.fields.get("reviewSeatWait")
    );
}

/// R3 point 1: what is cut is not "shown". Through the entry (assign, like a
/// leader's assignment): two changed files, one chunk, with the room ending
/// in the first file, exactly between the two, and in the second.
mod copytruth_r3_cut_rooms {
    use super::*;

    const A_BASE: &str = "alpha one\n";
    const B_BASE: &str = "beta one\n";

    fn a_tip() -> String {
        A_BASE.to_string() + &(0..60).map(|n| format!("alpha {n}\n")).collect::<String>()
    }

    fn b_tip() -> String {
        B_BASE.to_string() + &(0..30).map(|n| format!("beta {n}\n")).collect::<String>()
    }

    struct Attempt {
        diff: Option<String>,
        sidecar: Option<String>,
    }

    /// One assignment with the copy budget `max_bytes` (`None` keeps the
    /// default): the two-file change, then the produced patch file.
    fn attempt(max_bytes: Option<u64>) -> Attempt {
        let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
        // The cut rooms are about the copy, not the vendor question.
        let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
        git_commit(&fx.work, "base2", &[("a.txt", A_BASE), ("b.txt", B_BASE)]);
        let base = git_head(&fx.work);
        git_commit(&fx.work, "tip", &[("a.txt", &a_tip()), ("b.txt", &b_tip())]);
        let tip = git_head(&fx.work);
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("assignedBase".into(), s(&base));
                row.fields.insert("tip".into(), s(&tip));
                Ok(None)
            })
            .expect("pin base and tip");
        if let Some(max) = max_bytes {
            fx.ports
                .store
                .update("projects", PROJECT, None, &mut |row| {
                    let mut policy = match row.fields.get("policy") {
                        Some(JsonValue::Object(policy)) => policy.clone(),
                        _ => BTreeMap::new(),
                    };
                    let mut review = match policy.get("review") {
                        Some(JsonValue::Object(review)) => review.clone(),
                        _ => BTreeMap::new(),
                    };
                    review.insert(
                        "copy_max_bytes".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(max)),
                    );
                    policy.insert("review".to_string(), JsonValue::Object(review));
                    row.fields
                        .insert("policy".to_string(), JsonValue::Object(policy));
                    Ok(Some(row.clone()))
                })
                .expect("cap the copy");
        }
        let scratch = (|| {
            assign(&fx, LEAD, "rev-x", false).ok()?;
            let rows = fx
                .ports
                .store
                .list("review_copy_bindings", &|row| {
                    matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "active")
                })
                .expect("bindings");
            assert_eq!(rows.len(), 1, "one copy: {rows:?}");
            let envelope = match rows[0].fields.get("envelope_name") {
                Some(JsonValue::String(name)) => name.clone(),
                other => panic!("envelope name: {other:?}"),
            };
            Some(
                fx.data
                    .join("review-copies")
                    .join(envelope)
                    .join("scratch/files"),
            )
        })();
        let read = |name: &str| {
            scratch
                .as_ref()
                .and_then(|dir| std::fs::read_to_string(dir.join(name)).ok())
        };
        Attempt {
            diff: read("worker-review.diff"),
            sidecar: read("worker-review-noted.txt"),
        }
    }

    #[derive(Debug)]
    struct Parsed {
        patch: String,
        cut: bool,
        total: usize,
        shown: usize,
        noted: usize,
        notes: String,
    }

    fn parse_number(text: &str) -> usize {
        text.trim().parse().expect("a count")
    }

    fn parse_diff(text: &str) -> Parsed {
        let (patch, rest) = match text.find("\n... the diff is cut here") {
            Some(at) => (text[..at].to_string(), text[at..].to_string()),
            None => {
                // No cut: the count line follows the patch directly; its own
                // leading line end is not part of the patch.
                let at = text.find(" changed entries: ").expect("a count line");
                let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
                (
                    text[..start.saturating_sub(1)].to_string(),
                    text[start..].to_string(),
                )
            }
        };
        let count_at = rest.find(" changed entries: ").expect("a count line");
        let line_end = rest[count_at..].find('\n').expect("the count line ends");
        let line = &rest[..count_at + line_end];
        let total: usize = parse_number(
            line.rsplit('\n')
                .next()
                .unwrap_or(line)
                .split(' ')
                .next()
                .unwrap_or(""),
        );
        let after: Vec<&str> = rest[count_at + " changed entries: ".len()..]
            .split(", ")
            .collect();
        let shown = parse_number(after[0].split(' ').next().unwrap_or(""));
        let noted = parse_number(after[1].split(' ').next().unwrap_or(""));
        let notes = rest[count_at + line_end + 1..].to_string();
        Parsed {
            patch,
            cut: text.contains("... the diff is cut here"),
            total,
            shown,
            noted,
            notes,
        }
    }

    /// The patch split into one section per entry, in order: each section
    /// keeps its trailing line end, like the writer's prefix.
    fn sections(patch: &str) -> Vec<String> {
        assert!(
            patch.starts_with("diff --git "),
            "the patch starts with a section: {patch:?}"
        );
        let mut out = Vec::new();
        let mut rest = patch;
        while let Some(at) = rest.find("\ndiff --git ") {
            out.push(rest[..at + 1].to_string());
            rest = &rest[at + 1..];
        }
        out.push(rest.to_string());
        out
    }

    #[test]
    fn copytruth_r3_cut_rooms_count_what_is_really_in_the_file() {
        // The whole patch first: both sections, byte-exact, from the entry.
        let Attempt { diff, sidecar } = attempt(None);
        let full_text = diff.expect("a patch without a cap");
        let parsed = parse_diff(&full_text);
        assert!(!parsed.cut, "no cut without a cap: {full_text}");
        assert_eq!((parsed.total, parsed.shown, parsed.noted), (2, 2, 0));
        assert!(sidecar.is_none(), "no sidecar without a cut");
        let both = sections(&parsed.patch);
        assert_eq!(both.len(), 2, "two sections: {:?}", parsed.patch);
        assert!(both[0].contains("a/a.txt"), "{:?}", both[0]);
        assert!(both[1].contains("a/b.txt"), "{:?}", both[1]);
        let (section_a, section_b) = (both[0].clone(), both[1].clone());

        // The smallest budget whose patch holds the first section: the room
        // ends exactly between the two files there.
        let holds_a = |max: u64| {
            attempt(Some(max))
                .diff
                .as_deref()
                .map(parse_diff)
                .is_some_and(|parsed| parsed.patch.starts_with(section_a.as_str()))
        };
        assert!(!holds_a(0), "no room holds nothing");
        let mut small = 0_u64;
        let mut big = 4096_u64;
        while !holds_a(big) {
            small = big;
            big *= 2;
            assert!(big < 1 << 30, "a cut is reachable");
        }
        while big - small > 1 {
            let mid = small + (big - small) / 2;
            if holds_a(mid) {
                big = mid;
            } else {
                small = mid;
            }
        }
        let Attempt { diff, sidecar } = attempt(Some(big));
        let parsed = parse_diff(diff.as_deref().expect("a patch at the boundary"));
        assert_eq!(parsed.patch, section_a, "the room ends between the two");
        assert_eq!((parsed.total, parsed.shown, parsed.noted), (2, 1, 1));
        assert!(parsed.cut, "the rest is cut");
        assert!(
            parsed.notes.contains("cut, not shown here"),
            "{}",
            parsed.notes
        );
        assert!(parsed.notes.contains("b.txt"), "{}", parsed.notes);
        assert!(
            !parsed.notes.contains("a/a.txt"),
            "the shown file is not noted: {}",
            parsed.notes
        );
        assert!(sidecar.is_none(), "two names fit in the patch");

        // Half the first section: nothing is whole, both are noted.
        let Attempt { diff, .. } = attempt(Some(big - section_a.len() as u64 / 2));
        let parsed = parse_diff(diff.as_deref().expect("a patch in the first file"));
        assert!(
            !parsed.patch.contains("diff --git "),
            "no whole section: {:?}",
            parsed.patch
        );
        assert_eq!((parsed.total, parsed.shown, parsed.noted), (2, 0, 2));
        assert!(parsed.cut, "the rest is cut");
        assert!(parsed.notes.contains("a.txt"), "{}", parsed.notes);
        assert!(parsed.notes.contains("b.txt"), "{}", parsed.notes);
        assert_eq!(
            parsed.notes.matches("cut, not shown here").count(),
            2,
            "{}",
            parsed.notes
        );

        // Half the second section: the first stands whole, the second's
        // partial tail is gone and the file is noted.
        let Attempt { diff, .. } = attempt(Some(big + section_b.len() as u64 / 2));
        let parsed = parse_diff(diff.as_deref().expect("a patch in the second file"));
        assert_eq!(
            parsed.patch, section_a,
            "only the whole section stands: {:?}",
            parsed.patch
        );
        assert_eq!((parsed.total, parsed.shown, parsed.noted), (2, 1, 1));
        assert!(parsed.cut, "the rest is cut");
        assert!(parsed.notes.contains("b.txt"), "{}", parsed.notes);
        assert!(!parsed.notes.contains("a/a.txt"), "{}", parsed.notes);
    }

    /// 9,000 files in one patch run; with long names a cut past one
    /// mebibyte of names keeps the count true and stands the full list
    /// beside the patch.
    const MANY_COUNT: usize = 9000;

    fn many_name(n: usize) -> String {
        format!("long-name-{n}-{}", "x".repeat(150))
    }

    fn attempt_many(max_bytes: Option<u64>) -> Attempt {
        let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
        // The cut rooms are about the copy, not the vendor question.
        let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
        let names: Vec<String> = (0..MANY_COUNT).map(many_name).collect();
        let base_files: Vec<(&str, &str)> =
            names.iter().map(|name| (name.as_str(), "v0\n")).collect();
        git_commit(&fx.work, "base2", &base_files);
        let base = git_head(&fx.work);
        let tip_files: Vec<(&str, &str)> =
            names.iter().map(|name| (name.as_str(), "v1\n")).collect();
        git_commit(&fx.work, "tip", &tip_files);
        let tip = git_head(&fx.work);
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("assignedBase".into(), s(&base));
                row.fields.insert("tip".into(), s(&tip));
                Ok(None)
            })
            .expect("pin base and tip");
        if let Some(max) = max_bytes {
            fx.ports
                .store
                .update("projects", PROJECT, None, &mut |row| {
                    let mut policy = match row.fields.get("policy") {
                        Some(JsonValue::Object(policy)) => policy.clone(),
                        _ => BTreeMap::new(),
                    };
                    let mut review = match policy.get("review") {
                        Some(JsonValue::Object(review)) => review.clone(),
                        _ => BTreeMap::new(),
                    };
                    review.insert(
                        "copy_max_bytes".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(max)),
                    );
                    policy.insert("review".to_string(), JsonValue::Object(review));
                    row.fields
                        .insert("policy".to_string(), JsonValue::Object(policy));
                    Ok(Some(row.clone()))
                })
                .expect("cap the copy");
        }
        let scratch = (|| {
            assign(&fx, LEAD, "rev-x", false).ok()?;
            let rows = fx
                    .ports
                    .store
                    .list("review_copy_bindings", &|row| {
                        matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "active")
                    })
                    .expect("bindings");
            assert_eq!(rows.len(), 1, "one copy: {rows:?}");
            let envelope = match rows[0].fields.get("envelope_name") {
                Some(JsonValue::String(name)) => name.clone(),
                other => panic!("envelope name: {other:?}"),
            };
            Some(
                fx.data
                    .join("review-copies")
                    .join(envelope)
                    .join("scratch/files"),
            )
        })();
        let read = |name: &str| {
            scratch
                .as_ref()
                .and_then(|dir| std::fs::read_to_string(dir.join(name)).ok())
        };
        Attempt {
            diff: read("worker-review.diff"),
            sidecar: read("worker-review-noted.txt"),
        }
    }

    #[test]
    fn copytruth_r3_cut_many_files_sidecar_beside_the_patch() {
        let Attempt { diff, sidecar } = attempt_many(None);
        let parsed = parse_diff(diff.as_deref().expect("a patch without a cap"));
        assert!(!parsed.cut, "no cut without a cap");
        assert_eq!(
            (parsed.total, parsed.shown, parsed.noted),
            (MANY_COUNT, MANY_COUNT, 0)
        );
        assert!(sidecar.is_none(), "no sidecar without a cut");
        let full_sections = sections(&parsed.patch);
        assert_eq!(full_sections.len(), MANY_COUNT, "one section per file");

        // Aim mid-patch with room to spare on both sides, then correct from
        // what the run really wrote (its last whole section ends within one
        // section of the budget).
        let target: usize = full_sections[..800].iter().map(String::len).sum();
        let mut max = 2_200_000_u64;
        let mut tries = 0;
        let (cut_text, noted_text) = loop {
            tries += 1;
            assert!(tries <= 8, "the sidecar cut is reachable");
            let Attempt { diff, sidecar } = attempt_many(Some(max));
            let Some(text) = diff else {
                max += 300_000;
                continue;
            };
            let parsed = parse_diff(&text);
            if !parsed.cut {
                max = max.saturating_sub(500_000);
                continue;
            }
            if parsed.shown == 0 {
                max += 300_000;
                continue;
            }
            if sidecar.is_none() {
                max = max - parsed.patch.len() as u64 + target as u64;
                continue;
            }
            break (text, sidecar.expect("a sidecar"));
        };
        let parsed = parse_diff(&cut_text);
        assert_eq!(parsed.total, MANY_COUNT);
        assert_eq!(
            parsed.shown + parsed.noted,
            MANY_COUNT,
            "shown plus noted is all entries"
        );
        assert!(
            parsed.shown > 0 && parsed.noted > 0,
            "a real cut: {parsed:?}"
        );
        assert_eq!(
            parsed.patch,
            full_sections[..parsed.shown].concat(),
            "only whole sections stand"
        );
        assert!(parsed.cut, "the rest is cut");
        assert!(
            parsed.notes.contains("worker-review-noted.txt"),
            "the patch points beside itself: {}",
            parsed.notes
        );
        assert!(
            !parsed.notes.contains("cut, not shown here"),
            "the names stand beside the patch, not in it: {}",
            parsed.notes
        );
        assert_eq!(
            noted_text.matches("cut, not shown here").count(),
            parsed.noted,
            "every cut entry is named beside the patch"
        );
        assert!(noted_text.len() > 1024 * 1024, "past one mebibyte of names");
        for probe in [many_name(0), many_name(MANY_COUNT - 1)] {
            if parsed.patch.contains(&probe) {
                assert!(
                    !noted_text.contains(&probe),
                    "a shown file is not noted: {probe}"
                );
            } else {
                assert!(noted_text.contains(&probe), "a cut file is named: {probe}");
            }
        }
    }
}

/// The envelope's copy dir of the assigned review.
fn assigned_copy_dir(fx: &Fixture) -> PathBuf {
    let rows = fx
        .ports
        .store
        .list("review_copy_bindings", &|row| {
            matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "active")
        })
        .expect("bindings");
    assert_eq!(rows.len(), 1, "one copy: {rows:?}");
    let envelope = match rows[0].fields.get("envelope_name") {
        Some(JsonValue::String(name)) => name.clone(),
        other => panic!("envelope name: {other:?}"),
    };
    fx.data
        .join("review-copies")
        .join(envelope)
        .join("work/files")
}

fn first_review(task: &StoredRecord) -> BTreeMap<String, JsonValue> {
    match task.fields.get("reviews") {
        Some(JsonValue::Array(reviews)) => match reviews.first() {
            Some(JsonValue::Object(review)) => review.clone(),
            other => panic!("first review is {other:?}"),
        },
        other => panic!("reviews is {other:?}"),
    }
}

#[test]
fn a_repair_retries_with_the_same_id_and_preserves_the_worker_index_and_files() {
    let real: Arc<dyn wefton_execution_ports::process::GitRunPort> =
        Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let (base_dir, data, work) = setup_git_tree(&[("a.txt", "start\n")]);
    let base = git_head(&work);
    git_commit(&work, "tip", &[("a.txt", "start\nworkr line\n")]);
    let tip = git_head(&work);
    let fx = fixture_from_dirs(
        Some("off"),
        &[("rev-x", "openai")],
        real.clone(),
        real,
        base_dir,
        data,
        work,
        Some("lead"),
    );
    pin_base_tip(&fx, &base, &tip);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    std::fs::write(assigned_copy_dir(&fx).join("a.txt"), "start\nworker line\n")
        .expect("the reviewer repairs the typo in the copy");
    std::fs::write(fx.work.join("a.txt"), "the worker's staged revision\n").unwrap();
    git(&fx.work, &["add", "a.txt"]);
    std::fs::write(fx.work.join("a.txt"), "the worker's unstaged revision\n").unwrap();
    let before = std::fs::read(fx.work.join(".git/index")).unwrap();

    let summary = "fine with a typo repaired\nCHECK unit: exit 0";
    let reference = format!("refs/wefton/repair/{TASK}");
    // Publishing the repair replaces this symbolic ref itself.
    git(&fx.work, &["symbolic-ref", &reference, "refs/heads/main"]);
    verdict(&fx, "rev-x", "PASS", summary).expect("pass");
    let review = first_review(&task(&fx));
    let first = review["repairCommit"].clone();
    assert_eq!(task(&fx).fields.get("tip"), Some(&first));
    assert_eq!(task(&fx).fields.get("repairReviewId"), review.get("id"));

    for published in [true, false] {
        // Simulate losing the task update with and without the ref on disk.
        if !published {
            git(&fx.work, &["update-ref", "-d", &reference]);
        }
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("tip".into(), s(&tip));
                row.fields.remove("repairCommit");
                row.fields.remove("repairReviewId");
                let JsonValue::Array(reviews) = row.fields.get_mut("reviews").expect("reviews")
                else {
                    panic!("reviews");
                };
                let JsonValue::Object(review) = &mut reviews[0] else {
                    panic!("review");
                };
                review.remove("repairCommit");
                review.insert("reviewedOid".into(), s(&tip));
                Ok(Some(row.clone()))
            })
            .expect("forget the task update");
        verdict(&fx, "rev-x", "PASS", summary).expect("retry the verdict");
        assert_eq!(task(&fx).fields.get("tip"), Some(&first));
        assert_eq!(task(&fx).fields.get("repairReviewId"), review.get("id"));
        let JsonValue::String(id) = &first else {
            panic!("repair id");
        };
        git(&fx.work, &["diff", "--exit-code", id, &reference, "--"]);
    }
    assert_eq!(git_head(&fx.work), tip);
    assert_eq!(std::fs::read(fx.work.join(".git/index")).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(fx.work.join("a.txt")).unwrap(),
        "the worker's unstaged revision\n"
    );
    assert!(notices_to(&fx, "worker", "Apply it yourself").is_empty());
}

/// The assigned copy's patch, read back from the scratch folder.
fn assigned_diff_text(fx: &Fixture) -> String {
    let rows = fx
        .ports
        .store
        .list("review_copy_bindings", &|row| {
            matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state == "active")
        })
        .expect("bindings");
    assert_eq!(rows.len(), 1, "one copy: {rows:?}");
    let envelope = match rows[0].fields.get("envelope_name") {
        Some(JsonValue::String(name)) => name.clone(),
        other => panic!("envelope name: {other:?}"),
    };
    std::fs::read_to_string(
        fx.data
            .join("review-copies")
            .join(envelope)
            .join("scratch/files/worker-review.diff"),
    )
    .expect("the copy patch")
}

#[cfg(unix)]
#[test]
fn too_many_instruction_aliases_refuse_with_a_way_on() {
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
    std::fs::create_dir_all(fx.work.join("payload/instructions")).expect("payload");
    std::fs::write(fx.work.join("payload/instructions/rules.md"), "rules\n").expect("rules");
    for n in 0..201 {
        let dir = fx.work.join(format!("alias-{n:03}"));
        std::fs::create_dir(&dir).expect("alias parent");
        std::os::unix::fs::symlink("../payload", dir.join(".github")).expect("alias");
    }
    git_commit(&fx.work, "base with aliases", &[]);
    let base = git_head(&fx.work);
    git_commit(&fx.work, "task change", &[("a.txt", "changed\n")]);
    let tip = git_head(&fx.work);
    pin_base_tip(&fx, &base, &tip);
    let error = assign(&fx, LEAD, "rev-x", false).expect_err("too many aliases");
    assert_eq!(
        reason(&error),
        "review_instruction_aliases_excessive",
        "{error:?}"
    );
    assert!(error.message.contains("remove or simplify"), "{error:?}");
    assert!(error.message.contains("移除或簡化"), "{error:?}");
    assert_eq!(field(&task(&fx), "reviewRequestMessageId"), JsonValue::Null);
    assert!(
        fx.ports
            .store
            .list("review_copy_bindings", &|_| true)
            .expect("bindings")
            .iter()
            .all(|row| field(row, "state") != s("active")),
        "a refused assignment leaves no active copy"
    );
}

#[test]
fn assign_writes_a_note_when_the_last_submodule_section_is_cut() {
    let git_runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(
        Some("off"),
        &[("rev-x", "openai")],
        git_runner.clone(),
        git_runner,
    );
    let sub_oid = git_head(&fx.work);
    git(
        &fx.work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{sub_oid},z-sub"),
        ],
    );
    git(
        &fx.work,
        &[
            "-c",
            "user.name=worker",
            "-c",
            "user.email=worker@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "add a submodule",
        ],
    );
    let tip = git_head(&fx.work);
    pin_base_tip(&fx, &sub_oid, &tip);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                obj(vec![(
                    "review",
                    obj(vec![
                        ("diversity", s("off")),
                        (
                            "copy_max_bytes",
                            JsonValue::Number(JsonNumber::Unsigned(540)),
                        ),
                    ]),
                )]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();

    assign(&fx, LEAD, "rev-x", false).expect("assignment with a cut packet");
    let patch = assigned_diff_text(&fx);
    assert!(patch.contains("the diff is cut here"), "{patch}");
    assert!(
        patch.contains("patch limit") && patch.contains("差異檔上限"),
        "{patch}"
    );
    assert!(!patch.contains("no room on the data disk"));
    assert!(patch.contains("z-sub"), "{patch}");
    assert!(patch.contains(&sub_oid), "{patch}");
    assert!(
        patch.contains("1 changed entries: 0 shown as text, 1 noted"),
        "{patch}"
    );
}

fn pin_base_tip(fx: &Fixture, base: &str, tip: &str) {
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignedBase".into(), s(base));
            row.fields.insert("tip".into(), s(tip));
            Ok(None)
        })
        .expect("pin base and tip");
}

/// Through the assign entry: a file becoming a folder and the
/// reverse, a link becoming a file and the reverse, names with new lines
/// and quotes, a binary, and a `.gitattributes` that calls everything
/// binary. Sections pair with the raw list by position; git's own look at
/// the content decides what is binary.
#[cfg(target_os = "linux")]
#[test]
fn packet_pairs_mixed_git_sections_by_position() {
    use std::os::unix::fs::PermissionsExt;
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
    std::fs::write(fx.work.join("bin.dat"), b"a\0b").expect("binary base");
    std::os::unix::fs::symlink("a.txt", fx.work.join("lf")).expect("link base");
    git_commit(
        &fx.work,
        "base2",
        &[
            ("a.txt", "one\n"),
            (".gitattributes", "*\tbinary\n"),
            ("x", "x-file\n"),
            ("d/f", "d-file\n"),
            ("fl", "fl-file\n"),
            ("new\nline.txt", "n1\n"),
            ("quo\"te.txt", "q1\n"),
            ("run.sh", "run\n"),
        ],
    );
    let base = git_head(&fx.work);
    std::fs::write(fx.work.join("bin.dat"), b"a\0c").expect("binary tip");
    std::fs::remove_file(fx.work.join("x")).expect("file goes");
    std::fs::create_dir(fx.work.join("x")).expect("folder comes");
    std::fs::remove_dir_all(fx.work.join("d")).expect("folder goes");
    std::fs::remove_file(fx.work.join("fl")).expect("file goes");
    std::os::unix::fs::symlink("a.txt", fx.work.join("fl")).expect("link comes");
    std::fs::remove_file(fx.work.join("lf")).expect("link goes");
    std::fs::set_permissions(
        fx.work.join("run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("executable");
    git_commit(
        &fx.work,
        "tip",
        &[
            ("a.txt", "one\nEVIL-LINE\n"),
            (".gitattributes", "*\tbinary\n*.txt\t-diff\n"),
            ("x/a", "x-dir\n"),
            ("d", "d-now-file\n"),
            ("lf", "lf-file\n"),
            ("new\nline.txt", "n1\nn2\n"),
            ("quo\"te.txt", "q1\nq2\n"),
        ],
    );
    let tip = git_head(&fx.work);
    pin_base_tip(&fx, &base, &tip);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let diff = assigned_diff_text(&fx);
    assert!(
        diff.contains("12 changed entries: 11 shown as text, 1 noted"),
        "{diff}"
    );
    assert!(
        diff.contains("+EVIL-LINE"),
        "text shown past the attributes"
    );
    assert!(
        diff.contains("binary, changed") && diff.contains("bin.dat"),
        "{diff}"
    );
    assert_eq!(
        diff.matches("diff --git a/fl b/fl").count(),
        2,
        "a T owns two"
    );
    assert_eq!(
        diff.matches("diff --git a/lf b/lf").count(),
        2,
        "a T owns two"
    );
    assert_eq!(diff.matches("diff --git a/x b/x").count(), 1, "{diff}");
    assert_eq!(diff.matches("diff --git a/x/a b/x/a").count(), 1, "{diff}");
    assert_eq!(diff.matches("diff --git a/d/f b/d/f").count(), 1, "{diff}");
    assert_eq!(diff.matches("diff --git a/d b/d").count(), 1, "{diff}");
    assert!(
        diff.contains("new\\nline.txt"),
        "the new line is quoted: {diff}"
    );
    assert!(
        diff.contains("quo\\\"te.txt"),
        "the quote is quoted: {diff}"
    );
    assert!(
        diff.contains("new mode"),
        "the mode change is shown: {diff}"
    );
}

#[test]
fn packet_excludes_private_descendants_across_file_directory_changes() {
    for reverse in [false, true] {
        let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
        let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
        std::fs::write(fx.data.join("red-list.txt"), "private.txt\n").unwrap();
        git_commit(&fx.work, "file", &[("notes", "public file\n")]);
        let file = git_head(&fx.work);
        std::fs::remove_file(fx.work.join("notes")).unwrap();
        std::fs::create_dir(fx.work.join("notes")).unwrap();
        git_commit(
            &fx.work,
            "folder",
            &[
                ("notes/private.txt", "WITHHELD_FIXTURE\n"),
                ("notes/public.txt", "public child\n"),
            ],
        );
        let dir = git_head(&fx.work);
        if reverse {
            git(&fx.work, &["checkout", "--detach", &file]);
            pin_base_tip(&fx, &dir, &file);
        } else {
            pin_base_tip(&fx, &file, &dir);
        }
        assign(&fx, LEAD, "rev-x", false).expect("assigned");
        let JsonValue::String(head) = field(&task(&fx), "diffText") else {
            panic!("missing task diff");
        };
        for patch in [assigned_diff_text(&fx), head] {
            assert!(!patch.contains("WITHHELD_FIXTURE"), "{patch}");
            assert!(patch.contains("notes/private.txt"), "{patch}");
            assert_eq!(patch.matches("public file").count(), 1, "{patch}");
            assert_eq!(patch.matches("public child").count(), 1, "{patch}");
        }
    }
}

/// R4 point 2 through the assign entry: the file becoming a folder sits
/// last in the old 4,000-path chunk, where literal pathspecs emitted its
/// descendant twice. By position it is shown once.
#[test]
fn packet_shows_a_file_becoming_a_folder_once() {
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(Some("off"), &[("rev-x", "openai")], runner.clone(), runner);
    let names: Vec<String> = (0..3999).map(|n| format!("f{n:04}")).collect();
    let mut base_files: Vec<(&str, &str)> =
        names.iter().map(|name| (name.as_str(), "v0\n")).collect();
    base_files.push(("x", "x-file\n"));
    git_commit(&fx.work, "base2", &base_files);
    let base = git_head(&fx.work);
    std::fs::remove_file(fx.work.join("x")).expect("file goes");
    std::fs::create_dir(fx.work.join("x")).expect("folder comes");
    std::fs::write(fx.work.join("x/a"), "x-dir\n").expect("dir file");
    let tip_files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "v1\n")).collect();
    git_commit(&fx.work, "tip", &tip_files);
    let tip = git_head(&fx.work);
    pin_base_tip(&fx, &base, &tip);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let diff = assigned_diff_text(&fx);
    assert!(
        diff.contains("4001 changed entries: 4001 shown as text, 0 noted"),
        "{diff}"
    );
    assert_eq!(diff.matches("diff --git a/x b/x").count(), 1, "{diff}");
    assert_eq!(diff.matches("diff --git a/x/a b/x/a").count(), 1, "{diff}");
}

fn audit_actors(fx: &Fixture, action: &str) -> Vec<String> {
    fx.ports
        .store
        .audits
        .lock()
        .expect("audits")
        .iter()
        .filter_map(|obligation| {
            let JsonValue::Object(event) =
                wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event)
            else {
                return None;
            };
            match (event.get("action"), event.get("actor")) {
                (Some(JsonValue::String(name)), Some(JsonValue::String(actor)))
                    if name == action =>
                {
                    Some(actor.clone())
                }
                _ => None,
            }
        })
        .collect()
}

/// A spent round budget refuses the assignment until the leader opens one
/// more round. The service path itself never opens one: it refuses and
/// names the same step `task show` and the owner notice name.
#[test]
fn a_spent_round_budget_opens_one_more_round_by_the_leader() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("status", s("needs_owner")),
            ("limit", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("charged", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("base_round", JsonValue::Number(JsonNumber::Unsigned(0))),
            ("owner_notice_emitted", JsonValue::Bool(true)),
        ]),
    );
    let error = assign(&fx, LEAD, "rev-x", false).expect_err("spent budget refuses");
    assert_eq!(reason(&error), "review_loop_needs_owner", "{error:?}");
    assert!(error.message.contains("wefton task return"), "{error:?}");
    assert!(error.message.contains("(4 of 3)"), "{error:?}");
    assert!(error.message.contains("wefton review assign"), "{error:?}");
    assert_eq!(field(&loop_row(&fx), "status"), s("needs_owner"));
    let opened =
        wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
            .expect("open")
            .expect("one more round");
    assert_eq!(opened.round, 4);
    assert_eq!(opened.base_limit, 3);
    assert_eq!(opened.opened, 1);
    assert_eq!(field(&loop_row(&fx), "status"), s("open"));
    assert_eq!(
        field(&loop_row(&fx), "limit"),
        JsonValue::Number(JsonNumber::Unsigned(4))
    );
    assert_eq!(
        field(&loop_row(&fx), "next_round"),
        JsonValue::Number(JsonNumber::Unsigned(4))
    );
    // The task climbs to the opened round with the loop, and the spent
    // flag clears, so the next verdict reviews round 4.
    let task = fx
        .ports
        .store
        .get("tasks", TASK)
        .expect("task read")
        .expect("task row");
    assert_eq!(
        field(&task, "reworkRound"),
        JsonValue::Number(JsonNumber::Unsigned(4))
    );
    assert_eq!(field(&task, "reworkLimitReached"), JsonValue::Bool(false));
    assert_eq!(count(&fx, "review.leader_round_opened"), 1);
    assert_eq!(
        audit_actors(&fx, "review.leader_round_opened"),
        vec![LEAD.to_string()]
    );
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned after opening");
    assert_eq!(assigned_to(&outcome), "rev-x");
}

/// A loop shut for another reason than a spent budget stays shut: the
/// leader's round is only a way on past the round limit.
#[test]
fn a_loop_shut_for_capacity_stays_shut() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("status", s("needs_owner")),
            ("limit", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("charged", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("base_round", JsonValue::Number(JsonNumber::Unsigned(0))),
        ]),
    );
    let opened =
        wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
            .expect("open");
    assert_eq!(opened, None);
    assert_eq!(field(&loop_row(&fx), "status"), s("needs_owner"));
    let error = assign(&fx, LEAD, "rev-x", false).expect_err("still refused");
    assert_eq!(reason(&error), "review_loop_needs_owner", "{error:?}");
    assert!(!error.message.contains("wefton task return"), "{error:?}");
}

/// The leader has as many extra rounds as the budget has (3 of 3,
/// then at most 3 more), counted from the loop's own rounds that the
/// leader opened in this cycle. Past that the round stays shut and
/// the refusal names what is left: drop it, or make a new task from
/// it. A new cycle — not a hand-over record alone — resets the count.
#[test]
fn break_leadwords_second_spend_opens_no_further_round() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("status", s("needs_owner")),
            ("limit", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("charged", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("base_round", JsonValue::Number(JsonNumber::Unsigned(0))),
            ("owner_notice_emitted", JsonValue::Bool(true)),
        ]),
    );
    for (round, opened) in [(4u64, 1u32), (5, 2), (6, 3)] {
        let got = wefton_review::review::loop_sync::open_leader_round(
            &fx.ports.store,
            PROJECT,
            TASK,
            LEAD,
        )
        .expect("open call")
        .expect("extra round opens");
        assert_eq!(u64::from(got.round), round);
        assert_eq!(got.base_limit, 3);
        assert_eq!(got.opened, opened);
        // The round runs and spends the budget again.
        let row = loop_row(&fx);
        fx.ports
            .store
            .update(
                "review_fix_loops",
                TASK,
                Some(row.version),
                &mut |current| {
                    current.fields.insert("status".into(), s("needs_owner"));
                    current.fields.insert(
                        "charged".into(),
                        JsonValue::Number(JsonNumber::Unsigned(round)),
                    );
                    Ok(Some(current.clone()))
                },
            )
            .expect("spend again");
    }
    // The count lives on the loop's own opened rounds: writing the
    // hand-over record alone starts no new cycle, so the cap holds
    // until a real hand-over resets it.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "handovers".into(),
                JsonValue::Array(vec![obj(vec![
                    ("fromSeat", s("worker")),
                    ("toSeat", s("worker-2")),
                ])]),
            );
            Ok(Some(row.clone()))
        })
        .expect("handover recorded");
    let shut =
        wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
            .expect("capped open call");
    assert_eq!(shut, None, "round 7 of 3 must not open: {shut:?}");
    assert_eq!(
        field(&loop_row(&fx), "leaderOpenedRounds"),
        JsonValue::Array(vec![
            JsonValue::Number(JsonNumber::Unsigned(4)),
            JsonValue::Number(JsonNumber::Unsigned(5)),
            JsonValue::Number(JsonNumber::Unsigned(6)),
        ])
    );
    // The refusal names what is left, complete: drop it, or make a new
    // task from it. Nothing waits for a person.
    let error = assign(&fx, LEAD, "rev-x", false).expect_err("capped budget refuses");
    assert_eq!(reason(&error), "review_loop_needs_owner", "{error:?}");
    assert!(error.message.contains("wefton task close"), "{error:?}");
    assert!(error.message.contains("--drop"), "{error:?}");
    assert!(error.message.contains("wefton task create"), "{error:?}");
    let create = error
        .message
        .split('`')
        .find(|part| part.starts_with("wefton task create "))
        .unwrap_or_else(|| panic!("the refusal prints the create command: {error:?}"));
    assert!(
        !create.contains("--depends-on"),
        "the new task must not wait on the exhausted one: {create}"
    );
    assert!(!error.message.contains("one more round"), "{error:?}");
}

/// The stop test at the one write. The
/// task, the loop and the record of who opened it go in ONE commit,
/// so stopping that commit writes nothing at all: the task keeps its
/// round, the loop still needs the owner, no audit names the leader.
/// The retry then opens exactly once, counted once.
#[test]
fn break_leadwords_stopped_opening_retries_exactly_once() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("status", s("needs_owner")),
            ("limit", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("charged", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("base_round", JsonValue::Number(JsonNumber::Unsigned(0))),
            ("owner_notice_emitted", JsonValue::Bool(true)),
        ]),
    );
    let task_before = task(&fx);
    fx.ports.store.fail_next_commits(1);
    let error =
        wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
            .expect_err("the stopped commit fails");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(field(&loop_row(&fx), "status"), s("needs_owner"));
    assert_eq!(
        field(&loop_row(&fx), "leaderOpenedRounds"),
        JsonValue::Null,
        "no half opening is kept"
    );
    assert_eq!(task(&fx), task_before, "the task is untouched too");
    assert_eq!(count(&fx, "review.leader_round_opened"), 0);
    let opened =
        wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
            .expect("retry opens")
            .expect("one more round");
    assert_eq!((opened.round, opened.base_limit, opened.opened), (4, 3, 1));
    assert_eq!(field(&loop_row(&fx), "status"), s("open"));
    assert_eq!(count(&fx, "review.leader_round_opened"), 1);
    assert_eq!(
        audit_actors(&fx, "review.leader_round_opened"),
        vec![LEAD.to_string()]
    );
}

/// A hand-over starts a new cycle: 3 rounds used, 3 more opened by
/// the leader, then the hand-over leaves the new seat at 0 of the
/// project's 3 with nothing opened — and the leader can open again
/// past the new budget.
#[test]
fn handover_starts_a_new_cycle_at_zero_of_the_project_limit() {
    let fx = fixture(None, &[("rev-x", "openai")]);
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            let mut fields = row.fields.clone();
            if let Some(JsonValue::Object(policy)) = fields.get_mut("policy")
                && let Some(JsonValue::Object(review)) = policy.get_mut("review")
            {
                review.insert(
                    "max_rework_rounds".into(),
                    JsonValue::Number(JsonNumber::Unsigned(3)),
                );
            }
            row.fields = fields;
            Ok(Some(row.clone()))
        })
        .expect("project limit 3");
    fx.ports.store.seed(
        "review_fix_loops",
        TASK,
        obj(vec![
            ("task_id", s(TASK)),
            ("status", s("needs_owner")),
            ("limit", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("charged", JsonValue::Number(JsonNumber::Unsigned(3))),
            ("base_round", JsonValue::Number(JsonNumber::Unsigned(0))),
            ("owner_notice_emitted", JsonValue::Bool(true)),
        ]),
    );
    // 3 rounds used, 3 more by the leader: 6 of 6, opened 4, 5, 6.
    for (round, opened) in [(4u64, 1u32), (5, 2), (6, 3)] {
        let got = wefton_review::review::loop_sync::open_leader_round(
            &fx.ports.store,
            PROJECT,
            TASK,
            LEAD,
        )
        .expect("open call")
        .expect("extra round opens");
        assert_eq!(u64::from(got.round), round);
        assert_eq!(got.base_limit, 3);
        assert_eq!(got.opened, opened);
        let row = loop_row(&fx);
        fx.ports
            .store
            .update(
                "review_fix_loops",
                TASK,
                Some(row.version),
                &mut |current| {
                    current.fields.insert("status".into(), s("needs_owner"));
                    current.fields.insert(
                        "charged".into(),
                        JsonValue::Number(JsonNumber::Unsigned(round)),
                    );
                    Ok(Some(current.clone()))
                },
            )
            .expect("spend again");
    }
    assert_eq!(
        field(&loop_row(&fx), "limit"),
        JsonValue::Number(JsonNumber::Unsigned(6))
    );
    // The hand-over moves assigned work to the new seat.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("ASSIGNED"));
            row.fields.insert("assignee".into(), s("worker"));
            Ok(Some(row.clone()))
        })
        .expect("assigned work");
    let state: Arc<dyn StatePorts> = fx.ports.clone();
    let members = BTreeMap::from([(
        PROJECT.to_string(),
        vec!["worker".to_string(), "worker-2".to_string()],
    )]);
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let lifecycle = wefton_messages::task_lifecycle::task_lifecycle(
        state,
        Arc::new(agents::FakeAgents {
            agents: BTreeMap::new(),
            leader: Some("lead".to_string()),
            members,
        }),
        Arc::new(wefton_feature_ports::compose::service_handles(&graph)),
        Arc::new(FakeClock),
    );
    let delegated =
        wefton_messages::task_lifecycle::delegate_task(&lifecycle, TASK, LEAD, "worker-2", None)
            .expect("hand over");
    assert_eq!(delegated.assignee, Some("worker-2".to_string()));
    // The new seat has 0 of 3: the limit and the opened rounds belong
    // to the cycle, and the new cycle starts at the project's limit.
    let cycle = loop_row(&fx);
    assert_eq!(
        field(&cycle, "charged"),
        JsonValue::Number(JsonNumber::Unsigned(0))
    );
    assert_eq!(
        field(&cycle, "limit"),
        JsonValue::Number(JsonNumber::Unsigned(3)),
        "the new cycle starts at 0 of the project's limit"
    );
    assert_eq!(field(&cycle, "status"), s("open"));
    assert_eq!(
        field(&cycle, "base_round"),
        JsonValue::Number(JsonNumber::Unsigned(0))
    );
    assert_eq!(
        field(&cycle, "leaderOpenedRounds"),
        JsonValue::Null,
        "nothing opened in the new cycle"
    );
    assert_eq!(
        field(&task(&fx), "reworkRound"),
        JsonValue::Number(JsonNumber::Unsigned(0))
    );
    // The new seat spends its budget, and the leader can open again.
    let row = loop_row(&fx);
    fx.ports
        .store
        .update(
            "review_fix_loops",
            TASK,
            Some(row.version),
            &mut |current| {
                current.fields.insert("status".into(), s("needs_owner"));
                current
                    .fields
                    .insert("charged".into(), JsonValue::Number(JsonNumber::Unsigned(3)));
                Ok(Some(current.clone()))
            },
        )
        .expect("the new seat spends its budget");
    let again =
        wefton_review::review::loop_sync::open_leader_round(&fx.ports.store, PROJECT, TASK, LEAD)
            .expect("open call")
            .expect("the leader can open again");
    assert_eq!((again.round, again.base_limit, again.opened), (4, 3, 1));
}

#[test]
fn author_leader_without_reviewer_hears_review_wait_once() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(Some("require"), &[]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), s("lead"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    fx.coordinator.note_seat_wait(TASK, true).unwrap();
    fx.coordinator.note_seat_wait(TASK, true).unwrap();
    assert_eq!(notices_to_lead(&fx, "review of"), 1);
}

#[test]
fn reviewer_wait_names_author_and_diversity_options_to_leader() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    wefton_review::review_assign::keep_seat_wait(&fx.coordinator, TASK, LEAD, "rev-x", None)
        .expect("waiting notice");
    assert_eq!(
        notices_to_lead(
            &fx,
            "Authors excluded from reviewing their own work: worker (openai)"
        ),
        1
    );
    assert_eq!(notices_to_lead(&fx, "change review.diversity to prefer"), 1);
}

#[test]
fn reviewer_wait_keeps_options_when_author_vendor_is_unknown() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    set_up(&fx, "openai.cli");
    let JsonValue::Object(fields) = agent_row("worker", "IDLE", "unverified.acme", "") else {
        unreachable!()
    };
    fx.ports
        .store
        .update("agents", "worker", None, &mut |row| {
            row.fields = fields.clone();
            Ok(Some(row.clone()))
        })
        .expect("worker record");
    wefton_review::review_assign::keep_seat_wait(&fx.coordinator, TASK, LEAD, "rev-x", None)
        .expect("waiting notice");
    assert_eq!(notices_to_lead(&fx, "worker (unknown)"), 1);
    assert_eq!(notices_to_lead(&fx, "let a person take the review"), 0);
    assert_eq!(notices_to_lead(&fx, "change review.diversity to prefer"), 1);
    assert_eq!(notices_to_lead(&fx, "wefton agent spawn"), 1);
}

#[test]
fn unreadable_former_author_vendor_must_not_be_ignored() {
    let fx = fixture(Some("require"), &[("rev-y", "anthropic")]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields
                .insert("heldBy".into(), JsonValue::Array(vec![s("missing-worker")]));
            Ok(Some(row.clone()))
        })
        .expect("holder history");
    assert!(assign(&fx, LEAD, "rev-y", false).is_err());
}

#[test]
fn reviewer_wait_offers_a_ready_runtime_in_the_spawn_command() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    // The worker is OpenAI, so a usable review runtime must be another vendor.
    set_up(&fx, "anthropic.cli");
    set_up(&fx, "aaa.unknown");
    wefton_review::review_assign::keep_seat_wait(&fx.coordinator, TASK, LEAD, "rev-x", None)
        .expect("waiting notice");
    assert_eq!(
        notices_to_lead(&fx, "--runtime anthropic.cli"),
        1,
        "messages: {:?}",
        fx.ports.store.list("messages", &|_| true).unwrap()
    );
    assert_eq!(notices_to_lead(&fx, "--seat"), 1);
    assert_eq!(notices_to_lead(&fx, "<runtime of another vendor>"), 0);
}

#[test]
fn reported_by_seat_cannot_review_even_with_empty_holder_list() {
    let fx = fixture(None, &[("rev-y", "anthropic"), ("rev-g", "google")]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |record| {
            record
                .fields
                .insert("heldBy".into(), JsonValue::Array(vec![]));
            record.fields.insert("reportedBy".into(), s("rev-y"));
            Ok(Some(record.clone()))
        })
        .expect("report evidence");
    let rejected = assign(&fx, HUMAN, "rev-y", true).expect_err("reporter must not review");
    assert_eq!(rejected.code, ErrorCode::Forbidden);
}

#[test]
fn author_diversity_two_former_vendors_wait_and_third_vendor_is_chosen() {
    let fx = fixture(
        Some("require"),
        &[("rev-y", "anthropic"), ("rev-x", "openai")],
    );
    for (id, vendor) in [
        ("former-anthropic", "anthropic"),
        ("former-openai", "openai"),
    ] {
        fx.ports.store.seed(
            "agents",
            id,
            agent_row("worker", "IDLE", vendor, model_of(vendor)),
        );
    }
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |record| {
            record.fields.insert(
                "heldBy".into(),
                JsonValue::Array(vec![s("former-anthropic"), s("former-openai")]),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let error = assign(&fx, LEAD, "rev-y", false).expect_err("two author vendors cannot review");
    assert_eq!(reason(&error), "review_waits_for_other_vendor");
    seat(&fx, "rev-g", "google", "IDLE");
    let outcome = assign(&fx, LEAD, "rev-g", false).expect("third vendor");
    assert_eq!(assigned_to(&outcome), "rev-g");
}

#[test]
fn unreadable_held_by_rejects_assignment_and_vendor_comparison() {
    let fx = fixture(Some("require"), &[("rev-y", "anthropic")]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |record| {
            record
                .fields
                .insert("heldBy".into(), JsonValue::Array(vec![JsonValue::Null]));
            Ok(Some(record.clone()))
        })
        .unwrap();
    assert!(assign(&fx, LEAD, "rev-y", false).is_err());
    assert!(
        wefton_review::review_assign::keep_seat_wait(&fx.coordinator, TASK, LEAD, "rev-y", None)
            .is_err()
    );
}

/// The batched round budgets answer exactly like the single reads, for
/// a screenful of tasks at once.
#[test]
fn a_round_budgets_batch_matches_the_single_reads() {
    use wefton_review::review::loop_sync;
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    let seed_loop = |task: &str, status: &str, charged: u64, limit: u64, opened: &[u64]| {
        fx.ports.store.seed(
            "review_fix_loops",
            task,
            obj(vec![
                ("task_id", s(task)),
                ("status", s(status)),
                ("limit", JsonValue::Number(JsonNumber::Unsigned(limit))),
                ("charged", JsonValue::Number(JsonNumber::Unsigned(charged))),
                ("base_round", JsonValue::Number(JsonNumber::Unsigned(0))),
                ("owner_notice_emitted", JsonValue::Bool(true)),
                (
                    "leaderOpenedRounds",
                    JsonValue::Array(
                        opened
                            .iter()
                            .map(|round| JsonValue::Number(JsonNumber::Unsigned(*round)))
                            .collect(),
                    ),
                ),
            ]),
        );
    };
    seed_loop("task_spent", "needs_owner", 3, 3, &[4]);
    seed_loop("task_exhausted", "needs_owner", 3, 3, &[4, 5]);
    seed_loop("task_open", "needs_owner", 1, 3, &[]);
    seed_loop("task_idle", "open", 3, 3, &[]);
    let budgets = loop_sync::round_budgets(
        &fx.ports.store,
        &[
            "task_spent",
            "task_exhausted",
            "task_open",
            "task_idle",
            "task_missing",
        ],
    );
    assert_eq!(budgets.len(), 2, "{budgets:?}");
    assert_eq!(
        budgets["task_spent"],
        loop_sync::RoundBudget {
            used: 3,
            limit: 3,
            extras_exhausted: false
        },
    );
    assert_eq!(
        budgets["task_exhausted"],
        loop_sync::RoundBudget {
            used: 3,
            limit: 3,
            extras_exhausted: true
        },
    );
    for task in [
        "task_spent",
        "task_exhausted",
        "task_open",
        "task_idle",
        "task_missing",
    ] {
        let single = loop_sync::spent_round_budget(&fx.ports.store, task).expect("single read");
        match (single, budgets.get(task)) {
            (None, None) => {}
            (Some((used, limit)), Some(budget)) => {
                assert_eq!((budget.used, budget.limit), (used, limit), "{task}");
                let exhausted =
                    loop_sync::leader_round_extras_exhausted(&fx.ports.store, task, limit)
                        .expect("extras read");
                assert_eq!(budget.extras_exhausted, exhausted, "{task}");
            }
            (single, batched) => {
                panic!("the batch disagrees on {task}: {single:?} vs {batched:?}")
            }
        }
    }
}

#[test]
fn onenext_review_seat_skips_signed_out_and_held_vendors() {
    use wefton_feature_ports::review::{ReviewService, ReviewStep};
    let fx = fixture(None, &[]);
    for runtime in ["anthropic.cli", "xai.grok", "meta.muse"] {
        set_up(&fx, runtime);
    }
    hold_vendor(&fx, "anthropic.cli");
    fx.ports
        .store
        .seed("fake-signed-out", "meta.muse", obj(vec![]));
    let steps = fx.coordinator.review_steps(PROJECT).unwrap();
    assert!(
        matches!(steps.get(TASK),Some(ReviewStep::Open{runtime,..}) if runtime=="xai.grok"),
        "{steps:?}"
    );
    fx.coordinator.note_seat_wait(TASK, true).unwrap();
    assert_eq!(notices_to_lead(&fx, "--runtime xai.grok --seat"), 1);
    assert_eq!(notices_to_lead(&fx, "--runtime anthropic.cli"), 0);
    seat(&fx, "rev", "xai", "BUSY");
    assert!(matches!(
        fx.coordinator.review_steps(PROJECT).unwrap().get(TASK),
        Some(ReviewStep::Wait)
    ));
    fx.ports
        .store
        .update("agents", "rev", None, &mut |row| {
            row.fields.insert("status".into(), s("IDLE"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(matches!(
        fx.coordinator.review_steps(PROJECT).unwrap().get(TASK),
        Some(ReviewStep::Assign)
    ));
}

#[test]
fn onenext_review_prefers_one_vendor_over_two_alphabetical_picks() {
    use wefton_feature_ports::review::{ReviewService, ReviewStep};
    let fx = fixture(Some("require"), &[]);
    for runtime in ["anthropic.cli", "openai.cli", "xai.grok"] {
        set_up(&fx, runtime);
    }
    fx.ports.store.seed(
        "agents",
        "other",
        agent_row("worker", "IDLE", "anthropic", "claude-opus"),
    );
    fx.ports.store.seed(
        "tasks",
        "second",
        obj(vec![
            ("projectId", s(PROJECT)),
            ("assignee", s("other")),
            ("state", s("REPORTED")),
        ]),
    );
    let steps = fx.coordinator.review_steps(PROJECT).unwrap();
    for id in [TASK, "second"] {
        assert!(
            matches!(steps.get(id),Some(ReviewStep::Open{runtime,..}) if runtime=="xai.grok"),
            "{steps:?}"
        );
        fx.coordinator.note_seat_wait(id, true).unwrap();
    }
    assert_eq!(notices_to_lead(&fx, "--runtime xai.grok --seat"), 2);
    hold_vendor(&fx, "xai.grok");
    let steps = fx.coordinator.review_steps(PROJECT).unwrap();
    for (task, want) in [(TASK, "anthropic.cli"), ("second", "openai.cli")] {
        assert!(
            matches!(steps.get(task),Some(ReviewStep::Open{runtime,..}) if runtime==want),
            "{steps:?}"
        );
    }
}

/// A multi-vendor runtime (like pi.pi) whose first catalog row has an unknown
/// maker followed by a known-vendor route must be recognized by `other_vendor`,
/// `tell_runtime_for` and `seat_command`, not only `choice_inventory`.
#[test]
fn reviewer_plan_unknown_default_applies_to_other_vendor_and_seat_notices() {
    struct PiCatalogModels;
    #[rustfmt::skip]
    impl wefton_feature_ports::models::ModelService for PiCatalogModels {
        fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> { Ok(Vec::new()) }
        fn spawn_model_policy(&self) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
            use wefton_feature_ports::models::{SpawnAssignment, SpawnCatalogEntry, SpawnModelPolicy};
            Ok(SpawnModelPolicy {
                catalog: vec![
                    SpawnCatalogEntry {
                        runtime: "pi".into(),
                        model: "fixture/m-work".into(),
                        cli_id: None,
                        efforts: Vec::new(),
                        tier: None,
                    },
                    SpawnCatalogEntry {
                        runtime: "pi".into(),
                        model: "claude-5-pi".into(),
                        cli_id: None,
                        efforts: Vec::new(),
                        tier: None,
                    },
                ],
                assignments: BTreeMap::from([(
                    "openai.cli".to_owned(),
                    BTreeMap::from([(
                        "reviewer".to_owned(),
                        SpawnAssignment {
                            model: model_of("openai").into(),
                            effort: None,
                        },
                    )]),
                )]),
            })
        }
        fn provider_identity(&self, _p: &str) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> { stub() }
        fn route(&self, _m: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> { stub() }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> { stub() }
        fn sync(&self, _r: &wefton_feature_ports::models::SyncRequest) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> { stub() }
        fn model_policy(&self, _p: Option<&str>) -> Result<JsonValue, WeftonError> { stub() }
    }

    let make_fx = |diversity: Option<&str>| -> Fixture {
        let mut fx = fixture(diversity, &[("rev-x", "openai")]);
        let state: Arc<dyn StatePorts> = fx.ports.clone();
        let copies = Arc::new(review_copies_with_git(
            state.clone(),
            PROJECT.to_string(),
            Arc::new(FakeClock),
            Arc::new(FakeGit),
        ));
        fx.coordinator = review_coordinator(
            state,
            Arc::new(agents::FakeAgents {
                agents: BTreeMap::new(),
                leader: Some("lead".to_string()),
                members: BTreeMap::new(),
            }),
            fx.messages.clone(),
            copies,
            Arc::new(PiCatalogModels),
            Arc::new(FakePlugins {
                ports: fx.ports.clone(),
            }),
            Arc::new(FakeClock),
            Arc::new(NoGit),
            Arc::new(FakeSignIn {
                ports: fx.ports.clone(),
            }),
        );
        fx
    };

    // 1. Signed-out pi.pi with an unknown catalog default and a known anthropic
    // route must be reported as signed out, not "no other vendor's runtime is set up".
    {
        let fx = make_fx(None);
        set_up(&fx, "openai.cli");
        set_up(&fx, "pi.pi");
        fx.ports.store.seed("fake-signed-out", "pi.pi", obj(vec![]));
        let error = refused_for_answer(&fx, "rev-x");
        assert!(
            !error
                .message
                .contains("no other vendor's runtime is set up"),
            "signed-out pi.pi misreported as absent: {}",
            error.message
        );
        assert!(
            error.message.contains("pi.pi") && error.message.contains("wefton login <name>"),
            "signed-out pi.pi must name runtime and login hint: {}",
            error.message
        );
    }

    // 2. When both openai and pi.pi (anthropic route) already wrote on the task,
    // other_vendor must report Covered, not "no other vendor's runtime is set up".
    {
        let fx = make_fx(None);
        set_up(&fx, "openai.cli");
        set_up(&fx, "pi.pi");
        let mut old = agent_row("worker", "IDLE", "anthropic", "claude-5-pi");
        if let JsonValue::Object(fields) = &mut old {
            fields.insert("runtimePluginId".into(), s("pi.pi"));
        }
        fx.ports.store.seed("agents", "old-pi-worker", old);
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert(
                    "handovers".into(),
                    JsonValue::Array(vec![obj(vec![
                        ("fromSeat", s("old-pi-worker")),
                        ("toSeat", s("worker")),
                    ])]),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
        let error = refused_for_answer(&fx, "rev-x");
        assert!(
            !error
                .message
                .contains("no other vendor's runtime is set up"),
            "covered pi.pi misreported as absent: {}",
            error.message
        );
        assert!(
            error.message.contains("already wrote on this task"),
            "covered pi.pi must explain both vendors wrote: {}",
            error.message
        );
    }

    // 3. Under review.diversity=prefer with a working pi.pi (anthropic route)
    // and only an openai reviewer seat, same-vendor assignment proceeds and
    // tell_additional_seat must notify the leader with `--runtime pi.pi` and
    // `--model claude-5-pi`.
    {
        let fx = make_fx(Some("prefer"));
        set_up(&fx, "openai.cli");
        set_up(&fx, "pi.pi");
        let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned same-vendor");
        assert_eq!(assigned_to(&outcome), "rev-x");
        let notices: Vec<String> = fx
            .ports
            .store
            .list("messages", &|row| {
                row.fields.get("to") == Some(&s("lead"))
                    && format!("{:?}", row.fields.get("body")).contains("To review across vendors")
            })
            .unwrap()
            .into_iter()
            .map(|row| format!("{:?}", row.fields.get("body")))
            .collect();
        assert_eq!(
            notices.len(),
            1,
            "expected cross-vendor seat notice for pi.pi, got {notices:?}"
        );
        assert!(
            notices[0].contains("--runtime pi.pi") && notices[0].contains("--model claude-5-pi"),
            "cross-vendor seat notice must pin pi.pi and its identifiable route: {}",
            notices[0]
        );
    }
}
