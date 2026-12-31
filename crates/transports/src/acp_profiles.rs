use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

fn invalid() -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        "Invalid ACP profile",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecondPrompt {
    Queue,
    Replace,
    Merge,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effort {
    SetConfigOption(String),
    /// A setting that is part of the model id: `<model>[<key>=<level>]`
    /// set as the session's model. Which levels a model takes is asked at
    /// discovery.
    ModelSetting(String),
    RestartArg,
    Mode,
    None,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSwitch {
    SetModel,
    SetConfigOption(String),
    None,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mcp {
    Stdio,
    Http,
    None,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginMode {
    InPlace,
    EnvKey,
    HandsOnHost,
}
fn login(value: &Value) -> Result<LoginMode, WeftonError> {
    match string(value)?.as_str() {
        "in_place" => Ok(LoginMode::InPlace),
        "env_key" => Ok(LoginMode::EnvKey),
        "hands_on_host" => Ok(LoginMode::HandsOnHost),
        _ => Err(invalid()),
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub login_linux: LoginMode,
    pub login_windows: LoginMode,
    pub second_prompt: SecondPrompt,
    pub steer: String,
    pub effort: Effort,
    pub model_switch: ModelSwitch,
    pub mcp: Mcp,
    pub usage_fields: Vec<String>,
    pub notes: String,
}

fn object(value: Value, keys: &[&str]) -> Result<serde_json::Map<String, Value>, WeftonError> {
    let obj = value.as_object().ok_or_else(invalid)?.clone();
    if obj.len() != keys.len() || obj.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(invalid());
    }
    Ok(obj)
}
fn string(value: &Value) -> Result<String, WeftonError> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(invalid)
}
fn strings(value: &Value) -> Result<Vec<String>, WeftonError> {
    value
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(string)
        .collect()
}
/// Reviewer (read-only) args must not select a planning mode: a reviewer
/// started in planning mode only writes a plan and returns no verdict.
/// Read-only is enforced by the mount, not by the mode.
pub(crate) fn planning_mode(args: &[String]) -> bool {
    args.iter().enumerate().any(|(index, word)| {
        let mode = if word == "--mode" {
            args.get(index + 1).map(String::as_str)
        } else {
            word.strip_prefix("--mode=")
        };
        matches!(mode, Some(value) if value.eq_ignore_ascii_case("plan") || value.eq_ignore_ascii_case("planning"))
    })
}

fn load_legacy_profiles(data: &str) -> Result<Vec<Profile>, WeftonError> {
    let values: Value = serde_json::from_str(data).map_err(|_| invalid())?;
    let mut ids = BTreeSet::new();
    values
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|value| {
            let o = object(
                value.clone(),
                &[
                    "id",
                    "command",
                    "args",
                    "env",
                    "login_linux",
                    "login_windows",
                    "second_prompt",
                    "steer",
                    "effort",
                    "model_switch",
                    "mcp",
                    "usage_fields",
                    "notes",
                ],
            )?;
            let id = string(&o["id"])?;
            if !ids.insert(id.clone()) {
                return Err(invalid());
            }
            let env = o["env"]
                .as_object()
                .ok_or_else(invalid)?
                .iter()
                .map(|(k, v)| {
                    if k.is_empty() {
                        return Err(invalid());
                    }
                    Ok((k.clone(), string(v)?))
                })
                .collect::<Result<_, WeftonError>>()?;
            let effort_obj = object(o["effort"].clone(), &["kind", "key"])?;
            let effort = match (string(&effort_obj["kind"])?.as_str(), &effort_obj["key"]) {
                ("set_config_option", key) => Effort::SetConfigOption(string(key)?),
                ("restart_arg", Value::Null) => Effort::RestartArg,
                ("model_setting", key) => Effort::ModelSetting(string(key)?),
                ("mode", Value::Null) => Effort::Mode,
                ("none", Value::Null) => Effort::None,
                _ => return Err(invalid()),
            };
            let model_obj = object(o["model_switch"].clone(), &["kind", "key"])?;
            let model_switch = match (string(&model_obj["kind"])?.as_str(), &model_obj["key"]) {
                ("set_config_option", key) => ModelSwitch::SetConfigOption(string(key)?),
                ("none", Value::Null) => ModelSwitch::None,
                _ => return Err(invalid()),
            };
            Ok(Profile {
                id,
                command: string(&o["command"])?,
                args: strings(&o["args"])?,
                env,
                login_linux: login(&o["login_linux"])?,
                login_windows: login(&o["login_windows"])?,
                second_prompt: match string(&o["second_prompt"])?.as_str() {
                    "queue" => SecondPrompt::Queue,
                    "replace" => SecondPrompt::Replace,
                    "merge" => SecondPrompt::Merge,
                    _ => return Err(invalid()),
                },
                steer: string(&o["steer"])?,
                effort,
                model_switch,
                mcp: match string(&o["mcp"])?.as_str() {
                    "stdio" => Mcp::Stdio,
                    "http" => Mcp::Http,
                    "none" => Mcp::None,
                    _ => return Err(invalid()),
                },
                usage_fields: strings(&o["usage_fields"])?,
                notes: string(&o["notes"])?,
            })
        })
        .collect::<Result<Vec<Profile>, WeftonError>>()
        .map(|profiles| {
            if profiles.iter().any(|profile| planning_mode(&profile.args)) {
                return Err(invalid());
            }
            Ok(profiles)
        })?
}

/// Load profiles from text. Manifest arrays convert through the validated
/// manifest path; anything else falls back to the legacy profile shape so
/// previously accepted callers keep working.
pub fn load_profiles(data: &str) -> Result<Vec<Profile>, WeftonError> {
    if let Ok(manifests) =
        crate::acp_manifest::parse_manifests(data, crate::acp_manifest::ManifestSource::Embedded)
    {
        return manifests
            .iter()
            .map(crate::acp_manifest::profile_from_manifest)
            .collect::<Result<Vec<Profile>, _>>()
            .map_err(|_| invalid());
    }
    load_legacy_profiles(data)
}

pub fn profile_for(runtime_id: &str) -> Option<Profile> {
    crate::acp_manifest::manifest_for(runtime_id)
        .and_then(|manifest| crate::acp_manifest::profile_from_manifest(&manifest).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shipped_profiles() {
        let profiles = load_profiles(
            &serde_json::Value::from(wefton_contracts::runtime_start::acp_profiles()).to_string(),
        )
        .unwrap();
        assert_eq!(profiles.len(), 6);
        let expected = [
            (
                "codex",
                SecondPrompt::Queue,
                Effort::SetConfigOption("reasoning_effort".into()),
                Mcp::Stdio,
            ),
            ("muse", SecondPrompt::Queue, Effort::RestartArg, Mcp::Http),
            (
                "copilot",
                SecondPrompt::Replace,
                Effort::SetConfigOption("reasoning_effort".into()),
                Mcp::Stdio,
            ),
            (
                "agy",
                SecondPrompt::Merge,
                Effort::SetConfigOption("thinking_level".into()),
                Mcp::Stdio,
            ),
            (
                "grok",
                SecondPrompt::Queue,
                Effort::ModelSetting("reasoning_effort".into()),
                Mcp::Stdio,
            ),
            ("pi", SecondPrompt::Queue, Effort::Mode, Mcp::None),
        ];
        for (id, second, effort, mcp) in expected {
            let p = profile_for(id).unwrap();
            assert_eq!(
                (p.second_prompt, p.effort, p.mcp),
                (second, effort, mcp),
                "{id}"
            );
        }
        let logins = [
            ("codex", LoginMode::InPlace, LoginMode::InPlace),
            ("muse", LoginMode::InPlace, LoginMode::EnvKey),
            ("copilot", LoginMode::InPlace, LoginMode::HandsOnHost),
            ("agy", LoginMode::InPlace, LoginMode::HandsOnHost),
            ("grok", LoginMode::InPlace, LoginMode::HandsOnHost),
            ("pi", LoginMode::EnvKey, LoginMode::EnvKey),
        ];
        for (id, linux, windows) in logins {
            let p = profile_for(id).unwrap();
            assert_eq!(
                (p.login_linux, p.login_windows, p.model_switch),
                (linux, windows, ModelSwitch::SetConfigOption("model".into())),
                "{id}"
            );
        }
        assert!(profile_for("unknown").is_none());
    }
    #[test]
    fn shipped_placeholders() {
        let codex = profile_for("codex").unwrap();
        let muse = profile_for("muse").unwrap();
        let agy = profile_for("agy").unwrap();
        let pi = profile_for("pi").unwrap();
        assert_eq!(codex.env["CODEX_PATH"], "<installed codex path>");
        assert!(muse.args.contains(&"-c=reasoning_effort=<tier>".to_owned()));
        assert!(agy.args.contains(&"--uid=<uid>".to_owned()));
        assert_eq!(agy.env["GEMINI_HOME"], "<login dir>");
        assert_eq!(pi.env["PI_ACP_PI_COMMAND"], "<our pi wrapper>");
        assert!(pi.notes.contains("<provider_key_env>"));
    }
}
