use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::intake::{EffectAuthorization, EffectEvidence, EffectScope};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{self, AgentRole, EffectRuleInput, EffectRuleResult, Principal};
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

type IssuedRuns = Arc<Mutex<BTreeMap<String, (EffectEvidence, Option<u64>)>>>;

pub(super) struct SessionRunAuthority<'a> {
    store: &'a dyn StorePort,
    state: Option<&'a dyn StatePorts>,
    clock: &'a dyn ClockPort,
    issued: IssuedRuns,
}

pub(super) struct AuthenticatedWork {
    _evidence: EffectEvidence,
}

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "effect authorization refused".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn scope_refused(store_scope: &str) -> WeftonError {
    let mut error = refused("scope_mismatch");
    error.details.insert(
        "authority_store_scope".into(),
        JsonValue::String(store_scope.into()),
    );
    error
}
fn unavailable() -> WeftonError {
    refused("authorization_unavailable")
}
fn store_error(error: WeftonError) -> WeftonError {
    if error.code == ErrorCode::InvalidInput && error.message.contains("store scope") {
        refused("authority_store_scope")
    } else {
        error
    }
}
fn text<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}
fn role(row: &StoredRecord) -> Option<AgentRole> {
    let value = text(row, "role")?;
    if value.eq_ignore_ascii_case("leader") {
        Some(AgentRole::Leader)
    } else if value.eq_ignore_ascii_case("worker") || value.eq_ignore_ascii_case("engineer") {
        Some(AgentRole::Worker)
    } else if value.eq_ignore_ascii_case("reviewer") {
        Some(AgentRole::Reviewer)
    } else if value.eq_ignore_ascii_case("researcher") {
        Some(AgentRole::Researcher)
    } else if value.eq_ignore_ascii_case("dispatcher") {
        Some(AgentRole::Dispatcher)
    } else if value.eq_ignore_ascii_case("integrator") {
        Some(AgentRole::Integrator)
    } else {
        None
    }
}
fn revision(row: &StoredRecord) -> Result<u64, WeftonError> {
    match row.fields.get("authorizationRevision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) if *value > 0 => Ok(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value > 0 => Ok(*value as u64),
        _ => Err(unavailable()),
    }
}
impl<'a> SessionRunAuthority<'a> {
    #[cfg(test)]
    pub(super) fn new(store: &'a dyn StorePort, clock: &'a dyn ClockPort) -> Self {
        Self {
            store,
            state: None,
            clock,
            issued: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
    pub(super) fn for_state(state: &'a dyn StatePorts, clock: &'a dyn ClockPort) -> Self {
        Self {
            store: state.store(),
            state: Some(state),
            clock,
            issued: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }
    fn project(&self, project: &str) -> Result<&'a dyn StorePort, WeftonError> {
        match self.state {
            None => Ok(self.store),
            Some(state) => match state.project_store(project) {
                Ok(store) => Ok(store),
                Err(error) if error.code == ErrorCode::NotFound => {
                    Err(scope_refused("project_not_found"))
                }
                Err(error) => Err(store_error(error)),
            },
        }
    }
    pub(super) fn authenticate_work(
        &self,
        evidence: &EffectEvidence,
        actor: &str,
    ) -> Result<AuthenticatedWork, WeftonError> {
        self.with_effect(
            evidence,
            actor,
            rbac::SESSION_RUN_ACTION,
            &evidence.scope,
            &mut || Ok(()),
        )?;
        Ok(AuthenticatedWork {
            _evidence: evidence.clone(),
        })
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.store.get(collection, id).map_err(store_error)
    }
    fn state(&self) -> Result<StoredRecord, WeftonError> {
        let row = self
            .get("effect-authorization", "current")?
            .filter(|row| {
                row.id == "current"
                    && row.version > 0
                    && matches!(row.fields.get("roleGrants"), Some(JsonValue::Object(_)))
            })
            .ok_or_else(unavailable)?;
        if let Some(pause) = wefton_state_ports::effects::suspension(self.store, &row) {
            return Err(pause.refusal());
        }
        Ok(row)
    }
    fn grants(&self, state: &StoredRecord, role: &AgentRole) -> Result<Vec<String>, WeftonError> {
        let Some(JsonValue::Object(overrides)) = state.fields.get("roleGrants") else {
            return Err(unavailable());
        };
        let key = match role {
            AgentRole::Leader => "leader",
            AgentRole::Worker => "worker",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Researcher => "researcher",
            AgentRole::Dispatcher => "dispatcher",
            AgentRole::Integrator => "integrator",
        };
        let actions = match overrides.get(key) {
            None => None,
            Some(JsonValue::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| match item {
                        JsonValue::String(action) if !action.is_empty() => Ok(action.clone()),
                        _ => Err(unavailable()),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => return Err(unavailable()),
        };
        Ok(
            if rbac::session_run_role_granted(role, actions.as_deref()) {
                vec![rbac::SESSION_RUN_ACTION.into()]
            } else {
                vec![]
            },
        )
    }
    fn resolve(
        &self,
        actor: &str,
        operation: &str,
        scope: &EffectScope,
    ) -> Result<(u64, Option<u64>), WeftonError> {
        let principal = rbac::parse_principal(actor);
        if principal == Principal::Invalid {
            return Err(refused("invalid_principal"));
        }
        if operation == "session.start" {
            return Err(refused("unknown_operation"));
        }
        if operation != rbac::SESSION_RUN_ACTION {
            return Err(unavailable());
        }
        let state = self.state()?;
        let revision = revision(&state)?;
        let scope_project = scope.project_id.as_deref().filter(|p| !p.is_empty());
        let caller = match &principal {
            Principal::Agent(id) => {
                let project =
                    scope_project.ok_or_else(|| scope_refused("agent_without_project"))?;
                Some(
                    self.project(project)?
                        .get("agents", id)
                        .map_err(store_error)?
                        .filter(|row| &row.id == id)
                        .ok_or_else(unavailable)?,
                )
            }
            _ => None,
        };
        let (role, agent_live) = match &caller {
            Some(row) => (
                Some(role(row).ok_or_else(unavailable)?),
                text(row, "status").ok_or_else(unavailable)? != "RETIRED",
            ),
            None => (None, true),
        };
        if !agent_live {
            return Err(refused("agent_retired"));
        }
        let shape = scope.task_id.is_none()
            && scope.workspace_root.is_none()
            && scope.workspace_identity.is_none()
            && scope.plugin_id.is_none()
            && scope.run_id.as_deref().is_none_or(|run| !run.is_empty());
        let ids = scope
            .project_id
            .as_deref()
            .zip(scope.resource.as_deref())
            .zip(scope.runtime_id.as_deref());
        let mut project_matches = false;
        let mut object_matches = false;
        if let Some(((project, target), runtime)) =
            ids.filter(|((p, a), r)| !p.is_empty() && !a.is_empty() && !r.is_empty())
        {
            let project_row = self.get("projects", project)?;
            let target_row = if project_row.is_some() {
                self.project(project)?
                    .get("agents", target)
                    .map_err(store_error)?
            } else {
                None
            };
            project_matches = project_row.is_some_and(|row| row.id == project)
                && caller
                    .as_ref()
                    .is_none_or(|row| text(row, "projectId") == Some(project));
            object_matches = shape
                && target_row.is_some_and(|row| {
                    row.id == target
                        && text(&row, "projectId") == Some(project)
                        && text(&row, "runtimePluginId") == Some(runtime)
                });
        }
        if !project_matches || !object_matches {
            return Err(refused("scope_mismatch"));
        }
        let grants = match &role {
            Some(role) => self.grants(&state, role)?,
            None => vec![],
        };
        let lease_identity = match (&principal, &role) {
            (Principal::Agent(id), Some(AgentRole::Leader)) => Some(id.as_str()),
            _ => None,
        };
        let lease_epoch = if let Some(owner) = lease_identity {
            let project = scope
                .project_id
                .as_deref()
                .ok_or_else(|| refused("scope_mismatch"))?;
            let lease = self
                .project(project)?
                .get("leases", project)
                .map_err(store_error)?
                .filter(|row| row.id == project && row.version > 0)
                .ok_or_else(|| refused("lease_unavailable"))?;
            if text(&lease, "leaderId") != Some(owner) {
                return Err(refused("lease_owner_mismatch"));
            }
            let expires = text(&lease, "expiresAt")
                .filter(|value| value.len() == 24 && value.as_bytes().get(19) == Some(&b'.'))
                .and_then(crate::continuity::parse_updated_at_ms)
                .and_then(|ms| {
                    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))
                })
                .ok_or_else(|| refused("lease_unavailable"))?;
            if self.clock.now() >= expires {
                return Err(refused("lease_expired"));
            }
            Some(match lease.fields.get("epoch") {
                Some(JsonValue::Number(JsonNumber::Unsigned(epoch))) => *epoch,
                Some(JsonValue::Number(JsonNumber::Signed(epoch))) if *epoch >= 0 => *epoch as u64,
                _ => 0,
            })
        } else {
            None
        };
        match rbac::evaluate_effect(&EffectRuleInput {
            principal,
            operation: operation.into(),
            role,
            grants,
            project_matches,
            object_matches,
            agent_live,
        }) {
            EffectRuleResult::Grant => Ok((revision, lease_epoch)),
            EffectRuleResult::Refuse(reason) => Err(refused(&reason)),
        }
    }
    fn locked<T>(&self, body: impl FnOnce() -> Result<T, WeftonError>) -> Result<T, WeftonError> {
        wefton_state_ports::store::authority_reentry::with_authority_lock_preserving_cause(
            self.store,
            &wefton_state_ports::store::default_lock_options(),
            body,
        )
    }
}
impl EffectAuthorization for SessionRunAuthority<'_> {
    fn authorize_effect(
        &self,
        actor: &str,
        operation: &str,
        scope: &EffectScope,
    ) -> Result<EffectEvidence, WeftonError> {
        self.locked(|| {
            let (revision, lease_epoch) = self.resolve(actor, operation, scope)?;
            let id = wefton_foundation::core_ids::new_id("decision")?;
            let evidence = EffectEvidence {
                decision_id: wefton_foundation::core_ids::opaque_id_text(&id).into(),
                principal: actor.into(),
                operation: operation.into(),
                scope: scope.clone(),
                authorization_revision: revision,
            };
            let mut issued = self.issued.lock().map_err(|_| unavailable())?;
            if issued
                .insert(
                    evidence.decision_id.clone(),
                    (evidence.clone(), lease_epoch),
                )
                .is_some()
            {
                return Err(unavailable());
            }
            Ok(evidence)
        })
    }
    fn with_effect(
        &self,
        evidence: &EffectEvidence,
        actor: &str,
        operation: &str,
        scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        if matches!(rbac::parse_principal(actor), Principal::Invalid) {
            return Err(refused("invalid_principal"));
        }
        self.locked(|| {
            let issued = self.issued.lock().map_err(|_| unavailable())?;
            let (actual, lease_epoch) = issued
                .get(&evidence.decision_id)
                .ok_or_else(|| refused("evidence_unknown"))?;
            if actual != evidence {
                return Err(refused("evidence_mismatch"));
            }
            if actual.principal != actor {
                return Err(refused("principal_mismatch"));
            }
            if actual.operation != operation {
                return Err(refused("operation_mismatch"));
            }
            if &actual.scope != scope {
                return Err(refused("scope_mismatch"));
            }
            if revision(&self.state()?)? != actual.authorization_revision {
                return Err(refused("authorization_revision_changed"));
            }
            if self.resolve(actor, operation, scope)?.1 != *lease_epoch {
                return Err(refused("lease_epoch_changed"));
            }
            effect()
        })
    }
    fn with_native_writer(
        &self,
        _: &EffectEvidence,
        _: &str,
        _: &EffectScope,
        _: &[EffectScope],
        _: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            WeftonError,
        >,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
}

impl wefton_feature_ports::intake::SessionRunVerifier for SessionRunAuthority<'_> {
    fn issue(&self, principal: &str, scope: &EffectScope) -> Result<EffectEvidence, WeftonError> {
        self.authorize_effect(principal, rbac::SESSION_RUN_ACTION, scope)
    }
    fn with_verified_run(
        &self,
        evidence: &EffectEvidence,
        principal: &str,
        scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.with_effect(evidence, principal, rbac::SESSION_RUN_ACTION, scope, effect)
    }
}

struct OwnedRunVerifier {
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn ClockPort>,
    issued: IssuedRuns,
}
impl OwnedRunVerifier {
    fn authority(&self) -> SessionRunAuthority<'_> {
        SessionRunAuthority {
            store: self.state.store(),
            state: Some(self.state.as_ref()),
            clock: self.clock.as_ref(),
            issued: self.issued.clone(),
        }
    }
}
impl wefton_feature_ports::intake::SessionRunVerifier for OwnedRunVerifier {
    fn issue(&self, principal: &str, scope: &EffectScope) -> Result<EffectEvidence, WeftonError> {
        wefton_feature_ports::intake::SessionRunVerifier::issue(&self.authority(), principal, scope)
    }
    fn with_verified_run(
        &self,
        evidence: &EffectEvidence,
        principal: &str,
        scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        wefton_feature_ports::intake::SessionRunVerifier::with_verified_run(
            &self.authority(),
            evidence,
            principal,
            scope,
            effect,
        )
    }
}

pub fn session_run_verifier(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn ClockPort>,
) -> Arc<dyn wefton_feature_ports::intake::SessionRunVerifier> {
    Arc::new(OwnedRunVerifier {
        state,
        clock,
        issued: Arc::new(Mutex::new(BTreeMap::new())),
    })
}

#[cfg(test)]
#[path = "run_authority_scope_tests.rs"]
mod scope_tests;

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    use crate::session_command::turn_context::tests::FakeStore;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use wefton_state_ports::store::InsertRecord;
    struct Clock;
    impl ClockPort for Clock {
        fn now(&self) -> SystemTime { UNIX_EPOCH + Duration::from_secs(1_794_873_600) }
        fn sleep(&self, _: u64) { panic!("unexpected sleep") }
        fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock)
            -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { panic!("unexpected reconciliation") }
    }
    fn value(text: &str) -> JsonValue { JsonValue::String(text.into()) }
    fn insert(store: &FakeStore, collection: &str, id: &str, fields: &[(&str, JsonValue)]) {
        store.insert(collection, &InsertRecord { id: id.into(), fields: fields.iter().map(|(k, v)| ((*k).into(), v.clone())).collect() }).unwrap();
    }
    fn fixture(owner: Option<&str>, expires: &str) -> FakeStore {
        let store = FakeStore::default();
        insert(&store, "effect-authorization", "current", &[("authorizationRevision", JsonValue::Number(JsonNumber::Unsigned(7))), ("roleGrants", JsonValue::Object(BTreeMap::new()))]);
        insert(&store, "projects", "p1", &[]);
        insert(&store, "agents", "leader", &[("projectId", value("p1")), ("role", value("leader")), ("status", value("ACTIVE"))]);
        insert(&store, "agents", "target", &[("projectId", value("p1")), ("runtimePluginId", value("runtime.r")), ("role", value("worker")), ("status", value("ACTIVE"))]);
        if let Some(owner) = owner {
            insert(&store, "leases", "p1", &[("leaderId", value(owner)), ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))), ("expiresAt", value(expires))]);
        }
        store
    }
    fn scope() -> EffectScope {
        EffectScope { project_id: Some("p1".into()), task_id: None, workspace_root: None, workspace_identity: None,
            resource: Some("target".into()), runtime_id: Some("runtime.r".into()), plugin_id: None, run_id: None }
    } fn reason(error: &WeftonError) -> Option<&JsonValue> { error.details.get("reason") }
    const ACTOR: &str = "agent:leader"; const ACTION: &str = rbac::SESSION_RUN_ACTION;
    const FUTURE: &str = "2099-01-01T00:00:00.000Z";
    #[test]
    fn work_proof_requires_the_issuing_authority_and_actor() {
        let store = fixture(Some("leader"), FUTURE);
        let owner = SessionRunAuthority::new(&store, &Clock);
        let evidence = owner.authorize_effect(ACTOR, ACTION, &scope()).unwrap();
        assert!(owner.authenticate_work(&evidence, ACTOR).is_ok());
        assert!(owner.authenticate_work(&evidence, "agent:other").is_err());
        let other = SessionRunAuthority::new(&store, &Clock);
        assert!(other.authenticate_work(&evidence, ACTOR).is_err());
    }
    #[test]
    fn matching_owner_and_live_lease_run_the_effect() {
        let store = fixture(Some("leader"), FUTURE); let owner = SessionRunAuthority::new(&store, &Clock);
        let evidence = owner.authorize_effect(ACTOR, ACTION, &scope()).unwrap();
        assert_eq!((evidence.principal.as_str(), evidence.operation.as_str(), evidence.authorization_revision), (ACTOR, ACTION, 7));
        assert_eq!(evidence.scope, scope()); let mut calls = 0; owner.with_effect(&evidence, ACTOR, ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap();
        assert_eq!(calls, 1); }
    #[test]
    fn wrong_owner_expired_and_missing_lease_refuse() {
        for (holder, expiry, expected) in [(Some("other"), FUTURE, "lease_owner_mismatch"),
            (Some("leader"), "1970-01-01T00:00:00.000Z", "lease_expired"), (None, FUTURE, "lease_unavailable")] {
            let store = fixture(holder, expiry);
            let owner = SessionRunAuthority::new(&store, &Clock);
            let error = owner.authorize_effect(ACTOR, ACTION, &scope()).unwrap_err();
            assert_eq!(reason(&error), Some(&value(expected)));
        }
    }
    #[test]
    fn lease_changes_and_forged_evidence_never_run_the_effect() {
        for (field, changed, expected) in [("leaderId", value("other"), "lease_owner_mismatch"),
            ("expiresAt", value("1970-01-01T00:00:00.000Z"), "lease_expired"),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(2)), "lease_epoch_changed")] {
            let store = fixture(Some("leader"), FUTURE);
            let owner = SessionRunAuthority::new(&store, &Clock);
            let evidence = owner.authorize_effect(ACTOR, ACTION, &scope()).unwrap();
            store.update("leases", "p1", Some(1), &mut |row| { row.fields.insert(field.into(), changed.clone()); Ok(None) }).unwrap();
            let mut calls = 0;
            let error = owner.with_effect(&evidence, ACTOR, ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap_err();
            assert_eq!(reason(&error), Some(&value(expected)));
            assert_eq!(calls, 0); }
        let store = fixture(Some("leader"), FUTURE); let owner = SessionRunAuthority::new(&store, &Clock);
        let evidence = owner.authorize_effect(ACTOR, ACTION, &scope()).unwrap();
        store.0.lock().unwrap().remove(&("leases".into(), "p1".into()));
        let mut calls = 0; let error = owner.with_effect(&evidence, ACTOR, ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap_err();
        assert_eq!(reason(&error), Some(&value("lease_unavailable")));
        let mut forged = evidence.clone(); forged.authorization_revision += 1;
        let error = owner.with_effect(&forged, ACTOR, ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap_err();
        assert_eq!(reason(&error), Some(&value("evidence_mismatch")));
        assert_eq!(calls, 0); }
    #[test]
    fn current_scope_revision_and_issuer_are_rechecked() {
        let store = fixture(Some("leader"), FUTURE); let owner = SessionRunAuthority::new(&store, &Clock);
        let evidence = owner.authorize_effect(ACTOR, ACTION, &scope()).unwrap(); let mut calls = 0; let error = owner.with_effect(&evidence, "agent:other", ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap_err();
        assert_eq!(reason(&error), Some(&value("principal_mismatch")));
        let other = SessionRunAuthority::new(&store, &Clock); let error = other.with_effect(&evidence, ACTOR, ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap_err();
        assert_eq!(reason(&error), Some(&value("evidence_unknown")));
        store.update("effect-authorization", "current", Some(1), &mut |row| {
            row.fields.insert("authorizationRevision".into(), JsonValue::Number(JsonNumber::Unsigned(8))); Ok(None)
        }).unwrap();
        let error = owner.with_effect(&evidence, ACTOR, ACTION, &scope(), &mut || { calls += 1; Ok(()) }).unwrap_err();
        assert_eq!(reason(&error), Some(&value("authorization_revision_changed")));
        assert_eq!(calls, 0); }
}
