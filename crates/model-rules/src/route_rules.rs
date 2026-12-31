mod validate;
pub(crate) use validate::https_host;

#[derive(Clone, PartialEq, Eq)]
pub struct ApiRouteInput {
    pub runtime_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub allowed_models: Vec<String>,
    pub allow_discovered: bool,
    pub base_url: Option<String>,
    pub context_window: Option<u64>,
    pub key_env: Option<String>,
    pub key_target: Option<String>,
    pub no_key: bool,
    pub hosts: Vec<String>,
    pub actor: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ApiRoute {
    pub runtime_id: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    pub allowed_models: Vec<String>,
    pub allow_discovered: bool,
    pub base_url: Option<String>,
    pub context_window: Option<u64>,
    pub key_env: Option<String>,
    pub key_target: Option<String>,
    pub no_key: bool,
    pub hosts: Vec<String>,
}

impl std::fmt::Debug for ApiRouteInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiRouteInput")
            .field("runtime_id", &self.runtime_id)
            .field("provider_id", &self.provider_id)
            .field("model_id", &self.model_id)
            .field("allowed_models", &self.allowed_models)
            .field("allow_discovered", &self.allow_discovered)
            .field("base_url", &format_args!("<redacted>"))
            .field("context_window", &self.context_window)
            .field("key_env", &self.key_env)
            .field("key_target", &self.key_target)
            .field("no_key", &self.no_key)
            .field("hosts", &self.hosts)
            .field("actor", &self.actor)
            .finish()
    }
}

impl std::fmt::Debug for ApiRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiRoute")
            .field("runtime_id", &self.runtime_id)
            .field("provider_id", &self.provider_id)
            .field("model_id", &self.model_id)
            .field("allowed_models", &self.allowed_models)
            .field("allow_discovered", &self.allow_discovered)
            .field("base_url", &format_args!("<redacted>"))
            .field("context_window", &self.context_window)
            .field("key_env", &self.key_env)
            .field("key_target", &self.key_target)
            .field("no_key", &self.no_key)
            .field("hosts", &self.hosts)
            .finish()
    }
}

pub fn validate_api_route_input(
    input: &crate::route_rules::ApiRouteInput,
) -> Result<crate::route_rules::ApiRoute, wefton_foundation::core_error::WeftonError> {
    validate::input(input)
}

pub fn validate_api_route_clear(
    runtime_id: Option<&str>,
    actor: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    validate::clear(runtime_id, actor)
}

pub fn api_route_configured(route: Option<&crate::route_rules::ApiRoute>) -> bool {
    route.is_some()
}
