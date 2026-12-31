use super::*;
use wefton_contracts::platform_policy_records::{IntegrityEvidence, LaunchVersionIdentity};
use wefton_contracts::platform_records::PlatformScope;
fn version() -> LaunchVersionIdentity {
    LaunchVersionIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "windows".into(),
            user_identity: "s15-user".into(),
            data_dir_identity: "s15-data-root".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "fixture-native".into(),
        runtime_id: "openai.codex".into(),
        mode: "native".into(),
        install_id: "install-1".into(),
        selected_version: "1.0.0".into(),
        artifact_identity: "sha256:artifact-1".into(),
        canonical_executable_identity: "exe-1".into(),
        asset_identities: vec!["node-1".into(), "extract-1".into()],
        verification_record_ref: "verify-1".into(),
        capability_record_ref: "caps-1".into(),
        active_generation: 0,
        known_good_ref: None,
        provenance_ref: "provenance-1".into(),
        integrity_evidence: IntegrityEvidence::NotFound,
    }
}

#[test]
fn v_same_identity_true() {
    let v = version();
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn v_identity_artifact_differs() {
    let v = version();
    let mut changed = v.clone();
    changed.artifact_identity = "sha256:changed".into();
    assert!(!same_launch_identity(&v, &changed));
}

#[test]
fn v_identity_executable_differs() {
    let v = version();
    let mut changed = v.clone();
    changed.canonical_executable_identity = "exe-replaced".into();
    assert!(!same_launch_identity(&v, &changed));
}

#[test]
fn v_identity_asset_differs() {
    let v = version();
    let mut changed = v.clone();
    changed.asset_identities[1] = "node-replaced".into();
    assert!(!same_launch_identity(&v, &changed));
}

#[test]
fn v_identity_asset_missing_differs() {
    let v = version();
    let mut changed = v.clone();
    changed.asset_identities = vec!["node-1".into()];
    assert!(!same_launch_identity(&v, &changed));
}

#[test]
fn v_identity_asset_added_differs() {
    let v = version();
    let mut changed = v.clone();
    changed.asset_identities.push("foreign-dependency".into());
    assert!(!same_launch_identity(&v, &changed));
}

#[test]
fn v_selection_bound() {
    assert_eq!(selection_bound_ms(), 2000);
}

#[test]
fn v_notice_nousableversion_en() {
    assert!(
        native_notice_text(NativeNoticeKey::NoUsableVersion, "en")
            == "No verified usable runtime version is available."
    );
}

#[test]
fn v_notice_nousableversion_zh_tw() {
    assert!(
        native_notice_text(NativeNoticeKey::NoUsableVersion, "zh-TW")
            == "沒有可使用且已驗證的執行環境版本。"
    );
}

#[test]
fn v_notice_integrityfailed_en() {
    assert!(
        native_notice_text(NativeNoticeKey::IntegrityFailed, "en")
            == "The downloaded artifact failed its integrity check."
    );
}

#[test]
fn v_notice_integrityfailed_zh_tw() {
    assert!(
        native_notice_text(NativeNoticeKey::IntegrityFailed, "zh-TW")
            == "下載的檔案未通過完整性檢查。"
    );
}

#[test]
fn v_notice_busy_en() {
    assert!(
        native_notice_text(NativeNoticeKey::Busy, "en")
            == "This version is in use; cleanup will be retried."
    );
}

#[test]
fn v_notice_busy_zh_tw() {
    assert!(native_notice_text(NativeNoticeKey::Busy, "zh-TW") == "此版本使用中，稍後再清理。");
}

use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records::{VersionSelectionResult, VersionSelectionStatus};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

struct ScriptedStore {
    result: Result<VersionSelectionResult, WeftonError>,
    calls: Mutex<Vec<String>>,
}
impl VersionStore for ScriptedStore {
    fn selection(&self, runtime_id: &str) -> Result<VersionSelectionResult, WeftonError> {
        self.calls
            .lock()
            .expect("test mutex")
            .push(runtime_id.into());
        self.result.clone()
    }
    fn record(&self, _: &LaunchVersionIdentity) -> Result<(), WeftonError> {
        panic!("unexpected write")
    }
    fn commit_active(
        &self,
        _: &LaunchVersionIdentity,
        _: u64,
    ) -> Result<LaunchVersionIdentity, WeftonError> {
        panic!("unexpected write")
    }
    fn known_good(&self, _: &str) -> Result<Option<LaunchVersionIdentity>, WeftonError> {
        panic!("unexpected read")
    }
}
fn selection(
    status: VersionSelectionStatus,
    version: Option<LaunchVersionIdentity>,
    reason: &str,
) -> VersionSelectionResult {
    VersionSelectionResult {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: self::version().scope,
        reason_code: reason.into(),
        status,
        version,
    }
}
fn check_selection(expected: VersionSelectionResult) -> VersionSelectionResult {
    let store = ScriptedStore {
        result: Ok(expected.clone()),
        calls: Mutex::new(Vec::new()),
    };
    let actual = select_version(&store, "openai.codex").expect("selection result");
    assert_eq!(actual, expected);
    assert_eq!(
        *store.calls.lock().expect("test mutex"),
        vec!["openai.codex"]
    );
    actual
}
#[test]
fn v_fallback_result_preserved() {
    let mut v = version();
    v.active_generation = 1;
    let expected = selection(
        VersionSelectionStatus::FallbackVerified,
        Some(v),
        "fixture-fallback",
    );
    let actual = check_selection(expected.clone());
    assert_eq!(actual, expected);
    assert_eq!(actual.status, VersionSelectionStatus::FallbackVerified);
    assert_eq!(actual.reason_code, "fixture-fallback");
}
#[test]
fn v_unconfirmed_result_preserved() {
    let expected = selection(
        VersionSelectionStatus::Unconfirmed,
        None,
        "fixture-unconfirmed",
    );
    let actual = check_selection(expected.clone());
    assert_eq!(actual, expected);
    assert_eq!(actual.status, VersionSelectionStatus::Unconfirmed);
    assert_eq!(actual.version, None);
    assert_eq!(actual.reason_code, "fixture-unconfirmed");
}
#[test]
fn v_select_error_passthrough() {
    for code in [
        ErrorCode::NotFound,
        ErrorCode::IntegrityFailure,
        ErrorCode::Forbidden,
        ErrorCode::Conflict,
        ErrorCode::IoError,
        ErrorCode::Unsupported,
    ] {
        let expected = WeftonError {
            code,
            message: "fixture refusal".into(),
            details: Default::default(),
        };
        let store = ScriptedStore {
            result: Err(expected.clone()),
            calls: Mutex::new(Vec::new()),
        };
        let actual = select_version(&store, "openai.codex").expect_err("scripted refusal");
        assert_eq!(actual.code, expected.code);
        assert!(actual.message == expected.message);
        assert_eq!(actual.details, expected.details);
        assert_eq!(
            *store.calls.lock().expect("test mutex"),
            vec!["openai.codex"]
        );
    }
}

struct LeaseSpy;
impl crate::native_lease::LeaseStore for LeaseSpy {
    fn read(
        &self,
        _lease_id: &str,
    ) -> Result<
        Option<wefton_contracts::platform_policy_records::InstallationLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn list(
        &self,
        _install_id: &str,
    ) -> Result<
        Vec<wefton_contracts::platform_policy_records::InstallationLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn write(
        &self,
        _lease: &wefton_contracts::platform_policy_records::InstallationLease,
        _expected_fencing_revision: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::InstallationLease,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn remove(
        &self,
        _lease_id: &str,
        _expected_fencing_revision: u64,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected port call")
    }
}

pub(crate) struct LifecycleSpy;
impl wefton_feature_ports::lifecycle::LifecycleService for LifecycleSpy {
    fn register_tree(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeRegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn acquire_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn release_claim(
        &self,
        _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn liveness(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn close(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
}

pub(crate) struct StateSpy;
impl wefton_state_ports::store::StatePorts for StateSpy {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        panic!("unexpected port call")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected port call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected port call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected port call")
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected port call")
    }
}

pub(crate) struct HttpSpy;
impl wefton_execution_ports::http::HttpPort for HttpSpy {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected port call")
    }
}

#[test]
fn v_constructor_holds_peers() {
    let state = Arc::new(StateSpy);
    let versions = native_version_store(state.clone(), version().scope);
    let leases = Arc::new(LeaseSpy);
    let lifecycle = Arc::new(LifecycleSpy);
    let http = Arc::new(HttpSpy);
    let clock = Arc::new(ClockSpy);
    let service = native_update_service(
        versions.clone(),
        leases.clone(),
        lifecycle.clone(),
        state.clone(),
        http.clone(),
        vec![],
        clock.clone(),
    );
    assert!(Arc::ptr_eq(
        &service._clock,
        &(clock.clone() as Arc<dyn wefton_execution_ports::clock::ClockPort>)
    ));
    assert_eq!(Arc::strong_count(&clock), 2);
    assert_eq!(Arc::strong_count(&versions), 2);
    assert_eq!(Arc::strong_count(&leases), 2);
    assert_eq!(Arc::strong_count(&lifecycle), 2);
    assert_eq!(Arc::strong_count(&state), 3);
    assert_eq!(Arc::strong_count(&http), 2);
    drop(service);
    assert_eq!(Arc::strong_count(&versions), 1);
    assert_eq!(Arc::strong_count(&state), 2);
}

#[test]
fn edge_identity_empty_text() {
    let mut v = version();
    v.artifact_identity.clear();
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn edge_identity_empty_assets() {
    let mut v = version();
    v.asset_identities.clear();
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn edge_identity_whitespace() {
    let mut v = version();
    v.artifact_identity = "   ".into();
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn edge_identity_zero_generation() {
    let mut v = version();
    v.active_generation = 0;
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn edge_identity_missing_optional() {
    let mut v = version();
    v.known_good_ref = None;
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn edge_identity_unicode() {
    let mut v = version();
    v.artifact_identity = "版本".into();
    assert!(same_launch_identity(&v, &v.clone()));
}

#[test]
fn edge_identity_duplicates() {
    let mut v = version();
    v.asset_identities = vec!["same".into(), "same".into()];
    assert!(same_launch_identity(&v, &v.clone()));
}

#[path = "../../tests/it/common/case_name.rs"]
mod case_name;

struct SelectionInputCase {
    name: &'static str,
    input: &'static str,
}

const SELECTION_INPUT_CASES: &[SelectionInputCase] = &[
    SelectionInputCase {
        name: "edge_selection_empty",
        input: "",
    },
    SelectionInputCase {
        name: "edge_selection_whitespace",
        input: "   ",
    },
    SelectionInputCase {
        name: "edge_selection_unknown",
        input: "unknown.runtime",
    },
    SelectionInputCase {
        name: "edge_selection_unicode",
        input: "\u{7248}\u{672c}",
    },
];

#[test]
fn edge_selection_input_variants() {
    for case in SELECTION_INPUT_CASES {
        let _case_name = case_name::CaseName(case.name);
        let expected = selection(
            VersionSelectionStatus::Unconfirmed,
            None,
            "fixture-unconfirmed",
        );
        let store = ScriptedStore {
            result: Ok(expected.clone()),
            calls: Mutex::new(Vec::new()),
        };
        let actual = select_version(&store, case.input).expect("selection result");
        assert_eq!(actual, expected, "case {}", case.name);
        assert_eq!(
            *store.calls.lock().expect("test mutex"),
            vec![case.input],
            "case {}",
            case.name
        );
    }
}

struct NoticeTextCase {
    name: &'static str,
    input: &'static str,
}

const NOTICE_TEXT_CASES: &[NoticeTextCase] = &[
    NoticeTextCase {
        name: "edge_notice_empty",
        input: "",
    },
    NoticeTextCase {
        name: "edge_notice_whitespace",
        input: "   ",
    },
    NoticeTextCase {
        name: "edge_notice_unknown",
        input: "unknown",
    },
    NoticeTextCase {
        name: "edge_notice_unicode",
        input: "\u{7248}\u{672c}",
    },
];

#[test]
fn edge_notice_text_variants() {
    for case in NOTICE_TEXT_CASES {
        let _case_name = case_name::CaseName(case.name);
        assert_eq!(
            native_notice_text(NativeNoticeKey::Busy, case.input),
            "This version is in use; cleanup will be retried.",
            "case {}",
            case.name
        );
    }
}

struct AdapterSpy;
impl crate::native_release::AcquisitionAdapter for AdapterSpy {
    fn runtime_id(&self) -> String {
        panic!("unexpected port call")
    }
    fn resolve(
        &self,
        _: &crate::native_release::NativeStageRequest,
        _: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<crate::native_release::ResolvedRelease, WeftonError> {
        panic!("unexpected port call")
    }
    fn download(
        &self,
        _: &crate::native_release::ResolvedRelease,
        _: &std::path::Path,
        _: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        panic!("unexpected port call")
    }
    fn extract(
        &self,
        _: &std::path::Path,
        _: &[std::path::PathBuf],
    ) -> Result<crate::native_release::StagedArtifact, WeftonError> {
        panic!("unexpected port call")
    }
}
#[test]
fn edge_constructor_duplicate_adapters() {
    let state = Arc::new(StateSpy);
    let adapter = Arc::new(AdapterSpy);
    let service = native_update_service(
        native_version_store(state.clone(), version().scope),
        Arc::new(LeaseSpy),
        Arc::new(LifecycleSpy),
        state,
        Arc::new(HttpSpy),
        vec![adapter.clone(), adapter.clone()],
        Arc::new(ClockSpy),
    );
    assert_eq!(service._adapters.len(), 2);
    assert_eq!(Arc::strong_count(&adapter), 3);
}

pub(crate) struct ClockSpy;
impl wefton_execution_ports::clock::ClockPort for ClockSpy {
    fn now(&self) -> std::time::SystemTime {
        panic!("unexpected clock call")
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected clock call")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        panic!("unexpected clock call")
    }
}
#[path = "version_reads.rs"]
mod version_reads;
