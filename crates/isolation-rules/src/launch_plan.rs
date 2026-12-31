#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan;

pub fn launch_name(
    hashes: &[String],
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let hex8 =
        |h: &String| h.len() == 8 && h.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    if hashes.len() != 4 || !hashes.iter().all(hex8) {
        return Err(bad(
            "a launch name needs exactly four groups of eight lower-case hex digits",
        ));
    }
    Ok(format!("wefton-agent-{}", hashes.join("-")))
}

pub fn client_env_names() -> Vec<String> {
    CLIENT_ENV_NAMES
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

pub fn client_environment(
    parent: &wefton_contracts::child_env::ChildEnvironment,
    declared: &[String],
) -> Result<wefton_contracts::child_env::ChildEnvironment, wefton_foundation::core_error::WeftonError>
{
    validate_env_names(declared)?;
    let wanted = |k: &String| {
        CLIENT_ENV_NAMES
            .split_whitespace()
            .any(|n| n.eq_ignore_ascii_case(k))
    };
    let mut env: ChildEnvironment = parent.clone();
    env.retain(|k, _| wanted(k));
    declared_values(parent, declared, &mut env)?;
    Ok(env)
}

pub fn runtime_environment(
    env_from: &std::collections::BTreeMap<String, String>,
    extra_env: &wefton_contracts::child_env::ChildEnvironment,
    approved_forward: &[String],
    parent: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<wefton_contracts::child_env::ChildEnvironment, wefton_foundation::core_error::WeftonError>
{
    let mut source = parent.clone();
    let mut names: Vec<String> = Vec::new();
    for (name, from) in env_from {
        match parent.get(from) {
            Some(value) => source.insert(name.clone(), value.clone()),
            None => source.remove(name),
        };
        names.push(name.clone());
    }
    for (name, value) in extra_env {
        source.insert(name.clone(), value.clone());
        names.push(name.clone());
    }
    for name in approved_forward {
        names.push(name.clone());
    }
    let mut seen = std::collections::BTreeSet::new();
    names.retain(|n| seen.insert(n.clone()));
    validate_env_names(&names)?;
    let mut env = ChildEnvironment::new();
    declared_values(&source, &names, &mut env)?;
    Ok(env)
}

use crate::iso_policy::{
    DataMount, Res, bad, bad_with, check_image, is_plugin_id, keys_ok, str_of, text,
    validate_env_names,
};
use std::collections::BTreeMap;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::JsonValue;

const CLIENT_ENV_NAMES: &str = "PATH PATHEXT SystemRoot SystemDrive windir COMSPEC TEMP TMP TMPDIR HOME \
    HOMEDRIVE HOMEPATH USERPROFILE APPDATA LOCALAPPDATA ProgramData ProgramFiles ProgramFiles(x86) \
    XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME CONTAINERS_CONF CONTAINERS_CONF_OVERRIDE \
    CONTAINERS_STORAGE_CONF CONTAINER_HOST CONTAINER_CONNECTION LANG TZ";
const PROTECTED_BASENAMES: [&str; 4] = [
    "secret.key",
    "secrets.env",
    wefton_foundation::LEGACY_AUDIT_LOG_FILE,
    wefton_foundation::AUDIT_LOG_FILE,
];
const PACKAGE_OPS: [&str; 8] = ["===", "==", "~=", "!=", "<=", ">=", "<", ">"];

fn declared_values(
    source: &ChildEnvironment,
    declared: &[String],
    env: &mut ChildEnvironment,
) -> Res<()> {
    let mut missing = Vec::new();
    for name in declared {
        let folded = || {
            source
                .iter()
                .find(|(k, _)| k.to_uppercase() == *name)
                .map(|(_, v)| v)
        };
        match source.get(name).or_else(folded).filter(|v| !v.is_empty()) {
            Some(v) => {
                env.insert(name.clone(), v.clone());
            }
            None => missing.push(text(name)),
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let m = "host environment variables the sandbox needs are not set (names only)";
    Err(bad_with(m, "names", &JsonValue::Array(missing)))
}

pub(crate) fn host_mount_source(
    value: Option<&JsonValue>,
    label: &str,
    windows: bool,
) -> Res<String> {
    let refuse = |what: &str| Err(bad_with(&format!("{label} {what}"), "label", &text(label)));
    let Some(path) = value.and_then(str_of).filter(|p| !p.is_empty()) else {
        return refuse("must be an absolute host path");
    };
    if path.contains([',', '"', '\r', '\n', '\0']) {
        return refuse("must not contain commas, quotes or line breaks");
    }
    let source = path.replace('\\', "/");
    let b = source.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/';
    let segments: Vec<&str> = source.split('/').filter(|s| !s.is_empty()).collect();
    let last = segments
        .last()
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    if !drive && !source.starts_with('/') {
        refuse("must be an absolute host path")
    } else if source[if drive { 2 } else { 0 }..].contains(':') {
        refuse("must not contain a colon other than a drive letter")
    } else if segments.contains(&"..") {
        refuse("must not contain .. segments")
    } else if segments.iter().any(|s| s.eq_ignore_ascii_case(".git")) {
        refuse("must not be or contain a .git directory")
    } else if PROTECTED_BASENAMES.contains(&last.as_str()) {
        refuse("names a protected host file")
    } else if drive && !windows {
        refuse("is a drive-letter path, which this host cannot mount")
    } else {
        Ok(source)
    }
}

pub(crate) fn folder_map(value: Option<&JsonValue>, field: &str) -> Res<BTreeMap<String, String>> {
    let map = match value {
        None => return Ok(BTreeMap::new()),
        Some(JsonValue::Object(map)) => map,
        Some(_) => {
            return Err(bad(&format!(
                "sandbox.{field} must be an object keyed by runtime plugin id"
            )));
        }
    };
    let mut out = BTreeMap::new();
    for (id, dir) in map {
        if !is_plugin_id(id) {
            let m = format!("sandbox.{field} keys must be runtime plugin ids");
            return Err(bad_with(&m, "pluginId", &text(id)));
        }
        let volume = str_of(dir).filter(|d| field == "login_dirs" && is_login_volume(d));
        let label = format!("sandbox.{field}.{id}");
        let path = match volume {
            Some(v) => v.to_string(),
            None => host_mount_source(Some(dir), &label, cfg!(windows))?,
        };
        out.insert(id.clone(), path);
    }
    Ok(out)
}

pub(crate) fn is_login_volume(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("volume:wefton-login-") else {
        return false;
    };
    let lower = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    rest.as_bytes().first().is_some_and(lower)
        && rest.bytes().all(|c| lower(&c) || b"._-".contains(&c))
}

pub(crate) fn worktree_roots_of(value: Option<&JsonValue>) -> Res<Vec<String>> {
    let reason = text("worktree_roots_invalid");
    let list = match value {
        None => return Ok(Vec::new()),
        Some(JsonValue::Array(list)) if list.len() <= 16 => list,
        Some(_) => {
            let m = "sandbox.worktree_roots must be an array of at most 16 absolute host folders";
            return Err(bad_with(m, "reason", &reason));
        }
    };
    let mut out: Vec<String> = Vec::new();
    for dir in list {
        let source = host_mount_source(Some(dir), "sandbox.worktree_roots", cfg!(windows))?;
        let b = source.as_bytes();
        let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
        if source[if drive { 2 } else { 0 }..]
            .bytes()
            .all(|c| c == b'/')
        {
            return Err(bad_with(
                "sandbox.worktree_roots must not be a filesystem root",
                "reason",
                &reason,
            ));
        }
        if !out.contains(&source) {
            out.push(source);
        }
    }
    Ok(out)
}

pub(crate) fn data_mounts_of(value: Option<&JsonValue>) -> Res<Vec<DataMount>> {
    let reason = text("data_mount_invalid");
    let refuse = |m: &str| Err(bad_with(m, "reason", &reason));
    let list = match value {
        None => return Ok(Vec::new()),
        Some(JsonValue::Array(list)) if list.len() <= 8 => list,
        Some(_) => return refuse("sandbox.data_mounts must be an array of at most 8 entries"),
    };
    let mut out: Vec<DataMount> = Vec::new();
    for entry in list {
        let JsonValue::Object(entry) = entry else {
            return refuse("sandbox.data_mounts entries must be objects");
        };
        keys_ok(entry, "name host agents", "sandbox.data_mounts", false)?;
        let name_ok = |n: &&str| {
            let chars = n
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
            (1..=128).contains(&n.len()) && chars && !out.iter().any(|m| m.name == *n)
        };
        let Some(name) = entry
            .get("name")
            .and_then(str_of)
            .filter(name_ok)
            .map(str::to_string)
        else {
            return refuse(
                "sandbox.data_mounts names must be unique lowercase letters, digits or hyphens",
            );
        };
        let host = host_mount_source(entry.get("host"), "sandbox.data_mounts.host", cfg!(windows))?;
        let agents = match entry.get("agents").map(|v| name_list(v, true)) {
            None => None,
            Some(Some(list)) => Some(list),
            Some(None) => {
                return refuse(
                    "sandbox.data_mounts agents must be a non-empty list of names, roles or *",
                );
            }
        };
        out.push(DataMount { name, host, agents });
    }
    Ok(out)
}

fn name_list(value: &JsonValue, star: bool) -> Option<Vec<String>> {
    let JsonValue::Array(items) = value else {
        return None;
    };
    let name = |v: &JsonValue| {
        str_of(v)
            .filter(|s| (star && *s == "*") || is_plugin_id(s))
            .map(str::to_string)
    };
    let names: Vec<String> = items.iter().map(name).collect::<Option<_>>()?;
    (!names.is_empty()).then_some(names)
}

pub(crate) fn package_ok(entry: &str) -> bool {
    let name_char = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if !entry.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return false;
    }
    let mut rest = entry.trim_start_matches(name_char);
    if let Some(extras) = rest.strip_prefix('[') {
        let Some((inner, after)) = extras.split_once(']') else {
            return false;
        };
        let inner_ok = inner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._,-".contains(c));
        if inner.is_empty() || !inner_ok {
            return false;
        }
        rest = after;
    }
    let mut first = true;
    while !rest.is_empty() {
        if !first {
            let Some(after) = rest.strip_prefix(',') else {
                return false;
            };
            rest = after.strip_prefix(' ').unwrap_or(after);
        }
        let Some(op) = PACKAGE_OPS.iter().find(|op| rest.starts_with(**op)) else {
            return false;
        };
        let version = &rest[op.len()..];
        rest =
            version.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || ".*+_-".contains(c));
        if rest.len() == version.len() {
            return false;
        }
        first = false;
    }
    true
}

pub(crate) fn package_reason(entry: &str) -> &'static str {
    let spaced_clause = PACKAGE_OPS
        .iter()
        .any(|op| entry.contains(&format!(", {op}")));
    if entry.chars().count() > 200 {
        "exceeds 200 characters"
    } else if entry.starts_with('-') {
        "options are not allowed"
    } else if entry.contains("://") || entry.contains(['/', '\\', '@']) {
        "URLs and paths are not allowed"
    } else if entry.contains(';') {
        "environment markers are not allowed"
    } else if entry.contains(char::is_whitespace) && !spaced_clause {
        "whitespace is not allowed"
    } else {
        "does not match a safe pip requirement specifier"
    }
}

pub(crate) fn validate_plugin_images(value: Option<&JsonValue>) -> Res<()> {
    let map = match value {
        None => return Ok(()),
        Some(JsonValue::Object(map)) => map,
        Some(_) => {
            return Err(bad(
                "sandbox.plugin_images must be an object keyed by runtime plugin id",
            ));
        }
    };
    for (id, image) in map {
        if !is_plugin_id(id) {
            let m = "sandbox.plugin_images keys must be runtime plugin ids";
            return Err(bad_with(m, "pluginId", &text(id)));
        }
        check_image(Some(image))?;
    }
    Ok(())
}

pub(crate) fn env_forward_of(value: &JsonValue) -> Res<Vec<String>> {
    let JsonValue::Array(items) = value else {
        return Err(bad("envNames must be an array of at most 32 names"));
    };
    let shape =
        "an environment name must be an upper-case identifier (letters, digits, underscores)";
    let as_name = |v: &JsonValue| {
        str_of(v)
            .map(str::to_string)
            .ok_or_else(|| bad_with(shape, "name", v))
    };
    let names = items.iter().map(as_name).collect::<Res<Vec<String>>>()?;
    validate_env_names(&names)?;
    if names.iter().any(|n| n == "PROJECT_MCP_CONFIG") {
        return Err(bad("PROJECT_MCP_CONFIG is set by the container launcher"));
    }
    Ok(names)
}

#[cfg(test)]
mod audit_name_tests {
    use super::*;

    #[test]
    fn rejects_both_audit_filenames() {
        for name in [
            wefton_foundation::AUDIT_LOG_FILE,
            wefton_foundation::LEGACY_AUDIT_LOG_FILE,
        ] {
            let path = JsonValue::String(format!("/data/{name}"));
            assert!(host_mount_source(Some(&path), "source", false).is_err());
        }
    }
}
