//! ACCEPTANCE:

#[test]
fn pi_registry_exposes_documented_model_discovery() {
    let registry: serde_json::Value =
        serde_json::from_str(include_str!("../../../../assets/runtimes/registry.json")).unwrap();
    let pi = registry["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["metadata"]["id"] == "pi.pi")
        .unwrap();
    assert_eq!(
        pi["spec"]["model"]["discover"]["command"],
        serde_json::json!(["pi", "--list-models"])
    );
    assert_eq!(pi["spec"]["model"]["discover"]["parser"], "pi-model-table");
}

#[test]
fn grok_registry_exposes_documented_model_discovery() {
    use wefton_foundation::core_error::JsonValue;
    fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
        let JsonValue::Object(fields) = value else {
            panic!("expected an object with {name}");
        };
        &fields[name]
    }

    let registry = wefton_plugin_rules::manifest::load_embedded_runtime_registry().unwrap();
    let grok = registry
        .runtimes
        .iter()
        .find(|entry| {
            field(field(entry, "metadata"), "id") == &JsonValue::String("xai.grok".into())
        })
        .unwrap();
    let discover = field(field(field(grok, "spec"), "model"), "discover");
    assert_eq!(
        field(discover, "command"),
        &JsonValue::Array(vec![
            JsonValue::String("grok".into()),
            JsonValue::String("models".into()),
        ])
    );
    assert_eq!(
        field(discover, "parser"),
        &JsonValue::String("bullet-model-lines".into())
    );
}

#[test]
fn agy_registry_exposes_documented_model_discovery() {
    let registry: serde_json::Value =
        serde_json::from_str(include_str!("../../../../assets/runtimes/registry.json")).unwrap();
    let agy = registry["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["metadata"]["id"] == "google.agy")
        .unwrap();
    assert_eq!(
        agy["spec"]["model"]["discover"]["command"],
        serde_json::json!(["agy", "models"])
    );
    assert_eq!(
        agy["spec"]["model"]["discover"]["parser"],
        "agy-model-lines"
    );
}
