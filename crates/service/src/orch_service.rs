mod effect_activation;
mod effect_evidence;
mod effect_lock;
#[allow(dead_code)]
mod session_run_activation;
mod session_run_owner;
mod worker_git_owner;

pub use effect_activation::{
    SuspensionReport, activate_effect_authorization, resume_effect_authorization,
    suspend_effect_authorization,
};

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, error_code_text};
use wefton_foundation::core_ids;
use wefton_foundation::redact::held_value_registry;
use wefton_policy_rules::rbac::{self, AgentRole};
use wefton_state_ports::filesystem::{AcquisitionRequest, LocalFolderGuard};
use wefton_state_ports::store::{DurableCommit, LockOptions, StatePorts, StorePort, StoredRecord};

const LOAD_COLLECTIONS: [&str; 10] = [
    "projects",
    "agents",
    "messages",
    "tasks",
    "leases",
    "approvals",
    "model-policy",
    "runtime-sessions",
    "skills",
    "mcp-servers",
];

const OPEN_TAIL_COLLECTIONS: [&str; 8] = [
    "messages",
    "tasks",
    "leases",
    "approvals",
    "model-policy",
    "runtime-sessions",
    "skills",
    "mcp-servers",
];

fn registry() -> wefton_foundation::redact::HeldValueRegistry {
    held_value_registry()
}

fn err(code: ErrorCode, message: &str, details: &BTreeMap<String, JsonValue>) -> WeftonError {
    wefton_foundation::core_error::wefton_error(code, message, details, &registry())
}

fn invalid_input(message: &str) -> WeftonError {
    let details = BTreeMap::new();
    err(ErrorCode::InvalidInput, message, &details)
}

fn not_found_id(id: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("id".to_string(), JsonValue::String(id.to_string()));
    err(ErrorCode::NotFound, "not found", &details)
}

fn lock_reentrant(kind: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("lock_reentrant".to_string()),
    );
    details.insert("lock".to_string(), JsonValue::String(kind.to_string()));
    err(
        ErrorCode::IoError,
        "project-locked call nested inside its own lock",
        &details,
    )
}

fn forbidden_action(action: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("action".to_string(), JsonValue::String(action.to_string()));
    err(
        ErrorCode::Forbidden,
        &format!("{action} is not permitted for this principal"),
        &details,
    )
}

fn forbidden_retired(action: &str, agent_id: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("action".to_string(), JsonValue::String(action.to_string()));
    details.insert(
        "reason".to_string(),
        JsonValue::String("agent_retired".to_string()),
    );
    details.insert(
        "agentId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    err(
        ErrorCode::Forbidden,
        "a retired agent has no authority (reason: agent_retired)",
        &details,
    )
}

fn field_str(record: &StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key)? {
        JsonValue::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn parse_agent_role(record: &StoredRecord) -> Option<AgentRole> {
    let role = field_str(record, "role")?;
    if role.eq_ignore_ascii_case("leader") {
        Some(AgentRole::Leader)
    } else if role.eq_ignore_ascii_case("worker") || role.eq_ignore_ascii_case("engineer") {
        Some(AgentRole::Worker)
    } else if role.eq_ignore_ascii_case("reviewer") {
        Some(AgentRole::Reviewer)
    } else if role.eq_ignore_ascii_case("researcher") {
        Some(AgentRole::Researcher)
    } else if role.eq_ignore_ascii_case("dispatcher") {
        Some(AgentRole::Dispatcher)
    } else if role.eq_ignore_ascii_case("integrator") {
        Some(AgentRole::Integrator)
    } else {
        None
    }
}

fn agent_is_live(record: &StoredRecord) -> bool {
    field_str(record, "status").is_none_or(|s| s != "RETIRED")
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServiceOptions {
    pub data_dir: std::path::PathBuf,
    pub verify_root: Option<std::path::PathBuf>,
    pub verify_sandbox: Option<wefton_foundation::core_error::JsonValue>,
    pub lock_stale_ms: u64,
    pub lock_timeout_ms: u64,
    pub lock_heartbeat_ms: u64,
}

pub fn default_lock_heartbeat_ms() -> u64 {
    1000
}

pub fn default_lock_stale_ms() -> u64 {
    10000
}

pub fn default_lock_timeout_ms() -> u64 {
    30000
}

pub fn max_cas_attempts() -> u32 {
    5
}

#[derive(Clone)]
pub struct WeftonService {
    _state: Arc<dyn StatePorts>,
    _folders: Arc<dyn LocalFolderGuard>,
    _options: ServiceOptions,
    held_lock_keys: Arc<Mutex<BTreeSet<String>>>,
    _effect_decisions: Arc<Mutex<BTreeMap<String, wefton_feature_ports::intake::EffectEvidence>>>,
    session_run_verifier: Option<Arc<dyn wefton_feature_ports::intake::SessionRunVerifier>>,
    _process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

pub fn new_service(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _folders: std::sync::Arc<dyn wefton_state_ports::filesystem::LocalFolderGuard>,
    _options: crate::orch_service::ServiceOptions,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> Result<crate::orch_service::WeftonService, wefton_foundation::core_error::WeftonError> {
    if _options.lock_timeout_ms == 0 {
        return Err(invalid_input("lock_timeout_ms must be positive"));
    }
    if _options.lock_stale_ms == 0 {
        return Err(invalid_input("lock_stale_ms must be positive"));
    }
    if _options.lock_heartbeat_ms == 0 {
        return Err(invalid_input("lock_heartbeat_ms must be positive"));
    }
    if _options.lock_stale_ms <= _options.lock_heartbeat_ms {
        return Err(invalid_input("lock_stale_ms must exceed lock_heartbeat_ms"));
    }
    if let Some(root) = &_options.verify_root
        && !root.is_absolute()
    {
        return Err(invalid_input("verify_root must be absolute"));
    }
    if _options.verify_sandbox.is_some() && _options.verify_root.is_none() {
        return Err(invalid_input("verify_sandbox requires verify_root"));
    }
    Ok(WeftonService {
        _state,
        _folders,
        _options,
        held_lock_keys: Arc::new(Mutex::new(BTreeSet::new())),
        _effect_decisions: Arc::new(Mutex::new(BTreeMap::new())),
        session_run_verifier: None,
        _process,
        _clock,
    })
}

impl WeftonService {
    pub fn with_session_run_verifier(
        mut self,
        verifier: Arc<dyn wefton_feature_ports::intake::SessionRunVerifier>,
    ) -> Self {
        self.session_run_verifier = Some(verifier);
        self
    }
}

fn assert_open_path(
    folders: &dyn LocalFolderGuard,
    path: &std::path::Path,
) -> Result<(), WeftonError> {
    folders.assert_local_folder(path)
}

fn list_collection(store: &dyn StorePort, name: &str) -> Result<Vec<StoredRecord>, WeftonError> {
    store.list(name, &|_| true)
}

fn create_locks_dir(state: &dyn StatePorts, data_dir: &std::path::Path) -> Result<(), WeftonError> {
    let pinned = state.filesystem().checked_path(data_dir, false)?;
    let identity = pinned.identity().ok_or_else(|| {
        let details = BTreeMap::new();
        err(
            ErrorCode::IoError,
            "data directory identity unavailable",
            &details,
        )
    })?;
    let boundary = state.filesystem().acquire(&AcquisitionRequest {
        registered_source: data_dir.to_path_buf(),
        authorized_identity: identity,
    })?;
    if boundary.stat(std::path::Path::new("locks"))?.is_none() {
        boundary.create_private_directory(std::path::Path::new("locks"))?;
    }
    boundary.close()?;
    pinned.close()?;
    Ok(())
}

pub fn open_service(
    _service: &crate::orch_service::WeftonService,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let data_dir = &_service._options.data_dir;
    assert_open_path(_service._folders.as_ref(), data_dir)?;
    let store = _service._state.store();
    let projects = list_collection(store, "projects")?;
    for project in &projects {
        if let Some(repo) = field_str(project, "repo") {
            assert_open_path(_service._folders.as_ref(), std::path::Path::new(&repo))?;
        }
    }
    let agents = list_collection(store, "agents")?;
    for agent in &agents {
        if let Some(worktree) = field_str(agent, "worktree") {
            assert_open_path(_service._folders.as_ref(), std::path::Path::new(&worktree))?;
        }
    }
    create_locks_dir(_service._state.as_ref(), data_dir)?;
    for name in OPEN_TAIL_COLLECTIONS {
        list_collection(store, name)?;
    }
    let _ = LOAD_COLLECTIONS.as_slice();
    Ok(())
}

fn lock_options(service: &WeftonService) -> LockOptions {
    LockOptions {
        timeout: Duration::from_millis(service._options.lock_timeout_ms),
        stale_after: Duration::from_millis(service._options.lock_stale_ms),
    }
}

fn lock_file_path(kind: &str, project_id: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("locks/{kind}-{project_id}.lock"))
}

pub fn with_lock<T>(
    _service: &crate::orch_service::WeftonService,
    _kind: &str,
    _project_id: &str,
    _body: &mut dyn FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    if core_ids::validate_id(_project_id).is_err() {
        return Err(not_found_id(_project_id));
    }
    let key = format!("{_kind}:{_project_id}");
    {
        let held = _service
            .held_lock_keys
            .lock()
            .map_err(|_| invalid_input("lock state unavailable"))?;
        if held.contains(&key) {
            return Err(lock_reentrant(_kind));
        }
    }
    let lock = _service
        ._state
        .store()
        .acquire_file_lock(&lock_file_path(_kind, _project_id), &lock_options(_service))?;
    let _project_order =
        (_kind == "project").then(wefton_state_ports::store::authority_reentry::enter_project);
    {
        let mut held = _service
            .held_lock_keys
            .lock()
            .map_err(|_| invalid_input("lock state unavailable"))?;
        held.insert(key.clone());
    }
    let result = _body();
    {
        let mut held = _service
            .held_lock_keys
            .lock()
            .map_err(|_| invalid_input("lock state unavailable"))?;
        held.remove(&key);
    }
    lock.release().map_err(|_| project_lock_release_failure())?;
    result
}

fn project_lock_release_failure() -> WeftonError {
    err(
        ErrorCode::IoError,
        "project lock release failed",
        &BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("lock_release_failed".to_string()),
        )]),
    )
}

pub fn with_project_lock<T>(
    _service: &crate::orch_service::WeftonService,
    _project_id: &str,
    _body: &mut dyn FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    with_lock(_service, "project", _project_id, _body)
}

fn apply_patch(record: &mut StoredRecord, patch: &BTreeMap<String, JsonValue>) {
    for (key, value) in patch {
        record.fields.insert(key.clone(), value.clone());
    }
}

pub fn cas(
    _service: &crate::orch_service::WeftonService,
    _collection: &str,
    _id: &str,
    _plan: &mut dyn FnMut(
        &wefton_state_ports::store::StoredRecord,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >,
) -> Result<
    Option<wefton_state_ports::store::StoredRecord>,
    wefton_foundation::core_error::WeftonError,
> {
    if matches!(
        _collection,
        "agents"
            | "projects"
            | "effect-authorization"
            | "leases"
            | "approvals"
            | "model-policy"
            | "skills"
            | "mcp-servers"
            | "runtime-sessions"
    ) {
        return effect_lock::with_lock(_service, || cas_inner(_service, _collection, _id, _plan));
    }
    cas_inner(_service, _collection, _id, _plan)
}

fn cas_inner(
    _service: &WeftonService,
    _collection: &str,
    _id: &str,
    _plan: &mut dyn FnMut(&StoredRecord) -> Result<Option<JsonValue>, WeftonError>,
) -> Result<Option<StoredRecord>, WeftonError> {
    for attempt in 1..=max_cas_attempts() {
        let current = _service
            ._state
            .store()
            .get(_collection, _id)?
            .ok_or_else(|| not_found_id(_id))?;
        let patch = _plan(&current)?;
        let Some(patch_value) = patch else {
            return Ok(None);
        };
        let JsonValue::Object(patch_map) = patch_value else {
            return Err(invalid_input("cas patch must be a JSON object"));
        };
        let version = current.version;
        let update_result = _service._state.store().update(
            _collection,
            _id,
            Some(version),
            &mut |draft: &mut StoredRecord| {
                apply_patch(draft, &patch_map);
                Ok(Some(draft.clone()))
            },
        );
        match update_result {
            Ok(DurableCommit { value }) => return Ok(Some(value)),
            Err(e) if e.code == ErrorCode::Conflict && attempt < max_cas_attempts() => continue,
            Err(e) => return Err(e),
        }
    }
    let details = BTreeMap::new();
    Err(err(
        ErrorCode::Conflict,
        "compare-and-set conflict",
        &details,
    ))
}

pub fn authorize(
    _service: &crate::orch_service::WeftonService,
    _actor: &str,
    _action: &str,
    _project_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    // The person arm of generic RBAC; agents are admitted by the role arm
    // below, which already grants the leader by role. No live holder is
    // known here, so this answers exactly the person question through
    // may_lead.
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: _actor,
        leader_id: None,
    }) && rbac::can(_actor, _action, None)
    {
        return Ok(());
    }
    if let Some(agent_id) = rbac::agent_id_of(_actor)
        && let Some(agent) = _service._state.store().get("agents", &agent_id)?
    {
        let agent_project = field_str(&agent, "projectId");
        if agent_project.as_deref() == Some(_project_id) && !agent_is_live(&agent) {
            return Err(forbidden_retired(_action, &agent_id));
        }
        if agent_project.as_deref() == Some(_project_id)
            && agent_is_live(&agent)
            && parse_agent_role(&agent).is_some_and(|role| rbac::can(_actor, _action, Some(role)))
        {
            return Ok(());
        }
    }
    Err(forbidden_action(_action))
}

fn effect_authorization_unavailable() -> WeftonError {
    err(
        ErrorCode::Forbidden,
        "effect authorization is not implemented yet",
        &BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("authorization_unavailable".to_string()),
        )]),
    )
}

/// Genuinely-unavailable authorization for one operation. One message with the
/// English text, " / ", then the zh-TW text, as the product does for other
/// errors; each half names the operation being authorised and the stable
/// code. Used ONLY where no authorization path exists for the operation;
/// every other error keeps its own code and reason via [`effect_failure`].
fn effect_authorization_unavailable_for(operation: &str) -> WeftonError {
    err(
        ErrorCode::Forbidden,
        &format!(
            "{operation} effect authorization is not implemented yet / {operation} 效果授權尚未實作"
        ),
        &BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("authorization_unavailable".to_string()),
            ),
            (
                "operation".to_string(),
                JsonValue::String(operation.to_string()),
            ),
        ]),
    )
}

/// Refusal for one operation. Same Forbidden code and reason as before, but the
/// message names the operation being authorised (English and zh-TW, as the
/// product does for other errors).
fn effect_refusal_for(operation: &str, reason: &str) -> WeftonError {
    err(
        ErrorCode::Forbidden,
        &format!(
            "{operation} effect authorization refused (reason: {reason}) / {operation} 效果授權已拒絕 ({reason})"
        ),
        &BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            (
                "operation".to_string(),
                JsonValue::String(operation.to_string()),
            ),
        ]),
    )
}

/// Pass-through for errors from the verifier, the effect lock and owner
/// resolution. Every error leaving effect authorization goes through the same
/// redaction as other product errors, and details are an allowlist: only the
/// error's own `reason`, the authorised `operation`, the `lock` name (added by
/// the layer that failed, never inferred here) and `retryable` pass through.
/// Anything else from a verifier or store — including an `operation` detail a
/// caller-supplied verifier attached itself — is dropped, and the caller's
/// operation is authoritative. The message names the operation in English and
/// zh-TW but never embeds verifier- or store-supplied values. An error that is
/// already genuinely unavailable keeps the "not implemented yet" signal via
/// [`effect_authorization_unavailable_for`], so inner wrapping layers cannot
/// weaken it into a plain failure.
fn effect_failure(operation: &str, error: WeftonError) -> WeftonError {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(reason)) if !reason.is_empty() => reason.clone(),
        _ => error_code_text(error.code),
    };
    if error.code == ErrorCode::Forbidden && reason == "authorization_unavailable" {
        return effect_authorization_unavailable_for(operation);
    }
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason));
    details.insert(
        "operation".to_string(),
        JsonValue::String(operation.to_string()),
    );
    for key in ["lock", "retryable"] {
        if let Some(value) = error.details.get(key) {
            details.insert(key.to_string(), value.clone());
        }
    }
    err(
        error.code,
        &format!("{operation} effect authorization failed / {operation} 效果授權失敗"),
        &details,
    )
}

// Never print a verifier-supplied message. Recover the operator's notice
// from the machine record even when authorization failed before a run.
fn session_failure(service: &WeftonService, operation: &str, error: WeftonError) -> WeftonError {
    if wefton_state_ports::effects::is_suspended(&error)
        && let Ok(Some(pause)) = wefton_state_ports::effects::current(service._state.store())
    {
        let mut error = pause.refusal();
        error
            .details
            .insert("operation".into(), JsonValue::String(operation.into()));
        return error;
    }
    effect_failure(operation, error)
}

impl wefton_feature_ports::intake::EffectAuthorization for WeftonService {
    fn authorize_effect(
        &self,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
    ) -> Result<
        wefton_feature_ports::intake::EffectEvidence,
        wefton_foundation::core_error::WeftonError,
    > {
        if matches!(rbac::parse_principal(_principal), rbac::Principal::Invalid) {
            return Err(effect_refusal_for(_operation, "invalid_principal"));
        }
        if _operation == "session.start" {
            return Err(effect_refusal_for(_operation, "unknown_operation"));
        }
        if _operation == rbac::SESSION_RUN_ACTION {
            if let Some(verifier) = &self.session_run_verifier {
                return verifier
                    .issue(_principal, _scope)
                    .map_err(|error| session_failure(self, _operation, error));
            }
            return effect_lock::with_effect_lock(self, _operation, || {
                session_run_owner::resolve(self, _principal, _scope)
                    .map_err(|error| session_failure(self, _operation, error))?;
                Err(effect_authorization_unavailable_for(_operation))
            });
        }
        if worker_git_owner::handles(_operation) {
            return worker_git_owner::authorize(self, _principal, _operation, _scope);
        }
        Err(effect_refusal_for(_operation, "unknown_operation"))
    }

    fn with_effect(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _operation: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _effect: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if matches!(rbac::parse_principal(_principal), rbac::Principal::Invalid) {
            return Err(effect_refusal_for(_operation, "invalid_principal"));
        }
        if _operation == rbac::SESSION_RUN_ACTION
            && let Some(verifier) = &self.session_run_verifier
        {
            let mut result = None;
            verifier
                .with_verified_run(_evidence, _principal, _scope, &mut || {
                    result = Some(_effect());
                    Ok(())
                })
                .map_err(|error| session_failure(self, _operation, error))?;
            return result.unwrap_or_else(|| Err(effect_authorization_unavailable_for(_operation)));
        }
        if worker_git_owner::handles(_operation) {
            return worker_git_owner::run(self, _evidence, _principal, _operation, _scope, _effect);
        }
        effect_lock::with_effect_lock(self, _operation, || {
            let decisions = self
                ._effect_decisions
                .lock()
                .map_err(|_| effect_authorization_unavailable_for(_operation))?;
            let Some(issued) = decisions.get(&_evidence.decision_id) else {
                return Err(effect_refusal_for(_operation, "evidence_unknown"));
            };
            if let Some(reason) =
                effect_evidence::mismatch(issued, _evidence, _principal, _operation, _scope)
            {
                return Err(effect_refusal_for(_operation, reason));
            }
            if _operation == "session.start" {
                return Err(effect_refusal_for(_operation, "unknown_operation"));
            }
            if issued.operation == rbac::SESSION_RUN_ACTION {
                let revision = session_run_owner::revision_for(self, _operation)
                    .map_err(|error| session_failure(self, _operation, error))?;
                if issued.authorization_revision != revision {
                    return Err(effect_refusal_for(
                        _operation,
                        "authorization_revision_changed",
                    ));
                }
                session_run_owner::resolve(self, _principal, _scope)
                    .map_err(|error| session_failure(self, _operation, error))?;
            }
            Err(effect_authorization_unavailable_for(_operation))
        })
    }

    fn with_native_writer(
        &self,
        _evidence: &wefton_feature_ports::intake::EffectEvidence,
        _principal: &str,
        _scope: &wefton_feature_ports::intake::EffectScope,
        _read_scopes: &[wefton_feature_ports::intake::EffectScope],
        _spawn: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(effect_authorization_unavailable_for(&_evidence.operation))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventPage {
    pub events: Vec<wefton_state_ports::audit::AuditRecord>,
    pub next_cursor: u64,
}

pub fn events(
    _service: &crate::orch_service::WeftonService,
    _project_id: &str,
    _cursor: u64,
    _limit: u32,
) -> Result<crate::orch_service::EventPage, wefton_foundation::core_error::WeftonError> {
    if _limit == 0 || _limit > 1000 {
        return Err(invalid_input("limit must be an integer in [1, 1000]"));
    }
    if _service
        ._state
        .store()
        .get("projects", _project_id)?
        .is_none()
    {
        return Err(not_found_id(_project_id));
    }
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("audit_read_unavailable".to_string()),
    );
    Err(err(
        ErrorCode::Unsupported,
        "project audit events are unavailable",
        &details,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_names_operation_and_code_once_per_half() {
        let error = effect_authorization_unavailable_for("projects.worker_git_copy");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("authorization_unavailable".into()))
        );
        let halves: Vec<&str> = error.message.split(" / ").collect();
        assert_eq!(
            halves.len(),
            2,
            "message is not two halves: {}",
            error.message
        );
        for half in &halves {
            assert_eq!(
                half.matches("projects.worker_git_copy").count(),
                1,
                "operation not named exactly once in half: {half}"
            );
        }
        assert!(
            halves[1].chars().any(|c| ('一'..='鿿').contains(&c)),
            "second half has no zh-TW text: {}",
            halves[1]
        );
    }
}
