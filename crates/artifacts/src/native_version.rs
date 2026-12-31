pub trait VersionStore: Send + Sync {
    fn selection(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn record(
        &self,
        _identity: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn commit_active(
        &self,
        _identity: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        _expected_generation: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        wefton_foundation::core_error::WeftonError,
    >;
    fn known_good(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Option<wefton_contracts::platform_policy_records::LaunchVersionIdentity>,
        wefton_foundation::core_error::WeftonError,
    >;
}

struct NativeVersionStore {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    scope: wefton_contracts::platform_records::PlatformScope,
}

pub fn native_version_store(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    scope: wefton_contracts::platform_records::PlatformScope,
) -> std::sync::Arc<dyn VersionStore> {
    std::sync::Arc::new(NativeVersionStore {
        _state: state,
        scope,
    })
}

impl NativeVersionStore {
    fn project(&self) -> Result<&dyn wefton_state_ports::store::StorePort, E> {
        let project = self
            .scope
            .project_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| E {
                code: C::InvalidInput,
                message: "native version project is missing".into(),
                details: Map::new(),
            })?;
        self._state.project_store(project)
    }
}

impl VersionStore for NativeVersionStore {
    fn selection(
        &self,
        runtime_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(record) = self.project()?.get("native-versions", runtime_id)? {
            let body = parse_version_body(&record.fields)?;
            if body["active"] != J::Null
                || body["known_good"] != J::Null
                || body["history"] != J::Array(vec![])
            {
                return Err(native_version_hold());
            }
        }
        Ok(wefton_contracts::platform_policy_records::VersionSelectionResult {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("selection:{runtime_id}"),
            scope: self.scope.clone(),
            reason_code: "no_usable_version".into(),
            status: wefton_contracts::platform_policy_records::VersionSelectionStatus::NoUsableVersion,
            version: None,
        })
    }
    fn record(
        &self,
        _identity: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(native_version_hold())
    }
    fn commit_active(
        &self,
        _identity: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        _expected_generation: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(native_version_hold())
    }
    fn known_good(
        &self,
        runtime_id: &str,
    ) -> Result<
        Option<wefton_contracts::platform_policy_records::LaunchVersionIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(record) = self.project()?.get("native-versions", runtime_id)? {
            let body = parse_version_body(&record.fields)?;
            if body["active"] != J::Null
                || body["known_good"] != J::Null
                || body["history"] != J::Array(vec![])
            {
                return Err(native_version_hold());
            }
        }
        Ok(None)
    }
}

use std::collections::BTreeMap as Map;
use wefton_foundation::core_error::{
    ErrorCode as C, JsonNumber as N, JsonValue as J, WeftonError as E,
};
fn bad_body() -> E {
    E {
        code: C::IntegrityFailure,
        message: "invalid native version record".into(),
        details: Map::new(),
    }
}
fn uint(v: &J) -> Option<u64> {
    match v {
        J::Number(N::Unsigned(n)) => Some(*n),
        J::Number(N::Signed(n)) => u64::try_from(*n).ok(),
        _ => None,
    }
}
fn object(v: &J) -> Option<&Map<String, J>> {
    if let J::Object(m) = v { Some(m) } else { None }
}
fn exact(m: &Map<String, J>, keys: &[&str]) -> bool {
    m.len() == keys.len() && keys.iter().all(|k| m.contains_key(*k))
}
fn string(v: &J) -> bool {
    matches!(v, J::String(_))
}
fn optional_string(v: &J) -> bool {
    *v == J::Null || string(v)
}
fn identity(v: &J) -> bool {
    let Some(m) = object(v) else { return false };
    let keys = [
        "interface_revision",
        "schema_version",
        "request_id",
        "scope",
        "reason_code",
        "runtime_id",
        "mode",
        "install_id",
        "selected_version",
        "artifact_identity",
        "canonical_executable_identity",
        "asset_identities",
        "verification_record_ref",
        "capability_record_ref",
        "active_generation",
        "known_good_ref",
        "provenance_ref",
        "integrity_evidence",
    ];
    if !exact(m, &keys) {
        return false;
    }
    for k in [
        "interface_revision",
        "request_id",
        "reason_code",
        "runtime_id",
        "mode",
        "install_id",
        "selected_version",
        "artifact_identity",
        "canonical_executable_identity",
        "verification_record_ref",
        "capability_record_ref",
        "provenance_ref",
    ] {
        if !string(&m[k]) {
            return false;
        }
    }
    if !matches!(uint(&m["schema_version"]), Some(n) if u32::try_from(n).is_ok())
        || uint(&m["active_generation"]).is_none()
        || !optional_string(&m["known_good_ref"])
    {
        return false;
    }
    if !matches!(&m["asset_identities"], J::Array(a) if a.iter().all(string)) {
        return false;
    }
    let Some(scope) = object(&m["scope"]) else {
        return false;
    };
    if !exact(
        scope,
        &["os", "user_identity", "data_dir_identity", "project_id"],
    ) || !["os", "user_identity", "data_dir_identity"]
        .iter()
        .all(|k| string(&scope[*k]))
        || !optional_string(&scope["project_id"])
    {
        return false;
    }
    match &m["integrity_evidence"] {
        J::String(s) => s == "not_found" || s == "not_published",
        J::Object(e) => {
            exact(e, &["kind", "algorithm", "result", "evidence_ref"])
                && e["kind"] == J::String("published_verified".into())
                && string(&e["algorithm"])
                && matches!(e["result"], J::Bool(_))
                && string(&e["evidence_ref"])
        }
        _ => false,
    }
}
fn parse_version_body(input: &Map<String, J>) -> Result<Map<String, J>, E> {
    let mut m = input.clone();
    if !m.contains_key("active_generation") && m.get("active") == Some(&J::Null) {
        m.insert("active_generation".into(), J::Number(N::Unsigned(0)));
    }
    if !exact(
        &m,
        &[
            "record_version",
            "active_generation",
            "active",
            "known_good",
            "history",
        ],
    ) || uint(&m["record_version"]) != Some(1)
    {
        return Err(bad_body());
    }
    let Some(generation) = uint(&m["active_generation"]) else {
        return Err(bad_body());
    };
    for k in ["active", "known_good"] {
        if m[k] != J::Null && !identity(&m[k]) {
            return Err(bad_body());
        }
    }
    let J::Array(history) = &m["history"] else {
        return Err(bad_body());
    };
    if !history.iter().all(identity) {
        return Err(bad_body());
    }
    for key in ["active", "known_good"] {
        if let Some(projected) = object(&m[key])
            && !history.iter().any(|entry| {
                object(entry).is_some_and(|candidate| {
                    candidate.iter().all(|(k, v)| {
                        k == "active_generation"
                            || k == "known_good_ref"
                            || projected.get(k) == Some(v)
                    })
                })
            })
        {
            return Err(bad_body());
        }
    }
    if m["active"] == J::Null {
        if generation != 0 {
            return Err(bad_body());
        }
    } else if object(&m["active"]).and_then(|a| uint(&a["active_generation"])) != Some(generation)
        || generation == 0
    {
        return Err(bad_body());
    }
    Ok(m)
}
#[allow(dead_code)]
fn serialize_version_body(body: &Map<String, J>) -> Result<Map<String, J>, E> {
    parse_version_body(body).map_err(|_| E {
        code: C::InvalidInput,
        message: "invalid native version record".into(),
        details: Map::new(),
    })
}

fn native_version_hold() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "native verification and scope binding held (G3/G9)".into(),
        details: std::collections::BTreeMap::new(),
    }
}

pub fn selection_bound_ms() -> u64 {
    2000
}

pub fn select_version(
    _store: &dyn crate::native_version::VersionStore,
    _runtime_id: &str,
) -> Result<
    wefton_contracts::platform_policy_records::VersionSelectionResult,
    wefton_foundation::core_error::WeftonError,
> {
    _store.selection(_runtime_id)
}

pub fn same_launch_identity(
    _recorded: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    _observed: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
) -> bool {
    _recorded.artifact_identity == _observed.artifact_identity
        && _recorded.canonical_executable_identity == _observed.canonical_executable_identity
        && _recorded.asset_identities == _observed.asset_identities
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeNoticeKey {
    NoUsableVersion,
    IntegrityFailed,
    Busy,
}

pub fn native_notice_text(_key: crate::native_version::NativeNoticeKey, _locale: &str) -> String {
    match (_key, _locale) {
        (NativeNoticeKey::NoUsableVersion, "zh-TW") => "沒有可使用且已驗證的執行環境版本。",
        (NativeNoticeKey::IntegrityFailed, "zh-TW") => "下載的檔案未通過完整性檢查。",
        (NativeNoticeKey::Busy, "zh-TW") => "此版本使用中，稍後再清理。",
        (NativeNoticeKey::NoUsableVersion, _) => "No verified usable runtime version is available.",
        (NativeNoticeKey::IntegrityFailed, _) => {
            "The downloaded artifact failed its integrity check."
        }
        (NativeNoticeKey::Busy, _) => "This version is in use; cleanup will be retried.",
    }
    .to_string()
}

#[derive(Clone)]
pub struct NativeUpdateService {
    _versions: std::sync::Arc<dyn crate::native_version::VersionStore>,
    _leases: std::sync::Arc<dyn crate::native_lease::LeaseStore>,
    _lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _http: std::sync::Arc<dyn wefton_execution_ports::http::HttpPort>,
    _adapters: Vec<std::sync::Arc<dyn crate::native_release::AcquisitionAdapter>>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _holder: Option<crate::native_lease::InstallHolder>,
}

impl NativeUpdateService {
    pub fn with_install_holder(mut self, holder: crate::native_lease::InstallHolder) -> Self {
        self._holder = Some(holder);
        self
    }
}

pub fn native_update_service(
    _versions: std::sync::Arc<dyn crate::native_version::VersionStore>,
    _leases: std::sync::Arc<dyn crate::native_lease::LeaseStore>,
    _lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _http: std::sync::Arc<dyn wefton_execution_ports::http::HttpPort>,
    _adapters: Vec<std::sync::Arc<dyn crate::native_release::AcquisitionAdapter>>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::native_version::NativeUpdateService {
    NativeUpdateService {
        _versions,
        _leases,
        _lifecycle,
        _state,
        _http,
        _adapters,
        _clock,
        _holder: None,
    }
}

fn native_stage_unavailable() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "native staging requires an authorized acquisition request".into(),
        details: Default::default(),
    }
}

#[cfg(test)]
mod n01_adapter_tests {
    #[test]
    fn staging_refuses_without_acquisition_authority() {
        let error = super::native_stage_unavailable();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Unsupported
        );
        assert!(error.message.contains("authorized acquisition request"));
    }
}

pub type RunUseLeaseRelease = dyn Fn(
        &wefton_contracts::platform_policy_records::InstallationLease,
        &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        &wefton_contracts::platform_tree_records::TreeCloseResult,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>
    + Send
    + Sync;

pub fn run_use_lease_release(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    http: std::sync::Arc<dyn wefton_execution_ports::http::HttpPort>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> std::sync::Arc<RunUseLeaseRelease> {
    std::sync::Arc::new(move |granted, tree, close| {
        let scope = granted.scope.clone();
        native_update_service(
            native_version_store(state.clone(), scope.clone()),
            std::sync::Arc::new(crate::native_lease::native_lease_store(
                state.clone(),
                scope,
            )),
            lifecycle.clone(),
            state.clone(),
            http.clone(),
            crate::native_release::acquire::table::TableAcquisitionAdapter::production_adapters(),
            clock.clone(),
        )
        .release_run_use_after_tree_close(granted, tree, close)
    })
}

pub fn launch_update_service(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    scope: wefton_contracts::platform_records::PlatformScope,
    lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    http: std::sync::Arc<dyn wefton_execution_ports::http::HttpPort>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> NativeUpdateService {
    native_update_service(
        native_version_store(state.clone(), scope.clone()),
        std::sync::Arc::new(crate::native_lease::native_lease_store(
            state.clone(),
            scope,
        )),
        lifecycle,
        state,
        http,
        crate::native_release::acquire::table::TableAcquisitionAdapter::production_adapters(),
        clock,
    )
}

impl wefton_feature_ports::updates::UpdateService for NativeUpdateService {
    fn select_version(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        select_version(self._versions.as_ref(), _runtime_id)
    }
    fn stage(
        &self,
        _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<
        wefton_feature_ports::updates::StagedVersion,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(native_stage_unavailable())
    }
    fn lease(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::native_lease::lease(
            self._leases.as_ref(),
            self._lifecycle.as_ref(),
            _request,
            self._clock.now(),
        )
    }
    fn lease_for_launch(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
        _commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::native_lease::grant_for_launch(
            self._state.clone(),
            _request,
            _commit,
            self._clock.now(),
            self._holder.as_ref(),
        )
    }
}

pub(crate) mod lease_release;

#[cfg(test)]
pub(crate) mod u_c4_n01_native_version;
