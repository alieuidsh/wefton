use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, OwnedEntry,
};

type Result<T> = std::result::Result<T, WeftonError>;

const RECORD_CAP: usize = 64 * 1024;
const UNREADABLE_GRACE_MS: u64 = 3_000;
const TAKEOVER_ATTEMPTS: usize = 3;
const WAIT_SLICE_MS: u64 = 100;
const MAX_HEARTBEAT_FAILURES: u32 = 3;
const RECORD_MODE: u32 = 0o600;

pub fn agent_lock_heartbeat_ms() -> u64 {
    5_000
}

pub fn agent_lock_stale_ms() -> u64 {
    120_000
}

pub fn agent_lock_wait_seconds() -> u64 {
    30
}

#[derive(Clone, PartialEq, Eq)]
pub struct AgentLockRecord {
    pub agent_id: String,
    pub project_id: String,
    pub kind: String,
    pub pid: u32,
    pub token: String,
    pub started_at: std::time::SystemTime,
}

impl std::fmt::Debug for AgentLockRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentLockRecord")
            .field("agent_id", &self.agent_id)
            .field("project_id", &self.project_id)
            .field("kind", &self.kind)
            .field("pid", &self.pid)
            .field("token", &format_args!("<redacted>"))
            .field("started_at", &self.started_at)
            .finish()
    }
}

#[derive(Clone)]
pub struct AgentLocks {
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    probe: Arc<dyn wefton_execution_ports::process::LocalProbePort>,
}

pub fn agent_locks(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    probe: Arc<dyn wefton_execution_ports::process::LocalProbePort>,
) -> AgentLocks {
    AgentLocks {
        state,
        clock,
        probe,
    }
}

pub fn agent_lock_path(project_id: &str, agent_id: &str) -> PathBuf {
    PathBuf::from(format!("runner/{project_id}/locks/{agent_id}.lock"))
}

pub fn acquire_agent_lock(
    locks: &AgentLocks,
    request: &AgentLockRequest,
) -> Result<Box<dyn AgentLockHandle>> {
    check_ids(&request.project_id, &request.agent_id)?;
    let opened = open(locks)?;
    ensure_dirs(opened.boundary.as_ref(), &request.project_id)?;
    let rel = agent_lock_path(&request.project_id, &request.agent_id);
    let token = new_token()?;
    let started = locks.clock.now();
    let bytes = encode(request, &token, started, started, locks.clock.awake_beat())?;
    let mut last = None;
    for _ in 0..TAKEOVER_ATTEMPTS {
        match opened.boundary.create_file(&rel, &bytes, RECORD_MODE) {
            Ok(entry) => {
                return Ok(Box::new(Handle {
                    path: opened.root.join(&rel),
                    boundary: opened.boundary,
                    rel,
                    entry: Mutex::new(Some(entry)),
                    request: request.clone(),
                    token,
                    started,
                    clock: locks.clock.clone(),
                    lost: AtomicBool::new(false),
                    failures: AtomicU32::new(0),
                }));
            }
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) if is_unsafe(&error) => match opened.boundary.stat(&rel)? {
                Some(_) => {}
                None => return Err(error),
            },
            Err(error) => return Err(error),
        }
        let seen = match snapshot(locks, &opened, &rel) {
            Ok(Some(seen)) => seen,
            Ok(None) => continue,
            Err(error) => {
                if is_vanished_race(opened.boundary.as_ref(), &rel, &error)? {
                    continue;
                }
                return Err(error);
            }
        };
        if !judge(locks, &seen, request.stale_ms) {
            return Err(holder_conflict(&seen, request));
        }
        reap_judged(locks, &opened, &rel, &Judged::of(&seen))?;
        last = Some(seen);
    }
    Err(contended(request, last.as_ref()))
}

pub fn wait_agent_lock(
    locks: &AgentLocks,
    request: &AgentLockRequest,
    wait: Duration,
) -> Result<Box<dyn AgentLockHandle>> {
    let started = locks.clock.now();
    let mut slept = Duration::ZERO;
    loop {
        let error = match acquire_agent_lock(locks, request) {
            Ok(handle) => return Ok(handle),
            Err(error) if error.code == ErrorCode::Conflict => error,
            Err(error) => return Err(error),
        };
        if wait.is_zero() {
            return Err(error);
        }
        let elapsed = locks
            .clock
            .now()
            .duration_since(started)
            .unwrap_or_default()
            .max(slept);
        if elapsed >= wait {
            return Err(busy_after_wait(error, request, wait));
        }
        let remaining = u64::try_from((wait - elapsed).as_millis()).unwrap_or(u64::MAX);
        let slice = remaining.clamp(1, WAIT_SLICE_MS);
        locks.clock.sleep(slice);
        slept += Duration::from_millis(slice);
    }
}

pub fn is_agent_lock_stale(
    record: Option<&AgentLockRecord>,
    pid_alive: bool,
    age_ms: u64,
    stale_ms: u64,
) -> bool {
    match record {
        None => age_ms > stale_ms,
        Some(_) => !pid_alive || age_ms > stale_ms,
    }
}

pub fn reap_stale_agent_lock(locks: &AgentLocks, project_id: &str, agent_id: &str) -> Result<bool> {
    check_ids(project_id, agent_id)?;
    let opened = open(locks)?;
    if !dirs_exist(opened.boundary.as_ref(), project_id)? {
        return Ok(false);
    }
    let rel = agent_lock_path(project_id, agent_id);
    let seen = match snapshot(locks, &opened, &rel) {
        Ok(Some(seen)) => seen,
        Ok(None) => return Ok(false),
        Err(error) => {
            if is_vanished_race(opened.boundary.as_ref(), &rel, &error)? {
                return Ok(false);
            }
            return Err(error);
        }
    };
    if !judge(locks, &seen, agent_lock_stale_ms()) {
        return Ok(false);
    }
    reap_judged(locks, &opened, &rel, &Judged::of(&seen))
}

pub fn read_agent_lock(
    locks: &AgentLocks,
    project_id: &str,
    agent_id: &str,
) -> Result<Option<AgentLockRecord>> {
    check_ids(project_id, agent_id)?;
    let opened = open(locks)?;
    if !dirs_exist(opened.boundary.as_ref(), project_id)? {
        return Ok(None);
    }
    let rel = agent_lock_path(project_id, agent_id);
    match snapshot(locks, &opened, &rel)? {
        None => Ok(None),
        Some(Snapshot {
            record: Some(record),
            ..
        }) => Ok(Some(record)),
        Some(_) => Err(invalid_record()),
    }
}

struct Opened {
    root: PathBuf,
    boundary: Box<dyn FilesystemBoundary>,
}

struct Snapshot {
    identity: EntryIdentity,
    record: Option<AgentLockRecord>,
    beat: Option<(String, u64)>,
    modified: SystemTime,
}

struct Judged {
    identity: EntryIdentity,
    token: Option<String>,
    modified: SystemTime,
}

impl Judged {
    fn of(seen: &Snapshot) -> Self {
        Self {
            identity: seen.identity.clone(),
            token: seen.record.as_ref().map(|r| r.token.clone()),
            modified: seen.modified,
        }
    }
}

fn lock_error(
    code: ErrorCode,
    reason: &str,
    message: impl Into<String>,
    extra: Vec<(&str, JsonValue)>,
) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    for (key, value) in extra {
        details.insert(key.to_string(), value);
    }
    WeftonError {
        code,
        message: message.into(),
        details,
    }
}

fn invalid_record() -> WeftonError {
    lock_error(
        ErrorCode::InvalidInput,
        "agent_lock_record_invalid",
        "agent lock file is not a valid lock record",
        Vec::new(),
    )
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn millis_since_epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id != "."
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

fn check_ids(project_id: &str, agent_id: &str) -> Result<()> {
    if valid_id(project_id) && valid_id(agent_id) {
        return Ok(());
    }
    Err(lock_error(
        ErrorCode::InvalidInput,
        "agent_lock_id_invalid",
        "project and agent ids must be 1 to 200 characters of letters, digits, '.', '_' and '-', and must not be '.' or contain '..'",
        Vec::new(),
    ))
}

fn new_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| {
        lock_error(
            ErrorCode::IoError,
            "agent_lock_token_unavailable",
            "the operating system random source is unavailable",
            Vec::new(),
        )
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn encode(
    request: &AgentLockRequest,
    token: &str,
    started: SystemTime,
    now: SystemTime,
    beat: Option<(String, u64)>,
) -> Result<Vec<u8>> {
    let (boot, awake) = beat.map_or((None, None), |(boot, awake)| (Some(boot), Some(awake)));
    serde_json::to_vec(&serde_json::json!({
        "agentId": request.agent_id,
        "projectId": request.project_id,
        "kind": request.kind,
        "pid": request.pid,
        "token": token,
        "startedAt": millis_since_epoch(started),
        "heartbeatAt": millis_since_epoch(now),
        "heartbeatBoot": boot,
        "heartbeatAwakeMs": awake,
    }))
    .map_err(|_| invalid_record())
}

fn decode_beat(bytes: &[u8]) -> Option<(String, u64)> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let boot = value.get("heartbeatBoot")?.as_str()?.to_owned();
    Some((boot, value.get("heartbeatAwakeMs")?.as_u64()?))
}

fn decode(bytes: &[u8]) -> Result<AgentLockRecord> {
    if bytes.len() > RECORD_CAP {
        return Err(invalid_record());
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid_record())?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .ok_or_else(invalid_record)
    };
    let pid = value
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(invalid_record)?;
    let started = value
        .get("startedAt")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(invalid_record)?;
    Ok(AgentLockRecord {
        agent_id: text("agentId")?,
        project_id: text("projectId")?,
        kind: text("kind")?,
        pid,
        token: text("token")?,
        started_at: UNIX_EPOCH + Duration::from_millis(started),
    })
}

fn open(locks: &AgentLocks) -> Result<Opened> {
    let fs = locks.state.filesystem();
    let root = fs.bound_data_root()?;
    let pin = fs.checked_path(&root, false)?;
    let identity = pin.identity().ok_or_else(|| {
        lock_error(
            ErrorCode::Unsupported,
            "agent_lock_root_missing",
            "data root identity is unavailable",
            Vec::new(),
        )
    })?;
    let boundary = fs.acquire(&AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: identity,
    })?;
    Ok(Opened { root, boundary })
}

fn dir_chain(project_id: &str) -> [PathBuf; 3] {
    [
        PathBuf::from("runner"),
        PathBuf::from(format!("runner/{project_id}")),
        PathBuf::from(format!("runner/{project_id}/locks")),
    ]
}

fn not_a_directory() -> WeftonError {
    lock_error(
        ErrorCode::InvalidInput,
        "agent_lock_path_invalid",
        "an agent lock path entry has the wrong kind",
        Vec::new(),
    )
}

fn dirs_exist(boundary: &dyn FilesystemBoundary, project_id: &str) -> Result<bool> {
    for dir in dir_chain(project_id) {
        match boundary.stat(&dir)? {
            Some(identity) if identity.kind == EntryKind::Directory => {}
            Some(_) => return Err(not_a_directory()),
            None => return Ok(false),
        }
    }
    Ok(true)
}

fn is_unsafe(error: &WeftonError) -> bool {
    error.code == ErrorCode::Forbidden
        && error.details.get("reason") == Some(&JsonValue::String("EUNSAFE".to_string()))
}

fn is_entry_race(
    boundary: &dyn FilesystemBoundary,
    rel: &Path,
    expected: &EntryIdentity,
    error: &WeftonError,
) -> Result<bool> {
    if error.code == ErrorCode::NotFound {
        return Ok(true);
    }
    if !is_unsafe(error) {
        return Ok(false);
    }
    Ok(!matches!(boundary.stat(rel)?, Some(current) if current == *expected))
}

fn is_vanished_race(
    boundary: &dyn FilesystemBoundary,
    rel: &Path,
    error: &WeftonError,
) -> Result<bool> {
    if error.code == ErrorCode::NotFound {
        return Ok(true);
    }
    Ok(is_unsafe(error) && boundary.stat(rel)?.is_none())
}

fn ensure_dirs(boundary: &dyn FilesystemBoundary, project_id: &str) -> Result<()> {
    let mut last = None;
    for _ in 0..TAKEOVER_ATTEMPTS * 2 {
        match ensure_dirs_once(boundary, project_id) {
            Err(error) if is_unsafe(&error) => last = Some(error),
            other => return other,
        }
    }
    Err(last.unwrap_or_else(not_a_directory))
}

fn ensure_dirs_once(boundary: &dyn FilesystemBoundary, project_id: &str) -> Result<()> {
    for dir in dir_chain(project_id) {
        if boundary.stat(&dir)?.is_none() {
            match boundary.create_private_directory(&dir) {
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::Conflict => {}
                Err(error) => return Err(error),
            }
        }
        match boundary.stat(&dir)? {
            Some(identity) if identity.kind == EntryKind::Directory => {}
            _ => return Err(not_a_directory()),
        }
    }
    Ok(())
}

fn snapshot(locks: &AgentLocks, opened: &Opened, rel: &Path) -> Result<Option<Snapshot>> {
    let boundary = &opened.boundary;
    let Some(identity) = boundary.stat(rel)? else {
        return Ok(None);
    };
    if identity.kind != EntryKind::File {
        return Err(not_a_directory());
    }
    let read = boundary
        .read_bounded(rel, RECORD_CAP + 1)
        .and_then(|bytes| {
            let stat = locks
                .state
                .filesystem()
                .entry_stat(&opened.root.join(rel))?;
            Ok((bytes, stat.modified))
        });
    match read {
        Ok((bytes, modified)) => Ok(Some(Snapshot {
            identity,
            record: decode(&bytes).ok(),
            beat: decode_beat(&bytes),
            modified,
        })),
        Err(error) => match boundary.stat(rel)? {
            None => Ok(None),
            Some(current) if is_unsafe(&error) && current != identity => Ok(None),
            Some(_) => Err(error),
        },
    }
}

fn judge(locks: &AgentLocks, seen: &Snapshot, stale_ms: u64) -> bool {
    let age_ms = match (&seen.beat, locks.clock.awake_beat()) {
        // Written since this boot: the awake time since, whatever the wall
        // clock did. Written before it: that holder is gone.
        (Some((boot, awake)), Some((now_boot, now_awake))) => {
            if *boot == now_boot {
                now_awake.saturating_sub(*awake)
            } else {
                u64::MAX
            }
        }
        _ => locks
            .clock
            .now()
            .duration_since(seen.modified)
            .map(|age| u64::try_from(age.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0),
    };
    match seen.record.as_ref() {
        Some(record) => {
            let alive = record.pid == 0 || locks.probe.is_pid_alive(record.pid).unwrap_or(true);
            is_agent_lock_stale(Some(record), alive, age_ms, stale_ms)
        }
        None => age_ms > UNREADABLE_GRACE_MS && is_agent_lock_stale(None, true, age_ms, stale_ms),
    }
}

fn reap_judged(locks: &AgentLocks, opened: &Opened, rel: &Path, judged: &Judged) -> Result<bool> {
    let entry = match opened
        .boundary
        .acquire_owned(rel, &judged.identity, "agent-lock-reap")
    {
        Ok(entry) => entry,
        Err(error) => {
            if is_entry_race(opened.boundary.as_ref(), rel, &judged.identity, &error)? {
                return Ok(false);
            }
            return Err(error);
        }
    };
    let current = match snapshot(locks, opened, rel) {
        Ok(Some(current)) => current,
        Ok(None) => return Ok(false),
        Err(error) => {
            if is_entry_race(opened.boundary.as_ref(), rel, &judged.identity, &error)? {
                return Ok(false);
            }
            return Err(error);
        }
    };
    let same = current.identity == judged.identity
        && current.modified == judged.modified
        && current.record.as_ref().map(|r| r.token.as_str()) == judged.token.as_deref();
    if !same {
        return Ok(false);
    }
    match entry.remove() {
        Ok(()) => Ok(true),
        Err(error) => {
            if is_entry_race(opened.boundary.as_ref(), rel, &judged.identity, &error)? {
                Ok(false)
            } else {
                Err(error)
            }
        }
    }
}

fn owner_details(record: Option<&AgentLockRecord>) -> Vec<(&'static str, JsonValue)> {
    match record {
        Some(record) => vec![
            ("agentId", JsonValue::String(record.agent_id.clone())),
            ("ownerKind", JsonValue::String(record.kind.clone())),
            ("ownerPid", unsigned(u64::from(record.pid))),
            (
                "ownerStartedAt",
                unsigned(millis_since_epoch(record.started_at)),
            ),
        ],
        None => Vec::new(),
    }
}

fn holder_conflict(seen: &Snapshot, request: &AgentLockRequest) -> WeftonError {
    let message = match seen.record.as_ref() {
        Some(record) => format!(
            "agent {} already has a live {} session lock held by pid {}",
            request.agent_id, record.kind, record.pid
        ),
        None => format!(
            "agent {} already has a session lock whose owner is not readable yet",
            request.agent_id
        ),
    };
    lock_error(
        ErrorCode::Conflict,
        "agent_session_already_running",
        message,
        owner_details(seen.record.as_ref()),
    )
}

fn contended(request: &AgentLockRequest, last: Option<&Snapshot>) -> WeftonError {
    lock_error(
        ErrorCode::Conflict,
        "agent_lock_contended",
        format!(
            "agent {} lock changed owner while it was being taken; try again",
            request.agent_id
        ),
        owner_details(last.and_then(|seen| seen.record.as_ref())),
    )
}

fn busy_after_wait(error: WeftonError, request: &AgentLockRequest, wait: Duration) -> WeftonError {
    let mut details = error.details;
    details.insert(
        "reason".to_string(),
        JsonValue::String("lock_busy".to_string()),
    );
    let waited = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
    details.insert("waitedMs".to_string(), unsigned(waited));
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "agent {} lock is busy after waiting {waited} ms; the request stays queued",
            request.agent_id
        ),
        details,
    }
}

struct Handle {
    boundary: Box<dyn FilesystemBoundary>,
    rel: PathBuf,
    path: PathBuf,
    entry: Mutex<Option<Box<dyn OwnedEntry>>>,
    request: AgentLockRequest,
    token: String,
    started: SystemTime,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    lost: AtomicBool,
    failures: AtomicU32,
}

impl Handle {
    fn entry(&self) -> MutexGuard<'_, Option<Box<dyn OwnedEntry>>> {
        self.entry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn disk_token(&self) -> Result<Option<String>> {
        if self.boundary.stat(&self.rel)?.is_none() {
            return Ok(None);
        }
        match self.boundary.read_bounded(&self.rel, RECORD_CAP + 1) {
            Ok(bytes) => Ok(decode(&bytes).ok().map(|record| record.token)),
            Err(error) => {
                if self.boundary.stat(&self.rel)?.is_none() {
                    Ok(None)
                } else {
                    Err(error)
                }
            }
        }
    }

    fn fail(&self, error: WeftonError) -> WeftonError {
        if self.failures.fetch_add(1, Ordering::SeqCst) + 1 >= MAX_HEARTBEAT_FAILURES {
            self.lost.store(true, Ordering::SeqCst);
        }
        error
    }

    fn lost_error(&self) -> WeftonError {
        lock_error(
            ErrorCode::Conflict,
            "agent_lock_lost",
            format!(
                "the {} lock of agent {} is no longer held by this owner",
                self.request.kind, self.request.agent_id
            ),
            Vec::new(),
        )
    }

    fn release_quietly(&self) -> Result<()> {
        let Some(entry) = self.entry().take() else {
            return Ok(());
        };
        match self.disk_token()? {
            Some(token) if token == self.token => match entry.remove() {
                Ok(()) => Ok(()),
                Err(error) => match self.disk_token() {
                    Ok(Some(token)) if token == self.token => Err(error),
                    _ => Ok(()),
                },
            },
            _ => Ok(()),
        }
    }
}

impl AgentLockHandle for Handle {
    fn path(&self) -> PathBuf {
        self.path.clone()
    }

    fn token(&self) -> String {
        self.token.clone()
    }

    fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    fn is_held(&self) -> bool {
        !self.lost() && self.entry().is_some()
    }

    fn heartbeat(&self) -> Result<()> {
        if self.lost() {
            return Err(self.lost_error());
        }
        let mut guard = self.entry();
        let Some(entry) = guard.as_mut() else {
            return Err(lock_error(
                ErrorCode::Conflict,
                "agent_lock_released",
                "the lock was already released",
                Vec::new(),
            ));
        };
        match self.disk_token() {
            Ok(Some(token)) if token == self.token => {}
            Ok(_) => {
                self.lost.store(true, Ordering::SeqCst);
                return Err(self.lost_error());
            }
            Err(error) => return Err(self.fail(error)),
        }
        let bytes = encode(
            &self.request,
            &self.token,
            self.started,
            self.clock.now(),
            self.clock.awake_beat(),
        )?;
        match entry.write(&bytes, RECORD_MODE) {
            Ok(()) => {
                self.failures.store(0, Ordering::SeqCst);
                Ok(())
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    fn release(self: Box<Self>) -> Result<()> {
        self.release_quietly()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.release_quietly();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> AgentLockRecord {
        AgentLockRecord {
            agent_id: "agent_a".into(),
            project_id: "project_a".into(),
            kind: "session".into(),
            pid: 7,
            token: "secret-token-value".into(),
            started_at: UNIX_EPOCH + Duration::from_millis(1_234),
        }
    }

    #[test]
    fn stale_truth_table() {
        let r = record();
        assert!(is_agent_lock_stale(Some(&r), false, 0, 1_000));
        assert!(is_agent_lock_stale(Some(&r), true, 1_001, 1_000));
        assert!(!is_agent_lock_stale(Some(&r), true, 1_000, 1_000));
        assert!(!is_agent_lock_stale(Some(&r), true, 0, 1_000));
        assert!(is_agent_lock_stale(None, true, 1_001, 1_000));
        assert!(!is_agent_lock_stale(None, false, 1_000, 1_000));
    }

    #[test]
    fn debug_hides_the_token() {
        let shown = format!("{:?}", record());
        assert!(!shown.contains("secret-token-value"));
        assert!(shown.contains("<redacted>"));
    }

    #[test]
    fn defaults_match_the_session_host() {
        assert_eq!(agent_lock_heartbeat_ms(), 5_000);
        assert_eq!(agent_lock_stale_ms(), 120_000);
        assert_eq!(agent_lock_wait_seconds(), 30);
    }

    #[test]
    fn ids_and_path_are_checked() {
        assert!(valid_id("agent_0123.a-b"));
        for bad in ["", ".", "..", "a..b", "a/b", "a\\b", "a b", "a\0b"] {
            assert!(!valid_id(bad), "{bad:?}");
        }
        assert!(valid_id(&"a".repeat(200)));
        assert!(!valid_id(&"a".repeat(201)));
        let text = check_ids(".", "x").unwrap_err().message;
        assert!(
            text.contains("200") && text.contains("'.'") && text.contains("'..'"),
            "{text}"
        );
        assert_eq!(
            agent_lock_path("project_x", "agent_y"),
            Path::new("runner/project_x/locks/agent_y.lock")
        );
        assert_eq!(
            check_ids("p", "../x").unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn record_round_trips_and_rejects_garbage() {
        let request = AgentLockRequest {
            project_id: "project_a".into(),
            agent_id: "agent_a".into(),
            kind: "session".into(),
            pid: 7,
            heartbeat_ms: 5_000,
            stale_ms: 120_000,
        };
        let at = UNIX_EPOCH + Duration::from_millis(1_234);
        let bytes = encode(&request, "tok", at, at, None).unwrap();
        let back = decode(&bytes).unwrap();
        assert_eq!(back.agent_id, "agent_a");
        assert_eq!(back.pid, 7);
        assert_eq!(back.token, "tok");
        assert_eq!(back.started_at, at);
        for bad in [&b""[..], b"{}", b"not json", b"{\"pid\":-1}"] {
            assert_eq!(decode(bad).unwrap_err().code, ErrorCode::InvalidInput);
        }
        assert_eq!(new_token().unwrap().len(), 32);
    }
}
