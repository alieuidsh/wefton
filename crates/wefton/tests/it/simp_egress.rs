use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_policy_rules::approval_rules::ApprovalStatus;
use wefton_service::approval_store::{
    ApprovalRequest, ApprovalStore, approval_store, decide_approval, request_approval,
};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};

const PROJECT: &str = "project_00000000000000000000000000000001";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}
struct Env {
    _temp: tempfile::TempDir,
    state: Arc<StorageStatePorts>,
    approvals: ApprovalStore,
}
impl Env {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        std::fs::create_dir_all(root.join("projects").join(PROJECT).join("locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_000_000,
        });
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(fs),
            Box::new(creds),
        ));
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let approvals = approval_store(
            state.clone(),
            Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        Self {
            _temp: temp,
            state,
            approvals,
        }
    }
    fn agent(&self, id: &str, role: &str, status: &str, project: &str) {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::from([
                        (String::from("role"), text(role)),
                        (String::from("status"), text(status)),
                        (String::from("projectId"), text(project)),
                    ]),
                },
            )
            .unwrap();
    }
    fn lease(&self, holder: &str, expires_at: SystemTime) {
        let expires = wefton_agents::lease_store::lease_time_text(expires_at);
        let store = self.state.project_store(PROJECT).unwrap();
        let record = InsertRecord {
            id: PROJECT.into(),
            fields: BTreeMap::from([
                (String::from("leaderId"), text(holder)),
                (String::from("expiresAt"), text(&expires)),
            ]),
        };
        if store.get("leases", PROJECT).unwrap().is_some() {
            store
                .update("leases", PROJECT, None, &mut |row| {
                    row.fields = record.fields.clone();
                    Ok(None)
                })
                .unwrap();
        } else {
            store.insert("leases", &record).unwrap();
        }
    }
    fn live_lease(&self, holder: &str) {
        self.lease(holder, SystemTime::now() + Duration::from_secs(3600));
    }
    fn request(&self, action: &str) -> String {
        request_approval(
            &self.approvals,
            &ApprovalRequest {
                project_id: PROJECT.into(),
                actor: "human:A".into(),
                action: action.into(),
                scope: None,
                rationale: "reason".into(),
                now: SystemTime::now(),
                expires_in_ms: 60_000,
            },
        )
        .unwrap()
        .id
    }
    fn decide(
        &self,
        id: &str,
        actor: &str,
    ) -> Result<
        wefton_policy_rules::approval_rules::ApprovalRecord,
        wefton_foundation::core_error::WeftonError,
    > {
        decide_approval(
            &self.approvals,
            id,
            actor,
            ApprovalStatus::Approved,
            SystemTime::now(),
        )
    }
    fn audit(&self, id: &str, actor: &str) {
        let records = self.state.audit().read_tail(10, &mut |_| {}).unwrap();
        let event = records
            .iter()
            .find(|r| r.action == "approval.decide")
            .unwrap();
        assert_eq!(event.actor, actor);
        let JsonValue::Object(data) = &event.data else {
            panic!("audit data")
        };
        for (key, value) in [
            ("gate", "B2-egress"),
            ("actor", actor),
            ("approvalId", id),
            ("action", "network_egress"),
            ("decision", "APPROVED"),
        ] {
            assert_eq!(data.get(key), Some(&text(value)));
        }
    }
}
#[test]
fn egress_leader_agent_decides_and_audits() {
    let env = Env::new();
    env.agent("L", "leader", "IDLE", PROJECT);
    // The lease is the seat: the live holder decides.
    env.live_lease("L");
    let id = env.request("network_egress");
    let result = env.decide(&id, "agent:L").unwrap();
    assert!(!result.requires_human);
    assert_eq!(result.decided_by.as_deref(), Some("agent:L"));
    env.audit(&id, "agent:L");
}
#[test]
fn egress_role_without_a_live_lease_decides_nothing() {
    let env = Env::new();
    env.agent("L", "leader", "IDLE", PROJECT);
    let id = env.request("network_egress");
    let error = env.decide(&id, "agent:L").unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "leader_required".into()
        ))
    );
}
#[test]
fn egress_expired_holder_renews_and_taken_seat_refuses() {
    let env = Env::new();
    env.agent("L", "leader", "IDLE", PROJECT);
    env.agent("M", "leader", "IDLE", PROJECT);
    // Ran out: renew. Taken by M: leader_required naming the holder.
    env.lease("L", SystemTime::now() - Duration::from_secs(3600));
    let id = env.request("network_egress");
    let error = env.decide(&id, "agent:L").unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "leader_lease_expired".into()
        ))
    );
    assert!(
        error.message.contains("wefton leader renew"),
        "names the renew command: {}",
        error.message
    );
    env.live_lease("M");
    let id = env.request("network_egress");
    let error = env.decide(&id, "agent:L").unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "leader_required".into()
        ))
    );
}
#[test]
fn egress_worker_agent_refused() {
    let env = Env::new();
    for (id, role, status, project) in [
        ("W", "worker", "IDLE", PROJECT),
        ("R", "leader", "RETIRED", PROJECT),
        ("Q", "leader", "IDLE", "Q"),
    ] {
        env.agent(id, role, status, project);
    }
    let id = env.request("network_egress");
    for actor in ["agent:W", "agent:R", "agent:Q", "agent:missing", "invalid"] {
        let error = env.decide(&id, actor).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_required".into()
            )),
            "{actor}"
        );
        assert!(
            error.message.contains("needs the project leader"),
            "{actor}: {}",
            error.message
        );
    }
}
#[test]
fn egress_human_still_decides() {
    let env = Env::new();
    let id = env.request("network_egress");
    assert_eq!(
        env.decide(&id, "human:B").unwrap().decided_by.as_deref(),
        Some("human:B")
    );
    env.audit(&id, "human:B");
}
#[test]
fn egress_other_actions_wait_for_the_leader() {
    let env = Env::new();
    env.agent("L", "leader", "IDLE", PROJECT);
    env.agent("W", "worker", "IDLE", PROJECT);
    env.live_lease("L");
    for action in [
        "secrets_access",
        "protected_branch_merge",
        "production_deployment",
        "destructive_migration",
        "file_delete",
    ] {
        let id = env.request(action);
        let result = env.decide(&id, "agent:L").unwrap();
        assert_eq!(result.decided_by.as_deref(), Some("agent:L"), "{action}");
        // Only network_egress stamps a gate; every decide still audits the
        // real actor. Find this approval's event, not an earlier action's.
        let records = env.state.audit().read_tail(20, &mut |_| {}).unwrap();
        let event = records
            .iter()
            .rev()
            .find(|record| {
                record.action == "approval.decide"
                    && matches!(&record.data, JsonValue::Object(data) if data.get("approvalId") == Some(&text(&id)))
            })
            .unwrap();
        assert_eq!(event.actor, "agent:L", "{action}");
        let id = env.request(action);
        let error = env.decide(&id, "agent:W").unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{action}");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_required".into()
            )),
            "{action}"
        );
    }
}

#[test]
fn approval_lifecycle_uses_project_store() {
    use wefton_policy_rules::approval_rules::ApprovalGateRequest;
    use wefton_service::approval_store::{
        consume_approval, list_approvals, restore_approval, revoke_approval,
    };
    let env = Env::new();
    let id = env.request("file_delete");
    env.decide(&id, "human:B").unwrap();
    let gate = ApprovalGateRequest {
        project_id: PROJECT.into(),
        action: "file_delete".into(),
        scope: None,
        actor: "human:B".into(),
        session_id: None,
        session_generation: None,
        now: SystemTime::now(),
    };
    let consumed = consume_approval(&env.approvals, &gate, None, None);
    if consumed.is_err() {
        panic!(
            "consume: {consumed:?}; relay: {:?}",
            wefton_service::approval_store::relay_approval_audit(&env.approvals, &id)
        );
    }
    assert_eq!(consumed.unwrap().id, id);
    assert!(
        list_approvals(&env.approvals, PROJECT).unwrap()[0]
            .consumed_at
            .is_some()
    );
    assert!(
        restore_approval(&env.approvals, PROJECT, &id, "human:B", SystemTime::now())
            .unwrap()
            .is_some()
    );
    assert_eq!(
        revoke_approval(&env.approvals, &id, "human:B", SystemTime::now())
            .unwrap()
            .decision,
        ApprovalStatus::Revoked
    );
}

#[test]
fn egress_consume_by_worker_refused() {
    use wefton_policy_rules::approval_rules::ApprovalGateRequest;
    use wefton_service::approval_store::{
        GatedActionRequest, consume_approval, perform_gated_action,
    };
    let env = Env::new();
    for (id, role, status, project) in [
        ("W", "worker", "IDLE", PROJECT),
        ("R", "leader", "RETIRED", PROJECT),
        ("Q", "leader", "IDLE", "Q"),
    ] {
        env.agent(id, role, status, project);
    }
    let id = env.request("network_egress");
    env.decide(&id, "human:B").unwrap();
    for actor in ["agent:W", "agent:R", "agent:Q", "agent:missing"] {
        let gate = ApprovalGateRequest {
            project_id: PROJECT.into(),
            action: " NETWORK_EGRESS ".into(),
            scope: None,
            actor: actor.into(),
            session_id: None,
            session_generation: None,
            now: SystemTime::now(),
        };
        let e = consume_approval(&env.approvals, &gate, None, None).unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(
            e.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_required".into()
            )),
            "{actor}"
        );
        assert!(
            e.message.contains("needs the project leader"),
            "{actor}: {}",
            e.message
        );
        let req = GatedActionRequest {
            binding: None,
            project_id: PROJECT.into(),
            action: "network_egress".into(),
            actor: actor.into(),
            scope: None,
            now: SystemTime::now(),
        };
        let mut ran = false;
        let e = perform_gated_action(&env.approvals, &req, &mut || {
            ran = true;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Forbidden);
        assert!(!ran);
    }
    assert!(
        wefton_service::approval_store::list_approvals(&env.approvals, PROJECT).unwrap()[0]
            .consumed_at
            .is_none()
    );
}

#[test]
fn egress_consume_by_leader_passes_and_audits() {
    use wefton_service::approval_store::{GatedActionRequest, perform_gated_action};
    let env = Env::new();
    env.agent("L", "leader", "IDLE", PROJECT);
    let req = GatedActionRequest {
        binding: None,
        project_id: PROJECT.into(),
        action: "network_egress".into(),
        actor: "agent:L".into(),
        scope: None,
        now: SystemTime::now(),
    };
    let mut ran = false;
    let e = perform_gated_action(&env.approvals, &req, &mut || {
        ran = true;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::ApprovalRequired);
    assert!(!ran);
    let id = env.request("network_egress");
    env.decide(&id, "human:B").unwrap();
    perform_gated_action(&env.approvals, &req, &mut || {
        ran = true;
        Ok(())
    })
    .unwrap();
    assert!(ran);
    assert!(
        wefton_service::approval_store::list_approvals(&env.approvals, PROJECT).unwrap()[0]
            .consumed_at
            .is_some()
    );
    let records = env.state.audit().read_tail(20, &mut |_| {}).unwrap();
    let event = records
        .iter()
        .find(|r| r.action == "approval.consume")
        .unwrap();
    assert_eq!(event.actor, "agent:L");
    let JsonValue::Object(data) = &event.data else {
        panic!("audit data")
    };
    assert_eq!(data.get("gate"), Some(&text("B2-egress")));
    assert_eq!(data.get("approvalId"), Some(&text(&id)));
    ran = false;
    let e = perform_gated_action(&env.approvals, &req, &mut || {
        ran = true;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(e.code, ErrorCode::ApprovalRequired);
    assert!(!ran);
    let id = env.request("network_egress");
    env.decide(&id, "human:B").unwrap();
    let human = GatedActionRequest {
        binding: None,
        actor: "human:B".into(),
        now: SystemTime::now(),
        ..req
    };
    perform_gated_action(&env.approvals, &human, &mut || Ok(())).unwrap();
}

#[test]
fn consumed_approval_is_chained_with_its_action_record_on_the_file_store() {
    use wefton_review::review::run_ledger;
    use wefton_service::approval_store::{GatedActionRequest, perform_gated_action};
    const TASK: &str = "task_00000000000000000000000000000002";
    let env = Env::new();
    env.agent("L", "leader", "IDLE", PROJECT);
    let store = env.state.project_store(PROJECT).unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: BTreeMap::from([
                    (String::from("projectId"), text(PROJECT)),
                    (String::from("assignee"), text("L")),
                    (String::from("state"), text("IN_PROGRESS")),
                ]),
            },
        )
        .unwrap();
    let id = env.request("network_egress");
    env.decide(&id, "human:B").unwrap();
    let req = GatedActionRequest {
        binding: None,
        project_id: PROJECT.into(),
        action: "network_egress".into(),
        actor: "agent:L".into(),
        scope: None,
        now: SystemTime::now(),
    };
    perform_gated_action(&env.approvals, &req, &mut || Ok(())).unwrap();
    // One consumption left the consumed approval, its action record and
    // both chain links (plus the head) in the real store.
    let approval = store.get("approvals", &id).unwrap().unwrap();
    assert_eq!(approval.fields.get("consumedTaskId"), Some(&text(TASK)));
    assert!(matches!(
        approval.fields.get("ledgerBodyHash"),
        Some(JsonValue::String(_))
    ));
    let action_id = format!("execute:{id}");
    let action = store.get("action-audit", &action_id).unwrap().unwrap();
    assert_eq!(action.fields.get("approvalId"), Some(&text(&id)));
    assert_eq!(action.fields.get("taskId"), Some(&text(TASK)));
    assert_eq!(
        store.list("ledger-chain", &|_| true).unwrap().len(),
        3,
        "two links and the head"
    );
    run_ledger::verify_chain(store, PROJECT, TASK).expect("intact after consumption");
    let bodies = run_ledger::collect(store, PROJECT, TASK).unwrap();
    assert!(
        bodies.iter().any(|body| matches!(&body.body,
            JsonValue::Object(fields) if fields.get("approval_id") == Some(&text(&id)))),
        "the run's ledger shows the consumed approval"
    );
    // Editing the consumed approval before completion is detected, and so
    // is removing its action record.
    store
        .update("approvals", &id, None, &mut |row| {
            row.fields.insert("decidedBy".into(), text("human:Z"));
            Ok(None)
        })
        .unwrap();
    assert!(run_ledger::verify_chain(store, PROJECT, TASK).is_err());
    assert!(
        run_ledger::seal_completion(store, PROJECT, TASK, SystemTime::now()).is_err(),
        "completion sealed over an edited approval"
    );
}
