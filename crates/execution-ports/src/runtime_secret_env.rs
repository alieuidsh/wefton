#![allow(clippy::result_large_err)]

use super::process::{ControlFdPurpose, InheritedFd};
use std::collections::BTreeMap;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

const REFERENCE_PREFIX: &str = "WEFTON_SAVED_API_";
const REFERENCE_HEX_LEN: usize = 32;
const MAX_NAME_LEN: usize = 64;

#[derive(Clone, PartialEq, Eq)]
pub struct SecretEnvRef {
    env_name: String,
    reference: String,
}

impl SecretEnvRef {
    pub fn env_name(&self) -> &str {
        &self.env_name
    }

    pub fn reference(&self) -> &str {
        &self.reference
    }
}

impl std::fmt::Debug for SecretEnvRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretEnvRef")
            .field("env_name", &self.env_name)
            .field("reference", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretEnvSpec {
    entries: Vec<SecretEnvRef>,
}

impl SecretEnvSpec {
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SecretEnvRef] {
        &self.entries
    }

    pub fn parse(pairs: &[(&str, &str)], existing: &ChildEnvironment) -> Result<Self, WeftonError> {
        let mut entries = Vec::with_capacity(pairs.len());
        for (env_name, reference) in pairs {
            if !valid_name(env_name) {
                return Err(refused(
                    "secret env name must match [A-Z][A-Z0-9_]{0,63}",
                    "secret_env_name_invalid",
                ));
            }
            if reserved_name(env_name) {
                return Err(refused(
                    "secret env name is reserved for the launcher",
                    "secret_env_name_reserved",
                ));
            }
            if entries
                .iter()
                .any(|entry: &SecretEnvRef| entry.env_name == *env_name)
            {
                return Err(refused(
                    "secret env name is listed twice",
                    "secret_env_name_duplicate",
                ));
            }
            if existing.contains_key(*env_name) {
                return Err(refused(
                    "secret env name is already in the runtime environment",
                    "secret_env_name_conflict",
                ));
            }
            if !valid_reference(reference) {
                return Err(refused(
                    "secret reference is not an opaque stored-key reference",
                    "secret_reference_invalid",
                ));
            }
            entries.push(SecretEnvRef {
                env_name: (*env_name).to_string(),
                reference: (*reference).to_string(),
            });
        }
        Ok(Self { entries })
    }
}

impl std::fmt::Debug for SecretEnvSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names = self
            .entries
            .iter()
            .map(SecretEnvRef::env_name)
            .collect::<Vec<_>>();
        f.debug_struct("SecretEnvSpec")
            .field("env_names", &names)
            .field("references", &format_args!("<redacted>"))
            .finish()
    }
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_NAME_LEN
        && bytes[0].is_ascii_uppercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
}

fn reserved_name(name: &str) -> bool {
    matches!(name, "PATH" | "HOME") || name.starts_with("LD_") || name.starts_with("BWRAP")
}

/// Add the secret's descriptor to `options`, the sandbox's own options before
/// the separator and the program are joined to them.
pub fn apply_secret_channel(
    options: &mut Vec<String>,
    inherited: &mut Vec<InheritedFd>,
    secret: InheritedFd,
) -> bool {
    if !matches!(&secret.purpose, ControlFdPurpose::SecretArgs)
        || secret.target < 3
        || inherited.iter().any(|item| item.target == secret.target)
    {
        return false;
    }
    options.extend(["--args".into(), secret.target.to_string()]);
    inherited.push(secret);
    true
}

fn valid_reference(reference: &str) -> bool {
    reference.strip_prefix(REFERENCE_PREFIX).is_some_and(|hex| {
        hex.len() == REFERENCE_HEX_LEN
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
    })
}

fn refused(message: &str, reason: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
        &held_value_registry(),
    )
}
