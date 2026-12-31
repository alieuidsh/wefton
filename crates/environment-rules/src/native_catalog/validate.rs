use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) type Object = BTreeMap<String, JsonValue>;

fn error(reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String(format!("records_{reason}")),
    );
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details,
    }
}
fn wrong_root() -> WeftonError {
    error("wrong_root", "Embedded asset root must be an object.")
}
fn unknown_key() -> WeftonError {
    error("unknown_key", "Embedded asset contains an unknown key.")
}
fn missing_field() -> WeftonError {
    error(
        "missing_field",
        "Embedded asset is missing a required field.",
    )
}
fn wrong_type() -> WeftonError {
    error("wrong_type", "Embedded asset field has the wrong type.")
}
pub(super) fn invalid_value() -> WeftonError {
    error(
        "invalid_value",
        "Embedded asset field has an invalid value.",
    )
}
pub(super) fn duplicate_id() -> WeftonError {
    error(
        "duplicate_id",
        "Embedded asset contains a duplicate identity.",
    )
}
pub(super) fn object(value: &JsonValue, root: bool) -> Result<&Object, WeftonError> {
    match value {
        JsonValue::Object(value) => Ok(value),
        _ if root => Err(wrong_root()),
        _ => Err(wrong_type()),
    }
}

pub(super) fn shape(
    object: &Object,
    allowed: &[&str],
    required: &[&str],
) -> Result<(), WeftonError> {
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(unknown_key());
    }
    if required.iter().any(|key| !object.contains_key(*key)) {
        return Err(missing_field());
    }
    Ok(())
}

pub(super) fn field<'a>(object: &'a Object, key: &str) -> Result<&'a JsonValue, WeftonError> {
    object.get(key).ok_or_else(missing_field)
}

pub(super) fn array(value: &JsonValue) -> Result<&[JsonValue], WeftonError> {
    match value {
        JsonValue::Array(values) => Ok(values),
        _ => Err(wrong_type()),
    }
}
fn string(value: &JsonValue) -> Result<&str, WeftonError> {
    match value {
        JsonValue::String(value) => Ok(value),
        _ => Err(wrong_type()),
    }
}

pub(super) fn text(value: &JsonValue) -> Result<&str, WeftonError> {
    let value = string(value)?;
    if value.is_empty()
        || value
            .chars()
            .any(|c| matches!(c as u32, 0..=31 | 127..=159))
    {
        return Err(invalid_value());
    }
    Ok(value)
}

pub(super) fn token(value: &JsonValue) -> Result<&str, WeftonError> {
    let value = text(value)?;
    let mut bytes = value.bytes();
    if !matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9'))
        || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(invalid_value());
    }
    Ok(value)
}

pub(super) fn runtime_id(value: &JsonValue) -> Result<&str, WeftonError> {
    let value = text(value)?;
    let mut parts = value.split('.');
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if valid_part(a) && valid_part(b))
    {
        return Err(invalid_value());
    }
    Ok(value)
}

pub(super) fn choice<'a>(value: &'a JsonValue, choices: &[&str]) -> Result<&'a str, WeftonError> {
    let value = text(value)?;
    if !choices.contains(&value) {
        return Err(invalid_value());
    }
    Ok(value)
}
fn env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn alias(value: &JsonValue) -> Result<(), WeftonError> {
    let alias = object(value, false)?;
    let kind = string(field(alias, "kind")?)?;
    if alias.keys().any(|key| key != "kind" && key != "name") {
        return Err(unknown_key());
    }
    match kind {
        "work" | "review" | "work-evidence" | "agent-state" | "sign-in" => {
            if alias.contains_key("name") {
                return Err(unknown_key());
            }
        }
        "ref" | "git-metadata-root" => {
            token(field(alias, "name")?)?;
        }
        _ => return Err(invalid_value()),
    }
    Ok(())
}
fn text_array(value: &JsonValue) -> Result<(), WeftonError> {
    for item in array(value)? {
        text(item)?;
    }
    Ok(())
}

fn secret_env_from(value: &JsonValue) -> Result<(), WeftonError> {
    for (key, name) in object(value, false)? {
        if !env_key(key) {
            return Err(invalid_value());
        }
        match name {
            JsonValue::String(name) if env_key(name) => {}
            _ => return Err(invalid_value()),
        }
    }
    Ok(())
}

fn guest_executable_path(value: &JsonValue) -> Result<(), WeftonError> {
    let path = text(value)?;
    if !path.starts_with('/') {
        return Err(invalid_value());
    }
    Ok(())
}

fn companion(value: &JsonValue) -> Result<(), WeftonError> {
    const FIELDS: &[&str] = &["name", "rel", "hash"];
    let row = object(value, false)?;
    shape(row, FIELDS, FIELDS)?;
    let name = text(field(row, "name")?)?;
    if name.starts_with('/')
        || name.contains(['\\', ':'])
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid_value());
    }
    let rel = choice(field(row, "rel")?, &["sibling", "npm-bundle"])?;
    if rel == "sibling" && name.contains('/') {
        return Err(invalid_value());
    }
    let hash = text(field(row, "hash")?)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid_value());
    }
    Ok(())
}

fn companions(value: &JsonValue) -> Result<(), WeftonError> {
    let mut names = std::collections::BTreeSet::new();
    for item in array(value)? {
        companion(item)?;
        let name = match item {
            JsonValue::Object(row) => match row.get("name") {
                Some(JsonValue::String(name)) => name.clone(),
                _ => return Err(invalid_value()),
            },
            _ => return Err(invalid_value()),
        };
        if !names.insert(name) {
            return Err(duplicate_id());
        }
    }
    Ok(())
}

fn prepare_path(value: &JsonValue) -> Result<(), WeftonError> {
    let path = text(value)?;
    if !path.starts_with('/')
        || path == "/"
        || path.split('/').any(|part| part == "." || part == "..")
    {
        return Err(invalid_value());
    }
    Ok(())
}

fn model_config(value: &JsonValue) -> Result<(), WeftonError> {
    const FIELDS: &[&str] = &["format", "destination", "inline"];
    let row = object(value, false)?;
    shape(row, FIELDS, FIELDS)?;
    choice(field(row, "format")?, &["json", "toml"])?;
    prepare_path(field(row, "destination")?)?;
    let inline = string(field(row, "inline")?)?;
    if inline.is_empty() || inline.contains('\0') {
        return Err(invalid_value());
    }
    Ok(())
}

fn profile(value: &JsonValue) -> Result<(&str, &str), WeftonError> {
    const FIELDS: &[&str] = &[
        "runtime_id",
        "mode",
        "executable_template",
        "argv_template",
        "cwd_alias",
        "state_dir_ref",
        "sign_in_access",
        "extra_read_roots",
        "extra_write_roots",
        "enumerate_paths",
        "env_fixes",
        "wrapper_choice",
        "nested_sandbox",
        "prompt_input_route",
        // Whether the runtime serves models of many vendors (review
        // diversity judges such a runtime by its model alone). Required
        // so a new row states it explicitly instead of silently
        // defaulting to a single vendor it may not be.
        "multi_vendor",
    ];
    let row = object(value, false)?;
    let mut allowed = FIELDS.to_vec();
    allowed.extend([
        "capabilities",
        "default_model",
        "default_effort",
        "state_destination",
        "state_home_env",
        "sign_in",
        "secret_env_from",
        "guest_executable_path",
        "companions",
        "env_file",
        "writable_home",
        "model_config",
        "login_hint",
        "linux_mode",
        "linux_argv_template",
        "write_argv_template",
        "question_argv_template",
        "acp",
        "model",
        "model_setting_suffixes",
        "transport",
        // The table model -> pool for vendors with several quota pools
        // (usage reads it; pool holds match against the same rows).
        "model_pools",
    ]);
    shape(row, &allowed, FIELDS)?;
    if let Some(pools) = row.get("model_pools") {
        const POOL_FIELDS: &[&str] = &["pool", "label", "models"];
        for entry in array(pools)? {
            let entry = object(entry, false)?;
            shape(entry, POOL_FIELDS, POOL_FIELDS)?;
            text(field(entry, "pool")?)?;
            text(field(entry, "label")?)?;
            text_array(field(entry, "models")?)?;
        }
    }
    if let Some(m) = row.get("linux_mode") {
        choice(m, &["acp"])?;
    }
    for key in [
        "linux_argv_template",
        "write_argv_template",
        "question_argv_template",
        "model_setting_suffixes",
    ] {
        row.get(key).map(text_array).transpose()?;
    }
    for key in ["acp", "model", "transport"] {
        row.get(key).map(|start| object(start, false)).transpose()?;
    }
    for key in ["login_hint", "default_model", "default_effort"] {
        row.get(key).map(text).transpose()?;
    }
    if let Some(items) = row.get("capabilities") {
        let mut seen = std::collections::BTreeSet::new();
        for capability in array(items)? {
            let capability = choice(capability, &["send_turn", "stream_events"])?;
            if !seen.insert(capability) {
                return Err(duplicate_id());
            }
        }
    }
    let id = runtime_id(field(row, "runtime_id")?)?;
    let mode = token(field(row, "mode")?)?;
    if !matches!(field(row, "multi_vendor")?, JsonValue::Bool(_)) {
        return Err(wrong_type());
    }
    text(field(row, "executable_template")?)?;
    text_array(field(row, "argv_template")?)?;
    alias(field(row, "cwd_alias")?)?;
    text(field(row, "state_dir_ref")?)?;
    text_array(field(row, "extra_read_roots")?)?;
    text_array(field(row, "extra_write_roots")?)?;
    text_array(field(row, "enumerate_paths")?)?;
    for (key, value) in object(field(row, "env_fixes")?, false)? {
        if !env_key(key) {
            return Err(invalid_value());
        }
        text(value)?;
    }
    choice(field(row, "wrapper_choice")?, &["direct", "wrapper"])?;
    // Mode-acp records may use the ACP prompt route and the
    // manifest nested_sandbox value `kept`; other modes keep the
    // original closed lists.
    if mode == "acp" {
        choice(
            field(row, "nested_sandbox")?,
            &[
                "disabled-for-run",
                "rely-on-mxc-unverified",
                "conflict",
                "kept",
            ],
        )?;
        choice(
            field(row, "prompt_input_route")?,
            &[
                "stdin",
                "rpc-turn-parameter",
                "argv-prompt-template",
                "acp-session",
            ],
        )?;
    } else {
        choice(
            field(row, "nested_sandbox")?,
            &["disabled-for-run", "rely-on-mxc-unverified", "conflict"],
        )?;
        choice(
            field(row, "prompt_input_route")?,
            &["stdin", "rpc-turn-parameter", "argv-prompt-template"],
        )?;
    }
    if let Some(destination) = row.get("state_destination") {
        let destination = text(destination)?;
        if !destination.starts_with('/') {
            return Err(invalid_value());
        }
    }
    if let Some(home_env) = row.get("state_home_env") {
        let home_env = text(home_env)?;
        if !env_key(home_env) {
            return Err(invalid_value());
        }
    }
    let sign_in_access = choice(field(row, "sign_in_access")?, &["none", "designated-store"])?;
    match (sign_in_access, row.get("sign_in")) {
        ("designated-store", None) => return Err(missing_field()),
        ("none", Some(_)) => return Err(invalid_value()),
        _ => {}
    }
    if let Some(sign_in) = row.get("sign_in") {
        let sign_in = object(sign_in, false)?;
        const SIGN_IN_FIELDS: &[&str] = &["destination", "state_link", "link_target", "access"];
        shape(sign_in, SIGN_IN_FIELDS, &["destination", "access"])?;

        let has_link = sign_in.contains_key("state_link");
        let has_target = sign_in.contains_key("link_target");
        if has_link != has_target {
            return Err(invalid_value());
        }
        if !has_link && row.get("state_home_env").is_none() {
            return Err(missing_field());
        }
        for key in ["destination", "state_link", "link_target"] {
            if let Some(target) = sign_in.get(key) {
                let target = text(target)?;
                if !target.starts_with('/') {
                    return Err(invalid_value());
                }
            }
        }
        choice(field(sign_in, "access")?, &["read-only", "read-write"])?;
    }
    if let Some(secret_env) = row.get("secret_env_from") {
        secret_env_from(secret_env)?;
    }
    if let Some(path) = row.get("guest_executable_path") {
        guest_executable_path(path)?;
    }
    if let Some(items) = row.get("companions") {
        companions(items)?;
    }
    if let Some(env_file) = row.get("env_file") {
        prepare_path(env_file)?;
    }
    if let Some(writable_home) = row.get("writable_home") {
        prepare_path(writable_home)?;
    }
    if let Some(config) = row.get("model_config") {
        model_config(config)?;
    }
    Ok((id, mode))
}

pub(super) fn profiles(value: &JsonValue) -> Result<(), WeftonError> {
    let mut identities = Vec::new();
    for row in array(value)? {
        identities.push(profile(row)?.0);
    }
    let mut seen = std::collections::BTreeSet::new();
    for identity in identities {
        if !seen.insert(identity) {
            return Err(duplicate_id());
        }
    }
    Ok(())
}

fn posture(value: &JsonValue) -> Result<&str, WeftonError> {
    const FIELDS: &[&str] = &["runtime_id", "posture", "evidence_ref", "deciding_test"];
    let row = object(value, false)?;
    shape(row, FIELDS, FIELDS)?;
    let id = runtime_id(field(row, "runtime_id")?)?;
    choice(
        field(row, "posture")?,
        &["disabled-for-run", "rely-on-mxc-unverified", "conflict"],
    )?;
    text(field(row, "evidence_ref")?)?;
    text(field(row, "deciding_test")?)?;
    Ok(id)
}
pub(super) fn postures(value: &JsonValue) -> Result<(), WeftonError> {
    let identities: Result<Vec<_>, _> = array(value)?.iter().map(posture).collect();
    let mut seen = std::collections::BTreeSet::new();
    for identity in identities? {
        if !seen.insert(identity) {
            return Err(duplicate_id());
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn schema_errors_and_order() {
        reason(
            wrong_root(),
            "wrong_root",
            "Embedded asset root must be an object.",
        );
        reason(
            duplicate_id(),
            "duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
        reason(
            object(&JsonValue::Null, false).unwrap_err(),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        let mut map = Object::new();
        map.insert("extra".into(), JsonValue::Null);
        reason(
            shape(&map, &["required"], &["required"]).unwrap_err(),
            "unknown_key",
            "Embedded asset contains an unknown key.",
        );
        map.clear();
        reason(
            shape(&map, &["required"], &["required"]).unwrap_err(),
            "missing_field",
            "Embedded asset is missing a required field.",
        );
        map.insert("required".into(), JsonValue::Array(vec![]));
        assert_eq!(array(field(&map, "required").unwrap()).unwrap(), &[]);
        assert!(shape(&map, &["required"], &["required"]).is_ok());
    }

    #[test]
    fn schema_scalar_domains() {
        assert_eq!(text(&s("é space")).unwrap(), "é space");
        assert_eq!(token(&s("a-9")).unwrap(), "a-9");
        assert_eq!(
            runtime_id(&s("plugin-a.runtime-a")).unwrap(),
            "plugin-a.runtime-a"
        );
        assert_eq!(choice(&s("raw"), &["raw", "zip"]).unwrap(), "raw");
        for value in ["", "a\u{7f}", "a\u{85}"] {
            reason(
                text(&s(value)).unwrap_err(),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            );
        }
        for value in ["-a", "A", "a.b"] {
            reason(
                token(&s(value)).unwrap_err(),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            );
        }
        for value in ["a", ".a", "a.b.c", "a.B"] {
            reason(
                runtime_id(&s(value)).unwrap_err(),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            );
        }
        assert!(env_key("_A9"));
        assert!(!env_key("9A"));
        assert!(!env_key("é"));
        reason(
            choice(&s("other"), &["raw"]).unwrap_err(),
            "invalid_value",
            "Embedded asset field has an invalid value.",
        );
        reason(
            text(&JsonValue::Null).unwrap_err(),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
    }
    fn base_profile() -> JsonValue {
        super::super::json::decode(r#"{"runtime_id":"plugin-a.runtime-a","mode":"a","executable_template":"a","argv_template":[],"cwd_alias":{"kind":"work"},"state_dir_ref":"a","sign_in_access":"none","extra_read_roots":[],"extra_write_roots":[],"enumerate_paths":[],"env_fixes":{},"wrapper_choice":"direct","nested_sandbox":"conflict","prompt_input_route":"stdin","multi_vendor":false}"#).unwrap()
    }

    fn changed(key: &str, value: JsonValue) -> JsonValue {
        let mut row = base_profile();
        if let JsonValue::Object(ref mut map) = row {
            map.insert(key.into(), value);
        }
        row
    }

    fn decoded(text: &str) -> JsonValue {
        super::super::json::decode(text).unwrap()
    }

    fn profile_error(value: &JsonValue, expected: &str, message: &str) {
        reason(profile(value).unwrap_err(), expected, message);
    }

    #[test]
    fn profile_valid_and_duplicate_order() {
        let row = base_profile();
        assert_eq!(profile(&row).unwrap(), ("plugin-a.runtime-a", "a"));
        assert!(matches!(
            profiles(&JsonValue::Array(vec![row.clone()])),
            Ok(())
        ));
        reason(
            profiles(&JsonValue::Array(vec![row.clone(), row.clone()])).unwrap_err(),
            "duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
        reason(
            profiles(&JsonValue::Array(vec![row.clone(), row, JsonValue::Null])).unwrap_err(),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
    }

    #[test]
    fn profile_login_hint_is_optional_text() {
        assert!(profile(&base_profile()).is_ok());
        assert!(profile(&changed("login_hint", s("Run `codex login`."))).is_ok());
        profile_error(
            &changed("login_hint", s("bad\ntext")),
            "invalid_value",
            "Embedded asset field has an invalid value.",
        );
    }

    #[test]
    fn profile_multi_vendor_is_a_required_bool() {
        assert!(profile(&base_profile()).is_ok());
        assert!(profile(&changed("multi_vendor", JsonValue::Bool(true))).is_ok());
        profile_error(
            &changed("multi_vendor", JsonValue::Null),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        profile_error(
            &changed("multi_vendor", s("true")),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        let mut missing = base_profile();
        if let JsonValue::Object(ref mut map) = missing {
            map.remove("multi_vendor");
        }
        profile_error(
            &missing,
            "missing_field",
            "Embedded asset is missing a required field.",
        );
    }

    #[test]
    fn profile_capabilities_are_optional_and_closed() {
        assert!(profile(&base_profile()).is_ok());
        assert!(
            profile(&changed(
                "capabilities",
                decoded(r#"["send_turn","stream_events"]"#)
            ))
            .is_ok()
        );
        profile_error(
            &changed("capabilities", decoded(r#"["other"]"#)),
            "invalid_value",
            "Embedded asset field has an invalid value.",
        );
        profile_error(
            &changed("capabilities", JsonValue::Null),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        profile_error(
            &changed("unknown", JsonValue::Null),
            "unknown_key",
            "Embedded asset contains an unknown key.",
        );
    }

    #[test]
    fn profile_executable_keys_are_optional_and_closed() {
        assert!(profile(&base_profile()).is_ok());
        assert!(profile(&changed("guest_executable_path", s("/opt/wefton/codex"))).is_ok());
        let good = changed(
            "companions",
            decoded(
                r#"[{"name":"codex-code-mode-host","rel":"sibling","hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"name":"codex-resources/bwrap","rel":"npm-bundle","hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]"#,
            ),
        );
        assert_eq!(profile(&good).unwrap(), ("plugin-a.runtime-a", "a"));
        for (key, value, expected, message) in [
            (
                "guest_executable_path",
                s("relative/path"),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "guest_executable_path",
                JsonValue::Null,
                "wrong_type",
                "Embedded asset field has the wrong type.",
            ),
            (
                "companions",
                decoded(
                    r#"[{"name":"a","rel":"other","hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]"#,
                ),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "companions",
                decoded(
                    r#"[{"name":"a/b","rel":"sibling","hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]"#,
                ),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "companions",
                decoded(r#"[{"name":"a","rel":"sibling","hash":"short"}]"#),
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                "companions",
                decoded(r#"[{"name":"a","rel":"sibling"}]"#),
                "missing_field",
                "Embedded asset is missing a required field.",
            ),
            (
                "companions",
                decoded(
                    r#"[{"name":"a","rel":"sibling","hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","x":0}]"#,
                ),
                "unknown_key",
                "Embedded asset contains an unknown key.",
            ),
            (
                "companions",
                decoded(
                    r#"[{"name":"a","rel":"sibling","hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"name":"a","rel":"sibling","hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]"#,
                ),
                "duplicate_id",
                "Embedded asset contains a duplicate identity.",
            ),
        ] {
            profile_error(&changed(key, value), expected, message);
        }
    }

    #[test]
    fn profile_prepare_keys_are_optional_and_closed() {
        assert!(profile(&base_profile()).is_ok());
        assert!(profile(&changed("env_file", s("/auth/.env"))).is_ok());
        assert!(profile(&changed("writable_home", s("/second-home"))).is_ok());
        assert!(
            profile(&changed(
                "model_config",
                decoded(r#"{"format":"json","destination":"/work/models.json","inline":"x"}"#)
            ))
            .is_ok()
        );
        assert!(
            profile(&changed(
                "model_config",
                decoded(r#"{"format":"toml","destination":"/work/models.toml","inline":"x"}"#)
            ))
            .is_ok()
        );
        let invalid = "Embedded asset field has an invalid value.";
        for (key, value) in [
            ("env_file", s("relative/.env")),
            ("env_file", s("")),
            ("env_file", s("/")),
            ("env_file", s("/auth/../.env")),
            ("writable_home", s("relative/home")),
            ("writable_home", s("/")),
            ("writable_home", s("/a/./home")),
        ] {
            profile_error(&changed(key, value), "invalid_value", invalid);
        }
        for (key, value) in [
            ("env_file", JsonValue::Bool(true)),
            ("writable_home", JsonValue::Null),
        ] {
            profile_error(
                &changed(key, value),
                "wrong_type",
                "Embedded asset field has the wrong type.",
            );
        }
        for value in [
            r#"{"format":"yaml","destination":"/work/models.json","inline":"x"}"#,
            r#"{"format":"json","destination":"relative/models.json","inline":"x"}"#,
            r#"{"format":"json","destination":"/work/models.json","inline":""}"#,
        ] {
            profile_error(
                &changed("model_config", decoded(value)),
                "invalid_value",
                invalid,
            );
        }
        profile_error(
            &changed(
                "model_config",
                JsonValue::String("/work/models.json".into()),
            ),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        profile_error(
            &changed(
                "model_config",
                decoded(r#"{"format":"json","destination":"/work/models.json"}"#),
            ),
            "missing_field",
            "Embedded asset is missing a required field.",
        );
        profile_error(
            &changed(
                "model_config",
                decoded(
                    r#"{"format":"json","destination":"/work/models.json","inline":"x","extra":0}"#,
                ),
            ),
            "unknown_key",
            "Embedded asset contains an unknown key.",
        );
    }

    #[test]
    fn profile_alias_order_and_variants() {
        for kind in ["work", "review", "work-evidence", "agent-state", "sign-in"] {
            assert!(matches!(
                alias(&decoded(&format!(r#"{{"kind":"{kind}"}}"#))),
                Ok(())
            ));
        }
        for kind in ["ref", "git-metadata-root"] {
            assert!(matches!(
                alias(&decoded(&format!(r#"{{"kind":"{kind}","name":"ref-a"}}"#))),
                Ok(())
            ));
        }
        for (input, expected, message) in [
            (
                r#"{"x":0}"#,
                "missing_field",
                "Embedded asset is missing a required field.",
            ),
            (
                r#"{"kind":false,"x":0}"#,
                "wrong_type",
                "Embedded asset field has the wrong type.",
            ),
            (
                r#"{"kind":"other","x":0}"#,
                "unknown_key",
                "Embedded asset contains an unknown key.",
            ),
            (
                r#"{"kind":"other","name":"a"}"#,
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
            (
                r#"{"kind":"work","name":false}"#,
                "unknown_key",
                "Embedded asset contains an unknown key.",
            ),
            (
                r#"{"kind":"ref"}"#,
                "missing_field",
                "Embedded asset is missing a required field.",
            ),
            (
                r#"{"kind":"ref","name":false}"#,
                "wrong_type",
                "Embedded asset field has the wrong type.",
            ),
            (
                r#"{"kind":"ref","name":"bad name"}"#,
                "invalid_value",
                "Embedded asset field has an invalid value.",
            ),
        ] {
            profile_error(&changed("cwd_alias", decoded(input)), expected, message);
        }
    }

    #[test]
    fn profile_fields_and_environment_order() {
        let invalid = "Embedded asset field has an invalid value.";
        for (key, value) in [
            ("runtime_id", s("invalid")),
            ("mode", s("Bad")),
            ("executable_template", s("")),
            ("sign_in_access", s("other")),
            ("wrapper_choice", s("other")),
            ("nested_sandbox", s("other")),
            ("prompt_input_route", s("other")),
            ("env_fixes", decoded(r#"{"B":false,"A":""}"#)),
            ("env_fixes", decoded(r#"{"9A":"a"}"#)),
            ("argv_template", decoded(r#"[""]"#)),
        ] {
            profile_error(&changed(key, value), "invalid_value", invalid);
        }
        profile_error(
            &changed("env_fixes", decoded(r#"{"A":false}"#)),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        let valid = changed("env_fixes", decoded(r#"{"A":"é","_B9":"v"}"#));
        assert_eq!(profile(&valid).unwrap(), ("plugin-a.runtime-a", "a"));
    }

    #[test]
    fn profile_prompt_input_route_variants() {
        for route in ["stdin", "rpc-turn-parameter", "argv-prompt-template"] {
            let row = changed("prompt_input_route", s(route));
            assert_eq!(profile(&row).unwrap(), ("plugin-a.runtime-a", "a"));
        }
        profile_error(
            &changed("prompt_input_route", s("other")),
            "invalid_value",
            "Embedded asset field has an invalid value.",
        );
    }

    #[test]
    fn profile_state_home_env_wrong_type_refused() {
        profile_error(
            &changed("state_home_env", JsonValue::Bool(false)),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
    }
    #[test]
    fn posture_schema_and_identity() {
        let row = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","posture":"conflict","evidence_ref":"a","deciding_test":"a"}"#,
        );
        assert_eq!(posture(&row).unwrap(), "plugin-a.runtime-a");
        let rows = JsonValue::Array(vec![row.clone()]);
        assert!(matches!(postures(&rows), Ok(())));
        let wrong_type = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","posture":false,"evidence_ref":"a","deciding_test":"a"}"#,
        );
        let wrong_enum = decoded(
            r#"{"runtime_id":"plugin-a.runtime-a","posture":"bad","evidence_ref":"a","deciding_test":"a"}"#,
        );
        reason(
            posture(&wrong_type).unwrap_err(),
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
        reason(
            posture(&wrong_enum).unwrap_err(),
            "invalid_value",
            "Embedded asset field has an invalid value.",
        );
        reason(
            postures(&JsonValue::Array(vec![row.clone(), row.clone()])).unwrap_err(),
            "duplicate_id",
            "Embedded asset contains a duplicate identity.",
        );
    }

    #[test]
    fn profile_authorization_keys() {
        let invalid = "Embedded asset field has an invalid value.";
        let codex_sign_in = decoded(
            r#"{"destination":"/auth","state_link":"/var/lib/wefton-state/auth.json","link_target":"/auth/auth.json","access":"read-only"}"#,
        );
        let mut designated = base_profile();
        if let JsonValue::Object(ref mut map) = designated {
            map.insert("sign_in_access".into(), s("designated-store"));
            map.insert("sign_in".into(), codex_sign_in.clone());
            map.insert(
                "secret_env_from".into(),
                decoded(r#"{"DEMO_API_KEY":"DEMO_API_KEY"}"#),
            );
        }
        assert_eq!(profile(&designated).unwrap(), ("plugin-a.runtime-a", "a"));
        assert!(profile(&base_profile()).is_ok());
        profile_error(
            &changed("sign_in_access", s("designated-store")),
            "missing_field",
            "Embedded asset is missing a required field.",
        );
        let mut none_with_sign_in = base_profile();
        if let JsonValue::Object(ref mut map) = none_with_sign_in {
            map.insert("sign_in".into(), codex_sign_in.clone());
        }
        profile_error(&none_with_sign_in, "invalid_value", invalid);
        for sign_in in [
            r#"{"destination":"auth","state_link":"auth.json","link_target":"auth/auth.json","access":"read-only"}"#,
            r#"{"destination":"/auth","state_link":"a/b","link_target":"/auth/a/b","access":"read-only"}"#,
            r#"{"destination":"/auth","state_link":"auth.json","link_target":"other/auth.json","access":"read-only"}"#,
            r#"{"destination":"/auth","state_link":"auth.json","link_target":"/auth/auth.json","access":"write"}"#,
        ] {
            let mut row = changed("sign_in_access", s("designated-store"));
            if let JsonValue::Object(ref mut map) = row {
                map.insert("sign_in".into(), decoded(sign_in));
            }
            profile_error(&row, "invalid_value", invalid);
        }
        let mut missing_access = changed("sign_in_access", s("designated-store"));
        if let JsonValue::Object(ref mut map) = missing_access {
            map.insert(
                "sign_in".into(),
                decoded(r#"{"destination":"/auth","state_link":"auth.json","link_target":"/auth/auth.json"}"#),
            );
        }
        profile_error(
            &missing_access,
            "missing_field",
            "Embedded asset is missing a required field.",
        );
        for secret_env in [r#"{"9A":"A"}"#, r#"{"A":"a b"}"#, r#"{"A":false}"#] {
            let mut row = base_profile();
            if let JsonValue::Object(ref mut map) = row {
                map.insert("secret_env_from".into(), decoded(secret_env));
            }
            profile_error(&row, "invalid_value", invalid);
        }
        let mut not_an_object = base_profile();
        if let JsonValue::Object(ref mut map) = not_an_object {
            map.insert("secret_env_from".into(), decoded(r#"["A"]"#));
        }
        profile_error(
            &not_an_object,
            "wrong_type",
            "Embedded asset field has the wrong type.",
        );
    }

    fn designated(home_env: bool, sign_in: &str) -> JsonValue {
        let mut row = changed("sign_in_access", s("designated-store"));
        if let JsonValue::Object(ref mut map) = row {
            if home_env {
                map.insert("state_home_env".into(), s("EXAMPLE_HOME"));
            }
            map.insert("sign_in".into(), decoded(sign_in));
        }
        row
    }

    #[test]
    fn r19_whole_home_sign_in_validates() {
        let row = designated(true, r#"{"destination":"/auth","access":"read-write"}"#);
        assert_eq!(profile(&row).unwrap(), ("plugin-a.runtime-a", "a"));
    }

    #[test]
    fn r19_one_link_field_refused() {
        let invalid = "Embedded asset field has an invalid value.";
        for sign_in in [
            r#"{"destination":"/auth","state_link":"/state/auth.json","access":"read-write"}"#,
            r#"{"destination":"/auth","link_target":"/auth/auth.json","access":"read-write"}"#,
        ] {
            profile_error(&designated(true, sign_in), "invalid_value", invalid);
        }
    }

    #[test]
    fn r19_no_link_without_home_env_refused() {
        profile_error(
            &designated(false, r#"{"destination":"/auth","access":"read-write"}"#),
            "missing_field",
            "Embedded asset is missing a required field.",
        );
    }
}
