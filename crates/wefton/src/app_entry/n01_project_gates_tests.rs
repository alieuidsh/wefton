use super::super::n01_project::{CopyPorts, open_project as open_n01};
use super::super::{execution_inputs, state_inputs};
use super::{Allow, NoPaths, environment, source};
use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_feature_ports::projects::SandboxSetRequest;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_projects::project_store::{
    ChecksSetRequest, OpenProjectRequest, ProjectStore, open_project, project_limits,
    set_project_checks, set_project_limits, set_project_sandbox,
};
use wefton_state_ports::store::{InsertRecord, StatePorts};

const LEADER: &str = "agent_0123456789abcdef0123456789abcde1";
const WORKER: &str = "agent_0123456789abcdef0123456789abcde2";
const HUMAN: &str = "human:alex";

fn j(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
        serde_json::Value::Number(n) => JsonValue::Number(match (n.as_u64(), n.as_i64()) {
            (Some(u), _) => JsonNumber::Unsigned(u),
            (None, Some(i)) => JsonNumber::Signed(i),
            _ => JsonNumber::Float(n.as_f64().unwrap_or_default()),
        }),
        serde_json::Value::String(s) => JsonValue::String(s),
        serde_json::Value::Array(items) => JsonValue::Array(items.into_iter().map(j).collect()),
        serde_json::Value::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, j(v))).collect())
        }
    }
}

const BWRAP_SANDBOX: &str = r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#;
fn with_store<T>(
    root: &std::path::Path,
    run: impl FnOnce(&ProjectStore, &Arc<dyn StatePorts>) -> T,
) -> T {
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };
    let state_dir = root.join("state");
    std::fs::create_dir_all(state_dir.join("locks")).unwrap();
    std::fs::write(state_dir.join("sandbox.json"), BWRAP_SANDBOX).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: state_dir,
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (state, _) = state_inputs::state_inputs(&context, &handles).unwrap();
    let (execution, _) = execution_inputs::create(&handles, &context, &state, None).unwrap();
    let agents: Arc<dyn wefton_feature_ports::agents::AgentService> = Arc::new(
        wefton_agents::agent_registry::agent_registry(state.state.clone(), execution.clock.clone()),
    );
    let store = wefton_projects::project_store::project_store(
        state.state.clone(),
        agents,
        execution.clock.clone(),
        execution.status_exclusion.clone(),
        (handles.clone(), handles.clone()),
        (handles.clone(), execution.backend.clone()),
        (
            execution.process.clone(),
            (
                Arc::new(NoPaths),
                execution.child_environment.clone(),
                "linux".to_string(),
                execution.git_run.clone(),
            ),
        ),
    );
    run(&store, &state.state)
}

fn agent(id: &str) -> String {
    format!("agent:{id}")
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

fn add_agent(state: &Arc<dyn StatePorts>, project: &str, id: &str, role: &str) {
    let fields: BTreeMap<String, JsonValue> = [
        ("projectId", project),
        ("role", role),
        ("status", "IDLE"),
        ("name", role),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), JsonValue::String(v.to_string())))
    .collect();
    let row = InsertRecord {
        id: id.to_string(),
        fields,
    };
    let scoped = state
        .project_store(project)
        .and_then(|store| store.insert("agents", &row));
    if scoped.is_err() {
        state.store().insert("agents", &row).unwrap();
    }
}

fn project(store: &ProjectStore, state: &Arc<dyn StatePorts>, name: &str) -> String {
    let opened = open_project(
        store,
        &OpenProjectRequest {
            checks_source: None,
            name: name.into(),
            repo: None,
            policy: None,
            actor: HUMAN.into(),
            now: std::time::SystemTime::now(),
            main_ref: None,
            verified_git_folder: None,
        },
    )
    .unwrap();
    add_agent(state, &opened.id, LEADER, "leader");
    add_agent(state, &opened.id, WORKER, "worker");
    opened.id
}

fn audited(state: &Arc<dyn StatePorts>, action: &str, actor: &str) -> BTreeMap<String, JsonValue> {
    let events = state.audit().read_since(0, &mut |_| {}).unwrap();
    let event = events
        .iter()
        .rev()
        .find(|event| event.action == action && event.actor == actor)
        .unwrap_or_else(|| panic!("no {action} event by {actor}"));
    let JsonValue::Object(data) = &event.data else {
        panic!("audit data is not an object")
    };
    if data.contains_key("gate") {
        assert_eq!(data.get("actor"), Some(&JsonValue::String(actor.into())));
    }
    data.clone()
}

fn gate_of(data: &BTreeMap<String, JsonValue>) -> String {
    match data.get("gate") {
        Some(JsonValue::String(gate)) => gate.clone(),
        other => panic!("gate missing: {other:?}"),
    }
}

fn run(test: impl FnOnce(&ProjectStore, &Arc<dyn StatePorts>, &str)) {
    let root = tempfile::tempdir().unwrap();
    with_store(&root.path().canonicalize().unwrap(), |store, state| {
        let id = project(store, state, "alpha");
        test(store, state, &id);
    });
}

fn sandbox(network: &str, image: &str) -> JsonValue {
    j(
        serde_json::json!({"kind": "container", "runtime": "bubblewrap", "executable": "/usr/bin/bwrap",
        "image": image, "network": network}),
    )
}

fn sandbox_request(actor: &str, project: &str, sandbox: Option<JsonValue>) -> SandboxSetRequest {
    SandboxSetRequest {
        actor: actor.into(),
        project_id: project.into(),
        sandbox,
        replace_gpu_windows: false,
        requested_by: None,
        requested_action: "project.sandbox.set".into(),
    }
}

fn checks_request(actor: &str, project: &str) -> ChecksSetRequest {
    ChecksSetRequest {
        actor: actor.into(),
        project_id: project.into(),
        checks: Some(j(
            serde_json::json!({"unit": {"argv": ["cargo", "test", "--workspace"]}}),
        )),
        sandbox_checks: None,
        required_checks: Some(vec!["unit".into()]),
    }
}

fn limits(store: &ProjectStore, actor: &str, project: &str, value: serde_json::Value, patch: bool) {
    set_project_limits(store, actor, project, &j(value), patch, None).unwrap();
}

fn limits_error(
    store: &ProjectStore,
    actor: &str,
    project: &str,
    value: serde_json::Value,
    patch: bool,
) -> WeftonError {
    set_project_limits(store, actor, project, &j(value), patch, None).unwrap_err()
}

#[test]
fn mem_worker_memory_set_enforced_and_reported() {
    use wefton_projects::project_store::effective_project_limits;
    run(|store, _, id| {
        let effective = effective_project_limits(store, id).unwrap();
        let memory = match &effective {
            JsonValue::Object(map) => map.get("memory").cloned().unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        };
        let worker = match &memory {
            JsonValue::Object(map) => map.get("worker").cloned().unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        };
        assert_eq!(worker, JsonValue::String("6g".into()), "{effective:?}");
        limits(
            store,
            HUMAN,
            id,
            serde_json::json!({"memory": {"worker": "6g"}}),
            true,
        );
        let effective = effective_project_limits(store, id).unwrap();
        let stored = project_limits(store, id).unwrap();
        assert!(format!("{stored:?}").contains("6g"), "{stored:?}");
        assert!(format!("{effective:?}").contains("6g"), "{effective:?}");
        let error = limits_error(
            store,
            HUMAN,
            id,
            serde_json::json!({"memory": {"worker": "64g"}}),
            true,
        );
        assert_eq!(reason(&error), Some("memory_invalid"));
        assert!(error.message.contains("必須"), "{}", error.message);
        let error = limits_error(store, HUMAN, id, serde_json::json!({"memory": "6g"}), true);
        assert_eq!(reason(&error), Some("memory_invalid"));
    });
}

#[test]
fn mem_sandbox_memory_fixed_at_open() {
    run(|store, _, id| {
        let mut with_memory = match sandbox("none", "a:1") {
            JsonValue::Object(map) => map,
            _ => panic!("sandbox must be an object"),
        };
        with_memory.insert("memory".to_string(), JsonValue::String("6g".to_string()));
        let error = set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(JsonValue::Object(with_memory))),
        )
        .unwrap_err();
        assert_eq!(reason(&error), Some("sandbox_memory_fixed_at_open"));
        assert!(
            error.message.contains("project limits set memory.worker"),
            "{}",
            error.message
        );
        assert!(error.message.contains("記憶體"), "{}", error.message);
    });
}

#[test]
fn mem_sandbox_cpus_pids_roles_accepted() {
    run(|store, _, id| {
        let mut with_cpus = match sandbox("none", "a:1") {
            JsonValue::Object(map) => map,
            _ => panic!("sandbox must be an object"),
        };
        with_cpus.insert("cpus".to_string(), j(serde_json::json!(2)));
        let saved = set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(JsonValue::Object(with_cpus))),
        )
        .expect("cpus-only sandbox set stays accepted");
        assert_eq!(
            match saved.sandbox.as_ref() {
                Some(JsonValue::Object(map)) => map.get("cpus"),
                _ => None,
            },
            Some(&j(serde_json::json!(2))),
            "{saved:?}"
        );

        let mut with_pids = match sandbox("none", "a:1") {
            JsonValue::Object(map) => map,
            _ => panic!("sandbox must be an object"),
        };
        with_pids.insert("pidsLimit".to_string(), j(serde_json::json!(512)));
        let saved = set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(JsonValue::Object(with_pids))),
        )
        .expect("pidsLimit-only sandbox set stays accepted");
        assert_eq!(
            match saved.sandbox.as_ref() {
                Some(JsonValue::Object(map)) => map.get("pidsLimit"),
                _ => None,
            },
            Some(&j(serde_json::json!(512))),
            "{saved:?}"
        );

        let mut with_roles = match sandbox("none", "a:1") {
            JsonValue::Object(map) => map,
            _ => panic!("sandbox must be an object"),
        };
        with_roles.insert(
            "roles".to_string(),
            j(serde_json::json!({"worker": {"cpus": 4}})),
        );
        let saved = set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(JsonValue::Object(with_roles))),
        )
        .expect("roles without memory stay accepted");
        assert_eq!(
            match saved.sandbox.as_ref() {
                Some(JsonValue::Object(map)) => map.get("roles"),
                _ => None,
            },
            Some(&j(serde_json::json!({"worker": {"cpus": 4}}))),
            "{saved:?}"
        );
    });
}

#[test]
fn mem_sandbox_nested_role_memory_refused() {
    run(|store, _, id| {
        let mut with_role_memory = match sandbox("none", "a:1") {
            JsonValue::Object(map) => map,
            _ => panic!("sandbox must be an object"),
        };
        with_role_memory.insert(
            "roles".to_string(),
            j(serde_json::json!({"worker": {"memory": "8g"}})),
        );
        let error = set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(JsonValue::Object(with_role_memory))),
        )
        .unwrap_err();
        assert_eq!(reason(&error), Some("sandbox_memory_fixed_at_open"));
    });
}

fn n01_open(
    actor_role: Option<&str>,
) -> (
    Result<String, WeftonError>,
    bool,
    Option<BTreeMap<String, JsonValue>>,
) {
    let root = tempfile::tempdir().unwrap();
    let mut source = source(root.path());
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&source.root).unwrap());
    let allocator = wefton_projects::worktree_alloc::writer_worktree_alloc(
        Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        )),
        filesystem.clone(),
        environment(),
        "linux",
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let ports = CopyPorts {
        allocator: &allocator,
        filesystem: filesystem.as_ref(),
        effect: &Allow,
        owner_agent_id: "agent",
    };
    with_store(&source.root, |store, state| {
        project(store, state, "home");
        if let Some(role) = actor_role {
            source.request.actor = agent(if role == "leader" { LEADER } else { WORKER });
        }
        let outcome = open_n01(
            store,
            &source.request,
            &source.worktree,
            &source.data,
            &source.evidence,
            &environment(),
            &ports,
        )
        .map(|(project, _)| project.id);
        let event = outcome
            .is_ok()
            .then(|| audited(state, "project.open", &source.request.actor));
        (outcome, source.worktree.exists(), event)
    })
}

#[test]
fn gpj_b12_leader_agent_passes_and_audits() {
    let (opened, copied, event) = n01_open(Some("leader"));
    assert!(opened.is_ok(), "{opened:?}");
    assert!(copied);
    assert_eq!(gate_of(&event.unwrap()), "B12");
    let (opened, copied, event) = n01_open(None);
    assert!(opened.is_ok() && copied, "{opened:?}");
    assert_eq!(gate_of(&event.unwrap()), "B12");
}

#[test]
fn gpj_worker_agent_refused_b12() {
    let (opened, copied, _) = n01_open(Some("worker"));
    let error = opened.unwrap_err();
    assert_eq!(reason(&error), Some("leader_required"));
    assert!(
        error.message.contains("needs the project leader"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("wefton message send"),
        "{}",
        error.message
    );
    assert!(!copied);
}

#[test]
fn gpj_b18_leader_agent_passes_and_audits() {
    run(|store, state, id| {
        let first = sandbox("full", "a:1");
        set_project_sandbox(
            store,
            &sandbox_request(&agent(LEADER), id, Some(first.clone())),
        )
        .unwrap();
        let data = audited(state, "project.sandbox.set", &agent(LEADER));
        assert_eq!(gate_of(&data), "B18");
        assert_eq!(data.get("before"), Some(&JsonValue::Null));
        assert_eq!(data.get("after"), Some(&first));
        let stricter = sandbox("none", "a:2");
        set_project_sandbox(
            store,
            &sandbox_request(&agent(LEADER), id, Some(stricter.clone())),
        )
        .unwrap();
        let data = audited(state, "project.sandbox.set", &agent(LEADER));
        assert_eq!(data.get("before"), Some(&first));
        assert_eq!(data.get("after"), Some(&stricter));
        set_project_sandbox(
            store,
            &sandbox_request(&agent(LEADER), id, Some(stricter.clone())),
        )
        .unwrap();
        set_project_sandbox(store, &sandbox_request(HUMAN, id, Some(stricter))).unwrap();
        assert_eq!(
            gate_of(&audited(state, "project.sandbox.set", HUMAN)),
            "B18"
        );
    });
}

#[test]
fn gpj_sandbox_weaker_choice_by_agent_refused() {
    run(|store, _, id| {
        set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(sandbox("none", "a:1"))),
        )
        .unwrap();
        for weaker in [
            None,
            Some(sandbox("full", "a:1")),
            Some(j(
                serde_json::json!({"kind": "container", "runtime": "bubblewrap",
                "executable": "/usr/bin/bwrap", "image": "a:1", "network": "allowlist"}),
            )),
        ] {
            let error = set_project_sandbox(store, &sandbox_request(&agent(LEADER), id, weaker))
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert_eq!(reason(&error), Some("leader_required"));
            assert!(
                error.message.contains("needs the project leader"),
                "{}",
                error.message
            );
        }
    });
}

#[test]
fn gpj_sandbox_weaker_choice_by_human_passes() {
    run(|store, state, id| {
        set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(sandbox("none", "a:1"))),
        )
        .unwrap();
        set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(sandbox("full", "a:1"))),
        )
        .unwrap();
        set_project_sandbox(store, &sandbox_request(HUMAN, id, None)).unwrap();
        let data = audited(state, "project.sandbox.set", HUMAN);
        assert_eq!(data.get("before"), Some(&sandbox("full", "a:1")));
        assert_eq!(data.get("after"), Some(&JsonValue::Null));
    });
}

#[test]
fn gpj_worker_agent_refused_b18() {
    run(|store, _, id| {
        let request = sandbox_request(&agent(WORKER), id, Some(sandbox("none", "a:1")));
        let error = set_project_sandbox(store, &request).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason(&error), Some("leader_required"));
    });
}

#[test]
fn gpj_b19_leader_agent_passes_and_audits() {
    run(|store, state, id| {
        set_project_checks(store, &checks_request(&agent(LEADER), id)).unwrap();
        assert_eq!(
            gate_of(&audited(state, "policy.checks_set", &agent(LEADER))),
            "B19"
        );
        set_project_checks(store, &checks_request(HUMAN, id)).unwrap();
        assert_eq!(gate_of(&audited(state, "policy.checks_set", HUMAN)), "B19");
    });
}

#[test]
fn safe_checks_leader_add_only() {
    run(|store, state, id| {
        set_project_checks(store, &checks_request(&agent(LEADER), id)).unwrap();
        assert_eq!(
            gate_of(&audited(state, "policy.checks_set", &agent(LEADER))),
            "B19"
        );
        let mut request = checks_request(&agent(LEADER), id);
        request.checks = Some(j(serde_json::json!({"unit": {"argv": ["false"]}})));
        assert_eq!(
            set_project_checks(store, &request).unwrap_err().code,
            ErrorCode::Forbidden
        );
        request.checks = Some(j(serde_json::json!({})));
        request.required_checks = Some(vec![]);
        assert_eq!(
            set_project_checks(store, &request).unwrap_err().code,
            ErrorCode::Forbidden
        );
        request.checks = None;
        assert_eq!(
            set_project_checks(store, &request).unwrap_err().code,
            ErrorCode::Forbidden
        );
        request.actor = HUMAN.into();
        request.sandbox_checks = Some(j(serde_json::json!({"isolated": {"argv": ["true"]}})));
        request.required_checks = Some(vec!["unit".into(), "isolated".into()]);
        set_project_checks(store, &request).unwrap();
        request.actor = agent(LEADER);
        request.sandbox_checks = Some(j(serde_json::json!({"isolated": {"argv": ["false"]}})));
        assert_eq!(
            set_project_checks(store, &request).unwrap_err().code,
            ErrorCode::Forbidden
        );
        request.sandbox_checks = Some(j(serde_json::json!({})));
        request.required_checks = Some(vec!["unit".into()]);
        assert_eq!(
            set_project_checks(store, &request).unwrap_err().code,
            ErrorCode::Forbidden
        );
        request.actor = HUMAN.into();
        set_project_checks(store, &request).unwrap();
        assert_eq!(gate_of(&audited(state, "policy.checks_set", HUMAN)), "B19");
    });
}

#[test]
fn safe_checks_snake_case_required_checks_preserved() {
    let root = tempfile::tempdir().unwrap();
    with_store(&root.path().canonicalize().unwrap(), |store, state| {
        let opened = open_project(store, &OpenProjectRequest {
            checks_source: None,
            name: "snake".into(), repo: None, actor: HUMAN.into(), now: std::time::SystemTime::now(),
            main_ref: None,
            policy: Some(j(serde_json::json!({"sandbox_checks": {"isolated": {"argv": ["sh", "-n", "check.sh"]}}, "required_checks": ["isolated"]}))),
            verified_git_folder: None,
        }).unwrap();
        add_agent(state, &opened.id, LEADER, "leader");
        let task = wefton_state_ports::store::StoredRecord {
            id: "task".into(),
            version: 1,
            fields: BTreeMap::from([("state".into(), JsonValue::String("REPORTED".into()))]),
        };
        assert!(wefton_review::verify_checks::has_runner_checks(
            &opened.policy,
            &task
        ));
        let mut req = ChecksSetRequest {
            actor: agent(LEADER),
            project_id: opened.id,
            checks: None,
            sandbox_checks: Some(j(
                serde_json::json!({"isolated": {"argv": ["sh", "-n", "check.sh"]}, "extra": {"argv": ["true"]}}),
            )),
            required_checks: None,
        };
        req.required_checks = Some(vec![]);
        assert_eq!(
            set_project_checks(store, &req).unwrap_err().code,
            ErrorCode::Forbidden
        );
        req.required_checks = None;
        let updated = set_project_checks(store, &req).unwrap();
        assert!(wefton_review::verify_checks::has_runner_checks(
            &updated.policy,
            &task
        ));
        let JsonValue::Object(policy) = &updated.policy else {
            panic!("policy")
        };
        assert!(!policy.contains_key("required_checks"));
        assert_eq!(policy["requiredChecks"], j(serde_json::json!(["isolated"])));
        let data = audited(state, "policy.checks_set", &agent(LEADER));
        let JsonValue::Object(before) = &data["before"] else {
            panic!("before")
        };
        assert_eq!(before["requiredChecks"], j(serde_json::json!(["isolated"])));
        req.required_checks = Some(vec![]);
        assert_eq!(
            set_project_checks(store, &req).unwrap_err().code,
            ErrorCode::Forbidden
        );
    });
}

#[test]
fn safe_checks_agent_cannot_shadow_sandbox_check() {
    run(|store, _, id| {
        let mut req = ChecksSetRequest {
            actor: HUMAN.into(),
            project_id: id.into(),
            checks: None,
            sandbox_checks: Some(j(
                serde_json::json!({"isolated": {"argv": ["sh", "-n", "check.sh"]}}),
            )),
            required_checks: Some(vec!["isolated".into()]),
        };
        set_project_checks(store, &req).unwrap();
        req.actor = agent(LEADER);
        req.checks = Some(j(serde_json::json!({"isolated": {"argv": ["true"]}})));
        req.sandbox_checks = None;
        req.required_checks = None;
        assert_eq!(
            set_project_checks(store, &req).unwrap_err().code,
            ErrorCode::Forbidden
        );
        req.actor = HUMAN.into();
        let changed = set_project_checks(store, &req).unwrap();
        assert!(
            !wefton_review::verify_checks::check_definition_of(&changed.policy, "isolated")
                .unwrap()
                .sandbox
        );
        req.actor = agent(LEADER);
        req.checks = Some(j(
            serde_json::json!({"isolated": {"argv": ["true"]}, "host": {"argv": ["true"]}}),
        ));
        req.sandbox_checks = Some(j(
            serde_json::json!({"isolated": {"argv": ["sh", "-n", "check.sh"]}, "host": {"argv": ["true"]}}),
        ));
        set_project_checks(store, &req).unwrap();
        req.actor = HUMAN.into();
        req.checks = Some(j(
            serde_json::json!({"isolated": {"argv": ["true"]}, "host": {"argv": ["true"]}, "only_host": {"argv": ["true"]}}),
        ));
        set_project_checks(store, &req).unwrap();
        req.actor = agent(LEADER);
        req.checks = None;
        req.sandbox_checks = Some(j(
            serde_json::json!({"isolated": {"argv": ["sh", "-n", "check.sh"]}, "host": {"argv": ["true"]}, "only_host": {"argv": ["true"]}}),
        ));
        assert_eq!(
            set_project_checks(store, &req).unwrap_err().code,
            ErrorCode::Forbidden
        );
    });
}

#[test]
fn gpj_check_command_in_audit() {
    run(|store, state, id| {
        set_project_checks(store, &checks_request(&agent(LEADER), id)).unwrap();
        let data = audited(state, "policy.checks_set", &agent(LEADER));
        let after = data.get("after").unwrap();
        assert_eq!(
            after,
            &j(serde_json::json!({
                "checks": {"unit": {"argv": ["cargo", "test", "--workspace"]}},
                "sandbox_checks": {},
                "requiredChecks": ["unit"],
            }))
        );
        let before = data.get("before").unwrap();
        assert_eq!(
            before,
            &j(serde_json::json!({"checks": {}, "sandbox_checks": {}, "requiredChecks": []}))
        );
    });
}

#[test]
fn gpj_worker_agent_refused_b19() {
    run(|store, _, id| {
        let error = set_project_checks(store, &checks_request(&agent(WORKER), id)).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason(&error), Some("leader_required"));
        assert!(
            error.message.contains("needs the project leader"),
            "{}",
            error.message
        );
    });
}

#[test]
fn gpj_b20_leader_agent_passes_and_audits() {
    run(|store, state, id| {
        limits(
            store,
            HUMAN,
            id,
            serde_json::json!({"heartbeat_s": 30}),
            true,
        );
        assert_eq!(gate_of(&audited(state, "policy.limits_set", HUMAN)), "B20");
        limits(
            store,
            &agent(LEADER),
            id,
            serde_json::json!({"heartbeat_s": 20}),
            true,
        );
        let data = audited(state, "policy.limits_set", &agent(LEADER));
        assert_eq!(gate_of(&data), "B20");
        assert_eq!(
            data.get("changes"),
            Some(&j(
                serde_json::json!({"heartbeat_s": {"before": 30, "after": 20}})
            ))
        );
        assert_eq!(
            project_limits(store, id).unwrap(),
            j(serde_json::json!({"heartbeat_s": 20}))
        );
    });
}

#[test]
fn gpj_worker_agent_refused_b20() {
    run(|store, _, id| {
        let error = limits_error(
            store,
            &agent(WORKER),
            id,
            serde_json::json!({"heartbeat_s": 20}),
            true,
        );
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason(&error), Some("leader_required"));
    });
}

#[test]
fn settings_are_changed_by_a_person_or_the_leader_and_nobody_else() {
    run(|store, state, id| {
        let others = [
            ("reviewer", "agent_0123456789abcdef0123456789abcd11"),
            ("researcher", "agent_0123456789abcdef0123456789abcd12"),
            ("dispatcher", "agent_0123456789abcdef0123456789abcd13"),
        ];
        for (role, agent_id) in others {
            add_agent(state, id, agent_id, role);
        }
        let changes = [
            ("memory", serde_json::json!({"worker": "8g"})),
            (
                "budget",
                serde_json::json!({"default": {"max_turns": 5, "window_minutes": 60}}),
            ),
            ("runner", serde_json::json!({"maxConcurrent": 3})),
            ("retention", serde_json::json!({"run_log_days": 30})),
            ("session", serde_json::json!({"stall_minutes": 5})),
            ("project_env", serde_json::json!({"max_bases": 2})),
            ("accounting", serde_json::json!({"enabled": true})),
            (
                "images",
                serde_json::json!({"auto_update_with_project_env": true}),
            ),
        ];
        for (key, value) in changes {
            let input = serde_json::json!({key: value});
            for agent_id in others.iter().map(|(_, id)| *id).chain([WORKER]) {
                for patch in [true, false] {
                    let error = limits_error(store, &agent(agent_id), id, input.clone(), patch);
                    assert_eq!(error.code, ErrorCode::Forbidden, "{key} {agent_id}");
                    assert_eq!(reason(&error), Some("leader_required"));
                }
            }
            if matches!(key, "images" | "accounting" | "project_env") {
                for actor in [agent(LEADER), HUMAN.to_owned()] {
                    let error = limits_error(store, &actor, id, input.clone(), true);
                    assert_eq!(reason(&error), Some("limit_retired"));
                }
                continue;
            }
            limits(store, &agent(LEADER), id, input.clone(), true);
            let data = audited(state, "policy.limits_set", &agent(LEADER));
            let Some(JsonValue::Object(changed)) = data.get("changes") else {
                panic!("no changes: {data:?}")
            };
            assert!(changed.contains_key(key), "{changed:?}");
            limits(store, HUMAN, id, input, true);
        }
    });
}

#[test]
fn gpj_b22_retired_image_setting_never_audits_a_change() {
    run(|store, state, id| {
        for (actor, enabled) in [(agent(LEADER), true), (HUMAN.to_owned(), false)] {
            let input = serde_json::json!({"images": {"auto_update_with_project_env": enabled}});
            let error = limits_error(store, &actor, id, input, false);
            assert_eq!(reason(&error), Some("limit_retired"));
        }
        let events = state.audit().read_tail(32, &mut |_| {}).unwrap();
        assert!(
            events
                .iter()
                .all(|event| event.action != "policy.limits_set")
        );
    });
}

#[test]
fn gpj_worker_agent_refused_b22() {
    run(|store, _, id| {
        let on = serde_json::json!({"images": {"auto_update_with_project_env": true}});
        let error = limits_error(store, &agent(WORKER), id, on, false);
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason(&error), Some("leader_required"));
    });
}

fn policy_open(store: &ProjectStore, actor: &str, name: &str) -> Result<String, WeftonError> {
    let policy = j(serde_json::json!({
        "checks": {"unit": {"argv": ["cargo", "test"]}},
        "requiredChecks": ["unit"],
    }));
    open_project(
        store,
        &OpenProjectRequest {
            checks_source: None,
            name: name.into(),
            repo: None,
            policy: Some(policy),
            actor: actor.into(),
            now: std::time::SystemTime::now(),
            main_ref: None,
            verified_git_folder: None,
        },
    )
    .map(|project| project.id)
}

#[test]
fn gpj_b23_leader_agent_passes_and_audits() {
    run(|store, state, _| {
        policy_open(store, &agent(LEADER), "beta").unwrap();
        let data = audited(state, "project.open", &agent(LEADER));
        assert_eq!(gate_of(&data), "B12");
        assert_eq!(
            data.get("policyGate"),
            Some(&JsonValue::String("B23".into()))
        );
        assert!(matches!(data.get("policyDigest"), Some(JsonValue::String(d)) if d.len() == 64));
        policy_open(store, HUMAN, "gamma").unwrap();
        let data = audited(state, "project.open", HUMAN);
        assert_eq!(
            data.get("policyGate"),
            Some(&JsonValue::String("B23".into()))
        );
    });
}

#[test]
fn gpj_worker_agent_refused_b23() {
    run(|store, _, _| {
        for actor in [
            agent(WORKER),
            "agent:agent_0123456789abcdef0123456789abcde9".into(),
            "mallory".into(),
        ] {
            let error = policy_open(store, &actor, "delta").unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
            assert_eq!(reason(&error), Some("leader_required"), "{actor}");
            assert!(
                error.message.contains("needs the project leader"),
                "{actor}: {}",
                error.message
            );
        }
    });
}

#[test]
fn project_open_policy_matrix_live_leader() {
    run(|store, state, id| {
        // The live holder weakens the sandbox and removes checks like a
        // person (red before: human_required); anybody else is refused with
        // leader_required, naming the holder.
        let leases = wefton_agents::lease_store::lease_store(
            state.clone(),
            std::time::Duration::from_secs(3600),
        )
        .unwrap();
        wefton_agents::lease_store::acquire_lease(
            &leases,
            id,
            LEADER,
            HUMAN,
            std::time::Duration::from_secs(3600),
            std::time::SystemTime::now(),
        )
        .unwrap();
        set_project_sandbox(
            store,
            &sandbox_request(HUMAN, id, Some(sandbox("none", "a:1"))),
        )
        .unwrap();
        set_project_sandbox(
            store,
            &sandbox_request(&agent(LEADER), id, Some(sandbox("full", "a:1"))),
        )
        .unwrap();
        let error = set_project_sandbox(
            store,
            &sandbox_request(&agent(WORKER), id, Some(sandbox("none", "a:1"))),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(reason(&error), Some("leader_required"));
        assert!(error.message.contains(LEADER), "{}", error.message);
        assert!(
            error.message.contains("wefton message send"),
            "{}",
            error.message
        );
        set_project_checks(store, &checks_request(HUMAN, id)).unwrap();
        let mut remove = checks_request(&agent(LEADER), id);
        remove.checks = Some(j(serde_json::json!({})));
        remove.required_checks = Some(vec![]);
        set_project_checks(store, &remove).unwrap();
        let data = audited(state, "policy.checks_set", &agent(LEADER));
        assert_eq!(gate_of(&data), "B19");
    });
}
