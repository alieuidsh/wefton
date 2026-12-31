use std::sync::Arc;
use std::time::Duration;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{RegistrationKind, RelaunchAccounting};
use wefton_execution_ports::platform::RegistrationPort;
use wefton_feature_ports::setup::{RegistrationPlanRequest, SetupService};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::registration::HostRegistrationWriter;
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

#[test]
#[cfg_attr(
    windows,
    ignore = "credential store on Windows lands with WIN-CRED-STORE"
)]
fn setup_service_plan_refuses_unavailable_registration() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 1024 * 1024,
        }),
        open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 1024 * 1024,
        }),
        Box::new(filesystem),
        Box::new(credentials),
    );
    let service = wefton_setup::startup_choice::setup_inventory(
        Arc::new(state),
        Arc::new(HostRegistrationWriter),
    );
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: "user".into(),
        data_dir_identity: "root".into(),
        project_id: None,
    };
    let request = RegistrationPlanRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope,
        reason_code: "preview".into(),
        operation_id: "operation".into(),
        requester_identity: "user".into(),
        deadline: PlatformDeadline {
            operation_id: "operation".into(),
            phase: "plan".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        registration_id: "registration".into(),
        install_record_id: "install".into(),
        kind: RegistrationKind::UserUnit,
        os_object_identity: "unit".into(),
        owner_user_or_service_account: "user".into(),
        executable_identity: "executable".into(),
        argv_template_ref: "argv".into(),
        working_directory_identity: "directory".into(),
        active_install_pointer_ref: "pointer".into(),
        restart_policy_ref: "policy".into(),
        relaunch_attempt_ledger_ref: "ledger".into(),
        relaunch_accounting: RelaunchAccounting::Combined,
        desired_enabled: true,
        confirmed_choice_revision: 1,
        setup_resume: false,
        privilege_requirement: "user".into(),
    };
    let error = service.plan(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "registration_plan_not_in_first_release".into()
        ))
    );
}

fn inventory() -> (
    tempfile::TempDir,
    wefton_setup::startup_choice::SetupInventory,
) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 1024 * 1024,
        }),
        open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 1024 * 1024,
        }),
        Box::new(filesystem),
        Box::new(credentials),
    );
    let service = wefton_setup::startup_choice::setup_inventory(
        Arc::new(state),
        Arc::new(HostRegistrationWriter),
    );
    (temp, service)
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "user".into(),
        data_dir_identity: "root".into(),
        project_id: None,
    }
}
fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "operation".into(),
        phase: "plan".into(),
        remaining_ms: 1000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}
fn claim() -> wefton_contracts::platform_tree_records::LifecycleClaim {
    wefton_contracts::platform_tree_records::LifecycleClaim {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: "test".into(),
        data_dir_identity: "root".into(),
        owner_identity: "user".into(),
        owner_epoch: 1,
        fencing_revision: 1,
        resource_identity: "registration".into(),
        claim_ref: "claim".into(),
    }
}

#[test]
#[cfg_attr(
    windows,
    ignore = "credential store on Windows lands with WIN-CRED-STORE"
)]
fn setup_service_apply_refuses_unavailable_registration() {
    let (_temp, service) = inventory();
    let request = wefton_feature_ports::setup::RegistrationApplyRequest {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "test".into(),
        scope: scope(),
        reason_code: "test".into(),
        operation_id: "test".into(),
        requester_identity: "test".into(),
        deadline: deadline(),
        registration_id: "test".into(),
        install_record_id: "test".into(),
        expected_record_revision: 1,
        kind: RegistrationKind::UserUnit,
        os_object_identity: "test".into(),
        owner_user_or_service_account: "test".into(),
        executable_identity: "test".into(),
        created_by_wefton: true,
        argv_template_ref: "test".into(),
        working_directory_identity: "test".into(),
        active_install_pointer_ref: "test".into(),
        restart_policy_ref: "test".into(),
        relaunch_attempt_ledger_ref: "test".into(),
        relaunch_accounting: RelaunchAccounting::Combined,
        desired_enabled: true,
        confirmed_choice_revision: 1,
        content_identity: "test".into(),
        setup_resume: false,
        privilege_requirement: "test".into(),
    };
    let upstream = service.apply(&request, &claim()).unwrap_err();
    assert_eq!(upstream.code, ErrorCode::InvalidInput, "{upstream:?}");
    assert_eq!(
        upstream.message,
        "collection requires a different store scope"
    );
    let request = wefton_execution_ports::platform::RegistrationApplyRequest {
        interface_revision: request.interface_revision,
        schema_version: request.schema_version,
        request_id: request.request_id,
        scope: request.scope,
        reason_code: request.reason_code,
        operation_id: request.operation_id,
        requester_identity: request.requester_identity,
        deadline: request.deadline,
        registration_id: request.registration_id,
        install_record_id: request.install_record_id,
        expected_record_revision: request.expected_record_revision,
        kind: request.kind,
        os_object_identity: request.os_object_identity,
        owner_user_or_service_account: request.owner_user_or_service_account,
        created_by_wefton: request.created_by_wefton,
        executable_identity: request.executable_identity,
        argv_template_ref: request.argv_template_ref,
        working_directory_identity: request.working_directory_identity,
        active_install_pointer_ref: request.active_install_pointer_ref,
        restart_policy_ref: request.restart_policy_ref,
        relaunch_attempt_ledger_ref: request.relaunch_attempt_ledger_ref,
        relaunch_accounting: request.relaunch_accounting,
        desired_enabled: request.desired_enabled,
        confirmed_choice_revision: request.confirmed_choice_revision,
        content_identity: request.content_identity,
        setup_resume: request.setup_resume,
        privilege_requirement: request.privilege_requirement,
    };
    let error = HostRegistrationWriter
        .apply(&request, &claim())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(error.message, "startup registration is unavailable");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "credential store on Windows lands with WIN-CRED-STORE"
)]
fn setup_service_disable_refuses_unavailable_registration() {
    let (_temp, service) = inventory();
    let request = wefton_feature_ports::setup::RegistrationDisableRequest {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "test".into(),
        scope: scope(),
        reason_code: "test".into(),
        operation_id: "test".into(),
        requester_identity: "test".into(),
        deadline: deadline(),
        registration_id: "test".into(),
        install_record_id: "test".into(),
        expected_record_revision: 1,
        kind: RegistrationKind::UserUnit,
        os_object_identity: "test".into(),
        owner_user_or_service_account: "test".into(),
        executable_identity: "test".into(),
        active_install_pointer_ref: "test".into(),
        desired_enabled: false,
        confirmed_choice_revision: 1,
        content_identity: "test".into(),
        setup_resume: false,
        privilege_requirement: "test".into(),
    };
    let upstream = service.disable(&request, &claim()).unwrap_err();
    assert_eq!(upstream.code, ErrorCode::InvalidInput, "{upstream:?}");
    assert_eq!(
        upstream.message,
        "collection requires a different store scope"
    );
    let request = wefton_execution_ports::platform::RegistrationDisableRequest {
        interface_revision: request.interface_revision,
        schema_version: request.schema_version,
        request_id: request.request_id,
        scope: request.scope,
        reason_code: request.reason_code,
        operation_id: request.operation_id,
        requester_identity: request.requester_identity,
        deadline: request.deadline,
        registration_id: request.registration_id,
        install_record_id: request.install_record_id,
        expected_record_revision: request.expected_record_revision,
        kind: request.kind,
        os_object_identity: request.os_object_identity,
        owner_user_or_service_account: request.owner_user_or_service_account,
        executable_identity: request.executable_identity,
        active_install_pointer_ref: request.active_install_pointer_ref,
        desired_enabled: request.desired_enabled,
        confirmed_choice_revision: request.confirmed_choice_revision,
        content_identity: request.content_identity,
        setup_resume: request.setup_resume,
        privilege_requirement: request.privilege_requirement,
    };
    let error = HostRegistrationWriter
        .disable(&request, &claim())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(error.message, "startup registration is unavailable");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "credential store on Windows lands with WIN-CRED-STORE"
)]
fn setup_service_remove_refuses_unavailable_registration() {
    let (_temp, service) = inventory();
    let request = wefton_feature_ports::setup::RegistrationRemoveRequest {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "test".into(),
        scope: scope(),
        reason_code: "test".into(),
        operation_id: "test".into(),
        requester_identity: "test".into(),
        deadline: deadline(),
        registration_id: "test".into(),
        install_record_id: "test".into(),
        expected_record_revision: 1,
        kind: RegistrationKind::UserUnit,
        os_object_identity: "test".into(),
        owner_user_or_service_account: "test".into(),
        executable_identity: "test".into(),
        active_install_pointer_ref: "test".into(),
        desired_enabled: false,
        confirmed_choice_revision: 1,
        content_identity: "test".into(),
        setup_resume: false,
        privilege_requirement: "test".into(),
        relaunch_attempt_ledger_ref: "test".into(),
    };
    let error = service.remove(&request, &claim()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
    assert_eq!(error.message, "startup registration is unavailable");
}
