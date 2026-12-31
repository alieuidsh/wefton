#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiRouteRefusalReason {
    ApiRouteSymlink,
    ApiRouteNotConfigured,
    KeyProviderMismatch,
    BaseUrlUnsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRouteKeyNames {
    pub key_source: Option<String>,
    pub key_target: Option<String>,
}

pub fn validate_api_route(
    _value: &wefton_foundation::core_error::JsonValue,
) -> Result<wefton_model_rules::route_rules::ApiRoute, wefton_foundation::core_error::WeftonError> {
    Err(api_route_deferred())
}

pub fn api_route_key_names(
    _route: &wefton_model_rules::route_rules::ApiRoute,
) -> Result<crate::runtime_api_route::ApiRouteKeyNames, wefton_foundation::core_error::WeftonError>
{
    Err(api_route_deferred())
}

pub fn read_api_route(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _runtime_id: Option<&str>,
) -> Result<
    Option<wefton_model_rules::route_rules::ApiRoute>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(api_route_deferred())
}

pub fn read_api_route_overrides(
    _state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<
    std::collections::BTreeMap<String, wefton_model_rules::route_rules::ApiRoute>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(api_route_deferred())
}

pub fn write_api_route(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _route: &wefton_model_rules::route_rules::ApiRoute,
    _runtime_id: Option<&str>,
) -> Result<wefton_model_rules::route_rules::ApiRoute, wefton_foundation::core_error::WeftonError> {
    Err(api_route_deferred())
}

pub fn clear_api_route(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _runtime_id: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Err(api_route_deferred())
}

pub fn load_api_credential(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _route: &wefton_model_rules::route_rules::ApiRoute,
    _context: &wefton_contracts::usage_records::UsageLaunchContext,
) -> Result<
    Option<Box<dyn wefton_state_ports::credentials::CredentialLease>>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(api_route_deferred())
}

pub fn api_route_fix() -> String {
    "A human must configure the route once: wefton api-route set --provider <provider-id> --model <model-id> --actor human:<name> / 請由人員設定一次路由。".to_string()
}

pub fn api_route_not_configured() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let fix = api_route_fix();
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("api_route_not_configured".to_string()),
    );
    details.insert("fix".to_string(), JsonValue::String(fix.clone()));
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("API route is not configured. / 尚未設定 API 路由。 {fix}"),
        details,
    }
}

pub fn uses_api_route(_manifest: &wefton_foundation::core_error::JsonValue) -> bool {
    use wefton_foundation::core_error::JsonValue;
    let JsonValue::Object(root) = _manifest else {
        return false;
    };
    let Some(JsonValue::Object(metadata)) = root.get("metadata") else {
        return false;
    };
    matches!(metadata.get("id"), Some(JsonValue::String(id)) if id.starts_with("api."))
        || matches!(metadata.get("api_route"), Some(JsonValue::Bool(true)))
}

pub fn resolve_api_manifest(
    _manifest: &wefton_foundation::core_error::JsonValue,
    _route: Option<&wefton_model_rules::route_rules::ApiRoute>,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    Err(api_route_deferred())
}

fn api_route_deferred() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("api_route_not_in_first_release".to_string()),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{StatePorts, StorePort};

    struct Inert;
    impl StatePorts for Inert {
        fn store(&self) -> &dyn StorePort {
            unreachable!("refusal never calls store")
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!("refusal never calls audit")
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!("refusal never calls filesystem")
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!("refusal never calls credentials")
        }
        fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
            unreachable!("refusal never calls project_store")
        }
    }
    fn route() -> wefton_model_rules::route_rules::ApiRoute {
        wefton_model_rules::route_rules::ApiRoute {
            runtime_id: None,
            provider_id: "p".into(),
            model_id: "m".into(),
            allowed_models: vec![],
            allow_discovered: false,
            base_url: None,
            context_window: None,
            key_env: None,
            key_target: None,
            no_key: false,
            hosts: vec![],
        }
    }
    fn check(error: WeftonError) {
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("api_route_not_in_first_release".into()))
        );
    }
    #[test]
    fn validate_api_route_not_in_first_release() {
        check(validate_api_route(&JsonValue::Null).unwrap_err());
    }
    #[test]
    fn api_route_key_names_not_in_first_release() {
        check(api_route_key_names(&route()).unwrap_err());
    }
    #[test]
    fn read_api_route_not_in_first_release() {
        check(read_api_route(&Inert, None).unwrap_err());
    }
    #[test]
    fn read_api_route_overrides_not_in_first_release() {
        check(read_api_route_overrides(&Inert).unwrap_err());
    }
    #[test]
    fn write_api_route_not_in_first_release() {
        check(write_api_route(&Inert, &route(), None).unwrap_err());
    }
    #[test]
    fn clear_api_route_not_in_first_release() {
        check(clear_api_route(&Inert, None).unwrap_err());
    }
    #[test]
    fn load_api_credential_not_in_first_release() {
        check(
            load_api_credential(
                &Inert,
                &route(),
                &wefton_contracts::usage_records::UsageLaunchContext {
                    effective_os_identity: String::new(),
                    launch_context_ref: String::new(),
                    credential_reference: None,
                    access_requirements: vec![],
                },
            )
            .err()
            .unwrap(),
        );
    }
    #[test]
    fn resolve_api_manifest_not_in_first_release() {
        check(resolve_api_manifest(&JsonValue::Null, None).unwrap_err());
    }
}
