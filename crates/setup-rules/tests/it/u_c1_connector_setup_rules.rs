use wefton_foundation::core_error::JsonValue;
use wefton_setup_rules::engine::{SetupChoices, validate_answers};

#[test]
fn setup_rejects_connector_answers() {
    let answers = JsonValue::Object([("connectors".into(), JsonValue::Bool(true))].into());
    let errors = validate_answers(
        &answers,
        &SetupChoices {
            data_dir: vec![],
            sandbox: vec![],
            runtime: vec![],
            variant: vec![],
            review: vec![],
            allow_api_key_models: vec![],
            search_by_meaning: vec![],
        },
    );
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].field_id, "connectors");
    assert!(errors[0].allowed_values.is_empty());
}
