use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

pub(crate) mod admission;
pub mod authority_reentry;
pub mod ledger_chain;
pub mod object_lease;
pub mod open_index;
pub mod project_lock;
pub mod reservation;
pub mod review_mode_migration;
pub mod work_claim;

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum AuditedChange {
    Insert {
        collection: String,
        record: crate::store::InsertRecord,
    },
    Replace {
        collection: String,
        record: crate::store::StoredRecord,
    },
    Delete {
        collection: String,
        id: String,
        version: u64,
    },
    Fence {
        scope_collection: String,
        scope_id: String,
        claim_collection: String,
        identity: wefton_contracts::platform_tree_records::WorkIdentity,
    },
}

/// A row a decision was made on, at the version it had; `None` was absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRow {
    pub collection: String,
    pub id: String,
    pub version: Option<u64>,
}

impl ReadRow {
    pub fn changed(&self) -> wefton_foundation::core_error::WeftonError {
        wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: format!("{}/{} changed since it was read", self.collection, self.id),
            details: Default::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuditObligation {
    pub key: String,
    pub after_seq: u64,
    pub event: crate::audit::SanitizedAuditEvent,
}

pub fn validate_audited_batch(
    changes: &[crate::store::AuditedChange],
    obligations: &[crate::store::AuditObligation],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    admission::validate_audited_batch(changes, obligations)
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredRecord {
    pub id: String,
    pub version: u64,
    pub fields: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
}

/// Consecutive review-recovery deferrals a busy database never stored:
/// the process-local count beside the stored one, so a busy database
/// can never hide a review that cannot finish. `marker` names the same
/// pending episode the stored row would carry; `lost` counts only the
/// deferrals the store lost, never ones it already counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnstoredDeferral {
    pub task_id: String,
    pub kind: String,
    pub marker: String,
    pub lost: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InsertRecord {
    pub id: String,
    pub fields: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VersionedPatch {
    pub id: String,
    pub version: u64,
    pub patch: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableCommit<T> {
    pub value: T,
}

/// Outcome of a bounded collection scan: either every matching row within
/// the budgets, or proof the scan stopped early instead of growing without
/// bound. Callers fail closed on [`Bounded::Exceeded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bounded<T> {
    Complete(T),
    Exceeded { matches_seen: usize, scanned: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockOptions {
    pub timeout: std::time::Duration,
    pub stale_after: std::time::Duration,
}

pub(crate) const DEFAULT_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

thread_local! {
    static NO_LOCK_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RECORD_RETRY_DEADLINE: std::cell::RefCell<Option<RecordRetryDeadline>> =
        const { std::cell::RefCell::new(None) };
}

pub fn without_lock_wait<T>(op: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            NO_LOCK_WAIT.with(|flag| flag.set(self.0));
        }
    }
    let _restore = Restore(NO_LOCK_WAIT.with(|flag| flag.replace(true)));
    op()
}

pub fn lock_wait_disabled() -> bool {
    NO_LOCK_WAIT.with(std::cell::Cell::get)
}

#[derive(Clone)]
struct RecordRetryDeadline {
    timer: std::sync::Arc<dyn reservation::Timer>,
    expires: Duration,
}

impl RecordRetryDeadline {
    fn remaining(&self) -> Duration {
        self.expires.saturating_sub(self.timer.elapsed())
    }
}

pub fn record_retry_timeout(timeout: Duration) -> Duration {
    RECORD_RETRY_DEADLINE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or(timeout, |deadline| timeout.min(deadline.remaining()))
    })
}

pub fn default_lock_options() -> crate::store::LockOptions {
    crate::store::LockOptions {
        timeout: record_retry_timeout(DEFAULT_LOCK_TIMEOUT),
        stale_after: std::time::Duration::from_secs(5),
    }
}

/// The kernel lock shared by a seat's turn and a manual answer close.
pub fn seat_turn_lock_path(project: &str, agent: &str) -> std::path::PathBuf {
    let id = format!("{}:{project}{agent}", project.len());
    std::path::PathBuf::from(format!(
        "locks/seat-turn-{}.lock",
        wefton_foundation::sha256_hex::sha256_hex(id.as_bytes())
    ))
}

pub trait AdvisoryLock: Sync {
    /// Only a supervisor claim may outlive the thread's acquisition scope.
    fn into_claim(
        self: Box<Self>,
    ) -> Result<Box<dyn AdvisoryLock + Send>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "claim handoff unavailable".into(),
            details: Default::default(),
        })
    }

    fn touch(&self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

/// Run a synchronous project command. The storage implementation shares one
/// snapshot, lock and commit across nested service calls on this thread.
/// `op` must do nothing outside the store before the commit: when a row it
/// only read changed meanwhile, it is run again on fresh data.
pub fn project_command<T>(
    store: &dyn StorePort,
    project: &str,
    review: bool,
    mut op: impl FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    again_on_conflict(store, |attempt| {
        let mut result = None;
        attempt.write(store.run_project_command(project, review, None, &mut || {
            result = Some(op()?);
            Ok(())
        }))?;
        Ok(result.expect("successful command completed"))
    })
}

/// Keep the writer reserved from the first read. Use this when a decision
/// depends on the absence of rows matching a predicate, including new rows
/// that would have no version to recheck at publication.
pub fn project_write<T>(
    store: &dyn StorePort,
    project: &str,
    mut op: impl FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    store.require_checkpoint_boundary()?;
    let mut result = None;
    store.run_project_write(project, &mut || {
        result = Some(op()?);
        Ok(())
    })?;
    Ok(result.expect("successful project write completed"))
}

#[derive(Default)]
pub struct WriteAttempt {
    conflict: Option<(String, String)>,
}

impl WriteAttempt {
    /// Mark a write boundary that rolls back on a compare-and-set conflict.
    /// Propagate its error immediately. Writes and callbacks after this
    /// boundary use their own recovery and cannot trigger a replay of it.
    pub fn write<T>(&mut self, result: Result<T, WeftonError>) -> Result<T, WeftonError> {
        self.conflict = result.as_ref().err().and_then(conflicting_row);
        result
    }
}

fn conflicting_row(error: &WeftonError) -> Option<(String, String)> {
    if error.code != ErrorCode::Conflict
        || !matches!(
            error.details.get("committed"),
            None | Some(JsonValue::Bool(false))
        )
    {
        return None;
    }
    let row = error
        .message
        .strip_suffix(" version mismatch")
        .or_else(|| {
            error
                .message
                .split_once(" changed while this command ran;")
                .map(|(row, _)| row)
        })
        .or_else(|| error.message.strip_suffix(" changed since it was read"))
        // A ledger-chain entry or head id is a sequence number: "already
        // exists" there is always another writer taking the number this
        // command read, never a genuine duplicate. Re-running the command
        // reads the advanced head and takes the next number. Other
        // collections keep their duplicate error, since retrying those
        // would only repeat a real exclusion.
        .or_else(|| {
            error.message.strip_suffix(" already exists").filter(|row| {
                row.split_once('/').is_some_and(|(collection, _)| {
                    collection == ledger_chain::LEDGER_CHAIN_COLLECTION
                })
            })
        })?;
    let (collection, id) = row.split_once('/')?;
    Some((collection.into(), id.into()))
}

pub fn is_record_conflict(error: &WeftonError) -> bool {
    conflicting_row(error).is_some()
}

/// Replay a failed compare-and-set from fresh reads. The retry budget begins
/// with contention so initial validation or an external check can finish.
pub fn again_on_conflict<T, E: From<WeftonError>>(
    store: &dyn StorePort,
    mut op: impl FnMut(&mut WriteAttempt) -> Result<T, E>,
) -> Result<T, E> {
    struct RestoreDeadline(Option<RecordRetryDeadline>);
    impl Drop for RestoreDeadline {
        fn drop(&mut self) {
            RECORD_RETRY_DEADLINE.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let mut deadline = RECORD_RETRY_DEADLINE.with(|slot| slot.borrow().clone());
    let _restore = RestoreDeadline(deadline.clone());
    for attempt in 0..8 {
        let mut write = WriteAttempt::default();
        let result = op(&mut write);
        let (Err(_), Some((collection, id))) = (&result, write.conflict) else {
            return result;
        };
        if attempt == 7 {
            return Err(contention(store, &collection, &id).into());
        }
        if attempt == 0 && deadline.is_none() {
            deadline = store.reservation_timer().map(|timer| RecordRetryDeadline {
                expires: timer.elapsed().saturating_add(Duration::from_secs(3)),
                timer,
            });
        }
        if let Some(deadline) = &deadline {
            let pause = Duration::from_millis(10 << attempt);
            if pause >= deadline.remaining() {
                return Err(contention(store, &collection, &id).into());
            }
            deadline.timer.sleep(pause);
            if deadline.remaining().is_zero() {
                return Err(contention(store, &collection, &id).into());
            }
            RECORD_RETRY_DEADLINE.with(|slot| *slot.borrow_mut() = Some(deadline.clone()));
        }
    }
    unreachable!("last attempt returns")
}

fn contention(store: &dyn StorePort, collection: &str, id: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::from([
        (
            "reason".into(),
            JsonValue::String("record_contention".into()),
        ),
        ("collection".into(), JsonValue::String(collection.into())),
        ("id".into(), JsonValue::String(id.into())),
        ("committed".into(), JsonValue::Bool(false)),
    ]);
    let current = match without_lock_wait(|| store.get(collection, id)) {
        Ok(Some(row)) => {
            details.insert(
                "actual".into(),
                JsonValue::Number(JsonNumber::Unsigned(row.version)),
            );
            match ["state", "status", "delivery_state"]
                .into_iter()
                .find_map(|field| row.fields.get(field))
            {
                Some(JsonValue::String(state)) => {
                    details.insert("state".into(), JsonValue::String(state.clone()));
                    format!("currently {state} at version {}", row.version)
                }
                _ => format!("currently at version {}", row.version),
            }
        }
        Ok(None) => "currently absent".into(),
        Err(_) => "current state unavailable".into(),
    };
    // A ledger chain moves under every writer of the run: when the retries
    // run out, the person reads what is true and what to do, never a row id.
    let message = if collection == ledger_chain::LEDGER_CHAIN_COLLECTION {
        "Another writer kept updating this task's review ledger; nothing was written, run the command again".to_string()
    } else {
        format!("{collection}/{id} kept changing ({current}); nothing was written")
    };
    WeftonError {
        code: ErrorCode::Conflict,
        message,
        details,
    }
}

/// The rows a review assignment rests on. Agents and runs are the runner's to
/// move.
pub const REVIEW_DECIDES: &[&str] = &["tasks", "review_fix_loops", "review-outbox"];

/// A `decides` command whose publish lost a row it read runs again on fresh
/// data, like [`project_command`]: the attempt boundary is the publish, so a
/// staged ledger-chain number that another writer took is re-read and retried
/// instead of failing raw. Use this whenever the op only stages store writes
/// and any outside-store effect is undone on abort (review copy) or found
/// again by its key (queued run, keyed notice); the op must be re-runnable.
pub fn project_command_retry_on_conflict<T>(
    store: &dyn StorePort,
    project: &str,
    review: bool,
    decides: &[&str],
    mut op: impl FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    again_on_conflict(store, |attempt| {
        attempt.write(project_command_once_no_retry(
            store, project, review, decides, &mut op,
        ))
    })
}

/// The same for a command that acts outside the store (git, files, processes)
/// and so runs once, with no second attempt on a conflicting row. Only the
/// rows it read by id in the `decides` collections must be unchanged when it
/// commits. Use this bare form only when the op stages no row another writer
/// can take (then there is no conflicting row to run again on), or when the
/// op joins an outer command and never publishes itself; otherwise use
/// [`project_command_retry_on_conflict`].
pub fn project_command_once_no_retry<T>(
    store: &dyn StorePort,
    project: &str,
    review: bool,
    decides: &[&str],
    op: impl FnOnce() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    let mut op = Some(op);
    let mut result = None;
    store.run_project_command(project, review, Some(decides), &mut || {
        result = Some(op.take().expect("command invoked once")()?);
        Ok(())
    })?;
    Ok(result.expect("successful command completed"))
}
/// Storage that protects an outbox manifest and its source index as one unit.
/// Reserve the barrier, bound audit and writer, then revalidate the entire batch.
pub trait ProtectedAuditBatches {
    /// A standalone store still protects pending batches, but only a
    /// store bound to its log can publish an event at the current head.
    fn has_bound_log(&self) -> bool;

    fn clear_confirmed(
        &self,
        keys: &[String],
        barrier: &std::path::Path,
        retry: reservation::Reservation,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

/// Reads available to a guard in the same transaction as its write.
pub trait RecordSnapshot {
    fn reminders(
        &self,
        query: crate::reminders::Query<'_>,
    ) -> Result<Vec<crate::reminders::Candidate>, wefton_foundation::core_error::WeftonError> {
        crate::reminders::find(query, |collection, predicate| {
            self.list(collection, predicate)
        })
    }

    fn get(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<StoredRecord>, wefton_foundation::core_error::WeftonError>;
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, wefton_foundation::core_error::WeftonError>;
}

#[derive(Clone, Copy)]
pub enum RecordReader<'a> {
    Store(&'a dyn StorePort),
    Snapshot(&'a dyn RecordSnapshot),
}

impl RecordReader<'_> {
    pub fn reminders(
        self,
        query: crate::reminders::Query<'_>,
    ) -> Result<Vec<crate::reminders::Candidate>, wefton_foundation::core_error::WeftonError> {
        match self {
            Self::Store(store) => store.reminders(query),
            Self::Snapshot(snapshot) => snapshot.reminders(query),
        }
    }

    pub fn get(
        self,
        collection: &str,
        id: &str,
    ) -> Result<Option<StoredRecord>, wefton_foundation::core_error::WeftonError> {
        match self {
            Self::Store(store) => store.get(collection, id),
            Self::Snapshot(snapshot) => snapshot.get(collection, id),
        }
    }

    pub fn list(
        self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, wefton_foundation::core_error::WeftonError> {
        match self {
            Self::Store(store) => store.list(collection, predicate),
            Self::Snapshot(snapshot) => snapshot.list(collection, predicate),
        }
    }
}

pub type SnapshotMutator<'a> = dyn FnMut(
        &mut StoredRecord,
        RecordReader<'_>,
    ) -> Result<Option<StoredRecord>, wefton_foundation::core_error::WeftonError>
    + 'a;

pub trait StorePort: Send + Sync {
    fn begin_host_work(
        &self,
        _kind: crate::host_work::WorkKind,
        _id: &str,
    ) -> Result<
        Option<Box<dyn crate::host_work::WorkGuard>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(None)
    }

    fn close_host_work_admission(
        &self,
        _only_if_idle: bool,
    ) -> Result<
        Option<Box<dyn crate::host_work::WorkDrain>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(None)
    }

    /// The data directory backing this store, when it has one.
    fn data_root(&self) -> Option<&std::path::Path> {
        None
    }

    /// A read-only compatibility check before starting long-lived work.
    /// Each actual write must still check the format under its write lock.
    fn verify_write_format(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }

    fn reminders(
        &self,
        query: crate::reminders::Query<'_>,
    ) -> Result<Vec<crate::reminders::Candidate>, wefton_foundation::core_error::WeftonError> {
        crate::reminders::find(query, |collection, predicate| {
            self.list(collection, predicate)
        })
    }

    /// Refuse a durable checkpoint if it would be nested in another command.
    fn require_checkpoint_boundary(
        &self,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }

    /// Schedule cleanup of a filesystem resource only after command publication.
    fn after_commit(&self, action: Box<dyn FnOnce()>) {
        action()
    }

    fn run_project_command(
        &self,
        _project: &str,
        _review: bool,
        _decides: Option<&[&str]>,
        op: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        op()
    }

    fn run_project_write(
        &self,
        project: &str,
        op: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.run_project_command(project, false, None, op)
    }

    /// Whether this thread currently stages this store's writes into a
    /// project command instead of committing them. A move that hands
    /// back the version it wrote reads the staged row in that case;
    /// on a direct store no post-commit read is safe, so it computes
    /// version + 1 instead.
    fn in_project_command(&self) -> bool {
        false
    }

    fn reservation_timer(&self) -> Option<std::sync::Arc<dyn reservation::Timer>> {
        None
    }

    fn protected_audit_batches(&self) -> Option<&dyn ProtectedAuditBatches> {
        None
    }

    /// For a step that makes many writes: the store stays open until the
    /// returned value is dropped. Every write is still on disk when its call
    /// returns; a disk store only stops paying, after each single write, for
    /// closing and reopening its journal. `None` when there is nothing to keep.
    fn hold_open(&self) -> Option<Box<dyn std::any::Any>> {
        None
    }

    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<Option<crate::store::StoredRecord>, wefton_foundation::core_error::WeftonError>;

    /// Reuse an open connection for individual reads on this thread.
    /// Each statement still sees newly committed changes.
    fn hold_read_connection(&self) -> Option<Box<dyn std::any::Any>> {
        None
    }

    fn snapshot_record(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<crate::store::StoredRecord>, wefton_foundation::core_error::WeftonError>
    {
        self.get(collection, id)
    }
    /// Read the rows for a bounded set of IDs from one collection. Missing
    /// IDs yield no row. This does not expand the collection to its archives.
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<Vec<StoredRecord>, wefton_foundation::core_error::WeftonError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.list(collection, &|row| ids.contains(row.id.as_str()))
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&crate::store::StoredRecord) -> bool,
    ) -> Result<Vec<crate::store::StoredRecord>, wefton_foundation::core_error::WeftonError>;
    /// Keyed read: the rows of one collection whose fields equal every
    /// (key, value) pair. The default scans through [`Self::list`], which
    /// fits stores that already hold decoded records; stores that decode
    /// per row override this to filter before decoding.
    fn find_by_fields(
        &self,
        collection: &str,
        fields: &[(&str, &str)],
    ) -> Result<Vec<crate::store::StoredRecord>, wefton_foundation::core_error::WeftonError> {
        self.list(collection, &|row| {
            fields.iter().all(|(key, want)| {
                matches!(row.fields.get(*key), Some(wefton_foundation::core_error::JsonValue::String(value)) if value == *want)
            })
        })
    }
    /// Open tasks held by one agent, at most `limit` rows and whether the
    /// result was cut. Persistent stores use their task state index.
    fn open_tasks_for_agent(
        &self,
        agent: &str,
        limit: usize,
    ) -> Result<(Vec<StoredRecord>, bool), wefton_foundation::core_error::WeftonError> {
        let matches = std::cell::Cell::new(0usize);
        let mut rows = self.list("tasks", &|row| {
            let matched = crate::reminders::text(&row.fields, "assignee") == Some(agent)
                && crate::reminders::task_open(&row.fields)
                && matches.get() <= limit;
            if matched {
                matches.set(matches.get().saturating_add(1));
            }
            matched
        })?;
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        let truncated = rows.len() > limit;
        rows.truncate(limit);
        Ok((rows, truncated))
    }
    /// A keyset page in ascending record ID order. The cursor is exclusive.
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<StoredRecord>, wefton_foundation::core_error::WeftonError> {
        let mut rows = self.list(collection, &|row| row.id.as_str() > after)?;
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        rows.truncate(limit);
        Ok(rows)
    }
    /// Bounded scan over one collection: decode rows in storage order,
    /// collect matches, and stop at `max_matches + 1` matches or
    /// `max_scanned` scanned rows with [`crate::store::Bounded::Exceeded`].
    /// The default body lists everything first and applies the same check,
    /// which fits stores that already hold decoded records; stores that
    /// decode per row override this to stop the scan itself early.
    fn list_bounded(
        &self,
        collection: &str,
        predicate: &dyn Fn(&crate::store::StoredRecord) -> bool,
        max_matches: usize,
        max_scanned: usize,
    ) -> Result<
        crate::store::Bounded<Vec<crate::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        let rows = self.list(collection, predicate)?;
        if rows.len() > max_matches || rows.len() > max_scanned {
            return Ok(crate::store::Bounded::Exceeded {
                matches_seen: rows.len(),
                scanned: rows.len(),
            });
        }
        Ok(crate::store::Bounded::Complete(rows))
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &crate::store::InsertRecord,
    ) -> Result<
        crate::store::DurableCommit<crate::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut crate::store::StoredRecord,
        ) -> Result<
            Option<crate::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        crate::store::DurableCommit<crate::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn update_with_snapshot(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: u64,
        _mutator: &mut SnapshotMutator<'_>,
    ) -> Result<DurableCommit<StoredRecord>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "transactional update with reads is unavailable".into(),
            details: Default::default(),
        })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[crate::store::VersionedPatch],
    ) -> Result<
        crate::store::DurableCommit<Vec<crate::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<crate::store::DurableCommit<bool>, wefton_foundation::core_error::WeftonError>;
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&crate::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError>;
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&crate::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &crate::store::StoredRecord,
        ) -> Result<
            crate::store::InsertRecord,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<crate::store::DurableCommit<Vec<String>>, wefton_foundation::core_error::WeftonError>;
    fn commit_batch(
        &self,
        _changes: &[crate::store::AuditedChange],
    ) -> Result<crate::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "batch commit is not supported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    /// [`Self::commit_batch`], refused as a conflict when a row the decision
    /// rests on is no longer as it was read. A store with transactions checks
    /// inside the one that writes; this body is for stores without them.
    fn commit_batch_reading(
        &self,
        read: &[crate::store::ReadRow],
        changes: &[crate::store::AuditedChange],
    ) -> Result<crate::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> {
        for row in read {
            let now = self.get(&row.collection, &row.id)?;
            if now.map(|now| now.version) != row.version {
                return Err(row.changed());
            }
        }
        self.commit_batch(changes)
    }
    fn commit_audited(
        &self,
        _changes: &[crate::store::AuditedChange],
        _obligations: &[crate::store::AuditObligation],
    ) -> Result<crate::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError>;

    fn commit_audited_at_head(
        &self,
        _changes: &[crate::store::AuditedChange],
        _obligations: &[crate::store::AuditObligation],
    ) -> Result<crate::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "transactional audit head unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &crate::store::LockOptions,
    ) -> Result<Box<dyn crate::store::AdvisoryLock>, wefton_foundation::core_error::WeftonError>;

    fn visit(
        &self,
        _collection: &str,
        _visitor: &mut dyn FnMut(
            &crate::store::StoredRecord,
        ) -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        visit_collection_preflight(_collection)?;
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "StorePort.visit is unsupported".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "store_visit_unsupported".to_string(),
                ),
            )]),
        })
    }

    /// Count one more consecutive deferral the database lost to a busy
    /// lock, and return the task's unstored count for this episode. A new
    /// marker starts the count over. Disk stores keep this beside the
    /// database so it stays writable while the database is busy; the
    /// default keeps nothing, for stores without a local file.
    fn note_unstored_recovery_deferral(
        &self,
        _task_id: &str,
        _kind: &str,
        _marker: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Ok(0)
    }

    /// Forget a task's unstored deferral count once the database counted
    /// again or the recovery finished.
    fn clear_unstored_recovery_deferral(
        &self,
        _task_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }

    /// Every unstored deferral count this store keeps, oldest first.
    fn unstored_recovery_deferrals(
        &self,
    ) -> Result<Vec<crate::store::UnstoredDeferral>, wefton_foundation::core_error::WeftonError>
    {
        Ok(Vec::new())
    }
}

macro_rules! queue_changes {
    ($($kind:ident => $collection:literal),+ $(,)?) => {
        enum QueueChange { $($kind),+ }

        impl QueueChange {
            fn from_collection(name: &str) -> Option<Self> {
                match name {
                    $($collection => Some(Self::$kind),)+
                    _ => None,
                }
            }

            #[cfg(test)]
            const KINDS: &[(Self, &str)] = &[$((Self::$kind, $collection)),+];
        }
    };
}

queue_changes! {
    Message => "messages",
    Dispatch => "stall-dispatches",
    Run => "runs",
    Resume => "agents",
    Alert => "runner-alerts",
    Wake => "stall-wake-obligations",
    Task => "tasks",
}

pub fn reports_queued_work(collection: &str) -> bool {
    QueueChange::from_collection(collection).is_some()
}

fn field_is(record: &crate::store::StoredRecord, key: &str, want: &str) -> bool {
    matches!(record.fields.get(key), Some(wefton_foundation::core_error::JsonValue::String(value)) if value == want)
}

fn dispatch_is_queued(record: &crate::store::StoredRecord) -> Option<bool> {
    let Some(wefton_foundation::core_error::JsonValue::String(payload)) =
        record.fields.get("payload")
    else {
        return None;
    };
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .and_then(|value| {
            let phase = value
                .get("dispatch")
                .and_then(|dispatch| dispatch.get("phase"))
                .or_else(|| value.get("phase"));
            phase
                .and_then(|phase| phase.as_str())
                .map(|phase| phase == "queued")
        })
}

fn wake_is_pending(record: &StoredRecord) -> bool {
    use wefton_contracts::stall_zero::{WakeObligationV1, WakeState};
    crate::stall_zero::decode::<WakeObligationV1>(record)
        .is_ok_and(|wake| wake.state == WakeState::Pending)
}

/// Whether replacing `old` with `new` in `collection` moves runner-visible
/// work into a queued state. This is the one function behind the store port
/// that decides; it reports a transition only, so work that was already
/// queued and is rewritten unchanged does not report again.
pub fn queued_transition(
    collection: &str,
    old: Option<&crate::store::StoredRecord>,
    new: Option<&crate::store::StoredRecord>,
) -> bool {
    let (Some(kind), Some(new)) = (QueueChange::from_collection(collection), new) else {
        return false;
    };
    match kind {
        QueueChange::Message => {
            field_is(new, "delivery_state", "QUEUED")
                && !old.is_some_and(|old| field_is(old, "delivery_state", "QUEUED"))
        }
        // An unreadable record may hide work. Wake on it and let the runner
        // inspect it; it must not suppress a later known queued transition.
        QueueChange::Dispatch => match dispatch_is_queued(new) {
            None => true,
            Some(false) => false,
            Some(true) => !old.is_some_and(|old| dispatch_is_queued(old) == Some(true)),
        },
        QueueChange::Run => {
            field_is(new, "status", "queued")
                && !old.is_some_and(|old| field_is(old, "status", "queued"))
        }
        QueueChange::Resume => {
            matches!(
                old.map(|old| old.fields.get("paused")),
                Some(Some(wefton_foundation::core_error::JsonValue::Bool(true)))
            ) && matches!(
                new.fields.get("paused"),
                Some(wefton_foundation::core_error::JsonValue::Bool(false))
            )
        }
        QueueChange::Alert => old.is_none(),
        QueueChange::Wake => wake_is_pending(new) && !old.is_some_and(wake_is_pending),
        // A new task is work for the runner (live 12-28: only a
        // message restarted it); later writes of the same task queue
        // their own messages and dispatches instead.
        QueueChange::Task => old.is_none(),
    }
}

/// The project a queued record belongs to, when the record itself names it.
pub fn record_project(record: &crate::store::StoredRecord) -> Option<String> {
    for key in ["projectId", "project_id", "project"] {
        if let Some(wefton_foundation::core_error::JsonValue::String(project)) =
            record.fields.get(key)
            && !project.is_empty()
        {
            return Some(project.clone());
        }
    }
    if let Some(wefton_foundation::core_error::JsonValue::String(payload)) =
        record.fields.get("payload")
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(payload)
    {
        let project = value
            .get("dispatch")
            .and_then(|dispatch| dispatch.get("project"))
            .or_else(|| value.get("project"));
        if let Some(project) = project.and_then(|project| project.as_str())
            && !project.is_empty()
        {
            return Some(project.to_string());
        }
    }
    None
}

/// The composition's wake note: called once per commit that queues
/// runner-visible work, with the project.
pub type WakeNote = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub trait StatePorts: Send + Sync {
    fn is_read_only(&self) -> bool {
        false
    }
    /// Register the composition's wake note: the store calls it once per
    /// commit that queues runner-visible work, with the project. Stores
    /// without a composition behind them ignore it.
    fn set_wake_note(&self, _note: Option<WakeNote>) {}
    fn store(&self) -> &dyn crate::store::StorePort;
    /// The global store, even when this view's default store is project-scoped.
    fn root_store(&self) -> &dyn crate::store::StorePort {
        self.store()
    }
    fn machine_store(&self) -> &dyn crate::store::StorePort {
        self.store()
    }
    /// Write compatibility of the stores served by a long-lived process.
    fn verify_write_format(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.store().verify_write_format()
    }
    fn audit(&self) -> &dyn crate::audit::AuditPort;
    fn filesystem(&self) -> &dyn crate::filesystem::FilesystemPort;
    fn credentials(&self) -> &dyn crate::credentials::CredentialPort;
    fn project_store(
        &self,
        project_id: &str,
    ) -> Result<&dyn crate::store::StorePort, wefton_foundation::core_error::WeftonError>;
    /// The project store opened before, without opening it again: for a
    /// long-running runner whose project was validated at its start. `None`
    /// when the project was never opened here. Unlike [`project_store`],
    /// a folder that vanished or cannot be reached does not fail here; the
    /// store operations themselves fail gracefully instead. The default
    /// answers from [`project_store`].
    fn project_store_cached(&self, project_id: &str) -> Option<&dyn crate::store::StorePort> {
        self.project_store(project_id).ok()
    }
}

fn visit_collection_preflight(
    original: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let resolved = match original {
        "guidance_versions" => "guidance-versions",
        "guidance_heads" => "guidance-heads",
        "budget_reservations" => "budget-reservations",
        "review_copy_bindings" => "review-copy-bindings",
        "review_copy_sequences" => "review-copy-sequences",
        // The fix-loop resync commits here; storage already maps it.
        "review_fix_loops" => "review-fix-loops",
        name => name,
    };
    let mut bytes = resolved.bytes();
    if bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Ok(());
    }
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: format!("invalid collection name: {original}"),
        details: std::collections::BTreeMap::new(),
    })
}

#[cfg(test)]
mod queued_work_kind_tests {
    use super::*;
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    fn record(fields: &[(&str, JsonValue)]) -> crate::store::StoredRecord {
        crate::store::StoredRecord {
            id: "r1".into(),
            version: 1,
            fields: fields
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    fn text(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    #[test]
    fn every_queued_kind_reports_its_transition() {
        for (kind, collection) in QueueChange::KINDS {
            assert!(reports_queued_work(collection));
            let (old, new) = match kind {
                QueueChange::Message => (
                    record(&[("delivery_state", text("ROUTED"))]),
                    record(&[("delivery_state", text("QUEUED"))]),
                ),
                QueueChange::Dispatch => (
                    record(&[(
                        "payload",
                        text("{\"dispatch\":{\"phase\":\"running\",\"project\":\"p\"}}"),
                    )]),
                    record(&[(
                        "payload",
                        text("{\"dispatch\":{\"phase\":\"queued\",\"project\":\"p\"}}"),
                    )]),
                ),
                QueueChange::Run => (
                    record(&[("status", text("running"))]),
                    record(&[("status", text("queued"))]),
                ),
                QueueChange::Resume => (
                    record(&[("paused", JsonValue::Bool(true))]),
                    record(&[("paused", JsonValue::Bool(false))]),
                ),
                QueueChange::Alert => (
                    record(&[("kind", text("timer"))]),
                    record(&[("kind", text("timer"))]),
                ),
                QueueChange::Task => (
                    record(&[("state", text("READY"))]),
                    record(&[("state", text("READY"))]),
                ),
                QueueChange::Wake => {
                    use wefton_contracts::stall_zero::{WakeObligationV1, WakeState};
                    let mut wake = WakeObligationV1 {
                        project: "p".into(),
                        event_id: "e".into(),
                        dispatch_id: "d".into(),
                        leader: "l".into(),
                        prompt_ref: "ref".into(),
                        deadline: 100,
                        state: WakeState::Settled,
                    };
                    let pending = |wake: &WakeObligationV1| {
                        let row = crate::stall_zero::encode("r1", wake).unwrap();
                        StoredRecord {
                            id: row.id,
                            version: 1,
                            fields: row.fields,
                        }
                    };
                    let old = pending(&wake);
                    wake.state = WakeState::Pending;
                    (old, pending(&wake))
                }
            };
            let old = (!matches!(kind, QueueChange::Alert | QueueChange::Task)).then_some(&old);
            assert!(
                queued_transition(collection, old, Some(&new)),
                "{collection} must report its queued transition"
            );
            assert!(
                !queued_transition(collection, Some(&new), Some(&new)),
                "{collection} must not report work already queued"
            );
            assert!(
                !queued_transition(collection, Some(&new), old),
                "{collection} must not report when work leaves the queue"
            );
        }
    }

    #[test]
    fn unrelated_records_do_not_report() {
        let new = record(&[("delivery_state", text("QUEUED"))]);
        assert!(!queued_transition("projects", None, Some(&new)));
        // A task's later writes are not new work by themselves.
        assert!(!queued_transition("tasks", Some(&new), Some(&new)));
        let _ = JsonNumber::Unsigned(1);
    }
}
