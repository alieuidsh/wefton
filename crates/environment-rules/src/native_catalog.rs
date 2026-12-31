mod json;

mod validate;

mod validate_source;

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSourceRecord {
    pub runtime_id: String,
    pub adapter: String,
    pub sources: Vec<wefton_foundation::core_error::JsonValue>,
    pub prerequisites: Vec<wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeCatalog {
    pub profiles: Vec<wefton_foundation::core_error::JsonValue>,
    pub postures: Vec<wefton_foundation::core_error::JsonValue>,
    pub native_sources: Vec<crate::native_catalog::RuntimeSourceRecord>,
}

impl NativeCatalog {
    pub fn from_json_text(_text: &str) -> Result<Self, wefton_foundation::core_error::WeftonError> {
        load_native_catalog(_text)
    }
}

pub fn load_native_catalog(
    text: &str,
) -> Result<crate::native_catalog::NativeCatalog, wefton_foundation::core_error::WeftonError> {
    let value = json::decode(text)?;
    let root = validate::object(&value, true)?;
    const FIELDS: &[&str] = &["profiles", "postures", "native_sources"];
    validate::shape(root, FIELDS, FIELDS)?;
    let profiles = validate::field(root, "profiles")?;
    validate::profiles(profiles)?;
    let postures = validate::field(root, "postures")?;
    validate::postures(postures)?;
    let native_sources = validate::array(validate::field(root, "native_sources")?)?
        .iter()
        .map(validate_source::native_row)
        .collect::<Result<Vec<_>, _>>()?;
    let mut identities = std::collections::BTreeSet::new();
    for row in &native_sources {
        if !identities.insert(&row.runtime_id) {
            return Err(validate::duplicate_id());
        }
    }
    Ok(crate::native_catalog::NativeCatalog {
        profiles: validate::array(profiles)?.to_vec(),
        postures: validate::array(postures)?.to_vec(),
        native_sources,
    })
}

pub fn native_catalog()
-> Result<crate::native_catalog::NativeCatalog, wefton_foundation::core_error::WeftonError> {
    load_native_catalog(include_str!(
        "../../../assets/runtimes/runtime_records.json"
    ))
}

pub fn select_runtime(
    _catalog: &crate::native_catalog::NativeCatalog,
    _runtime_id: &str,
) -> Result<crate::native_catalog::RuntimeSourceRecord, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    _catalog
        .native_sources
        .iter()
        .find(|row| row.runtime_id == _runtime_id)
        .cloned()
        .ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "Runtime has no native source record.".into(),
            details: [(
                "reason".into(),
                JsonValue::String("native_source_missing".into()),
            )]
            .into_iter()
            .collect(),
        })
}

pub fn validate_prerequisites(
    _record: &crate::native_catalog::RuntimeSourceRecord,
    _present: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let mut missing = Vec::new();
    let mut remediation = Vec::new();
    for prerequisite in &_record.prerequisites {
        if let JsonValue::Object(row) = prerequisite
            && let (Some(JsonValue::String(id)), Some(JsonValue::String(remedy))) =
                (row.get("id"), row.get("remediation"))
            && !_present.contains(id)
        {
            missing.push(JsonValue::String(id.clone()));
            remediation.push(JsonValue::String(remedy.clone()));
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Required runtime prerequisites are missing.".into(),
        details: [
            (
                "reason".into(),
                JsonValue::String("prerequisites_missing".into()),
            ),
            ("missing".into(), JsonValue::Array(missing)),
            ("remediation".into(), JsonValue::Array(remediation)),
        ]
        .into_iter()
        .collect(),
    })
}
