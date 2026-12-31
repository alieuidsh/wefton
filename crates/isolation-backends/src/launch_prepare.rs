use std::collections::BTreeMap;
use std::path::PathBuf;

use wefton_execution_ports::linux_launch_inputs::{
    LinuxAuthorizedValues, LinuxBind, LinuxMountAccess, LinuxProfileValues,
};
use wefton_foundation::core_error::JsonValue;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelConfig {
    pub format: String,
    pub destination: PathBuf,
    pub inline: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparedMountAccess {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedMount {
    pub source_identity: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub access: PreparedMountAccess,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedLaunch {
    pub extra_env: BTreeMap<String, String>,
    pub argv_fragment: Vec<String>,

    pub mounts: Vec<PreparedMount>,
    pub model_config: Option<ModelConfig>,
    pub writable_home: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareError {
    InvalidInput { reason: &'static str },
    PolicyDenied { reason: &'static str },
}

fn safe_absolute(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains('\0')
        && !path.split('/').any(|part| part == "." || part == "..")
}

fn is_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn text_field<'a>(row: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match row.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn absolute_field(
    row: &BTreeMap<String, JsonValue>,
    key: &str,
    reason: &'static str,
) -> Result<Option<PathBuf>, PrepareError> {
    match row.get(key) {
        None => Ok(None),
        Some(JsonValue::String(value)) if safe_absolute(value) && value != "/" => {
            Ok(Some(PathBuf::from(value)))
        }
        Some(_) => Err(PrepareError::InvalidInput { reason }),
    }
}

fn parse_model_config(
    row: &BTreeMap<String, JsonValue>,
) -> Result<Option<ModelConfig>, PrepareError> {
    let invalid = || PrepareError::InvalidInput {
        reason: "prepare_model_config_invalid",
    };
    let Some(value) = row.get("model_config") else {
        return Ok(None);
    };
    let JsonValue::Object(config) = value else {
        return Err(invalid());
    };

    if config.len() != 3
        || !config.contains_key("format")
        || !config.contains_key("destination")
        || !config.contains_key("inline")
    {
        return Err(invalid());
    }
    let format = text_field(config, "format").ok_or_else(invalid)?;
    if format != "json" && format != "toml" {
        return Err(invalid());
    }
    let destination = text_field(config, "destination").ok_or_else(invalid)?;
    if !safe_absolute(destination) || destination == "/" {
        return Err(invalid());
    }
    let inline = text_field(config, "inline").ok_or_else(invalid)?;
    if inline.contains('\0') {
        return Err(invalid());
    }
    Ok(Some(ModelConfig {
        format: format.to_string(),
        destination: PathBuf::from(destination),
        inline: inline.to_string(),
    }))
}

pub fn prepare_launch(
    row: &JsonValue,
    profile: &LinuxProfileValues,
) -> Result<PreparedLaunch, PrepareError> {
    let JsonValue::Object(row) = row else {
        return Err(PrepareError::InvalidInput {
            reason: "prepare_row_invalid",
        });
    };
    if let Some(route) = row.get("prompt_input_route")
        && !matches!(route, JsonValue::String(route) if matches!(route.as_str(), "stdin" | "rpc-turn-parameter" | "argv-prompt-template"))
    {
        return Err(PrepareError::InvalidInput {
            reason: "prepare_prompt_route_invalid",
        });
    }
    let env_file = absolute_field(row, "env_file", "prepare_env_file_invalid")?;
    let writable_home = absolute_field(row, "writable_home", "prepare_writable_home_invalid")?;
    if let (Some(env_file), Some(home)) = (&env_file, &writable_home)
        && env_file == home
    {
        return Err(PrepareError::InvalidInput {
            reason: "prepare_mount_conflict",
        });
    }
    let model_config = parse_model_config(row)?;
    let mut prepared = PreparedLaunch {
        model_config: model_config.clone(),
        writable_home: writable_home.clone(),
        ..PreparedLaunch::default()
    };
    if let Some(env_file) = env_file {
        prepared.mounts.push(PreparedMount {
            source_identity: env_file.to_string_lossy().into_owned(),
            source: env_file.clone(),
            destination: env_file,
            access: PreparedMountAccess::ReadOnly,
        });
    }
    if let Some(home) = &writable_home {
        prepared.mounts.push(PreparedMount {
            source_identity: home.to_string_lossy().into_owned(),
            source: home.clone(),
            destination: home.clone(),
            access: PreparedMountAccess::ReadWrite,
        });

        if is_env_key(&profile.state_home_env) {
            prepared.extra_env.insert(
                profile.state_home_env.clone(),
                home.to_string_lossy().into_owned(),
            );
        }
    }
    if let Some(config) = &model_config {
        prepared.argv_fragment = vec![
            "--model-config".to_string(),
            config.destination.to_string_lossy().into_owned(),
        ];
    }
    Ok(prepared)
}

impl PreparedLaunch {
    pub fn is_noop(&self) -> bool {
        self.extra_env.is_empty()
            && self.argv_fragment.is_empty()
            && self.mounts.is_empty()
            && self.model_config.is_none()
            && self.writable_home.is_none()
    }

    pub fn apply(&self, profile: &mut LinuxProfileValues, authorized: &mut LinuxAuthorizedValues) {
        profile
            .argv_template
            .extend(self.argv_fragment.iter().cloned());
        if let Some(home) = &self.writable_home {
            profile.state_destination = home.clone();
        }
        for (name, value) in &self.extra_env {
            authorized
                .runtime_environment
                .insert(name.clone(), value.clone());
        }
        for mount in &self.mounts {
            authorized.mounts.push(LinuxBind {
                source_identity: mount.source_identity.clone(),
                source: mount.source.clone(),
                destination: mount.destination.clone(),
                access: match mount.access {
                    PreparedMountAccess::ReadOnly => LinuxMountAccess::ReadOnly,
                    PreparedMountAccess::ReadWrite => LinuxMountAccess::ReadWrite,
                },
            });
        }
    }
}
