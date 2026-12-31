//! Project serialization, live turn grants and durable request ownership.
use super::*;
use wefton_state_ports::store::{AuditedChange, InsertRecord};
#[path = "n01_integrate_outcome.rs"]
mod outcome;
pub use outcome::{RUN_OUTCOMES, RunOutcome};
pub(super) use outcome::{Run, RunResult};
pub(in super::super) type Lock = wefton_state_ports::store::project_lock::ProjectLock;
pub(in super::super) fn lock(state: &dyn StatePorts, project: &str) -> Result<Lock, WeftonError> {
    Lock::acquire(state.project_store(project)?, project)
}
/// How long a promotion waits for the project lock. A promotion runs its Git
/// steps while it holds the lock, and on Windows each step is a separate
/// bounded process that can take seconds, so a concurrent promotion waits for
/// the holder to finish and then checks main against its own expectation.
const PROMOTE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
pub(in super::super) fn promote_lock(
    state: &dyn StatePorts,
    project: &str,
) -> Result<Lock, WeftonError> {
    Lock::acquire_within(state.project_store(project)?, project, PROMOTE_LOCK_WAIT)
}
pub(super) fn assignment(
    state: &dyn StatePorts,
    project: &str,
    actor: &str,
    req: &Request,
) -> Result<(), WeftonError> {
    let denied = || {
        refusal(
            "integrate_assignment_required",
            "A live host assignment is required.",
            "需要有效的主機指派。",
        )
    };
    let agent = actor.strip_prefix("agent:").unwrap_or(actor);
    let id = req.text("assignmentId").ok_or_else(denied)?;
    let turn = req.text("turnId").ok_or_else(denied)?;
    let generation = req.u64("generation").ok_or_else(denied)?;
    let digest = wefton_foundation::sha256_hex(
        format!("{project}:{agent}:{id}:{turn}:{generation}").as_bytes(),
    );
    let grant = state
        .project_store(project)?
        .get("integration-assignments", agent)?
        .ok_or_else(denied)?;
    if field(&grant, "grant") != Some(&digest) {
        return Err(denied());
    }
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .open(
            state
                .filesystem()
                .bound_data_root()?
                .join("projects")
                .join(project)
                .join("locks")
                .join(format!("integration-{digest}.lock")),
        )
        .map_err(|_| denied())?;
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => Ok(()),
        _ => Err(denied()),
    }
}
fn num(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}
fn text(s: &str) -> JsonValue {
    JsonValue::String(s.to_owned())
}
pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub(super) fn lease() -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    let pid = std::process::id();
    let start = wefton_process::owner_process::start_identity(pid).ok_or_else(repo_unavailable)?;
    Ok(BTreeMap::from([
        ("pid".into(), num(pid.into())),
        ("start".into(), text(&start)),
        ("heartbeat".into(), num(now())),
    ]))
}
pub(super) struct Heartbeat(
    std::sync::mpsc::Sender<()>,
    Option<std::thread::JoinHandle<()>>,
);
impl Drop for Heartbeat {
    fn drop(&mut self) {
        let _ = self.0.send(());
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}
fn pulse_path(state: &dyn StatePorts, id: &str) -> Result<std::path::PathBuf, WeftonError> {
    let digest = wefton_foundation::sha256_hex(id.as_bytes());
    Ok(state
        .filesystem()
        .bound_data_root()?
        .join("locks")
        .join(format!("gate-{digest}")))
}
pub(super) fn gate_lease(
    state: &dyn StatePorts,
    fields: &mut BTreeMap<String, JsonValue>,
) -> Result<Heartbeat, WeftonError> {
    let id = wefton_foundation::core_ids::new_id("gate")?;
    let id = wefton_foundation::core_ids::opaque_id_text(&id);
    let path = pulse_path(state, id)?;
    let file = std::fs::File::create_new(&path).map_err(|_| repo_unavailable())?;
    fields.insert("pulse".into(), text(id));
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            rx.recv_timeout(std::time::Duration::from_secs(5))
        {
            if file.set_modified(std::time::SystemTime::now()).is_err() {
                break;
            }
        }
        drop(file);
        let _ = std::fs::remove_file(path);
    });
    Ok(Heartbeat(tx, Some(handle)))
}
fn owner_alive(r: &StoredRecord) -> bool {
    u64_field(r, "pid")
        .and_then(|n| u32::try_from(n).ok())
        .and_then(wefton_process::owner_process::start_identity)
        .is_some_and(|s| field(r, "start") == Some(&s))
}
pub(super) fn live(state: &dyn StatePorts, r: &StoredRecord) -> bool {
    let Some(id) = field(r, "pulse") else {
        return false;
    };
    owner_alive(r)
        && u64_field(r, "heartbeat").is_some()
        && pulse_path(state, id)
            .ok()
            .and_then(|p| p.metadata().ok()?.modified().ok()?.elapsed().ok())
            .is_some_and(|age| age.as_secs() < 30)
}
pub(super) fn reserve(
    state: &dyn StatePorts,
    p: &str,
    actor: &str,
    r: &Request,
) -> Result<Option<(ExitCode, String)>, WeftonError> {
    if r.key.is_empty() {
        return Ok(None);
    }
    let store = state.project_store(p)?;
    let hash = payload_hash(r);
    if let Some(row) = store.get(IDEMPOTENCY, &r.key)? {
        if field(&row, "payloadHash") != Some(&hash) || field(&row, "actor") != Some(actor) {
            return Err(refusal(
                "integrate_idempotency_reuse",
                "Request key already used",
                "請求鍵已使用",
            ));
        }
        if let Some(body) = field(&row, "response") {
            let code = if row.fields.get("success") == Some(&JsonValue::Bool(true)) {
                ExitCode::Success
            } else {
                ExitCode::RuntimeFailure
            };
            return Ok(Some((code, body.into())));
        }
        // The project lock excludes a second stack operation. A gate can
        // release it only while its pulse is live. A failed SQLite commit
        // must remain resumable even in a long-running host process.
        if can_resume(state, p, r)? {
            return Ok(None);
        }
        if owner_alive(&row) {
            // "Busy" is returned only while another live process really runs
            // this key. Our own leftover lease with no durable work behind it
            // (no batch carries the key) is a failed attempt of this process,
            // not a live run: fall through and proceed as a fresh attempt.
            let mine = lease_is_mine(&row);
            let referenced = batch_references_key(state, p, &r.key)?;
            if mine && !referenced {
                // Fall through to re-lease below and run fresh.
            } else {
                return Err(refusal(
                    "integrate_request_busy",
                    "Request is running",
                    "執行中",
                ));
            }
        }
        // An interrupted request may have committed. Never repeat a side effect
        // against a newer version. Surface the durable result or recovery point.
        if let Some(batch) = wefton_review::integration_queue::active_batches(state, p)?
            .into_iter()
            .find(|b| field(b, "requestKey") == Some(&r.key))
        {
            let status = field(&batch, "state").unwrap_or("unknown");
            let reason = match status {
                "ready" => "batch_ready",
                "planned" if r.op == Operation::Plan => "batch_planned",
                "planned" => "resolution_stored",
                "resolving" => "awaiting_resolution",
                "held" => field(&batch, "holdReason").unwrap_or("batch_gate_failed"),
                "reviewing" => "resolution_review_required",
                _ => "integrate_interrupted",
            };
            let code = if matches!(
                reason,
                "batch_ready" | "batch_planned" | "resolution_stored"
            ) {
                ExitCode::Success
            } else {
                ExitCode::RuntimeFailure
            };
            let body = hold_body(
                p,
                Some(&batch.id),
                Some(batch.version),
                status,
                reason,
                "Recovered committed request",
                "已復原請求",
                "status",
                false,
                BTreeMap::new(),
            );
            finish(state, p, r, code.clone(), &body)?;
            return Ok(Some((code, body)));
        }
        let owner = lease()?;
        store.update(IDEMPOTENCY, &r.key, Some(row.version), &mut |rec| {
            rec.fields.extend(owner.clone());
            Ok(Some(rec.clone()))
        })?;
    } else if !matches!(r.op, Operation::Run | Operation::Promote) {
        store.insert(IDEMPOTENCY, &reservation(p, actor, r)?)?;
    }
    Ok(None)
}
/// True when the idempotency lease belongs to this process right now (same
/// pid and same process start identity): a live row we own ourselves.
fn lease_is_mine(row: &StoredRecord) -> bool {
    let pid = u64_field(row, "pid").and_then(|n| u32::try_from(n).ok());
    let Some(pid) = pid else {
        return false;
    };
    if pid != std::process::id() {
        return false;
    }
    let current = wefton_process::owner_process::start_identity(pid);
    match (current, field(row, "start")) {
        (Some(now), Some(then)) => now == then,
        _ => false,
    }
}

/// True when an active batch still carries this key as its run request or as
/// a publishing promotion: durable work the key's owner may still resume.
fn batch_references_key(state: &dyn StatePorts, p: &str, key: &str) -> Result<bool, WeftonError> {
    Ok(wefton_review::integration_queue::active_batches(state, p)?
        .into_iter()
        .any(|b| {
            field(&b, "requestKey") == Some(key)
                || (field(&b, "state") == Some("publishing")
                    && field(&b, "promotionKey") == Some(key))
        }))
}

/// Release a key this process owns but did not finish: delete the
/// response-less reservation in a transaction so a replay never meets a lease
/// held by a process no longer working on it.
///
/// Hands off another live process's lease, keeps rows with a stored response,
/// and keeps rows behind durable work (a batch carrying the key), which the
/// resume path needs.
pub(super) fn release_own_lease(
    state: &dyn StatePorts,
    p: &str,
    key: &str,
) -> Result<(), WeftonError> {
    if key.is_empty() {
        return Ok(());
    }
    let store = state.project_store(p)?;
    let Some(row) = store.get(IDEMPOTENCY, key)? else {
        return Ok(());
    };
    if row.fields.contains_key("response") {
        return Ok(());
    }
    if owner_alive(&row) && !lease_is_mine(&row) {
        return Ok(());
    }
    if batch_references_key(state, p, key)? {
        return Ok(());
    }
    store.commit_batch(&[AuditedChange::Delete {
        collection: IDEMPOTENCY.into(),
        id: key.to_string(),
        version: row.version,
    }])?;
    Ok(())
}

/// RAII guard for a freshly reserved idempotency lease.
///
/// Created right after `reserve()` takes this key's lease. `Drop` releases
/// the lease (re-acquiring `ProjectLock` when the gate already released it)
/// unless `disarm()` ran after a response was committed or a durable batch
/// checkpoint owns the key. An `Err` from the work never disarms: the next
/// replay must not meet a lease held by a process no longer working on it.
pub(super) struct LeaseGuard {
    state: std::sync::Arc<dyn StatePorts>,
    project: String,
    key: String,
    lock: Option<Lock>,
    disarmed: bool,
}

impl LeaseGuard {
    pub(super) fn armed(
        state: std::sync::Arc<dyn StatePorts>,
        project: &str,
        key: &str,
        lock: Option<Lock>,
    ) -> Self {
        Self {
            state,
            project: project.into(),
            key: key.into(),
            lock,
            disarmed: false,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.disarmed = true;
    }

    pub(super) fn lock_mut(&mut self) -> &mut Option<Lock> {
        &mut self.lock
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if self.disarmed || self.key.is_empty() {
            return;
        }
        // Settled rows need no release, so skip the lock dance entirely: a
        // committed response replays, and a batch carrying the key is durable
        // work its owner may still resume.
        let settled = (|| -> Option<bool> {
            let store = self.state.project_store(&self.project).ok()?;
            let row = store.get(IDEMPOTENCY, &self.key).ok()??;
            if row.fields.contains_key("response") {
                return Some(true);
            }
            batch_references_key(self.state.as_ref(), &self.project, &self.key).ok()
        })();
        if settled == Some(true) {
            return;
        }
        if self.lock.is_none() {
            let Ok(store) = self.state.project_store(&self.project) else {
                return;
            };
            self.lock = Lock::acquire(store, &self.project).ok();
        }
        if self.lock.is_some() {
            let _ = release_own_lease(self.state.as_ref(), &self.project, &self.key);
        }
    }
}

pub(super) fn can_resume(
    state: &dyn StatePorts,
    project: &str,
    request: &Request,
) -> Result<bool, WeftonError> {
    if request.op != Operation::Run {
        return Ok(false);
    }
    let store = state.project_store(project)?;
    let Some(token) = store.get(IDEMPOTENCY, &request.key)? else {
        return Ok(false);
    };
    if token.fields.contains_key("response")
        || field(&token, "payloadHash") != Some(&payload_hash(request))
    {
        return Ok(false);
    }
    let batch = resolve::load_batch(state, project, &resolve::batch_ref(request)?)?;
    Ok(field(&batch, "requestKey") == Some(&request.key)
        && field(&batch, "state")
            .is_some_and(|state_name| matches!(state_name, "stacked" | "gating"))
        && !live(state, &batch)
        && u64_field(&batch, "requestVersion") == request.u64("version"))
}

fn reservation(p: &str, actor: &str, r: &Request) -> Result<InsertRecord, WeftonError> {
    let mut fields = lease()?;
    fields.extend([
        ("projectId".into(), text(p)),
        ("actor".into(), text(actor)),
        ("payloadHash".into(), text(&payload_hash(r))),
    ]);
    Ok(InsertRecord {
        id: r.key.clone(),
        fields,
    })
}

/// A Git or gate stage must survive the process. Claim its request only
/// alongside the first guarded state transition, never on a refused CAS.
pub(super) fn checkpoint(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
    request: Option<(&Request, &str)>,
    patch: BTreeMap<String, JsonValue>,
    mut changes: Vec<wefton_state_ports::store::AuditedChange>,
) -> Result<StoredRecord, WeftonError> {
    let store = state.project_store(project)?;
    if let Some((r, actor)) = request
        && !r.key.is_empty()
        && store.get(IDEMPOTENCY, &r.key)?.is_none()
    {
        changes.push(AuditedChange::Insert {
            collection: IDEMPOTENCY.into(),
            record: reservation(project, actor, r)?,
        });
    }
    if patch.get("state") == Some(&text("superseded"))
        && let Some(change) = resolve::retire(state, project, batch)?
    {
        changes.push(change);
    }
    let mut record = batch.clone();
    record.fields.extend(patch);
    let collection = wefton_review::integration_queue::BATCHES;
    changes.push(AuditedChange::Replace {
        collection: collection.into(),
        record,
    });
    store.commit_batch(&changes)?;
    store
        .get(collection, &batch.id)?
        .ok_or_else(repo_unavailable)
}
pub(super) fn completion(
    state: &dyn StatePorts,
    p: &str,
    r: &Request,
    code: &ExitCode,
    body: &str,
) -> Result<wefton_state_ports::store::AuditedChange, WeftonError> {
    let mut record = state
        .project_store(p)?
        .get(IDEMPOTENCY, &r.key)?
        .ok_or_else(repo_unavailable)?;
    if field(&record, "payloadHash") != Some(&payload_hash(r))
        || record.fields.contains_key("response")
    {
        return Err(repo_unavailable());
    }
    record.fields.insert("response".into(), text(body));
    record.fields.insert(
        "success".into(),
        JsonValue::Bool(code == &ExitCode::Success),
    );
    Ok(wefton_state_ports::store::AuditedChange::Replace {
        collection: IDEMPOTENCY.into(),
        record,
    })
}
pub(super) fn commit_result(
    state: &dyn StatePorts,
    p: &str,
    r: &Request,
    mut changes: Vec<wefton_state_ports::store::AuditedChange>,
    result: (ExitCode, String),
) -> Result<(ExitCode, String), WeftonError> {
    changes.push(completion(state, p, r, &result.0, &result.1)?);
    state.project_store(p)?.commit_batch(&changes)?;
    Ok(result)
}
pub(super) fn finish(
    state: &dyn StatePorts,
    p: &str,
    r: &Request,
    code: ExitCode,
    body: &str,
) -> Result<(), WeftonError> {
    if r.key.is_empty() {
        return Ok(());
    }
    let store = state.project_store(p)?;
    if can_resume(state, p, r)? {
        return Ok(());
    }
    if r.op == Operation::Promote
        && wefton_review::integration_queue::active_batches(state, p)?
            .iter()
            .any(|b| {
                field(b, "state") == Some("publishing") && field(b, "promotionKey") == Some(&r.key)
            })
    {
        return Ok(());
    }
    let Some(row) = store.get(IDEMPOTENCY, &r.key)? else {
        return if matches!(r.op, Operation::Run | Operation::Promote) {
            Ok(())
        } else {
            Err(repo_unavailable())
        };
    };
    if let Some(saved) = field(&row, "response") {
        return if saved == body {
            Ok(())
        } else {
            Err(repo_unavailable())
        };
    }
    store.update(IDEMPOTENCY, &r.key, Some(row.version), &mut |rec| {
        rec.fields.insert("response".into(), text(body));
        rec.fields
            .insert("success".into(), JsonValue::Bool(code == ExitCode::Success));
        Ok(Some(rec.clone()))
    })?;
    Ok(())
}
