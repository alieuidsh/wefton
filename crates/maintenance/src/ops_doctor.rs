pub fn probe_timeout_ms() -> u64 {
    todo!("S10:spec-doctor-maintenance.md:63")
}

pub fn listing_timeout_ms() -> u64 {
    todo!("S10:spec-doctor-maintenance.md:63")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginPresence {
    Present,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorItem {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    pub fix: String,
    pub warn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    pub exit_code: i32,
    pub items: Vec<crate::ops_doctor::DoctorItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorRequest {
    pub data_dir: Option<std::path::PathBuf>,
    pub project_id: Option<String>,
    pub all: bool,
    pub sandbox: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupSandbox {
    pub path: std::path::PathBuf,
    pub login_dirs: std::collections::BTreeMap<String, String>,
}

pub fn data_folder_fallback_applies(_explicit: &str) -> bool {
    todo!("S10:spec-doctor-maintenance.md:63")
}

pub fn read_setup_sandbox(
    _filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    _data_dir: Option<&std::path::Path>,
    _cwd: &std::path::Path,
    _explicit: Option<&str>,
) -> Result<Option<crate::ops_doctor::SetupSandbox>, wefton_foundation::core_error::WeftonError> {
    todo!("S10:spec-doctor-maintenance.md:63")
}

pub fn run_doctor(
    _process: &dyn wefton_execution_ports::process::ProcessPort,
    _state: &dyn wefton_state_ports::store::StatePorts,
    _agents: &dyn wefton_feature_ports::agents::AgentService,
    _images: &dyn wefton_feature_ports::images::ImageService,
    _request: &crate::ops_doctor::DoctorRequest,
    _on_item: &mut dyn FnMut(&crate::ops_doctor::DoctorItem),
) -> Result<crate::ops_doctor::DoctorReport, wefton_foundation::core_error::WeftonError> {
    todo!("S10:spec-doctor-maintenance.md:63")
}

fn deferred(reason: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

pub fn run_doctor_live(
    _projects: &dyn wefton_feature_ports::projects::ProjectService,
    _sessions: &dyn wefton_feature_ports::sessions::SessionService,
    _agents: &[crate::ops_smoke::SmokeAgent],
    _request: &crate::ops_smoke::SmokeRequest,
) -> Result<Vec<crate::ops_smoke::SmokeResult>, wefton_foundation::core_error::WeftonError> {
    Err(deferred("doctor_live_not_in_first_release"))
}

pub fn live_exit_code(
    _static_code: i32,
    _smoke: &[crate::ops_smoke::SmokeResult],
) -> Result<i32, wefton_foundation::core_error::WeftonError> {
    Err(deferred("doctor_live_exit_not_in_first_release"))
}

pub const DOCTOR_DNS_HOST_ENV: &str = "WEFTON_DOCTOR_DNS_HOST";
pub const DOCTOR_DNS_TIMEOUT_MS_ENV: &str = "WEFTON_DOCTOR_DNS_TIMEOUT_MS";
pub const DOCTOR_DNS_DEFAULT_HOST: &str = "github.com";
pub const DOCTOR_DNS_DEFAULT_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsOutcome {
    Ok,
    Unresolvable,
    ResolverUnreachable,
}

impl DnsOutcome {
    pub fn code(&self) -> &'static str {
        match self {
            DnsOutcome::Ok => "dns_ok",
            DnsOutcome::Unresolvable => "dns_unresolvable",
            DnsOutcome::ResolverUnreachable => "dns_resolver_unreachable",
        }
    }

    pub fn text(&self) -> (&'static str, &'static str) {
        match self {
            DnsOutcome::Ok => (
                "DNS resolves the runtime-list host.",
                "DNS 可解析執行階段清單主機。",
            ),
            DnsOutcome::Unresolvable => (
                "DNS answered but the runtime-list host has no usable address record.",
                "DNS 已回應，但執行階段清單主機沒有可用的位址紀錄。",
            ),
            DnsOutcome::ResolverUnreachable => (
                "No DNS answer reached the resolver before the deadline; the resolver may be unreachable.",
                "期限內未收到 DNS 回應；解析器可能無法連線。",
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsReport {
    pub host: String,
    pub outcome: DnsOutcome,
}

#[cfg(unix)]
pub const RESOLVER_RETRY_CODE: i32 = -3;
#[cfg(windows)]
pub const RESOLVER_RETRY_CODE: i32 = 11002;

pub fn classify_resolver_code(code: i32) -> DnsOutcome {
    if code == RESOLVER_RETRY_CODE {
        DnsOutcome::ResolverUnreachable
    } else {
        DnsOutcome::Unresolvable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_code_maps_to_resolver_unreachable() {
        assert_eq!(
            classify_resolver_code(RESOLVER_RETRY_CODE),
            DnsOutcome::ResolverUnreachable
        );
        assert_eq!(
            DnsOutcome::ResolverUnreachable.code(),
            "dns_resolver_unreachable"
        );
    }

    #[test]
    fn other_resolver_codes_map_to_unresolvable() {
        for raw in [-4, -2, 0, 1, 11001] {
            if raw == RESOLVER_RETRY_CODE {
                continue;
            }
            assert_eq!(
                classify_resolver_code(raw),
                DnsOutcome::Unresolvable,
                "{raw}"
            );
        }
        assert_eq!(DnsOutcome::Unresolvable.code(), "dns_unresolvable");
    }

    #[test]
    fn outcome_texts_are_bilingual() {
        for outcome in [
            DnsOutcome::Ok,
            DnsOutcome::Unresolvable,
            DnsOutcome::ResolverUnreachable,
        ] {
            let (en, zh) = outcome.text();
            assert!(!en.is_empty());
            assert!(zh.chars().any(|c| (c as u32) > 0x7F));
            assert_ne!(en, zh);
            assert!(!outcome.code().is_empty());
        }
        assert_eq!(DnsOutcome::Ok.code(), "dns_ok");
        assert_eq!(DOCTOR_DNS_DEFAULT_TIMEOUT_MS, 5_000);
    }
}
