use super::validate::{
    Object, array, choice, duplicate_id, field, invalid_value, object, runtime_id, shape, text,
    token,
};
use wefton_foundation::core_error::{JsonValue, WeftonError};

fn source_url(value: &JsonValue) -> Result<(), WeftonError> {
    let value = text(value)?;
    let rest = value.strip_prefix("https://").ok_or_else(invalid_value)?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.is_empty()
        || !host.split(['.', '-']).all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~/-".contains(&b))
    {
        return Err(invalid_value());
    }
    Ok(())
}

fn relpath(value: &JsonValue) -> Result<&str, WeftonError> {
    let value = text(value)?;
    if value.contains(['\\', ':'])
        || value
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid_value());
    }
    Ok(value)
}

pub(super) fn native_scalars(row: &Object) -> Result<(&str, &str), WeftonError> {
    Ok((
        runtime_id(field(row, "runtime_id")?)?,
        token(field(row, "adapter")?)?,
    ))
}

fn source(value: &JsonValue) -> Result<(&str, &str, &str), WeftonError> {
    const FIELDS: &[&str] = &[
        "version",
        "os",
        "architecture",
        "url",
        "sha256",
        "checksum_url",
        "format",
        "executable",
        "assets",
    ];
    let row = object(value, false)?;
    shape(row, FIELDS, FIELDS)?;
    let version = text(field(row, "version")?)?;
    let os = choice(field(row, "os")?, &["linux", "windows"])?;
    let arch = choice(field(row, "architecture")?, &["x86_64", "arm64"])?;
    source_url(field(row, "url")?)?;
    let digest = text(field(row, "sha256")?)?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid_value());
    }
    source_url(field(row, "checksum_url")?)?;
    choice(field(row, "format")?, &["tar.gz", "zip", "raw"])?;
    relpath(field(row, "executable")?)?;
    let mut assets = std::collections::BTreeSet::new();
    for asset in array(field(row, "assets")?)? {
        if !assets.insert(relpath(asset)?) {
            return Err(duplicate_id());
        }
    }
    Ok((os, arch, version))
}

pub(super) fn sources(value: &JsonValue) -> Result<(), WeftonError> {
    let identities: Result<Vec<_>, _> = array(value)?.iter().map(source).collect();
    let mut seen = std::collections::BTreeSet::new();
    for identity in identities? {
        if !seen.insert(identity) {
            return Err(duplicate_id());
        }
    }
    Ok(())
}

fn prerequisite(value: &JsonValue) -> Result<&str, WeftonError> {
    let row = object(value, false)?;
    shape(row, &["id", "remediation"], &["id", "remediation"])?;
    let id = token(field(row, "id")?)?;
    text(field(row, "remediation")?)?;
    Ok(id)
}

fn prerequisites(value: &JsonValue) -> Result<(), WeftonError> {
    let identities: Result<Vec<_>, _> = array(value)?.iter().map(prerequisite).collect();
    let mut seen = std::collections::BTreeSet::new();
    for id in identities? {
        if !seen.insert(id) {
            return Err(duplicate_id());
        }
    }
    Ok(())
}

pub(super) fn native_row(value: &JsonValue) -> Result<super::RuntimeSourceRecord, WeftonError> {
    const FIELDS: &[&str] = &["runtime_id", "adapter", "sources", "prerequisites"];
    let row = object(value, false)?;
    shape(row, FIELDS, FIELDS)?;
    let (runtime, adapter) = native_scalars(row)?;
    let source_values = field(row, "sources")?;
    sources(source_values)?;
    let prerequisite_values = field(row, "prerequisites")?;
    prerequisites(prerequisite_values)?;
    Ok(super::RuntimeSourceRecord {
        runtime_id: runtime.to_string(),
        adapter: adapter.to_string(),
        sources: array(source_values)?.to_vec(),
        prerequisites: array(prerequisite_values)?.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::ErrorCode;

    fn reason(error: WeftonError, expected: &str, message: &str) {
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.message, message);
        assert_eq!(error.details.len(), 1);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(format!("records_{expected}")))
        );
    }
    fn s(value: &str) -> JsonValue {
        JsonValue::String(value.to_string())
    }
    fn decoded(text: &str) -> JsonValue {
        super::super::json::decode(text).unwrap()
    }

    #[test]
    fn source_schema_and_duplicates() {
        let row = decoded(
            r#"{"version":"1","os":"linux","architecture":"x86_64","url":"https://a.invalid/a","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","checksum_url":"https://a.invalid","format":"raw","executable":"bin/run","assets":["lib/a"]}"#,
        );
        assert_eq!(source(&row).unwrap(), ("linux", "x86_64", "1"));
        assert!(matches!(
            sources(&JsonValue::Array(vec![row.clone()])),
            Ok(())
        ));
        reason(
            sources(&JsonValue::Array(vec![row.clone(), row.clone()])).unwrap_err(),
            "duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
        reason(
            sources(&JsonValue::Array(vec![
                row.clone(),
                row.clone(),
                JsonValue::Null,
            ]))
            .unwrap_err(),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        for (key, value, expected, message) in [
            (
                "url",
                s("https://a.invalid:443"),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "sha256",
                s("A"),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "executable",
                s("a/../b"),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "assets",
                decoded(r#"["a","a"]"#),
                "duplicate_id",
                "Embedded asset contains a duplicate identity.",
            ),
            (
                "os",
                JsonValue::Null,
                "wrong_type",
                "Embedded asset field has the wrong type.",
            ),
        ] {
            let mut changed = row.clone();
            if let JsonValue::Object(ref mut map) = changed {
                map.insert(key.into(), value);
            }
            reason(source(&changed).unwrap_err(), expected, message);
        }
    }

    #[test]
    fn source_url_path_and_native_scalar_domains() {
        for value in ["https://a", "https://a-b.example/abc_~/-."] {
            assert!(matches!(source_url(&s(value)), Ok(())));
        }
        for value in [
            "http://a",
            "https://a:444",
            "https://u@a",
            "https://a?x",
            "https://a/%20",
            "https://A",
            "https://a..b",
        ] {
            reason(
                source_url(&s(value)).unwrap_err(),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            );
        }
        for value in ["a", "a/b", "é name"] {
            assert_eq!(relpath(&s(value)).unwrap(), value);
        }
        for value in ["/a", "a/", "a//b", ".", "..", "a\\b", "a:b"] {
            reason(
                relpath(&s(value)).unwrap_err(),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            );
        }
        let row = decoded(r#"{"runtime_id":"plugin-a.runtime-a","adapter":"adapter-a"}"#);
        assert_eq!(
            native_scalars(object(&row, false).unwrap()).unwrap(),
            ("plugin-a.runtime-a", "adapter-a")
        );
    }
    #[test]
    fn native_row_validates_order_and_preserves_records() {
        let row = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","adapter":"a","sources":[],"prerequisites":[{"id":"tool-a","remediation":"install"}]}"#,
        );
        let result = native_row(&row).unwrap();
        assert_eq!(result.runtime_id, "plugin-a.runtime-a");
        assert_eq!(result.adapter, "a");
        assert_eq!(result.sources, Vec::<JsonValue>::new());
        assert_eq!(
            result.prerequisites,
            vec![decoded(r#"{"id":"tool-a","remediation":"install"}"#)]
        );
        let invalid_source = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","adapter":"a","sources":[{"x":0}],"prerequisites":false}"#,
        );
        reason(
            native_row(&invalid_source).unwrap_err(),
            "unknown_key",
            "Embedded asset contains an unknown key.",
        );
        let duplicate_sources = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","adapter":"a","sources":[{"version":"a","os":"linux","architecture":"x86_64","url":"https://a","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","checksum_url":"https://a","format":"raw","executable":"a","assets":[]},{"version":"a","os":"linux","architecture":"x86_64","url":"https://a","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","checksum_url":"https://a","format":"raw","executable":"a","assets":[]}],"prerequisites":[false]}"#,
        );
        reason(
            native_row(&duplicate_sources).unwrap_err(),
            "duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
        let duplicate = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","adapter":"a","sources":[],"prerequisites":[{"id":"a","remediation":"x"},{"id":"a","remediation":"y"}]}"#,
        );
        reason(
            native_row(&duplicate).unwrap_err(),
            "duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
        let bad_after_duplicate = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","adapter":"a","sources":[],"prerequisites":[{"id":"a","remediation":"x"},{"id":"a","remediation":"y"},false]}"#,
        );
        reason(
            native_row(&bad_after_duplicate).unwrap_err(),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
    }
}
