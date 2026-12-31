#[derive(Clone)]
pub struct ExecutionInputs {
    pub process: std::sync::Arc<dyn crate::process::ProcessPort>,
    pub probe: std::sync::Arc<dyn crate::process::LocalProbePort>,
    pub backend: std::sync::Arc<dyn crate::isolation_backend::IsolationBackend>,
    pub retained_backend:
        Option<std::sync::Arc<dyn crate::isolation_backend::RetainedBackendFactory>>,
    pub verification_probe: Option<wefton_contracts::platform_records::BackendProbeResult>,
    pub registration: std::sync::Arc<dyn crate::platform::RegistrationPort>,
    pub http: std::sync::Arc<dyn crate::http::HttpPort>,
    pub clock: std::sync::Arc<dyn crate::clock::ClockPort>,
    pub platform_scope: wefton_contracts::platform_records::PlatformScope,
    pub transports: Vec<std::sync::Arc<dyn crate::transport::TransportPort>>,
    pub status_exclusion: std::sync::Arc<dyn crate::process::StatusExclusionPort>,
    pub child_environment: wefton_contracts::child_env::ChildEnvironment,
    pub git_run: std::sync::Arc<dyn crate::process::GitRunPort>,
    pub runner_host: std::sync::Arc<dyn crate::runner_host::RunnerHostPort>,
    pub os_events: std::sync::Arc<dyn crate::os_events::OsEventSource>,
    pub runtime_probe_inputs: std::sync::Arc<dyn crate::transport::RuntimeProbeInputPort>,
}
