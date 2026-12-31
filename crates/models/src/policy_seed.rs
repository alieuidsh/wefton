use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts};

pub fn seed_default_policy_if_absent(state: &dyn StatePorts) -> Result<(), WeftonError> {
    let store = state.store();
    if store.get("model-policy", "policy")?.is_some() {
        return Ok(());
    }
    let mut default = wefton_model_rules::model_policy::default_model_policy();
    default.revision = 1;
    let fields = BTreeMap::from([
        ("catalog".into(), JsonValue::Array(Vec::new())),
        (
            "assignments".into(),
            JsonValue::Object(BTreeMap::from([("leader".into(), JsonValue::Null)])),
        ),
        (
            "revision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
    ]);
    let decoded =
        wefton_model_rules::model_policy::decode_model_policy(&JsonValue::Object(fields.clone()))?;
    wefton_model_rules::model_policy::validate_model_policy(&decoded)?;
    if decoded != default {
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "default model policy cannot be encoded".into(),
            details: Default::default(),
        });
    }
    match store.insert(
        "model-policy",
        &InsertRecord {
            id: "policy".into(),
            fields,
        },
    ) {
        Ok(_) => Ok(()),
        Err(error)
            if error.code == ErrorCode::Conflict
                && store.get("model-policy", "policy")?.is_some() =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}
