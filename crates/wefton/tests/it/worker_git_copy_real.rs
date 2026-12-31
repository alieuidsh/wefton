#![cfg(target_os = "linux")]
#[allow(dead_code, unused_imports)]
#[path = "../../../projects/tests/it/u_c4_projects_d_project_store.rs"]
mod project_store_fixtures;

#[allow(dead_code, unused_imports)]
#[path = "../../../service/tests/it/u_c4_service_b2_orch_service.rs"]
mod service_fixture;

use std::path::Path;
use std::sync::Arc;
use wefton_feature_ports::intake::{EffectAuthorization, EffectScope};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_state_ports::store::StatePorts;

const COPY_PROJECT: &str = "proj_11111111111111111111111111111111";
const OTHER_PROJECT: &str = "proj_22222222222222222222222222222222";

#[test]
fn projects_owner_prepares_and_retires_copy_with_native_adapters() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project_store_fixtures::real_worker_git_copy::prepares_and_retires_independent_copy_of_packed_repo(
        &root,
        |data| wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap(),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
        project_store_fixtures::real_worker_git_copy::fixture_effects,
    );
}

fn text(value: &str) -> V {
    V::String(value.into())
}

fn production_authorizer(_root: &Path) -> (Arc<dyn StatePorts>, Arc<dyn EffectAuthorization>) {
    let mut extra = Vec::new();
    for project in [COPY_PROJECT, OTHER_PROJECT] {
        extra.push((
            "projects".to_owned(),
            project.to_owned(),
            vec![("name".to_owned(), text(project))],
        ));
    }
    for (id, project, role, status) in [
        ("copy-leader", COPY_PROJECT, "leader", "ACTIVE"),
        ("copy-worker", COPY_PROJECT, "worker", "ACTIVE"),
        ("copy-retired", COPY_PROJECT, "leader", "RETIRED"),
        ("copy-stranger", OTHER_PROJECT, "leader", "ACTIVE"),
    ] {
        extra.push((
            "agents".to_owned(),
            id.to_owned(),
            vec![
                ("projectId".to_owned(), text(project)),
                ("role".to_owned(), text(role)),
                ("status".to_owned(), text(status)),
            ],
        ));
    }
    let (state, service) = service_fixture::verifier_fixture::setup_with(extra);
    (state, Arc::new(service))
}

#[test]
fn projects_owner_copy_is_authorized_by_the_production_authorizer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    project_store_fixtures::real_worker_git_copy::prepares_and_retires_independent_copy_of_packed_repo(
        &root,
        |data| wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap(),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
        |root, project| {
            assert_eq!(project, COPY_PROJECT);
            production_authorizer(root).1
        },
    );
}

fn copy_scope(root: &Path, project: &str) -> EffectScope {
    EffectScope {
        project_id: Some(project.into()),
        task_id: None,
        workspace_root: Some(root.join("data").join(project)),
        workspace_identity: Some("ei1:parent".into()),
        resource: Some("worker space".into()),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    }
}

fn reason(error: &WeftonError) -> &V {
    error.details.get("reason").expect("reason")
}

#[test]
fn production_authorizer_binds_copy_effects_to_principal_scope_and_revision() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (state, authorizer) = production_authorizer(&root);
    let scope = copy_scope(&root, COPY_PROJECT);
    for operation in ["worker_git.prepare", "worker_git.release"] {
        for principal in ["human:tester", "agent:copy-leader"] {
            let evidence = authorizer
                .authorize_effect(principal, operation, &scope)
                .unwrap();
            assert_eq!(evidence.authorization_revision, 1);
            assert_eq!(evidence.scope, scope);
            let mut calls = 0;
            authorizer
                .with_effect(&evidence, principal, operation, &scope, &mut || {
                    calls += 1;
                    Ok(())
                })
                .unwrap();
            assert_eq!(calls, 1);
            let error = authorizer
                .with_effect(&evidence, principal, operation, &scope, &mut || {
                    calls += 1;
                    Ok(())
                })
                .unwrap_err();
            assert_eq!(reason(&error), &text("evidence_unknown"));
            assert_eq!(calls, 1);
        }
    }
    let missing = copy_scope(&root, "proj_missing");
    let refusals = [
        ("agent:copy-worker", scope.clone(), "grant_denied"),
        ("agent:copy-retired", scope.clone(), "agent_retired"),
        ("agent:ghost", scope.clone(), "agent_retired"),
        ("agent:copy-stranger", scope.clone(), "scope_mismatch"),
        ("human:tester", missing, "scope_mismatch"),
        ("nobody", scope.clone(), "invalid_principal"),
    ];
    for (principal, scope, expected) in refusals {
        let error = authorizer
            .authorize_effect(principal, "worker_git.prepare", &scope)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{principal}");
        assert_eq!(reason(&error), &text(expected), "{principal}");
    }
    let mut wide = scope.clone();
    wide.runtime_id = Some("runtime.r".into());
    let mut relative = scope.clone();
    relative.workspace_root = Some("relative".into());
    let mut unpinned = scope.clone();
    unpinned.workspace_identity = None;
    for scope in [wide, relative, unpinned] {
        let error = authorizer
            .authorize_effect("human:tester", "worker_git.prepare", &scope)
            .unwrap_err();
        assert_eq!(reason(&error), &text("scope_mismatch"));
    }
    let error = authorizer
        .authorize_effect("human:tester", "worker_git.other", &scope)
        .unwrap_err();
    assert_eq!(reason(&error), &text("unknown_operation"));

    let evidence = authorizer
        .authorize_effect("human:tester", "worker_git.prepare", &scope)
        .unwrap();
    let mut other = scope.clone();
    other.resource = Some("another".into());
    let mut calls = 0;
    let error = authorizer
        .with_effect(
            &evidence,
            "human:tester",
            "worker_git.prepare",
            &other,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(reason(&error), &text("scope_mismatch"));
    assert_eq!(calls, 0);

    let evidence = authorizer
        .authorize_effect("agent:copy-leader", "worker_git.release", &scope)
        .unwrap();
    state
        .store()
        .update("effect-authorization", "current", Some(1), &mut |row| {
            let mut next = row.clone();
            next.fields.insert(
                "authorizationRevision".into(),
                V::Number(JsonNumber::Unsigned(2)),
            );
            Ok(Some(next))
        })
        .unwrap();
    let error = authorizer
        .with_effect(
            &evidence,
            "agent:copy-leader",
            "worker_git.release",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    assert_eq!(reason(&error), &text("authorization_revision_changed"));
    assert_eq!(calls, 0);
}
