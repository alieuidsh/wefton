#[test]
fn standalone_registration_plan_consumer_deferred() {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
    use wefton_contracts::platform_recovery_records::{RegistrationKind, RelaunchAccounting};
    use wefton_execution_ports::platform::RegistrationPlanRequest;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let request = RegistrationPlanRequest {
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
        operation_id: String::new(),
        requester_identity: String::new(),
        deadline: PlatformDeadline {
            operation_id: String::new(),
            phase: String::new(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
        registration_id: String::new(),
        install_record_id: String::new(),
        kind: RegistrationKind::LogonTask,
        os_object_identity: String::new(),
        owner_user_or_service_account: String::new(),
        executable_identity: String::new(),
        argv_template_ref: String::new(),
        working_directory_identity: String::new(),
        active_install_pointer_ref: String::new(),
        restart_policy_ref: String::new(),
        relaunch_attempt_ledger_ref: String::new(),
        relaunch_accounting: RelaunchAccounting::Native,
        desired_enabled: false,
        confirmed_choice_revision: 0,
        privilege_requirement: String::new(),
        setup_resume: false,
    };
    let error = wefton_host_state::registration::plan_registration(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "registration_plan_not_in_first_release".into()
        ))
    );
}
