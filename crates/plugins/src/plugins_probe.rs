use wefton_foundation::core_error::JsonValue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportStatus {
    Ready,
    Incompatible,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportPlatform {
    pub os: String,
    pub arch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureEntry {
    pub level: wefton_contracts::proto_vocab::CapabilityLevel,
    pub evidence: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityReport {
    pub status: crate::plugins_probe::ReportStatus,
    pub runtime_version: String,
    pub protocol_version: Option<String>,
    pub platform: crate::plugins_probe::ReportPlatform,
    pub auth_principal: Option<String>,
    pub model_id: Option<String>,
    pub tested_at: std::time::SystemTime,
    pub expires_at: std::time::SystemTime,
    pub features: std::collections::BTreeMap<String, crate::plugins_probe::FeatureEntry>,
    pub evidence: Vec<String>,
}

pub fn max_report_lifetime() -> std::time::Duration {
    std::time::Duration::from_secs(30 * 24 * 60 * 60)
}

pub fn feature_level(
    _report: &crate::plugins_probe::CapabilityReport,
    _feature: &str,
) -> wefton_contracts::proto_vocab::CapabilityLevel {
    _report.features.get(_feature).map_or(
        wefton_contracts::proto_vocab::CapabilityLevel::Unknown,
        |entry| entry.level.clone(),
    )
}

pub fn can_use(_report: &crate::plugins_probe::CapabilityReport, _feature: &str) -> bool {
    matches!(
        feature_level(_report, _feature),
        wefton_contracts::proto_vocab::CapabilityLevel::Native
            | wefton_contracts::proto_vocab::CapabilityLevel::Emulated
    )
}

pub fn is_expired(
    _report: &crate::plugins_probe::CapabilityReport,
    _now: std::time::SystemTime,
) -> bool {
    _now >= _report.expires_at
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveReadiness {
    pub installed_state: Option<wefton_contracts::proto_vocab::PluginState>,
    pub effective_ready: bool,
    pub checked_at: Option<std::time::SystemTime>,
    pub expires_at: Option<std::time::SystemTime>,
    pub expiry_reason: Option<String>,
}

pub fn effective_readiness(
    _state: Option<wefton_contracts::proto_vocab::PluginState>,
    _report: Option<&crate::plugins_probe::CapabilityReport>,
    _now: std::time::SystemTime,
) -> crate::plugins_probe::EffectiveReadiness {
    let ready = _state == Some(wefton_contracts::proto_vocab::PluginState::Ready)
        && _report.is_some_and(|report| !is_expired(report, _now));
    let expiry_reason = if ready {
        None
    } else if _state != Some(wefton_contracts::proto_vocab::PluginState::Ready) {
        Some(match &_state {
            Some(state) => format!(
                "installed state is {}",
                crate::n01_ready_gate::state_name(state)
            ),
            None => "installed state is missing".to_owned(),
        })
    } else if _report.is_none() {
        Some("no capability report".to_owned())
    } else {
        Some("capability report expired".to_owned())
    };
    EffectiveReadiness {
        installed_state: _state,
        effective_ready: ready,
        checked_at: _report.map(|report| report.tested_at),
        expires_at: _report.map(|report| report.expires_at),
        expiry_reason,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRequest {
    pub plugin_id: String,
    pub actor: String,
    pub documented_flags: Vec<String>,
    pub timeout_ms: Option<u64>,
    pub project: Option<String>,
    pub sandbox: Option<std::path::PathBuf>,
}

pub fn validate_probe_request(
    request: &crate::plugins_probe::ProbeRequest,
    outside_sandbox: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let invalid = |message: &str| WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: Default::default(),
    };
    if request.plugin_id.trim().is_empty() {
        return Err(invalid("runtime plugin id is required"));
    }
    // The caller supplies the sandbox verdict: this crate never reads the
    // process environment, so a person inside a sandbox cannot probe.
    if !(outside_sandbox
        && request
            .actor
            .strip_prefix("human:")
            .is_some_and(|name| !name.trim().is_empty()))
    {
        return Err(invalid("probe requires a human:<name> actor"));
    }
    if request.timeout_ms == Some(0) {
        return Err(invalid("probe timeout must be positive"));
    }
    if request.project.is_some() && request.sandbox.is_some() {
        return Err(invalid("probe project and sandbox are mutually exclusive"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutcome {
    pub id: String,
    pub state: wefton_contracts::proto_vocab::PluginState,
    pub probe_status: wefton_execution_ports::process::LocalProbeStatus,
    pub launch: String,
    pub path: Option<String>,
    pub version: Option<String>,
    pub help_flags_observed: Vec<String>,
}

pub trait ProbeRunner {
    fn run_version(
        &self,
        image: &str,
        argv: &[String],
        timeout: std::time::Duration,
    ) -> Result<ProbeOutput, ProbeError>;
}

pub struct ProbeOutput {
    pub exit_code: i32,
    pub stdout: String,
}

#[derive(Debug)]
pub enum ProbeError {
    Timeout,
    Failed,
}

pub(crate) struct UncalledRunner;

impl ProbeRunner for UncalledRunner {
    fn run_version(
        &self,
        _image: &str,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<ProbeOutput, ProbeError> {
        Err(ProbeError::Failed)
    }
}

pub fn probe(
    _runner: &dyn ProbeRunner,
    image: &str,
    _argv: &[String],
    _now: std::time::SystemTime,
    _timeout: std::time::Duration,
) -> Result<CapabilityReport, wefton_foundation::core_error::WeftonError> {
    let mut refusal = crate::n01_ready_gate::in_container_probe_refusal(image);
    refusal.details.insert(
        "source".to_owned(),
        JsonValue::String("plugins_probe::probe".to_owned()),
    );
    Err(refusal)
}

#[cfg(test)]
mod n01_probe_tests {
    use super::*;
    struct Runner(Result<(i32, &'static str), ProbeError>);
    impl ProbeRunner for Runner {
        fn run_version(
            &self,
            _: &str,
            _: &[String],
            _: std::time::Duration,
        ) -> Result<ProbeOutput, ProbeError> {
            match &self.0 {
                Ok((exit_code, stdout)) => Ok(ProbeOutput {
                    exit_code: *exit_code,
                    stdout: (*stdout).into(),
                }),
                Err(_) => Err(ProbeError::Failed),
            }
        }
    }
    fn run(
        runner: &dyn ProbeRunner,
    ) -> Result<CapabilityReport, wefton_foundation::core_error::WeftonError> {
        probe(
            runner,
            "image",
            &["codex".into(), "--version".into()],
            std::time::UNIX_EPOCH,
            std::time::Duration::from_secs(1),
        )
    }
    #[test]
    fn probe_refuses_container_probe_without_calling_runner() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct CountingRunner(AtomicUsize);
        impl ProbeRunner for CountingRunner {
            fn run_version(
                &self,
                _: &str,
                _: &[String],
                _: std::time::Duration,
            ) -> Result<ProbeOutput, ProbeError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(ProbeError::Failed)
            }
        }
        let runner = CountingRunner(AtomicUsize::new(0));
        let error = run(&runner).expect_err("in-container probe stays refused under Q4");
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Unsupported
        );
        assert_eq!(
            error.details.get("source"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "plugins_probe::probe".to_owned()
            ))
        );
        assert!(
            error.message.contains("container_required"),
            "refusal names container_required: {}",
            error.message
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "container_required".to_owned()
            ))
        );
        assert_eq!(
            runner.0.load(Ordering::SeqCst),
            0,
            "refused probe launches nothing: runner is never called"
        );
    }
    #[test]
    fn probe_errors_on_nonzero_exit() {
        assert!(run(&Runner(Ok((1, "1.2.3")))).is_err());
        assert!(run(&Runner(Ok((0, "no version")))).is_err());
    }
    #[test]
    fn probe_errors_on_runner_error() {
        assert!(run(&Runner(Err(ProbeError::Failed))).is_err());
    }
}
