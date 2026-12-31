use super::*;

#[test]
fn e6_role_rights_table() {
    use wefton_session_rules::role_context::rights_of;
    let dispatcher = rights_of("dispatcher");
    assert_eq!(dispatcher.fs, "own dispatch pack read-only");
    assert_eq!(dispatcher.workspace, "none");
    assert_eq!(dispatcher.network, "on");
    let researcher = rights_of("researcher");
    assert_eq!(researcher.fs, "host read-only");
    assert_eq!(researcher.workspace, "none");
    assert_eq!(researcher.network, "on");
    let reviewer = rights_of("reviewer");
    assert_eq!(reviewer.fs, "host read-only");
    assert_eq!(
        reviewer.workspace,
        "one disposable copy wiped after verdict"
    );
    assert_eq!(reviewer.network, "on");
    // The integrator resolves conflicts with its model: network on, files
    // read-only with no workspace.
    let integrator = rights_of("integrator");
    assert_eq!(integrator.fs, "host read-only");
    assert_eq!(integrator.workspace, "none");
    assert_eq!(integrator.network, "on");
    for role in ["worker", "engineer"] {
        let worker = rights_of(role);
        assert_eq!(worker.fs, "host read-only");
        assert_eq!(worker.workspace, "own writable worktree");
        assert_eq!(worker.network, "on");
    }
}

#[test]
fn e6_role_limits_table() {
    use wefton_isolation_rules::iso_policy::{WorkAccess, role_limits};
    for role in ["worker", "engineer"] {
        assert!(matches!(
            role_limits(None, role, 1 << 33, 1).unwrap().work_access,
            WorkAccess::ReadWrite
        ));
    }
    for role in ["researcher", "dispatcher", "reviewer"] {
        assert!(matches!(
            role_limits(None, role, 1 << 33, 1).unwrap().work_access,
            WorkAccess::ReadOnly
        ));
    }
}

fn e2e_launch_pins(role: &str, run: &str, write: bool) -> RuntimeOpenRequest {
    let rig = e2e_rig(false, e2e_resources());
    *rig.agents.role.lock().unwrap() = role.into();
    let result = rig.session.run_host(&e2e_request(run, write));
    assert!(result.is_ok(), "{result:?}");
    rig.transport.opened.lock().unwrap().last().unwrap().clone()
}

#[test]
fn e6_dispatcher_launch_pins() {
    let opened = e2e_launch_pins("dispatcher", "run1", false);
    // Its own pack folder under the data folder, never the project repository.
    assert!(
        opened
            .cwd
            .ends_with(std::path::Path::new("dispatch-packs").join("p1").join("a1")),
        "{:?}",
        opened.cwd
    );
    assert_eq!(opened.write_access, RuntimeWriteAccess::Read);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Read);
}

#[test]
fn e6_researcher_launch_pins() {
    let opened = e2e_launch_pins("researcher", "run1", false);
    assert_eq!(opened.cwd, std::path::PathBuf::from("/repo"));
    assert_eq!(opened.write_access, RuntimeWriteAccess::Read);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Read);
}

#[test]
fn e6_worker_launch_pins() {
    let opened = e2e_launch_pins("worker", "run1", true);
    assert_eq!(opened.cwd, std::path::PathBuf::from("/fixture/work"));
    assert_eq!(opened.write_access, RuntimeWriteAccess::Write);
    assert_eq!(opened.scope.mode, RuntimeWriteAccess::Write);
}

fn e2e_review_copy_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("wefton-e2e-review-copy")
}

fn e2e_review_setup(rig: &E2eRig, run: &str) {
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.extend([
                ("message_id".into(), s("m1")),
                ("to".into(), s("a1")),
                ("type".into(), s("REVIEW_REQUEST")),
                ("task_id".into(), s("t1")),
                (
                    "body".into(),
                    JsonValue::Object(
                        [
                            ("text".into(), s("assembled prompt")),
                            ("kind".into(), s("review_request")),
                            ("taskId".into(), s("t1")),
                            ("reportRevision".into(), u(1)),
                            ("assigneeAgentId".into(), s("engineer1")),
                            ("worktree".into(), s("/worker/tree")),
                            ("reportSummary".into(), s("TASK_REPORT t1: complete")),
                        ]
                        .into(),
                    ),
                ),
            ]);
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), s("p1")),
                    ("reviewerAgentId".into(), s("a1")),
                    ("assignee".into(), s("engineer1")),
                    ("summary".into(), s("TASK_REPORT t1: complete")),
                    ("base".into(), s("base-sha")),
                    ("tip".into(), s("tip-sha")),
                    ("tier".into(), s("T2")),
                    ("reworkRound".into(), u(1)),
                    ("reportRevision".into(), u(1)),
                    ("reviewRequestMessageId".into(), s("m1")),
                    (
                        "reviewCopy".into(),
                        JsonValue::Object(
                            [
                                ("reviewerAgentId".into(), s("a1")),
                                ("reportRevision".into(), u(1)),
                                ("dir".into(), s(&e2e_review_copy_dir().to_string_lossy())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "runs",
            &InsertRecord {
                id: run.into(),
                fields: [
                    ("runId".into(), s(run)),
                    ("projectId".into(), s("p1")),
                    ("agentId".into(), s("a1")),
                    ("status".into(), s("queued")),
                    ("requestMessageId".into(), s("m1")),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[test]
fn e6_reviewer_launch_pins_and_fresh_conversation() {
    let shared = e2e_shared_state();
    let state = &shared.state;
    let seed = e2e_rig_on(&shared, false, e2e_resources());
    let first = seed.session.run_host(&e2e_request("run1", true));
    assert!(first.is_ok(), "{first:?}");
    assert!(
        state
            .project
            .get(
                &wefton_sessions::continuity::runtime_sessions_collection(),
                "a1"
            )
            .unwrap()
            .is_some(),
        "worker turn banks continuity"
    );
    let rig = e2e_rig_on_with_transport(&shared, true, e2e_resources(), seed.transport.clone());
    e2e_review_setup(&rig, "run2");
    *rig.agents.role.lock().unwrap() = "reviewer".into();
    let second = rig.session.run_host(&e2e_request("run2", false));
    assert!(second.is_ok(), "{second:?}");

    assert!(rig.transport.resumed.lock().unwrap().is_empty());
    let opened = rig.transport.opened.lock().unwrap();
    assert_eq!(opened.len(), 2);
    assert_eq!(opened[1].cwd, e2e_review_copy_dir());
    assert_eq!(opened[1].write_access, RuntimeWriteAccess::Write);
    assert_eq!(opened[1].scope.mode, RuntimeWriteAccess::Write);
    assert_eq!(
        *rig.transport.launched.lock().unwrap(),
        vec![
            "fixture-runtime-session".to_string(),
            "fixture-runtime-session-1".to_string()
        ]
    );
}

#[test]
fn e6_mount_planner_workspace() {
    use wefton::app_entry::current_policy::role_network;
    use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
    use wefton_contracts::platform_records::PlatformScope;
    use wefton_isolation_rules::iso_policy::{WorkAccess, normalize_sandbox, role_limits};
    use wefton_isolation_rules::mount_plan::{
        HostMaskInputs, MountAccess, MountPlan, compute_mounts,
    };
    fn doc(network: &str) -> JsonValue {
        JsonValue::Object(
            [
                ("kind".into(), s("container")),
                ("runtime".into(), s("bubblewrap")),
                ("executable".into(), s("/usr/bin/bwrap")),
                ("image".into(), s("name:tag")),
                ("network".into(), s(network)),
            ]
            .into_iter()
            .collect(),
        )
    }
    fn sandbox(network: &str) -> wefton_isolation_rules::iso_policy::SandboxPolicy {
        normalize_sandbox(&doc(network))
            .unwrap()
            .expect("sandbox parses")
    }
    fn access(role: &str) -> &'static str {
        match role_limits(None, role, 1 << 33, 1).unwrap().work_access {
            WorkAccess::ReadWrite => "rw",
            WorkAccess::ReadOnly => "ro",
        }
    }
    fn policy(
        role: &str,
        work_access: &str,
        roots: &[&str],
        sandbox: &wefton_isolation_rules::iso_policy::SandboxPolicy,
    ) -> EffectivePolicy {
        EffectivePolicy {
            interface_revision: String::new(),
            schema_version: 1,
            request_id: String::new(),
            scope: PlatformScope {
                os: String::new(),
                user_identity: String::new(),
                data_dir_identity: String::new(),
                project_id: None,
            },
            reason_code: String::new(),
            actor_ref: String::new(),
            authorization_revision: 0,
            policy_revision: 0,
            role: role.to_string(),
            work_access: work_access.to_string(),
            approved_root_identities: roots.iter().map(|s| s.to_string()).collect(),
            reference_roots: vec![],
            review_roots: vec![],
            data_mounts: vec![],
            git_metadata_roots: vec![],
            git_metadata_authority: None,
            state_identity: "state-1".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: String::new(),
            install_identity: String::new(),
            env_name_allowlist: vec![],
            secret_ref_names: vec![],
            network: NetworkPolicy {
                mode: sandbox.network.clone(),
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: std::collections::BTreeMap::new(),
            stop_intent_revision: 0,
        }
    }
    fn writable(mounts: &[MountPlan]) -> Vec<(String, String)> {
        let mut roots: Vec<_> = mounts
            .iter()
            .filter(|m| m.access == MountAccess::ReadWrite)
            .map(|m| (m.target.clone(), m.source.clone()))
            .collect();
        roots.sort();
        roots
    }
    let hosts = HostMaskInputs {
        user_homes: &[],
        data_dir: "/data/wefton",
        login_dirs: &[],
        host_login_dir: None,
    };

    let full = sandbox("full");
    let worker = policy("worker", access("worker"), &["/fixture/work"], &full);
    let mounts = compute_mounts(&worker, "worker", &hosts).unwrap();
    assert_eq!(
        writable(&mounts),
        vec![("/work".to_string(), "/fixture/work".to_string())]
    );

    let researcher = policy("researcher", access("researcher"), &["/repo"], &full);
    let mounts = compute_mounts(&researcher, "researcher", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());

    let reviewer = policy("reviewer", access("reviewer"), &["/review/copy"], &full);
    let mounts = compute_mounts(&reviewer, "reviewer", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());
    assert!(
        compute_mounts(
            &policy("reviewer", "rw", &["/review/copy"], &full),
            "reviewer",
            &hosts
        )
        .is_err()
    );

    assert_eq!(
        role_network("dispatcher", full.network.clone()),
        NetworkMode::None
    );

    assert_eq!(
        role_network("dispatcher", NetworkMode::Allowlist),
        NetworkMode::None
    );
    assert_eq!(
        role_network("dispatcher", NetworkMode::None),
        NetworkMode::None
    );
    assert_eq!(role_network("worker", NetworkMode::Full), NetworkMode::Full);
    // The integrator resolves conflicts with its model, so it follows the
    // project network like a worker instead of being forced offline; its file
    // access stays read-only.
    for project_network in [NetworkMode::Full, NetworkMode::Allowlist, NetworkMode::None] {
        assert_eq!(
            role_network("integrator", project_network.clone()),
            project_network
        );
    }
    assert_eq!(access("integrator"), "ro");
    let integrator = policy("integrator", access("integrator"), &["/repo"], &full);
    assert_eq!(integrator.network.mode, NetworkMode::Full);
    let mounts = compute_mounts(&integrator, "integrator", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());
    assert_eq!(
        role_network("researcher", NetworkMode::Allowlist),
        NetworkMode::Allowlist
    );
    assert_eq!(
        role_network("reviewer", NetworkMode::Full),
        NetworkMode::Full
    );
    // The dispatcher's network follows the project policy like every other role, and its whole
    // file view is its pack folder: no host view.
    let pack = "/data/dispatch-packs/proj/d1";
    let dispatcher = policy("dispatcher", access("dispatcher"), &[pack], &full);
    assert_eq!(dispatcher.network.mode, NetworkMode::Full);
    let mounts = compute_mounts(&dispatcher, "dispatcher", &hosts).unwrap();
    assert_eq!(writable(&mounts), Vec::<(String, String)>::new());
    assert_eq!(
        mounts
            .iter()
            .map(|m| (m.source.as_str(), m.target.as_str()))
            .collect::<Vec<_>>(),
        [(pack, "/work")]
    );
    assert!(
        compute_mounts(
            &policy("dispatcher", "rw", &[pack], &full),
            "dispatcher",
            &hosts
        )
        .is_err()
    );
    for (role, sandbox, root) in [
        ("worker", &full, "/fixture/work"),
        ("reviewer", &full, "/review/copy"),
        ("researcher", &full, "/repo"),
        ("integrator", &full, "/repo"),
    ] {
        let policy = policy(role, access(role), &[root], sandbox);
        let mounts = compute_mounts(&policy, role, &hosts).unwrap();
        let host: Vec<_> = mounts.iter().filter(|m| m.target == "/host").collect();
        assert_eq!(host.len(), 1, "{role}");
        assert_eq!(host[0].source, "");
        assert_eq!(host[0].access, MountAccess::ReadOnly);
    }
}

#[test]
fn e7_dispatcher_audit_actor() {
    use dispatch_fixture::{LEAD, PROJECT, WORKER_ID, audit_events};
    let (f, _first, _graph, h, _temp) = e2e_dispatch_graph(LEAD);
    let task = || {
        let mut request = dispatch_fixture::req(LEAD);
        request.assignee_agent_id = Some("d1".into());
        dispatch_fixture::must_create(&f, &request).id
    };
    let id = task();
    let dispatch = format!("DISPATCH {id}: seat worker-1; tier T2; review full; reviewer r1");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m1",
            Some(&crate::said_final(&dispatch))
        )
        .unwrap(),
        DispatchOutcome::Dispatched {
            seat: WORKER_ID.into()
        }
    );
    let id = task();
    let text = format!("RETURN {id}: needs detail");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m2",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::Returned { notified: true }
    );
    let id = task();
    let text = format!("SEATS_NEEDED {id}: worker x2");
    assert_eq!(
        apply_dispatch_reply(
            &h,
            PROJECT,
            "d1",
            &id,
            "m3",
            Some(&crate::said_final(&text))
        )
        .unwrap(),
        DispatchOutcome::SeatsNeeded { notified: true }
    );
    let mut seen = std::collections::BTreeSet::new();
    for event in audit_events(&f) {
        let JsonValue::Object(fields) = &event else {
            continue;
        };
        let action = match fields.get("action") {
            Some(JsonValue::String(action)) => action.clone(),
            _ => continue,
        };
        let actor = match fields.get("actor") {
            Some(JsonValue::String(actor)) => actor.clone(),
            _ => continue,
        };
        if action.starts_with("dispatch.")
            || matches!(
                action.as_str(),
                "task.dispatched" | "task.returned" | "task.seats_needed"
            )
        {
            assert_eq!(actor, "agent:d1", "{action}");
            seen.insert(action);
        } else if actor.contains("lead") {
            assert_eq!(action, "task.create", "{actor}");
        }
    }
    for action in ["task.dispatched", "task.returned", "task.seats_needed"] {
        assert!(seen.contains(action), "missing {action}");
    }
}
