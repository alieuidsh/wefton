use super::*;
use crate::session_command::turn_context::tests::FakeStore;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_state_ports::store::InsertRecord;

struct Clock;
impl ClockPort for Clock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_794_873_600)
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("unexpected reconciliation")
    }
}

struct Split<'a> {
    global: &'a FakeStore,
    project: &'a FakeStore,
}
impl StatePorts for Split<'_> {
    fn store(&self) -> &dyn StorePort {
        self.global
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        if project == "p1" {
            Ok(self.project)
        } else {
            Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "project not found".into(),
                details: Default::default(),
            })
        }
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials")
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
fn insert(store: &FakeStore, collection: &str, id: &str, fields: &[(&str, JsonValue)]) {
    let fields = fields
        .iter()
        .map(|(k, v)| ((*k).into(), v.clone()))
        .collect();
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}
fn lease(store: &FakeStore, owner: &str) {
    insert(
        store,
        "leases",
        "p1",
        &[
            ("leaderId", text(owner)),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("expiresAt", text("2099-01-01T00:00:00.000Z")),
        ],
    );
}
fn leader(store: &FakeStore) {
    insert(
        store,
        "agents",
        "leader",
        &[
            ("projectId", text("p1")),
            ("role", text("leader")),
            ("status", text("ACTIVE")),
        ],
    );
}
fn global_store() -> FakeStore {
    let store = FakeStore::default();
    let revision = JsonValue::Number(JsonNumber::Unsigned(3));
    insert(
        &store,
        "effect-authorization",
        "current",
        &[
            ("authorizationRevision", revision),
            ("roleGrants", JsonValue::Object(BTreeMap::new())),
        ],
    );
    insert(&store, "projects", "p1", &[]);
    store
}
fn project_store_for(owner: &str) -> FakeStore {
    let store = FakeStore::default();
    leader(&store);
    insert(
        &store,
        "agents",
        "target",
        &[
            ("projectId", text("p1")),
            ("runtimePluginId", text("runtime.r")),
            ("role", text("worker")),
            ("status", text("ACTIVE")),
        ],
    );
    lease(&store, owner);
    store
}
fn scope(project: Option<&str>) -> EffectScope {
    EffectScope {
        project_id: project.map(Into::into),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("target".into()),
        runtime_id: Some("runtime.r".into()),
        plugin_id: None,
        run_id: None,
    }
}
fn reason(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}
const ACTOR: &str = "agent:leader";
const ACTION: &str = rbac::SESSION_RUN_ACTION;

#[test]
fn ea_f1_authority_reads_agents_from_project_store() {
    let (global, project) = (global_store(), project_store_for("leader"));
    let state = Split {
        global: &global,
        project: &project,
    };
    let owner = SessionRunAuthority::for_state(&state, &Clock);
    let human = owner
        .authorize_effect("human:tester", ACTION, &scope(Some("p1")))
        .unwrap();
    assert_eq!(human.authorization_revision, 3);
    let evidence = owner
        .authorize_effect(ACTOR, ACTION, &scope(Some("p1")))
        .unwrap();
    assert_eq!(evidence.authorization_revision, 3);
    leader(&global);
    let empty = FakeStore::default();
    let state = Split {
        global: &global,
        project: &empty,
    };
    let owner = SessionRunAuthority::for_state(&state, &Clock);
    let error = owner
        .authorize_effect(ACTOR, ACTION, &scope(Some("p1")))
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("authorization_unavailable")));
    let error = owner
        .authorize_effect(ACTOR, ACTION, &scope(Some("p9")))
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("scope_mismatch")));
    assert_eq!(
        error.details.get("authority_store_scope"),
        Some(&text("project_not_found"))
    );
}

#[test]
fn ea_f1_leader_lease_from_project_store() {
    let (global, project) = (global_store(), project_store_for("leader"));
    let state = Split {
        global: &global,
        project: &project,
    };
    let owner = SessionRunAuthority::for_state(&state, &Clock);
    let evidence = owner
        .authorize_effect(ACTOR, ACTION, &scope(Some("p1")))
        .unwrap();
    let mut calls = 0;
    owner
        .with_effect(&evidence, ACTOR, ACTION, &scope(Some("p1")), &mut || {
            calls += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(calls, 1);
    project
        .update("leases", "p1", Some(1), &mut |row| {
            row.fields
                .insert("expiresAt".into(), text("1970-01-01T00:00:00.000Z"));
            Ok(None)
        })
        .unwrap();
    let error = owner
        .authorize_effect(ACTOR, ACTION, &scope(Some("p1")))
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("lease_expired")));
    let (global, mismatch) = (global_with_lease("leader"), project_store_for("someone"));
    let state = Split {
        global: &global,
        project: &mismatch,
    };
    let owner = SessionRunAuthority::for_state(&state, &Clock);
    let error = owner
        .authorize_effect(ACTOR, ACTION, &scope(Some("p1")))
        .unwrap_err();
    assert_eq!(reason(&error), Some(&text("lease_owner_mismatch")));
}

fn global_with_lease(owner: &str) -> FakeStore {
    let store = global_store();
    lease(&store, owner);
    store
}

#[test]
fn ea_f1_agent_principal_without_project_refused() {
    let (global, project) = (global_store(), project_store_for("leader"));
    let state = Split {
        global: &global,
        project: &project,
    };
    let owner = SessionRunAuthority::for_state(&state, &Clock);
    for missing in [None, Some("")] {
        let error = owner
            .authorize_effect(ACTOR, ACTION, &scope(missing))
            .unwrap_err();
        assert_eq!(reason(&error), Some(&text("scope_mismatch")));
        assert_eq!(
            error.details.get("authority_store_scope"),
            Some(&text("agent_without_project"))
        );
    }
}
