use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::{InstallationLease, LeasePurpose};
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

type Map = BTreeMap<String, JsonValue>;
fn failure(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "invalid native lease record".into(),
        details: Map::new(),
    }
}
fn object(value: JsonValue) -> Result<Map, WeftonError> {
    match value {
        JsonValue::Object(v) => Ok(v),
        _ => Err(failure(ErrorCode::IntegrityFailure)),
    }
}
fn string(map: &mut Map, key: &str) -> Result<String, WeftonError> {
    match map.remove(key) {
        Some(JsonValue::String(v)) => Ok(v),
        _ => Err(failure(ErrorCode::IntegrityFailure)),
    }
}
fn number(map: &mut Map, key: &str) -> Result<u64, WeftonError> {
    match map.remove(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(v))) => Ok(v),
        Some(JsonValue::Number(JsonNumber::Signed(v))) => {
            u64::try_from(v).map_err(|_| failure(ErrorCode::IntegrityFailure))
        }
        _ => Err(failure(ErrorCode::IntegrityFailure)),
    }
}
fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
fn map(fields: Vec<(&str, JsonValue)>) -> Map {
    fields.into_iter().map(|(k, v)| (k.into(), v)).collect()
}
fn empty(map: &Map) -> Result<(), WeftonError> {
    if map.is_empty() {
        Ok(())
    } else {
        Err(failure(ErrorCode::IntegrityFailure))
    }
}
#[path = "native_lease_codec.rs"]
mod native_lease_codec;
pub(crate) use native_lease_codec::{decode_group, encode_group};
#[path = "native_lease_reclaim.rs"]
mod native_lease_reclaim;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use native_lease_reclaim::reclaim_run_use_for_exclusive;
pub use native_lease_reclaim::{
    EXCLUSIVE_LOCK_WAIT, ExclusiveHold, HoldError, InstallExclusion, tidy_idle_install_leases,
};

pub trait LeaseStore: Send + Sync {
    fn read(
        &self,
        _lease_id: &str,
    ) -> Result<
        Option<wefton_contracts::platform_policy_records::InstallationLease>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn list(
        &self,
        _install_id: &str,
    ) -> Result<
        Vec<wefton_contracts::platform_policy_records::InstallationLease>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn write(
        &self,
        _lease: &wefton_contracts::platform_policy_records::InstallationLease,
        _expected_fencing_revision: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::InstallationLease,
        wefton_foundation::core_error::WeftonError,
    >;
    fn remove(
        &self,
        _lease_id: &str,
        _expected_fencing_revision: u64,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub(crate) const COLLECTION: &str = "native-leases";
pub(crate) fn group_key(runtime: &str, install: &str) -> Result<String, WeftonError> {
    if ![
        "openai.codex",
        "xai.grok",
        "cursor.cursor",
        "github.copilot",
        "meta.muse",
        "pi.pi",
        "google.agy",
    ]
    .contains(&runtime)
        && !runtime.strip_prefix("unverified.").is_some_and(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
        || install.is_empty()
    {
        return Err(failure(ErrorCode::InvalidInput));
    }
    // Retain an existing key (including its fencing revision) whenever
    // it decodes to this exact pair. Only a colliding pair needs framing.
    let legacy = format!("{runtime}--{install}");
    if components(&legacy) == Some((runtime, install)) {
        Ok(legacy)
    } else {
        Ok(format!("v2-{}-{runtime}{install}", runtime.len()))
    }
}

fn host_digest(id: &str) -> bool {
    id.strip_prefix("host-")
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}
pub(crate) fn components(key: &str) -> Option<(&str, &str)> {
    if let Some(rest) = key.strip_prefix("v2-") {
        let (len, payload) = rest.split_once('-')?;
        return payload.split_at_checked(len.parse().ok()?);
    }
    if let Some((runtime, install)) = key.rsplit_once("--")
        && runtime.starts_with("unverified.")
        && host_digest(install)
    {
        return Some((runtime, install));
    }
    key.split_once("--")
}
struct Group {
    record: wefton_state_ports::store::StoredRecord,
    high: u64,
    generation: u64,
    leases: Vec<InstallationLease>,
}
impl NativeLeaseStore {
    fn scoped_store(&self) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        match self.scope.project_id.as_deref() {
            Some(id) if !id.is_empty() => self.state.project_store(id),
            Some(_) => Err(failure(ErrorCode::InvalidInput)),
            None => Ok(self.state.store()),
        }
    }
    fn decode(
        &self,
        record: wefton_state_ports::store::StoredRecord,
    ) -> Result<Group, WeftonError> {
        let (runtime, install) =
            components(&record.id).ok_or_else(|| failure(ErrorCode::IntegrityFailure))?;
        if group_key(runtime, install).ok().as_deref() != Some(&record.id) {
            return Err(failure(ErrorCode::IntegrityFailure));
        }
        let (high, generation, leases) = decode_group(record.fields.clone())?;
        for lease in &leases {
            if group_key(&lease.runtime_id, &lease.install_id)
                .ok()
                .as_deref()
                != Some(&record.id)
                || lease.lease_id.is_empty()
            {
                return Err(failure(ErrorCode::IntegrityFailure));
            }
        }
        Ok(Group {
            record,
            high,
            generation,
            leases,
        })
    }
    fn scan(&self) -> Result<Vec<Group>, WeftonError> {
        self.scoped_store()?
            .list(COLLECTION, &|_| true)?
            .into_iter()
            .map(|r| self.decode(r))
            .collect()
    }
    fn find(&self, lease_id: &str) -> Result<Option<Group>, WeftonError> {
        if lease_id.is_empty() {
            return Err(failure(ErrorCode::InvalidInput));
        }
        let mut matches = self.scan()?.into_iter().filter(|g| {
            g.leases
                .iter()
                .any(|l| l.scope == self.scope && l.lease_id == lease_id)
        });
        let found = matches.next();
        if matches.next().is_some()
            || found.as_ref().is_some_and(|g| {
                g.leases
                    .iter()
                    .filter(|l| l.scope == self.scope && l.lease_id == lease_id)
                    .count()
                    > 1
            })
        {
            return Err(failure(ErrorCode::IntegrityFailure));
        }
        Ok(found)
    }
    fn classify(
        &self,
        key: &str,
        expected: u64,
        lease_id: Option<&str>,
        error: WeftonError,
    ) -> WeftonError {
        if error.code != ErrorCode::Conflict {
            return error;
        }
        let store = match self.scoped_store() {
            Ok(store) => store,
            Err(error) => return error,
        };
        match store.get(COLLECTION, key) {
            Ok(Some(record)) => match self.decode(record) {
                Ok(group) => {
                    let actual = match lease_id {
                        Some(id) => group
                            .leases
                            .iter()
                            .find(|l| l.scope == self.scope && l.lease_id == id)
                            .map(|l| l.fencing_revision),
                        None => Some(group.high),
                    };
                    if actual != Some(expected) {
                        failure(ErrorCode::StaleEpoch)
                    } else {
                        error
                    }
                }
                Err(e) => e,
            },
            Ok(None) => error,
            Err(e) => e,
        }
    }
    fn persist(
        &self,
        key: &str,
        previous: Option<&Group>,
        fields: Map,
        expected: u64,
        lease_id: Option<&str>,
    ) -> Result<(), WeftonError> {
        let store = self.scoped_store()?;
        let result = if let Some(group) = previous {
            store.update(COLLECTION, key, Some(group.record.version), &mut |r| {
                r.fields = fields.clone();
                Ok(Some(r.clone()))
            })
        } else {
            store.insert(
                COLLECTION,
                &wefton_state_ports::store::InsertRecord {
                    id: key.into(),
                    fields,
                },
            )
        };
        result
            .map(|_| ())
            .map_err(|e| self.classify(key, expected, lease_id, e))
    }
}
pub struct NativeLeaseStore {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    scope: PlatformScope,
}
/// The install-lease store behind run-lease grants and exclusive
/// stage/switch/cleanup holds. Exclusive writes move the install generation;
/// shared run-use writes never do.
pub fn native_lease_store(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    scope: PlatformScope,
) -> NativeLeaseStore {
    NativeLeaseStore { state, scope }
}
pub fn current_run_lease(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    scope: PlatformScope,
    lease_id: &str,
    now: std::time::SystemTime,
) -> Result<InstallationLease, WeftonError> {
    let adapter = native_lease_store(state, scope.clone());
    let found = adapter.read(lease_id)?;
    let Some(lease) = found else {
        return Err(lease_unavailable("native_run_lease_missing"));
    };
    checked_run_lease(lease, &scope, now)
}
fn lease_unavailable(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: "current run lease unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn checked_run_lease(
    lease: InstallationLease,
    scope: &PlatformScope,
    now: std::time::SystemTime,
) -> Result<InstallationLease, WeftonError> {
    checked_run_lease_inner(lease, scope, now, true)
}
/// Rows are only books on Linux: the expiry of an old row never fails a
/// grant (a free install lock reclaims it instead). Every other check stays.
fn checked_run_lease_books(
    lease: InstallationLease,
    scope: &PlatformScope,
    now: std::time::SystemTime,
) -> Result<InstallationLease, WeftonError> {
    checked_run_lease_inner(lease, scope, now, false)
}
fn checked_run_lease_inner(
    lease: InstallationLease,
    scope: &PlatformScope,
    now: std::time::SystemTime,
    check_expiry: bool,
) -> Result<InstallationLease, WeftonError> {
    if lease.scope != *scope
        || lease.purpose != LeasePurpose::RunUse
        || (check_expiry && lease.expires_at_utc <= now)
        || lease.lease_id.is_empty()
        || lease.install_id.is_empty()
        || lease.runtime_id.is_empty()
        || lease.owner_identity.is_empty()
        || lease.owner_epoch == 0
        || lease.fencing_revision == 0
    {
        return Err(lease_unavailable("native_run_lease_unconfirmed"));
    }
    Ok(lease)
}
impl LeaseStore for NativeLeaseStore {
    fn read(&self, lease_id: &str) -> Result<Option<InstallationLease>, WeftonError> {
        Ok(self.find(lease_id)?.and_then(|g| {
            g.leases
                .into_iter()
                .find(|l| l.scope == self.scope && l.lease_id == lease_id)
        }))
    }
    fn list(&self, install_id: &str) -> Result<Vec<InstallationLease>, WeftonError> {
        if install_id.is_empty() {
            return Err(failure(ErrorCode::InvalidInput));
        }
        Ok(self
            .scan()?
            .into_iter()
            .flat_map(|g| g.leases)
            .filter(|l| l.scope == self.scope && l.install_id == install_id)
            .collect())
    }
    fn write(
        &self,
        lease: &InstallationLease,
        expected: u64,
    ) -> Result<InstallationLease, WeftonError> {
        let key = group_key(&lease.runtime_id, &lease.install_id)?;
        if lease.scope != self.scope || lease.lease_id.is_empty() {
            return Err(failure(ErrorCode::InvalidInput));
        }
        encode_group(0, 0, std::slice::from_ref(lease))?;
        let previous = self
            .scoped_store()?
            .get(COLLECTION, &key)?
            .map(|r| self.decode(r))
            .transpose()?;
        let high = previous.as_ref().map_or(0, |g| g.high);
        if high != expected {
            return Err(failure(ErrorCode::StaleEpoch));
        }
        let next = high
            .checked_add(1)
            .ok_or_else(|| failure(ErrorCode::InvalidInput))?;
        // Every grant takes the next lease number; only an install change
        // (anything but shared run use) moves the install generation.
        let generation = previous.as_ref().map_or(0, |g| g.generation);
        let generation = if lease.purpose == LeasePurpose::RunUse {
            generation
        } else {
            generation
                .checked_add(1)
                .ok_or_else(|| failure(ErrorCode::InvalidInput))?
        };
        let mut leases = previous
            .as_ref()
            .map_or_else(Vec::new, |g| g.leases.clone());
        if leases.iter().any(|l| l.scope != self.scope) {
            return Err(failure(ErrorCode::IntegrityFailure));
        }
        leases.retain(|l| l.lease_id != lease.lease_id);
        let mut grant = lease.clone();
        grant.fencing_revision = next;
        leases.push(grant.clone());
        self.persist(
            &key,
            previous.as_ref(),
            encode_group(next, generation, &leases)?,
            expected,
            None,
        )?;
        Ok(grant)
    }
    fn remove(&self, lease_id: &str, expected: u64) -> Result<(), WeftonError> {
        let group = self
            .find(lease_id)?
            .ok_or_else(|| failure(ErrorCode::Unsupported))?;
        let lease = group
            .leases
            .iter()
            .find(|l| l.scope == self.scope && l.lease_id == lease_id)
            .ok_or_else(|| failure(ErrorCode::IntegrityFailure))?;
        if lease.fencing_revision != expected {
            return Err(failure(ErrorCode::StaleEpoch));
        }
        // Ending shared run use changes neither number nor generation; ending
        // any other hold marks the install as changed again.
        let generation = if lease.purpose == LeasePurpose::RunUse {
            group.generation
        } else {
            group
                .generation
                .checked_add(1)
                .ok_or_else(|| failure(ErrorCode::InvalidInput))?
        };
        let mut leases = group.leases.clone();
        leases.retain(|l| !(l.scope == self.scope && l.lease_id == lease_id));
        self.persist(
            &group.record.id,
            Some(&group),
            encode_group(group.high, generation, &leases)?,
            expected,
            Some(lease_id),
        )
    }
}

/// A live process of this user holding the install's environment SID, `Err` when unknowable.
pub type InstallHolder = std::sync::Arc<dyn Fn() -> Result<Option<u32>, WeftonError> + Send + Sync>;

fn run_lease_refusal(reason: &str, message: String, lease: &InstallationLease) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message,
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.into())),
            (
                "lease".to_string(),
                JsonValue::String(lease.lease_id.clone()),
            ),
        ]),
    }
}

/// Expired run leases proven ownerless (no live holder), or a refusal naming the holder or cause.
fn reclaimable(
    leases: &[InstallationLease],
    scope: &PlatformScope,
    now: std::time::SystemTime,
    holder: Option<&InstallHolder>,
) -> Result<Vec<InstallationLease>, WeftonError> {
    let expired: Vec<InstallationLease> = leases
        .iter()
        .filter(|lease| {
            lease.purpose == LeasePurpose::RunUse
                && lease.scope == *scope
                && lease.expires_at_utc <= now
        })
        .cloned()
        .collect();
    let Some(first) = expired.first() else {
        return Ok(expired);
    };
    match holder.map(|probe| probe()) {
        Some(Ok(None)) => Ok(expired),
        Some(Ok(Some(pid))) => {
            let mut error = run_lease_refusal(
                "run_lease_held",
                format!(
                    "a process of this install is still running (process {pid}), so the expired run lease {} cannot be proven unused; launch again after it ends / 此安裝仍有程序在執行（程序 {pid}），無法證明已過期的執行租約未被使用；請在它結束後再啟動",
                    first.lease_id
                ),
                first,
            );
            error
                .details
                .insert("pid".into(), JsonValue::String(pid.to_string()));
            Err(error)
        }
        Some(Err(cause)) => {
            let mut error = run_lease_refusal(
                "run_lease_holder_unknown",
                format!(
                    "cannot tell whether an agent still runs under the expired run lease {}: {} / 無法判斷是否仍有代理使用已過期的執行租約",
                    first.lease_id, cause.message
                ),
                first,
            );
            error
                .details
                .insert("cause_message".into(), JsonValue::String(cause.message));
            Err(error)
        }
        None => Err(run_lease_refusal(
            "run_lease_holder_unknown",
            format!(
                "cannot tell whether an agent still runs under the expired run lease {} / 無法判斷是否仍有代理使用已過期的執行租約",
                first.lease_id
            ),
            first,
        )),
    }
}

/// What one grant transaction decided on the install's lease record.
struct GrantedLease {
    lease: InstallationLease,
    fields: Map,
    reclaimed: Vec<InstallationLease>,
}

enum GrantDecision {
    Granted(Box<GrantedLease>),
    Busy { owner: String, operation: String },
    Stale,
    Unconfirmed,
}

/// A refusal aborts the grant transaction without writing: the mutator records
/// its decision and fails with this marker, which the grant recognizes after
/// the rollback. Any other error from the mutator is real and propagates.
fn decision_abort() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "grant decision aborts its transaction".into(),
        details: BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("grant_decision_abort".into()),
        )]),
    }
}

fn is_decision_abort(error: &WeftonError) -> bool {
    error.code == ErrorCode::Conflict
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "grant_decision_abort")
}

pub(crate) fn grant_for_launch(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    request: &wefton_contracts::platform_policy_records::LeaseRequest,
    commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    now: std::time::SystemTime,
    holder: Option<&InstallHolder>,
) -> Result<wefton_contracts::platform_policy_records::LeaseResult, WeftonError> {
    use wefton_contracts::platform_policy_records::{LeaseOperation, LeaseStatus};
    use wefton_contracts::platform_records::ClockEvidence;

    let lease = &request.lease;
    let work = commit.identity();
    let project = request
        .scope
        .project_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| failure(ErrorCode::InvalidInput))?;
    let prepared = request.scope.os == "windows"
        && work.mode == "one-shot"
        && work.runtime_id == "meta.muse"
        && lease.runtime_id == "meta.muse"
        && request.tree_identity_ref.is_none();
    let windows_retained = request.scope.os == "windows"
        && work.mode == "foreground"
        && work.runtime_id == "openai.codex";
    let invalid = request.operation != LeaseOperation::Acquire
        || lease.purpose != LeasePurpose::RunUse
        || (request.scope.os != "linux" && !prepared && !windows_retained)
        || lease.scope != request.scope
        || work.scope != request.scope
        || work.project_id != project
        || work.runtime_id != lease.runtime_id
        || request.interface_revision != "S15-IF-2"
        || request.schema_version != 1
        || lease.interface_revision != "S15-IF-2"
        || lease.schema_version != 1
        || work.interface_revision != "S15-IF-2"
        || work.schema_version != 1
        || [
            &request.request_id,
            &request.reason_code,
            &request.scope.user_identity,
            &request.scope.data_dir_identity,
            &lease.request_id,
            &lease.reason_code,
            &lease.lease_id,
            &lease.install_id,
            &lease.version_identity_ref,
            &lease.owner_identity,
            &lease.operation_id,
            &work.agent_id,
            &work.run_id,
            &work.attempt_id,
            &work.session_id,
        ]
        .iter()
        .any(|s| s.is_empty())
        || work.agent_id.contains('/')
        || work.run_id.contains('/')
        || request
            .work_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
        || (!prepared
            && request
                .tree_identity_ref
                .as_deref()
                .is_none_or(str::is_empty))
        || request.deadline.operation_id != lease.operation_id
        || request.deadline.remaining_ms == 0
        || request.deadline.remaining_ms == u64::MAX
        || (matches!(
            request.deadline.clock_evidence,
            ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
        ) && request
            .deadline
            .absolute_not_after_utc
            .is_some_and(|end| end <= now));
    if invalid {
        return Err(failure(ErrorCode::InvalidInput));
    }
    let key = group_key(&lease.runtime_id, &lease.install_id)?;
    encode_group(0, 0, std::slice::from_ref(lease))?;
    let result = |status, selected: Option<InstallationLease>, owner_ref, operation_ref| {
        wefton_contracts::platform_policy_records::LeaseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            lease: selected,
            owner_ref,
            operation_ref,
        }
    };
    if work.owner_epoch != lease.owner_epoch {
        return Ok(result(LeaseStatus::Stale, None, None, None));
    }

    let store = state.project_store(project)?;
    let adapter = native_lease_store(state.clone(), request.scope.clone());
    // Host installations are keyed by executable digest; probe references are
    // per-launch and cannot be compared for equality. Other installation IDs
    // and unconfirmed owners remain exclusive.
    let shared_host = host_digest(&lease.install_id);
    // The grant reads the install's lease record and writes the granted lease
    // back in one store transaction, which holds the write lock from its first
    // read: grants on the same install serialize inside the store, and each
    // takes the next lease number from fresh data. The plan's fencing number,
    // if any, is ignored; what the grant compares is the install generation.
    let decision = std::cell::RefCell::new(None);
    let decide = |row: &mut wefton_state_ports::store::StoredRecord| -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        let group = adapter.decode(row.clone())?;
        for other in &group.leases {
            if other.scope.project_id.as_deref() != Some(project)
                && other.purpose == LeasePurpose::RunUse
            {
                return Err(WeftonError {
                    code: ErrorCode::Forbidden,
                    message: "native install is leased by another project".into(),
                    details: Map::new(),
                });
            }
            if other.scope != request.scope {
                return Err(failure(ErrorCode::IntegrityFailure));
            }
            if matches!(
                other.purpose,
                LeasePurpose::Stage | LeasePurpose::Switch | LeasePurpose::Cleanup
            ) || other.lease_id == lease.lease_id
            {
                *decision.borrow_mut() = Some(GrantDecision::Busy {
                    owner: other.owner_identity.clone(),
                    operation: other.operation_id.clone(),
                });
                return Err(decision_abort());
            }
        }
        // A neighbour's run lease moves neither the install id nor its
        // generation, so it never refuses this grant. Anything else that
        // moved the generation (staged, switched, replaced, cleaned up) does.
        let changed = match request.expected_install_generation {
            None => group.generation != 0,
            Some(planned) => planned != group.generation,
        };
        if changed {
            *decision.borrow_mut() = Some(GrantDecision::Stale);
            return Err(decision_abort());
        }
        let reclaimed = if windows_retained && shared_host {
            reclaimable(&group.leases, &request.scope, now, holder)?
        } else {
            Vec::new()
        };
        let kept: Vec<InstallationLease> = group
            .leases
            .iter()
            .filter(|other| !reclaimed.contains(other))
            .cloned()
            .collect();
        // On Linux an old row never fails a grant: rows are only books, and
        // the install lock (not the expiry) says whether a turn still runs.
        let linux_books = request.scope.os == "linux";
        if kept.iter().any(|other| {
            !shared_host
                || other.version_identity_ref.is_empty()
                || (if linux_books {
                    checked_run_lease_books(other.clone(), &request.scope, now).is_err()
                } else {
                    checked_run_lease(other.clone(), &request.scope, now).is_err()
                })
        }) {
            *decision.borrow_mut() = Some(GrantDecision::Unconfirmed);
            return Err(decision_abort());
        }
        let next = group
            .high
            .checked_add(1)
            .ok_or_else(|| failure(ErrorCode::InvalidInput))?;
        let mut granted = lease.clone();
        granted.fencing_revision = next;
        let mut after = kept;
        after.push(granted.clone());
        let fields = encode_group(next, group.generation, &after)?;
        row.fields = fields.clone();
        *decision.borrow_mut() = Some(GrantDecision::Granted(Box::new(GrantedLease {
            lease: granted,
            fields,
            reclaimed,
        })));
        Ok(Some(row.clone()))
    };
    let mut decide = decide;
    let refused = |decision: GrantDecision| match decision {
        GrantDecision::Busy { owner, operation } => Ok(result(
            LeaseStatus::Busy,
            None,
            Some(owner),
            Some(operation),
        )),
        GrantDecision::Stale => Ok(result(LeaseStatus::Stale, None, None, None)),
        GrantDecision::Unconfirmed => Ok(result(LeaseStatus::Unconfirmed, None, None, None)),
        GrantDecision::Granted(_) => Err(failure(ErrorCode::IntegrityFailure)),
    };
    let take_decision = || {
        decision
            .borrow_mut()
            .take()
            .ok_or_else(|| failure(ErrorCode::IntegrityFailure))
    };
    let version = match store.update(COLLECTION, &key, None, &mut decide) {
        Ok(done) => done.value.version,
        Err(error) if is_decision_abort(&error) => {
            return refused(take_decision()?);
        }
        Err(error) if error.code == ErrorCode::NotFound => {
            // No lease record for this install. A plan that saw one means the
            // install was removed between plan and grant; a plan that saw none
            // is the first grant on this install.
            if request.expected_install_generation.is_some() {
                return Ok(result(LeaseStatus::Stale, None, None, None));
            }
            let mut granted = lease.clone();
            granted.fencing_revision = 1;
            let fields = encode_group(1, 0, std::slice::from_ref(&granted))?;
            let record = wefton_state_ports::store::InsertRecord {
                id: key.clone(),
                fields: fields.clone(),
            };
            match store.insert(COLLECTION, &record) {
                Ok(done) => {
                    *decision.borrow_mut() = Some(GrantDecision::Granted(Box::new(GrantedLease {
                        lease: granted,
                        fields,
                        reclaimed: Vec::new(),
                    })));
                    done.value.version
                }
                Err(error) if error.code == ErrorCode::Conflict => {
                    // A neighbour created the install's record first; shared
                    // use joins it. The decision runs again on the fresh row.
                    match store.update(COLLECTION, &key, None, &mut decide) {
                        Ok(done) => done.value.version,
                        Err(error) if is_decision_abort(&error) => {
                            return refused(take_decision()?);
                        }
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    let GrantDecision::Granted(granted) = take_decision()? else {
        return Err(failure(ErrorCode::IntegrityFailure));
    };
    let GrantedLease {
        lease: granted,
        fields,
        reclaimed,
    } = *granted;
    let committed = if reclaimed.is_empty() {
        commit.commit_run_use(&key, Some(version), &fields)
    } else {
        commit.commit_run_use_reclaiming(&key, Some(version), &fields, &reclaimed)
    };
    if let Err(error) = committed {
        // The launch fence failed after the lease landed: take the grant back
        // so a failed launch leaves no lease behind. Best effort only: the
        // caller already has its error.
        let _ = store.update(COLLECTION, &key, None, &mut |row| {
            let (high, generation, leases) = decode_group(row.fields.clone())?;
            let mut kept: Vec<InstallationLease> = leases
                .into_iter()
                .filter(|other| other.lease_id != granted.lease_id)
                .collect();
            // The audit of a reclaimed lease was not filed: it comes back.
            if !matches!(error.details.get("committed"), Some(JsonValue::Bool(true))) {
                kept.extend(reclaimed.iter().cloned());
            }
            row.fields = encode_group(high, generation, &kept)?;
            Ok(Some(row.clone()))
        });
        return Err(error);
    }
    Ok(result(LeaseStatus::Granted, Some(granted), None, None))
}

pub fn local_lease_bound_ms() -> u64 {
    2_000
}

pub fn fence_matches(
    lease: &wefton_contracts::platform_policy_records::InstallationLease,
    expected_fencing_revision: u64,
) -> bool {
    lease.fencing_revision == expected_fencing_revision
}

pub fn lease(
    _store: &dyn crate::native_lease::LeaseStore,
    lifecycle: &dyn wefton_feature_ports::lifecycle::LifecycleService,
    request: &wefton_contracts::platform_policy_records::LeaseRequest,
    now: std::time::SystemTime,
) -> Result<
    wefton_contracts::platform_policy_records::LeaseResult,
    wefton_foundation::core_error::WeftonError,
> {
    let _constructor = native_lease_store;

    use wefton_contracts::platform_records::ClockEvidence;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};

    let deadline = &request.deadline;
    if deadline.remaining_ms == 0
        || deadline.remaining_ms == u64::MAX
        || (matches!(
            deadline.clock_evidence,
            ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
        ) && deadline
            .absolute_not_after_utc
            .is_some_and(|end| end <= now))
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "lease deadline is expired or out of range".into(),
            details: Default::default(),
        });
    }
    let mut budget = deadline.remaining_ms.min(local_lease_bound_ms());
    if matches!(
        deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) && let Some(end) = deadline.absolute_not_after_utc
    {
        let millis = end
            .duration_since(now)
            .map_err(|_| WeftonError {
                code: ErrorCode::InvalidInput,
                message: "lease deadline is expired or out of range".into(),
                details: Default::default(),
            })?
            .as_millis();
        budget = budget.min(u64::try_from(millis).unwrap_or(u64::MAX));
    }
    if budget == 0 {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "lease deadline is expired or out of range".into(),
            details: Default::default(),
        });
    }
    if matches!(request.scope.os.as_str(), "linux" | "windows")
        && request.operation == wefton_contracts::platform_policy_records::LeaseOperation::Acquire
        && request.lease.purpose == LeasePurpose::RunUse
    {
        if request
            .work_identity_ref
            .as_deref()
            .is_none_or(str::is_empty)
            || request
                .tree_identity_ref
                .as_deref()
                .is_none_or(str::is_empty)
        {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "launch lease handoff is invalid".into(),
                details: Default::default(),
            });
        }
        return Ok(wefton_contracts::platform_policy_records::LeaseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: wefton_contracts::platform_policy_records::LeaseStatus::Unconfirmed,
            lease: None,
            owner_ref: None,
            operation_ref: None,
        });
    }
    let mut bounded = deadline.clone();
    bounded.remaining_ms = budget;
    let lease = &request.lease;
    let claim_request = wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        operation_id: deadline.operation_id.clone(),
        requester_identity: lease.owner_identity.clone(),
        deadline: bounded.clone(),
        data_dir_identity: request.scope.data_dir_identity.clone(),
        owner_identity: lease.owner_identity.clone(),
        owner_epoch: lease.owner_epoch,
        expected_fencing_revision: request.expected_fencing_revision,
        resource_identity: format!("runtime:{}:{}", lease.runtime_id, lease.install_id),
    };
    let result = lifecycle.acquire_claim(&claim_request)?;
    if let Some(claim) = result.claim {
        lifecycle.release_claim(
            &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest {
                interface_revision: claim.interface_revision,
                schema_version: claim.schema_version,
                request_id: claim.request_id,
                scope: claim.scope,
                reason_code: claim.reason_code,
                operation_id: deadline.operation_id.clone(),
                requester_identity: lease.owner_identity.clone(),
                deadline: bounded,
                data_dir_identity: claim.data_dir_identity,
                owner_identity: claim.owner_identity,
                owner_epoch: claim.owner_epoch,
                fencing_revision: claim.fencing_revision,
                resource_identity: claim.resource_identity,
                claim_ref: claim.claim_ref,
            },
        )?;
    }
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "native lease admission mapping held (G5, G6, G7)".into(),
        details: Default::default(),
    })
}

pub fn recheck_under_claim(
    _lifecycle: &dyn wefton_feature_ports::lifecycle::LifecycleService,
    _versions: &dyn crate::native_version::VersionStore,
    _leases: &dyn crate::native_lease::LeaseStore,
    _claim: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    _runtime_id: &str,
    _trees: &[wefton_contracts::platform_tree_records::TreeLivenessRequest],
    _now: std::time::SystemTime,
) -> Result<
    wefton_contracts::platform_policy_records::LeaseResult,
    wefton_foundation::core_error::WeftonError,
> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "native lease claim recheck held (G7)".into(),
        details: Default::default(),
    })
}

#[cfg(test)]
mod u_c4_n01_native_lease;
#[cfg(all(test, target_os = "linux"))]
mod u_c4_n02_run_lease_reclaim;
#[cfg(all(test, target_os = "linux"))]
mod u_c4_n03_leaselock_break;
