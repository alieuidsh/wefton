use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::redact::HeldValueRegistry;

use super::{AuditPort, AuditRecord, AuditRelayBudget, SanitizedAuditEvent};
use crate::store::{
    AdvisoryLock, StatePorts, StorePort, StoredRecord,
    reservation::{Reservation, timed_out},
};

const COLLECTION: &str = "audit-obligations";

fn error(code: ErrorCode, message: &str, reason: Option<&str>) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: reason.map_or_else(BTreeMap::new, |reason| {
            BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))])
        }),
    }
}

fn integrity() -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        "invalid audit obligation evidence",
        None,
    )
}

pub(super) fn validate_budget(budget: &AuditRelayBudget) -> Result<(), WeftonError> {
    if budget.max_clear_attempts == 0
        || budget.max_rows == 0
        || budget.max_steps == 0
        || budget.max_elapsed.is_zero()
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "invalid audit relay budget",
            Some("audit_relay_budget_invalid"),
        ));
    }
    Ok(())
}

struct Work<'a> {
    budget: &'a mut AuditRelayBudget,
    elapsed: &'a dyn Fn() -> Duration,
    // Keep selection and CAS history across barrier handoffs. A busy
    // re-read of the same obligation is not another row or CAS attempt.
    attempts: BTreeMap<String, u32>,
    deadline_failed: bool,
    retry: Reservation,
    armed_at: Option<Duration>,
}

impl Work<'_> {
    // Usage and session callers share the first wait bound. Once a clear
    // or an empty scan completes, arm the caller's own window exactly once.
    fn first_progress(&mut self) {
        if self.armed_at.is_none() {
            self.retry.start_window(self.budget.max_elapsed);
            let now = (self.elapsed)();
            self.budget.last_elapsed = now;
            self.armed_at = Some(now);
        }
    }

    fn check(&mut self, step: bool, row: bool, attempts: Option<u32>) -> Result<(), WeftonError> {
        let now = (self.elapsed)();
        self.deadline_failed |= self.retry.expired()
            || self.armed_at.is_some_and(|start| {
                now < self.budget.last_elapsed
                    || now.saturating_sub(start) >= self.budget.max_elapsed
            });
        self.budget.last_elapsed = now;
        let limit = if self.deadline_failed {
            Some("deadline")
        } else if step && self.budget.steps_used >= self.budget.max_steps {
            Some("steps")
        } else if row && self.budget.rows_used >= self.budget.max_rows {
            Some("rows")
        } else if attempts.is_some_and(|used| used >= self.budget.max_clear_attempts) {
            Some("attempts")
        } else {
            None
        };
        match limit {
            None => Ok(()),
            Some(limit) => Err(WeftonError {
                code: ErrorCode::IoError,
                message: "audit relay budget exhausted".to_string(),
                details: BTreeMap::from([
                    (
                        "reason".to_string(),
                        JsonValue::String("audit_relay_budget_exhausted".into()),
                    ),
                    ("limit".to_string(), JsonValue::String(limit.to_string())),
                    (
                        "cleared".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(u64::from(self.budget.cleared))),
                    ),
                    ("remaining".to_string(), JsonValue::Bool(true)),
                ]),
            }),
        }
    }

    fn select(&mut self, id: &str) -> Result<(), WeftonError> {
        let fresh = !self.attempts.contains_key(id);
        self.check(true, fresh, None)?;
        if fresh {
            self.attempts.insert(id.to_owned(), 0);
            self.budget.rows_used += 1;
        }
        Ok(())
    }

    fn wait(&mut self, error: WeftonError) -> Result<(), WeftonError> {
        // B has already been released. Never restart the reservation
        // deadline when drain must list and validate a manifest again.
        self.check(false, false, None)?;
        self.deadline_failed = self.retry.pause(error).is_err();
        self.check(false, false, None)
    }

    fn finish<T>(&mut self, result: Result<T, WeftonError>) -> Result<T, WeftonError> {
        let deadline = self.check(false, false, None);
        match result {
            Err(error) => Err(error),
            Ok(value) => deadline.map(|()| value),
        }
    }

    fn operation<T>(
        &mut self,
        call: impl FnOnce() -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        self.check(false, false, None)?;
        self.finish(call())
    }

    fn cleared(&mut self, rows: u32) {
        // select checks headroom before any append. A protected manifest
        // is cleared atomically and costs one step regardless of its size.
        self.first_progress();
        self.budget.steps_used += 1;
        self.budget.cleared = self.budget.cleared.saturating_add(rows);
    }
}

struct Pending {
    record: StoredRecord,
    batch_key: String,
    keys: Vec<String>,
    absent: BTreeSet<String>,
    ordinal: usize,
    after_seq: u64,
    event: SanitizedAuditEvent,
}

fn unsigned(value: Option<&JsonValue>) -> Result<u64, WeftonError> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Ok(*value),
        _ => Err(integrity()),
    }
}

fn text(value: Option<&JsonValue>) -> Result<&str, WeftonError> {
    match value {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value),
        _ => Err(integrity()),
    }
}

fn validate_sources(value: Option<&JsonValue>) -> Result<(), WeftonError> {
    let Some(JsonValue::Array(sources)) = value else {
        return Err(integrity());
    };
    // A check-only batch (a work fence with no row changes) files no sources;
    // the relay still confirms and clears its obligations.
    let mut targets = BTreeSet::new();
    for source in sources {
        let JsonValue::Object(fields) = source else {
            return Err(integrity());
        };
        let collection = text(fields.get("collection"))?;
        let id = text(fields.get("id"))?;
        let version = unsigned(fields.get("version"))?;
        if fields.len() != 4
            || !crate::store::admission::collection_valid(collection)
            || collection == COLLECTION
            || !matches!(
                (text(fields.get("operation"))?, version),
                ("insert", 1) | ("replace", 2..) | ("delete", 1..)
            )
            || !targets.insert((crate::store::admission::canonical(collection), id))
        {
            return Err(integrity());
        }
    }
    Ok(())
}

fn decode(record: StoredRecord, held: &HeldValueRegistry) -> Result<Pending, WeftonError> {
    let fields = &record.fields;
    let key = text(fields.get("key"))?;
    let batch_key = text(fields.get("batch_key"))?.to_string();
    let after_seq = unsigned(fields.get("after_seq"))?;
    let ordinal = usize::try_from(unsigned(fields.get("ordinal"))?).map_err(|_| integrity())?;
    let Some(JsonValue::Array(manifest)) = fields.get("batch_keys") else {
        return Err(integrity());
    };
    let keys = manifest
        .iter()
        .map(|value| text(Some(value)).map(str::to_string))
        .collect::<Result<Vec<_>, _>>()?;
    if fields.len() != 7
        || record.version != 1
        || record.id != key
        || after_seq == u64::MAX
        || keys.first() != Some(&batch_key)
        || keys.get(ordinal).map(String::as_str) != Some(key)
        || keys.iter().collect::<BTreeSet<_>>().len() != keys.len()
        || !keys
            .iter()
            .all(|key| crate::store::admission::valid_obligation_key(key))
    {
        return Err(integrity());
    }
    validate_sources(fields.get("sources"))?;
    let value = fields.get("event").ok_or_else(integrity)?;
    if !crate::store::admission::valid_event_value(value, key) {
        return Err(integrity());
    }
    let JsonValue::Object(event) = value else {
        return Err(integrity());
    };
    let JsonValue::String(actor) = &event["actor"] else {
        return Err(integrity());
    };
    let JsonValue::String(action) = &event["action"] else {
        return Err(integrity());
    };
    let sanitized = super::sanitize_audit_event(
        actor,
        action,
        &event["scope"],
        &event["correlationId"],
        &event["data"],
        held,
    )
    .map_err(|_| integrity())?;
    if super::sanitized_audit_event_value(&sanitized) != value {
        return Err(integrity());
    }
    Ok(Pending {
        record,
        batch_key,
        keys,
        absent: BTreeSet::new(),
        ordinal,
        after_seq,
        event: sanitized,
    })
}

fn ordered(rows: Vec<StoredRecord>, held: &HeldValueRegistry) -> Result<Vec<Pending>, WeftonError> {
    let mut pending = rows
        .into_iter()
        .map(|row| decode(row, held))
        .collect::<Result<Vec<_>, _>>()?;
    pending.sort_by(|a, b| {
        a.batch_key
            .as_bytes()
            .cmp(b.batch_key.as_bytes())
            .then(a.ordinal.cmp(&b.ordinal))
    });
    let mut ids = BTreeSet::new();
    let mut owners = BTreeMap::new();
    for (index, row) in pending.iter().enumerate() {
        if !ids.insert(row.record.id.clone()) {
            return Err(integrity());
        }
        for key in &row.keys {
            if owners
                .insert(key, &row.batch_key)
                .is_some_and(|batch| batch != &row.batch_key)
            {
                return Err(integrity());
            }
        }
        if let Some(previous) = index.checked_sub(1).map(|i| &pending[i])
            && previous.batch_key == row.batch_key
            && (previous.keys != row.keys
                || previous.after_seq != row.after_seq
                || previous.record.fields["sources"] != row.record.fields["sources"])
        {
            return Err(integrity());
        }
    }
    for row in &mut pending {
        let absent = row.keys.iter().filter(|key| !ids.contains(*key));
        row.absent.extend(absent.cloned());
    }
    Ok(pending)
}

fn record_key(record: &AuditRecord) -> Option<&str> {
    match &record.data {
        JsonValue::Object(data) => match data.get("outboxKey") {
            Some(JsonValue::String(key)) => Some(key),
            _ => None,
        },
        _ => None,
    }
}

fn event_matches(record: &AuditRecord, event: &SanitizedAuditEvent) -> bool {
    let value = JsonValue::Object(BTreeMap::from([
        ("actor".to_string(), JsonValue::String(record.actor.clone())),
        (
            "action".to_string(),
            JsonValue::String(record.action.clone()),
        ),
        ("scope".to_string(), record.scope.clone()),
        ("correlationId".to_string(), record.correlation_id.clone()),
        ("data".to_string(), record.data.clone()),
    ]));
    &value == super::sanitized_audit_event_value(event)
}

fn before_cursor() -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        "audit key precedes cursor",
        Some("audit_key_before_cursor"),
    )
}

fn validate_history(row: &Pending, records: &[AuditRecord]) -> Result<Option<u64>, WeftonError> {
    if records.last().map_or(0, |r| r.seq) < row.after_seq {
        return Err(integrity());
    }
    for (index, record) in records.iter().enumerate() {
        if record.seq == 0
            || (index > 0 && records[index - 1].seq.checked_add(1) != Some(record.seq))
        {
            return Err(integrity());
        }
    }
    let mut previous_seq = row.after_seq;
    let mut found = None;
    let mut missing = false;
    for (ordinal, key) in row.keys.iter().enumerate() {
        let matches = records
            .iter()
            .filter(|record| record_key(record) == Some(key.as_str()))
            .collect::<Vec<_>>();
        if matches.len() > 1 || (row.absent.contains(key) && matches.is_empty()) {
            return Err(integrity());
        }
        let Some(record) = matches.first() else {
            if ordinal < row.ordinal {
                return Err(integrity());
            }
            missing = true;
            continue;
        };
        if record.seq <= row.after_seq {
            return Err(before_cursor());
        }
        if missing || record.seq <= previous_seq {
            return Err(integrity());
        }
        previous_seq = record.seq;
        if ordinal == row.ordinal {
            if !event_matches(record, &row.event) {
                return Err(integrity());
            }
            found = Some(record.seq);
        }
    }
    Ok(found)
}

fn confirm(row: &Pending, audit: &dyn AuditPort, work: &mut Work<'_>) -> Result<(), WeftonError> {
    let suffix = work.operation(|| audit.read_since(row.after_seq, &mut |_| {}))?;
    let history = if row.after_seq == 0 {
        suffix.clone()
    } else {
        work.operation(|| audit.read_since(0, &mut |_| {}))?
    };
    let retained_suffix = history
        .iter()
        .filter(|r| r.seq > row.after_seq)
        .cloned()
        .collect::<Vec<_>>();
    if !retained_suffix.starts_with(&suffix)
        || retained_suffix
            .first()
            .is_some_and(|r| row.after_seq.checked_add(1) != Some(r.seq))
    {
        return Err(integrity());
    }
    let found = validate_history(row, &history)?;
    let confirmed = work.operation(|| audit.append(&row.event, &mut |_| {}))?;
    if confirmed.seq <= row.after_seq {
        return Err(before_cursor());
    }
    if !event_matches(&confirmed, &row.event)
        || found.is_some_and(|seq| seq != confirmed.seq)
        || (found.is_none() && confirmed.seq <= history.last().map_or(0, |r| r.seq))
    {
        return Err(integrity());
    }
    Ok(())
}

fn reread(
    row: &Pending,
    store: &dyn StorePort,
    work: &mut Work<'_>,
    held: &HeldValueRegistry,
    select: bool,
) -> Result<bool, WeftonError> {
    if select {
        work.select(&row.record.id)?;
    } else {
        work.check(false, false, None)?;
    }
    let result = store.get(COLLECTION, &row.record.id);
    if matches!(&result, Ok(None)) {
        work.cleared(1);
    }
    let Some(current) = work.finish(result)? else {
        return Ok(false);
    };
    let current = decode(current, held)?;
    if current.record != row.record {
        return Err(integrity());
    }
    Ok(true)
}

struct Barrier<'a> {
    store: &'a dyn StorePort,
    path: &'a Path,
    lock: Option<Box<dyn AdvisoryLock>>,
}

impl Barrier<'_> {
    fn release(&mut self) -> Result<(), WeftonError> {
        if let Some(lock) = self.lock.take() {
            lock.release()?;
        }
        Ok(())
    }
}

fn clear(
    barrier: &mut Barrier<'_>,
    row: &Pending,
    store: &dyn StorePort,
    audit: &dyn AuditPort,
    work: &mut Work<'_>,
    held: &HeldValueRegistry,
) -> Result<(), WeftonError> {
    if !reread(row, store, work, held, true)? {
        return Ok(());
    }
    let _flush = store.begin_host_work(crate::host_work::WorkKind::Flush, &row.record.id)?;
    let protected = store.protected_audit_batches();
    if protected.is_some() && !row.absent.is_empty() {
        return Err(integrity());
    }
    confirm(row, audit, work)?;
    if let Some(batches) = protected {
        // ordered() supplies the complete manifest in ordinal order. Keep
        // all source fences until the last confirmation succeeds.
        if row.ordinal + 1 == row.keys.len() {
            let size = u32::try_from(row.keys.len()).map_err(|_| integrity())?;
            work.check(false, false, Some(0))?;
            // The protected store reserves B/A/W itself. It must recheck
            // the exact manifest and durable evidence after the handoff.
            barrier.release()?;
            let result = batches.clear_confirmed(&row.keys, barrier.path, work.retry.clone());
            if result.is_ok() {
                work.cleared(size);
            }
            work.finish(result)?;
            barrier.lock = Some(work.retry.barrier(barrier.store, barrier.path)?);
        }
        return Ok(());
    }
    loop {
        let attempts = *work.attempts.get(&row.record.id).ok_or_else(integrity)?;
        work.check(false, false, Some(attempts))?;
        let result = store.delete(COLLECTION, &row.record.id, Some(row.record.version));
        if !result.as_ref().is_err_and(timed_out) {
            work.attempts.insert(row.record.id.clone(), attempts + 1);
        }
        if matches!(&result, Ok(commit) if commit.value) {
            work.cleared(1);
        }
        match work.finish(result) {
            Ok(commit) if commit.value => return Ok(()),
            Ok(_) => {}
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) => return Err(error),
        }
        if !reread(row, store, work, held, false)? {
            return Ok(());
        }
    }
}

fn drain(
    barrier: &mut Barrier<'_>,
    store: &dyn StorePort,
    audit: &dyn AuditPort,
    held: &HeldValueRegistry,
    work: &mut Work<'_>,
) -> Result<(), WeftonError> {
    // No cross-pass identity set: obligation keys are content-derived, so a
    // key cleared in one pass may legitimately reappear in a later scan as
    // new work. Reprocessing is fully accounted (fresh rows charge rows,
    // clears charge steps, conflicts charge attempts, the deadline arms
    // after the first pass), duplicates within one scan are still rejected
    // by ordered(), and confirm revalidates content before any append.
    loop {
        let rows = work.operation(|| store.list(COLLECTION, &|_| true))?;
        if rows.is_empty() {
            work.first_progress();
            return Ok(());
        }
        for row in ordered(rows, held)? {
            clear(barrier, &row, store, audit, work, held)?;
        }
    }
}

pub(crate) fn relay_with_barrier(
    state: &dyn StatePorts,
    barrier: &Path,
    project_id: Option<&str>,
    held: &HeldValueRegistry,
    budget: &mut AuditRelayBudget,
    elapsed: &dyn Fn() -> Duration,
) -> Result<(), WeftonError> {
    if !barrier.is_absolute() {
        return Err(error(
            ErrorCode::InvalidInput,
            "lock path must be absolute",
            Some("lock_path_not_absolute"),
        ));
    }
    validate_budget(budget)?;
    let mut work = Work {
        budget,
        elapsed,
        attempts: BTreeMap::new(),
        deadline_failed: false,
        retry: Reservation::new(state.store(), crate::store::DEFAULT_LOCK_TIMEOUT),
        armed_at: None,
    };
    work.check(false, false, None)?;
    let mut barrier = Barrier {
        store: state.store(),
        path: barrier,
        lock: None,
    };
    loop {
        let acquired = work.retry.barrier(barrier.store, barrier.path);
        let after = work.check(false, false, None);
        let result = acquired.and_then(|lock| {
            barrier.lock = Some(lock);
            after?;
            let store = match project_id {
                Some(id) => state.project_store(id)?,
                None => state.store(),
            };
            drain(&mut barrier, store, state.audit(), held, &mut work)
        });
        let release = barrier.release();
        match result {
            Err(error) if timed_out(&error) => {
                release?;
                work.wait(error)?;
            }
            other => return other.and(release),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod tests_manifest;
