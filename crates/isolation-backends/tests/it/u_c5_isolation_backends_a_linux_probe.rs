use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeResult, BackendProbeStatus,
    ClockEvidence, EnforcementCapabilityEvidence, EnforcementCapabilityLevel, PlatformDeadline,
    PlatformScope,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::backend_registry::IsolationBackendKind;
use wefton_isolation_backends::linux_probe::{
    LinuxProbeItem, gather_prerequisites, linux_probe_bound_ms, map_to_i01, probe_item,
};

const FOUR: [&str; 4] = ["bwrap_binaries", "namespaces", "mappings", "kernel_policy"];

fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "s15-op-1".to_string(),
        phase: "probe".to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

fn request(required: &[&str], remaining_ms: u64) -> BackendProbeRequest {
    BackendProbeRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "s15-request-1".to_string(),
        scope: PlatformScope {
            os: "linux".to_string(),
            user_identity: "s15-user".to_string(),
            data_dir_identity: "s15-data".to_string(),
            project_id: Some("s15-project".to_string()),
        },
        reason_code: "probe".to_string(),
        required_capabilities: required.iter().map(|s| s.to_string()).collect(),
        integration_identity: BackendIntegrationIdentity {
            backend_id: "linux-bubblewrap".to_string(),
            sdk_or_helper_version: "0".to_string(),
            policy_contract_version: "1.0.0".to_string(),
        },
        deadline: deadline(remaining_ms),
        cancel_ref: "c1".to_string(),
    }
}

fn ev(
    name: &str,
    level: EnforcementCapabilityLevel,
    evidence_ref: &str,
) -> EnforcementCapabilityEvidence {
    EnforcementCapabilityEvidence {
        name: name.to_string(),
        level,
        evidence_ref: evidence_ref.to_string(),
        preserved_gpu_semantics: Vec::new(),
    }
}

fn all_native() -> Vec<EnforcementCapabilityEvidence> {
    vec![
        ev(
            "bwrap_binaries",
            EnforcementCapabilityLevel::Native,
            "bwrap",
        ),
        ev(
            "namespaces",
            EnforcementCapabilityLevel::Native,
            "max_user_namespaces",
        ),
        ev("mappings", EnforcementCapabilityLevel::Native, "uid_map"),
        ev(
            "kernel_policy",
            EnforcementCapabilityLevel::Native,
            "apparmor_restrict_unprivileged_userns",
        ),
    ]
}

fn with_level(name: &str, level: EnforcementCapabilityLevel) -> Vec<EnforcementCapabilityEvidence> {
    all_native()
        .into_iter()
        .map(|entry| {
            if entry.name == name {
                EnforcementCapabilityEvidence {
                    level: clone_level(&level),
                    preserved_gpu_semantics: Vec::new(),
                    ..entry
                }
            } else {
                entry
            }
        })
        .collect()
}

fn clone_level(level: &EnforcementCapabilityLevel) -> EnforcementCapabilityLevel {
    match level {
        EnforcementCapabilityLevel::Native => EnforcementCapabilityLevel::Native,
        EnforcementCapabilityLevel::Partial => EnforcementCapabilityLevel::Partial,
        EnforcementCapabilityLevel::Absent => EnforcementCapabilityLevel::Absent,
        EnforcementCapabilityLevel::Unverified => EnforcementCapabilityLevel::Unverified,
    }
}

fn status_label(status: &BackendProbeStatus) -> &'static str {
    match status {
        BackendProbeStatus::Supported => "Supported",
        BackendProbeStatus::Unsupported => "Unsupported",
        BackendProbeStatus::Unconfirmed => "Unconfirmed",
    }
}

fn level_label(level: &EnforcementCapabilityLevel) -> &'static str {
    match level {
        EnforcementCapabilityLevel::Native => "Native",
        EnforcementCapabilityLevel::Partial => "Partial",
        EnforcementCapabilityLevel::Absent => "Absent",
        EnforcementCapabilityLevel::Unverified => "Unverified",
    }
}

fn levels_named(result: &BackendProbeResult, name: &str) -> Vec<&'static str> {
    result
        .capabilities
        .iter()
        .filter(|entry| entry.name == name)
        .map(|entry| level_label(&entry.level))
        .collect()
}

fn refs_named(result: &BackendProbeResult, name: &str) -> Vec<String> {
    result
        .capabilities
        .iter()
        .filter(|entry| entry.name == name)
        .map(|entry| entry.evidence_ref.clone())
        .collect()
}

fn expect_result(r: Result<BackendProbeResult, WeftonError>) -> BackendProbeResult {
    match r {
        Ok(result) => result,
        Err(error) => panic!("expected a probe result, got error {:?}", error.code),
    }
}

fn expect_error<T>(r: Result<T, WeftonError>) -> WeftonError {
    match r {
        Ok(_) => panic!("expected a refusal, got a value"),
        Err(error) => error,
    }
}

fn reason_of(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

#[test]
fn l_probe_bound_10s() {
    assert_eq!(linux_probe_bound_ms(), 10000);
}

#[test]
fn l_ns_all_native_supported() {
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &all_native(),
    ));
    assert_eq!(status_label(&r.status), "Supported");
    assert!(r.fix_keys.is_empty());
}

#[test]
fn l_ns_denied_namespace_unsupported_with_remedy() {
    let evidence = with_level("namespaces", EnforcementCapabilityLevel::Absent);
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
    assert!(!r.fix_keys.is_empty());
    assert_eq!(levels_named(&r, "namespaces"), vec!["Absent"]);
}

#[test]
fn l_ns_version_only_is_not_supported() {
    let evidence = with_level("namespaces", EnforcementCapabilityLevel::Unverified);
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unconfirmed");
}

#[test]
fn l_rf1_denied_mount_reports_actual_capability() {
    let evidence = with_level("kernel_policy", EnforcementCapabilityLevel::Absent);
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
    assert_eq!(levels_named(&r, "kernel_policy"), vec!["Absent"]);
    assert_eq!(levels_named(&r, "namespaces"), vec!["Native"]);
}

#[test]
fn l_missing_component_not_supported() {
    let evidence = vec![
        ev(
            "bwrap_binaries",
            EnforcementCapabilityLevel::Absent,
            "bwrap",
        ),
        ev(
            "namespaces",
            EnforcementCapabilityLevel::Native,
            "max_user_namespaces",
        ),
        ev("mappings", EnforcementCapabilityLevel::Native, "uid_map"),
        ev(
            "kernel_policy",
            EnforcementCapabilityLevel::Native,
            "apparmor_restrict_unprivileged_userns",
        ),
    ];
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
    assert_eq!(refs_named(&r, "bwrap_binaries"), vec!["bwrap".to_string()]);
    assert!(!refs_named(&r, "bwrap_binaries")[0].contains('/'));
    assert!(!r.fix_keys.is_empty());
}

#[test]
fn l_absent_required_evidence_not_supported() {
    let evidence: Vec<EnforcementCapabilityEvidence> = all_native()
        .into_iter()
        .filter(|entry| entry.name != "kernel_policy")
        .collect();
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unconfirmed");
}

#[test]
fn l_partial_outside_subset_unsupported() {
    let evidence = with_level("mappings", EnforcementCapabilityLevel::Partial);
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
}

#[test]
fn l_caps_rlimit_only_not_hard_cap() {
    let evidence = vec![ev(
        "resource_limits",
        EnforcementCapabilityLevel::Partial,
        "rlimit",
    )];
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&["resource_limits"], 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
}

#[test]
fn l_foreground_service_absence_not_refusal() {
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &all_native(),
    ));
    assert_eq!(status_label(&r.status), "Supported");
}

#[test]
fn l_map_result_header() {
    let req = request(&FOUR, 10000);
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &req,
        &all_native(),
    ));
    assert_eq!(r.interface_revision, "S15-IF-2");
    assert_eq!(r.schema_version, 1);
    assert_eq!(r.request_id, req.request_id);
}

#[test]
fn l_probe_item_expired_deadline() {
    let error = expect_error(probe_item(
        IsolationBackendKind::Bubblewrap,
        LinuxProbeItem::ExactBinaries,
        &deadline(0),
    ));
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("deadline".to_string())),
        "refusal reason must be deadline"
    );
}

#[test]
fn l_probe_item_absolute_deadline_passed() {
    let mut d = deadline(10000);
    d.absolute_not_after_utc = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1));
    let error = expect_error(probe_item(
        IsolationBackendKind::Bubblewrap,
        LinuxProbeItem::ExactBinaries,
        &d,
    ));
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("deadline".to_string())),
        "refusal reason must be deadline"
    );
}

#[test]
fn l_gather_absolute_deadline_passed() {
    let mut r = request(&[], 10000);
    r.deadline.absolute_not_after_utc =
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1));
    let error = expect_error(gather_prerequisites(IsolationBackendKind::Bubblewrap, &r));
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("deadline".to_string())),
        "refusal reason must be deadline"
    );
}

#[test]
fn l_probe_item_absolute_deadline_future_control() {
    let mut d = deadline(10000);
    d.absolute_not_after_utc =
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(4_102_444_800));
    let result = probe_item(
        IsolationBackendKind::Bubblewrap,
        LinuxProbeItem::ExactBinaries,
        &d,
    );
    assert!(
        result.is_ok(),
        "a future absolute deadline must not refuse the probe"
    );
}

#[test]
fn l_gather_absolute_deadline_future_control() {
    let mut r = request(&[], 10000);
    r.deadline.absolute_not_after_utc =
        Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(4_102_444_800));
    let result = gather_prerequisites(IsolationBackendKind::Bubblewrap, &r);
    assert!(
        result.is_ok(),
        "a future absolute deadline must not refuse gathering"
    );
}

#[test]
fn l_gather_one_entry_per_probe_item() {
    let entries = match gather_prerequisites(IsolationBackendKind::Bubblewrap, &request(&[], 10000))
    {
        Ok(entries) => entries,
        Err(error) => panic!("expected entries, got {:?}", error.code),
    };
    assert_eq!(entries.len(), 4);
    let names: std::collections::BTreeSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names.len(), 4);
}

#[test]
fn s05_review_probe_reviewer_access_denied() {
    let evidence = vec![ev(
        "reviewer_access",
        EnforcementCapabilityLevel::Absent,
        "read_only_control",
    )];
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&["reviewer_access"], 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
    assert!(!r.fix_keys.is_empty());
}

#[test]
fn x_probe_item_valid_control() {
    let e = match probe_item(
        IsolationBackendKind::Bubblewrap,
        LinuxProbeItem::ExactBinaries,
        &deadline(10000),
    ) {
        Ok(e) => e,
        Err(error) => panic!("expected evidence, got {:?}", error.code),
    };
    assert_eq!(e.name, "bwrap_binaries");
    assert_eq!(e.evidence_ref, "bwrap");
    assert!(matches!(
        e.level,
        EnforcementCapabilityLevel::Native | EnforcementCapabilityLevel::Absent
    ));
}

#[test]
fn x_probe_item_names_per_item() {
    let name_of = |item: LinuxProbeItem| match probe_item(
        IsolationBackendKind::Bubblewrap,
        item,
        &deadline(10000),
    ) {
        Ok(e) => e.name,
        Err(error) => panic!("expected evidence, got {:?}", error.code),
    };
    assert_eq!(name_of(LinuxProbeItem::ExactBinaries), "bwrap_binaries");
    assert_eq!(name_of(LinuxProbeItem::NamespaceCreation), "namespaces");
    assert_eq!(name_of(LinuxProbeItem::Mappings), "mappings");
    assert_eq!(name_of(LinuxProbeItem::KernelPolicy), "kernel_policy");
}

#[test]
fn x_probe_item_process_container_refused() {
    let error = expect_error(probe_item(
        IsolationBackendKind::ProcessContainer,
        LinuxProbeItem::ExactBinaries,
        &deadline(10000),
    ));
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("unsupported".to_string())),
        "refusal reason must be unsupported"
    );
}

#[test]
fn x_probe_item_zero_budget_refused() {
    let error = expect_error(probe_item(
        IsolationBackendKind::Bubblewrap,
        LinuxProbeItem::KernelPolicy,
        &deadline(0),
    ));
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("deadline".to_string())),
        "refusal reason must be deadline"
    );
}

#[test]
fn x_probe_item_one_and_two_ms() {
    for ms in [1u64, 2u64] {
        let e = match probe_item(
            IsolationBackendKind::Bubblewrap,
            LinuxProbeItem::ExactBinaries,
            &deadline(ms),
        ) {
            Ok(e) => e,
            Err(error) => panic!("expected evidence at {ms} ms, got {:?}", error.code),
        };
        assert_eq!(e.name, "bwrap_binaries");
    }
}

#[test]
fn x_gather_process_container_refused() {
    let error = expect_error(gather_prerequisites(
        IsolationBackendKind::ProcessContainer,
        &request(&[], 10000),
    ));
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("unsupported".to_string())),
        "refusal reason must be unsupported"
    );
}

#[test]
fn x_gather_bubblewrap_candidate() {
    let names = |candidate: IsolationBackendKind| -> Vec<String> {
        match gather_prerequisites(candidate, &request(&[], 10000)) {
            Ok(entries) => entries.into_iter().map(|e| e.name).collect(),
            Err(error) => panic!("expected entries, got {:?}", error.code),
        }
    };
    let bwrap = names(IsolationBackendKind::Bubblewrap);
    assert_eq!(bwrap.len(), 4);
    assert!(bwrap.contains(&"bwrap_binaries".to_string()));
}

#[test]
fn x_gather_zero_budget_refused() {
    let error = expect_error(gather_prerequisites(
        IsolationBackendKind::Bubblewrap,
        &request(&[], 0),
    ));
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("deadline".to_string())),
        "refusal reason must be deadline"
    );
}

#[test]
fn x_gather_one_and_two_ms() {
    for ms in [1u64, 2u64] {
        match gather_prerequisites(IsolationBackendKind::Bubblewrap, &request(&[], ms)) {
            Ok(entries) => assert_eq!(entries.len(), 4),
            Err(error) => panic!("expected entries at {ms} ms, got {:?}", error.code),
        }
    }
}

#[test]
fn x_map_no_requirement_unconfirmed() {
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&[], 10000),
        &all_native(),
    ));
    assert_eq!(status_label(&r.status), "Unconfirmed");
    assert!(!r.fix_keys.is_empty());
}

#[test]
fn x_map_unmatched_names_unconfirmed() {
    for name in ["", " ", "bwrap_unknown_capability", "nämespaces"] {
        let r = expect_result(map_to_i01(
            IsolationBackendKind::Bubblewrap,
            &request(&[name], 10000),
            &all_native(),
        ));
        assert_eq!(
            status_label(&r.status),
            "Unconfirmed",
            "required name {name:?}"
        );
    }
}

#[test]
fn x_map_duplicate_required_supported() {
    let mut required: Vec<&str> = FOUR.to_vec();
    required.push("namespaces");
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&required, 10000),
        &all_native(),
    ));
    assert_eq!(status_label(&r.status), "Supported");
}

#[test]
fn x_map_no_evidence_for_required_unconfirmed() {
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&["namespaces"], 10000),
        &[],
    ));
    assert_eq!(status_label(&r.status), "Unconfirmed");
}

#[test]
fn x_map_extra_unrequired_entry_ignored() {
    let mut evidence = all_native();
    evidence.push(ev(
        "service_manager",
        EnforcementCapabilityLevel::Absent,
        "systemd",
    ));
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Supported");
    assert_eq!(levels_named(&r, "service_manager"), vec!["Absent"]);
}

#[test]
fn x_map_duplicate_evidence_conservative() {
    let evidence = vec![
        ev(
            "namespaces",
            EnforcementCapabilityLevel::Native,
            "max_user_namespaces",
        ),
        ev(
            "namespaces",
            EnforcementCapabilityLevel::Absent,
            "max_user_namespaces",
        ),
    ];
    let r = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&["namespaces"], 10000),
        &evidence,
    ));
    assert_eq!(status_label(&r.status), "Unsupported");
}

#[test]
fn x_map_named_entries_match_exactly() {
    let req = request(&["namespaces"], 10000);
    let native = || {
        ev(
            "namespaces",
            EnforcementCapabilityLevel::Native,
            "max_user_namespaces",
        )
    };
    let status = |evidence: Vec<EnforcementCapabilityEvidence>| {
        status_label(
            &expect_result(map_to_i01(
                IsolationBackendKind::Bubblewrap,
                &req,
                &evidence,
            ))
            .status,
        )
    };
    assert_eq!(status(vec![native()]), "Supported");
    assert_eq!(
        status(vec![ev(
            "Namespaces",
            EnforcementCapabilityLevel::Native,
            "max_user_namespaces"
        )]),
        "Unconfirmed"
    );
    assert_eq!(
        status(vec![
            native(),
            ev("", EnforcementCapabilityLevel::Absent, "x")
        ]),
        "Supported"
    );
    assert_eq!(
        status(vec![
            native(),
            ev(" ", EnforcementCapabilityLevel::Absent, "x")
        ]),
        "Supported"
    );
    assert_eq!(
        status(vec![
            native(),
            ev("namespäces", EnforcementCapabilityLevel::Absent, "x")
        ]),
        "Supported"
    );
    assert_eq!(
        status(vec![
            native(),
            ev(
                "unknown_capability",
                EnforcementCapabilityLevel::Absent,
                "x"
            )
        ]),
        "Supported"
    );
}

#[test]
fn x_map_evidence_ref_echoed() {
    let req = request(&["namespaces"], 10000);
    for reference in ["", " ", "bwrap-é"] {
        let evidence = vec![ev(
            "namespaces",
            EnforcementCapabilityLevel::Native,
            reference,
        )];
        let r = expect_result(map_to_i01(
            IsolationBackendKind::Bubblewrap,
            &req,
            &evidence,
        ));
        assert_eq!(status_label(&r.status), "Supported");
        assert_eq!(refs_named(&r, "namespaces"), vec![reference.to_string()]);
    }
}

#[test]
fn x_map_echo_text_fields() {
    for value in ["", " ", "é"] {
        let mut req = request(&FOUR, 10000);
        req.request_id = value.to_string();
        req.reason_code = value.to_string();
        req.scope.user_identity = value.to_string();
        req.scope.project_id = None;
        let r = expect_result(map_to_i01(
            IsolationBackendKind::Bubblewrap,
            &req,
            &all_native(),
        ));
        assert_eq!(r.request_id, value);
        assert_eq!(r.reason_code, value);
        assert_eq!(r.scope.user_identity, value);
        assert_eq!(r.scope.project_id, None);
    }
    let valid = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &all_native(),
    ));
    assert_eq!(valid.reason_code, "probe");
    assert_eq!(valid.scope.project_id, Some("s15-project".to_string()));
}

#[test]
fn x_map_candidate_backend_ids() {
    let bwrap = expect_result(map_to_i01(
        IsolationBackendKind::Bubblewrap,
        &request(&FOUR, 10000),
        &all_native(),
    ));
    assert_eq!(bwrap.backend_id, "linux-bubblewrap");
}

#[test]
fn x_map_process_container_refused() {
    let error = expect_error(map_to_i01(
        IsolationBackendKind::ProcessContainer,
        &request(&FOUR, 10000),
        &all_native(),
    ));
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        reason_of(&error) == Some(&JsonValue::String("unsupported".to_string())),
        "refusal reason must be unsupported"
    );
}
