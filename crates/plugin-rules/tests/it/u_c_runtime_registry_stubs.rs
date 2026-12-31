use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_plugin_rules::manifest::RuntimeRegistry;

#[test]
fn runtime_registry_declarations_match_the_sheet() {
    let _decoder: fn(&str) -> Result<RuntimeRegistry, WeftonError> =
        RuntimeRegistry::from_json_text;

    let registry = RuntimeRegistry {
        runtimes: Vec::new(),
    };
    let RuntimeRegistry { runtimes } = registry;
    let _: Vec<JsonValue> = runtimes;
}

fn accepts_declared_traits<T: std::fmt::Debug + Clone + PartialEq>() {}

#[test]
fn runtime_registry_retains_declared_traits() {
    accepts_declared_traits::<RuntimeRegistry>();
}

#[test]
fn embedded_loader_signature_is_unchanged() {
    let _loader: fn() -> Result<RuntimeRegistry, WeftonError> =
        wefton_plugin_rules::manifest::load_embedded_runtime_registry;
}
