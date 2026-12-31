#[path = "u_n01_app_entry/constructors.rs"]
mod constructors;

#[test]
fn app_constructor_order() {
    assert!(
        constructors::app_constructor_order(),
        "app_constructor_order"
    );
}

#[test]
fn app_uniform_special_entries() {
    assert!(
        constructors::app_uniform_special_entries(),
        "app_uniform_special_entries"
    );
}

#[path = "u_n01_app_entry/fixtures.rs"]
mod fixtures;
#[cfg(target_os = "linux")]
#[path = "u_n01_app_entry/principal.rs"]
mod principal;

#[cfg(target_os = "linux")]
#[test]
fn app_principal_ready() {
    assert!(principal::app_principal_ready(), "app_principal_ready");
}
#[cfg(target_os = "linux")]
#[test]
fn app_principal_not_ready() {
    assert!(
        principal::app_principal_not_ready(),
        "app_principal_not_ready"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_principal_no_folder() {
    assert!(
        principal::app_principal_no_folder(),
        "app_principal_no_folder"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_principal_plan_error() {
    assert!(
        principal::app_principal_plan_error(),
        "app_principal_plan_error"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_principal_status_error() {
    assert!(
        principal::app_principal_status_error(),
        "app_principal_status_error"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_principal_runtime_partition() {
    assert!(
        principal::app_principal_runtime_partition(),
        "app_principal_runtime_partition"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_principal_raw_bytes() {
    assert!(
        principal::app_principal_raw_bytes(),
        "app_principal_raw_bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn app_principal_owner_dropped() {
    assert!(
        principal::app_principal_owner_dropped(),
        "app_principal_owner_dropped"
    );
}
#[path = "u_n01_app_entry/login_table.rs"]
mod login_table;

#[test]
fn login_table_looks_logged_in() {
    assert!(
        login_table::login_table_looks_logged_in(),
        "login_table_looks_logged_in"
    );
}
#[test]
fn login_table_writes_one() {
    assert!(
        login_table::login_table_writes_one(),
        "login_table_writes_one"
    );
}
#[test]
fn login_table_failed_folders() {
    assert!(
        login_table::login_table_failed_folders(),
        "login_table_failed_folders"
    );
}
#[test]
fn login_table_replaces_untrusted() {
    assert!(
        login_table::login_table_replaces_untrusted(),
        "login_table_replaces_untrusted"
    );
}
#[test]
fn login_table_shapes() {
    assert!(login_table::login_table_shapes(), "login_table_shapes");
}
#[test]
fn login_table_unknown_id() {
    assert!(
        login_table::login_table_unknown_id(),
        "login_table_unknown_id"
    );
}
#[cfg(unix)]
#[test]
fn login_table_non_utf8() {
    assert!(login_table::login_table_non_utf8(), "login_table_non_utf8");
}
#[test]
fn login_table_std_folder() {
    assert!(
        login_table::login_table_std_folder(),
        "login_table_std_folder"
    );
}
#[test]
fn login_table_readback() {
    assert!(login_table::login_table_readback(), "login_table_readback");
}

#[path = "u_n01_app_entry/probe_inputs.rs"]
mod probe_inputs;
#[cfg(target_os = "linux")]
#[test]
fn app_context_lazy_complete() {
    assert!(
        probe_inputs::app_context_lazy_complete(),
        "app_context_lazy_complete"
    );
}
#[test]
fn app_context_missing_fact() {
    assert!(
        probe_inputs::app_context_missing_fact(),
        "app_context_missing_fact"
    );
}
#[test]
fn app_context_foreign_runtime() {
    assert!(
        probe_inputs::app_context_foreign_runtime(),
        "app_context_foreign_runtime"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_context_second_read() {
    assert!(
        probe_inputs::app_context_second_read(),
        "app_context_second_read"
    );
}
#[cfg(target_os = "linux")]
#[test]
fn app_context_detail_privacy() {
    assert!(
        probe_inputs::app_context_detail_privacy(),
        "app_context_detail_privacy"
    );
}

#[allow(dead_code)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
pub mod lifecycle_fixtures;

mod lifecycle_real_store {
    use super::lifecycle_fixtures::{RecordingClock, RecordingExecution, graph_fixtures};
    use std::sync::Arc;
    use wefton_contracts::platform_tree_records as tree;
    use wefton_state_ports::store::StatePorts;

    #[test]
    fn i04_claim_uses_real_project_store() {
        use wefton_feature_ports::lifecycle::{LifecycleClaimReleaseRequest, LifecycleService};
        use wefton_state_ports::store::InsertRecord;
        use wefton_storage::{st_audit_log, st_store};
        let root = std::env::temp_dir().join(format!("wefton-i04-real-{}", std::process::id()));
        let state = Arc::new(st_store::storage_state_ports(
            st_store::open_file_store(st_store::FileStoreOptions {
                dir: root.clone(),
                lock_timeout: std::time::Duration::from_secs(2),
                max_cache_bytes: 0,
            }),
            st_audit_log::open_audit_log(st_audit_log::AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout: std::time::Duration::from_secs(2),
                max_segment_bytes: 4096,
            }),
            Box::new(RecordingExecution::default()),
            Box::new(RecordingExecution::default()),
        ));
        let id = "project_0123456789abcdef0123456789abcdef";
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: id.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let clock = Arc::new(RecordingClock::default());
        let exec = Arc::new(RecordingExecution::default());
        let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
        let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
        let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
            state.clone(),
            clock,
        ));
        let owner = wefton_lifecycle::supervisor::supervisor(
            state.clone(),
            exec.clone(),
            exec,
            handles.clone(),
            handles.clone(),
            handles,
            ledger,
        );
        let mut request = graph_fixtures::acquire();
        request.interface_revision = "S15-IF-2".into();
        request.scope.project_id = Some(id.into());
        request.requester_identity = request.owner_identity.clone();
        request.data_dir_identity = request.scope.data_dir_identity.clone();
        request.deadline.operation_id = request.operation_id.clone();
        request.deadline.remaining_ms = 2_000;
        let first = owner.acquire_claim(&request).unwrap();
        assert_eq!(first.status, tree::LifecycleClaimStatus::Acquired);
        let claim = first.claim.unwrap();
        assert_eq!(claim.fencing_revision, 1);
        assert_eq!(
            owner.acquire_claim(&request).unwrap().status,
            tree::LifecycleClaimStatus::Busy
        );
        let mut release = LifecycleClaimReleaseRequest {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            operation_id: request.operation_id.clone(),
            requester_identity: request.requester_identity.clone(),
            deadline: request.deadline.clone(),
            data_dir_identity: request.data_dir_identity.clone(),
            owner_identity: request.owner_identity.clone(),
            owner_epoch: request.owner_epoch,
            fencing_revision: claim.fencing_revision,
            resource_identity: request.resource_identity.clone(),
            claim_ref: claim.claim_ref,
        };
        assert_eq!(
            owner.release_claim(&release).unwrap().status,
            tree::LifecycleClaimStatus::Released
        );
        request.expected_fencing_revision = 1;
        let claim = owner.acquire_claim(&request).unwrap().claim.unwrap();
        assert_eq!(claim.fencing_revision, 2);
        release.fencing_revision = claim.fencing_revision;
        release.claim_ref = claim.claim_ref;
        assert_eq!(
            owner.release_claim(&release).unwrap().status,
            tree::LifecycleClaimStatus::Released
        );
        drop(owner);
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }
}
