#![allow(clippy::result_large_err)]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError, PlatformErrorClass};
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, LinuxLaunchLease, LinuxMountAccess, LinuxProfilePort, LinuxProfileValues,
    LinuxSignInSpec,
};
use wefton_foundation::core_error::JsonValue;

use crate::runtime_owner_common::{RuntimeCatalog, deadline, error, matches as requests_match};

pub struct RuntimeProfileOwner {
    profile_ref: String,
    argv_ref: String,
    settings_ref: String,
    runtime_id: String,
    mode: String,
    row: ParsedRow,
    catalog: Arc<dyn RuntimeCatalog>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedRow {
    executable_template: String,
    argv_template: Vec<String>,
    cwd: PathBuf,
    state_dir_ref: String,
    state_destination: PathBuf,
    state_home_env: String,
    sign_in: ParsedSignIn,
    extra_read_refs: Vec<String>,
    extra_write_refs: Vec<String>,
    extra_enumeration_refs: Vec<String>,
    env_fixes: BTreeMap<String, String>,

    guest_path: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSignIn {
    destination: PathBuf,
    state_link: PathBuf,
    link_target: PathBuf,
    refresh_read_only: bool,
}
struct Admission {
    request: BackendSpawnRequest,
    values: LinuxProfileValues,
    row: ParsedRow,
    catalog: Arc<dyn RuntimeCatalog>,
}

fn text(row: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}
fn text_list(row: &BTreeMap<String, JsonValue>, key: &str) -> Option<Vec<String>> {
    match row.get(key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(value) if !value.is_empty() => Some(value.clone()),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}
fn is_env_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn env_map(row: &BTreeMap<String, JsonValue>, key: &str) -> Option<BTreeMap<String, String>> {
    match row.get(key) {
        Some(JsonValue::Object(map)) => {
            let mut out = BTreeMap::new();
            for (name, value) in map {
                match value {
                    JsonValue::String(fixed) if !fixed.is_empty() && is_env_key(name) => {
                        out.insert(name.clone(), fixed.clone());
                    }
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}
fn abs_path(row: &BTreeMap<String, JsonValue>, key: &str) -> Option<PathBuf> {
    let value = text(row, key)?;
    if value.starts_with('/') {
        Some(PathBuf::from(value))
    } else {
        None
    }
}
fn parse_sign_in(row: &BTreeMap<String, JsonValue>) -> Option<ParsedSignIn> {
    let sign_in = match row.get("sign_in") {
        Some(JsonValue::Object(sign_in)) => sign_in,
        _ => return None,
    };
    if sign_in.len() != 4 {
        return None;
    }
    let destination = match sign_in.get("destination") {
        Some(JsonValue::String(value)) if value.starts_with('/') => PathBuf::from(value),
        _ => return None,
    };
    let state_link = match sign_in.get("state_link") {
        Some(JsonValue::String(value)) if value.starts_with('/') => PathBuf::from(value),
        _ => return None,
    };
    let link_target = match sign_in.get("link_target") {
        Some(JsonValue::String(value)) if value.starts_with('/') => PathBuf::from(value),
        _ => return None,
    };
    let refresh_read_only = match sign_in.get("access") {
        Some(JsonValue::String(access)) if access == "read-only" => true,
        Some(JsonValue::String(access)) if access == "read-write" => false,
        _ => return None,
    };
    Some(ParsedSignIn {
        destination,
        state_link,
        link_target,
        refresh_read_only,
    })
}
fn parse_row(row: &BTreeMap<String, JsonValue>) -> Option<ParsedRow> {
    let cwd = match row.get("cwd_alias") {
        Some(JsonValue::Object(alias))
            if alias.len() == 1
                && matches!(alias.get("kind"), Some(JsonValue::String(kind)) if kind == "work") =>
        {
            PathBuf::from("/work")
        }
        _ => return None,
    };
    if text(row, "wrapper_choice")? != "direct" {
        return None;
    }
    text(row, "nested_sandbox")?;
    text(row, "prompt_input_route")?;
    let state_home_env = text(row, "state_home_env")?;
    if !is_env_key(&state_home_env) {
        return None;
    }
    let sign_in_access = text(row, "sign_in_access")?;
    let sign_in = match sign_in_access.as_str() {
        "designated-store" => parse_sign_in(row)?,
        // A runtime without any vendor sign-in (pi: the turn's token is
        // written into the state dir by the host) carries no credential
        // projection. The empty spec is carried in the values but never
        // mounted from; a "none" row that still names a sign_in object is
        // contradictory and refused.
        "none" if !row.contains_key("sign_in") => ParsedSignIn {
            destination: PathBuf::new(),
            state_link: PathBuf::new(),
            link_target: PathBuf::new(),
            refresh_read_only: true,
        },
        _ => return None,
    };
    let argv_template =
        text_list(row, "linux_argv_template").or_else(|| text_list(row, "argv_template"))?;
    if argv_template.is_empty() && text(row, "mode")?.as_str() != "acp" {
        return None;
    }
    // Reviewer (read-only) argv must not select a planning mode: a
    // reviewer in planning mode only writes a plan and returns no
    // verdict. Read-only is enforced by the mount, not by the mode.
    let planning = argv_template.iter().enumerate().any(|(index, word)| {
        let mode = if word == "--mode" {
            argv_template.get(index + 1).map(String::as_str)
        } else {
            word.strip_prefix("--mode=")
        };
        matches!(mode, Some(value) if value.eq_ignore_ascii_case("plan") || value.eq_ignore_ascii_case("planning"))
    });
    if planning {
        return None;
    }
    Some(ParsedRow {
        executable_template: text(row, "executable_template")?,
        argv_template,
        cwd,
        state_dir_ref: text(row, "state_dir_ref")?,
        state_destination: abs_path(row, "state_destination")?,
        state_home_env,
        sign_in,
        extra_read_refs: text_list(row, "extra_read_roots")?,
        extra_write_refs: text_list(row, "extra_write_roots")?,
        extra_enumeration_refs: text_list(row, "enumerate_paths")?,
        env_fixes: env_map(row, "env_fixes")?,

        guest_path: text(row, "guest_path"),
    })
}

fn is_codex_row_id(runtime_id: &str, mode: &str) -> bool {
    runtime_id == "openai.codex" && mode == "app-server"
}
fn select_row(catalog: &dyn RuntimeCatalog, runtime_id: &str, mode: &str) -> Option<ParsedRow> {
    let profiles = catalog.profiles().ok()?;
    let mut rows = profiles.iter().filter(|value| {
        matches!(
            value,
            JsonValue::Object(row)
                if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == runtime_id)
                    && matches!(row.get("mode"), Some(JsonValue::String(row_mode)) if row_mode == mode)
        )
    });
    let Some(JsonValue::Object(row)) = rows.next() else {
        return None;
    };
    if rows.next().is_some() {
        return None;
    }
    parse_row(row)
}

impl RuntimeProfileOwner {
    pub fn new(
        profile_ref: String,
        argv_ref: String,
        settings_ref: String,
        runtime_id: String,
        mode: String,
        catalog: Arc<dyn RuntimeCatalog>,
    ) -> Option<Self> {
        if profile_ref.is_empty()
            || argv_ref.is_empty()
            || settings_ref.is_empty()
            || runtime_id.is_empty()
            || mode.is_empty()
        {
            return None;
        }
        let row = select_row(catalog.as_ref(), &runtime_id, &mode)?;
        Some(Self {
            profile_ref,
            argv_ref,
            settings_ref,
            runtime_id,
            mode,
            row,
            catalog,
        })
    }
}
impl LinuxProfilePort for RuntimeProfileOwner {
    fn acquire_profile(
        &self,
        r: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        if !deadline(r) {
            return Err(error(
                r,
                PlatformErrorClass::Deadline,
                "linux_profile_deadline",
            ));
        }
        if select_row(self.catalog.as_ref(), &self.runtime_id, &self.mode) != Some(self.row.clone())
            || r.scope.os != "linux"
            || r.runtime_id != self.runtime_id
            || r.mode != self.mode
            || r.profile_ref != self.profile_ref
            || r.argv_template_ref != self.argv_ref
            || r.scope != r.work.scope
            || r.scope != r.version.scope
            || r.scope != r.lease.scope
            || r.scope != r.policy.scope
            || r.scope.project_id.as_deref() != Some(r.work.project_id.as_str())
            || r.work.runtime_id != r.runtime_id
            || r.work.mode.is_empty()
            || r.version.runtime_id != r.runtime_id
            || r.version.mode != r.mode
            || r.work.attempt_id.is_empty()
            || r.work.owner_epoch == 0
        {
            return Err(error(
                r,
                PlatformErrorClass::Conflict,
                "linux_profile_binding_changed",
            ));
        }

        let guest_path = match self.row.guest_path.clone() {
            Some(path) => path,
            None if matches!(
                self.runtime_id.as_str(),
                "meta.muse" | "google.agy" | "pi.pi"
            ) && self.mode == "one-shot" =>
            {
                "/usr/bin:/bin".into()
            }
            None if is_codex_row_id(&self.runtime_id, &self.mode) => {
                crate::linux_exec::CODEX_GUEST_PATH.to_string()
            }
            None => {
                return Err(error(
                    r,
                    PlatformErrorClass::Conflict,
                    "runtime_guest_path_missing",
                ));
            }
        };
        let values = LinuxProfileValues {
            profile_revision_ref: self.profile_ref.clone(),
            executable_ref: self.row.executable_template.clone(),
            argv_template: self.row.argv_template.clone(),
            cwd_alias: self.row.cwd.clone(),
            state_ref: self.row.state_dir_ref.clone(),
            state_destination: self.row.state_destination.clone(),
            state_home_env: self.row.state_home_env.clone(),
            sign_in: LinuxSignInSpec {
                destination: self.row.sign_in.destination.clone(),
                state_link: self.row.sign_in.state_link.clone(),
                link_target: self.row.sign_in.link_target.clone(),
                refresh_access: if self.row.sign_in.refresh_read_only {
                    LinuxMountAccess::ReadOnly
                } else {
                    LinuxMountAccess::ReadWrite
                },
            },
            extra_read_refs: self.row.extra_read_refs.clone(),
            extra_write_refs: self.row.extra_write_refs.clone(),
            extra_enumeration_refs: self.row.extra_enumeration_refs.clone(),
            env_fixes: self.row.env_fixes.clone(),
            guest_path,
            additional_env_fixes: Default::default(),
            transport_settings_ref: self.settings_ref.clone(),
        };
        Ok(Box::new(Admission {
            request: r.clone(),
            values,
            row: self.row.clone(),
            catalog: self.catalog.clone(),
        }))
    }
}
impl LinuxLaunchLease for Admission {
    fn revalidate(&self, current: &BackendSpawnRequest) -> Result<(), PlatformError> {
        if !deadline(current) {
            return Err(error(
                current,
                PlatformErrorClass::Deadline,
                "linux_profile_deadline",
            ));
        }
        let request = current;
        let catalog_row = select_row(self.catalog.as_ref(), &request.runtime_id, &request.mode);
        if catalog_row != Some(self.row.clone()) || !requests_match(&self.request, current) {
            return Err(error(
                current,
                PlatformErrorClass::Conflict,
                "linux_profile_binding_changed",
            ));
        }
        Ok(())
    }
}
impl AdmittedLinuxProfile for Admission {
    fn values(&self) -> &LinuxProfileValues {
        &self.values
    }
}

#[cfg(test)]
#[path = "runtime_profile_tests.rs"]
mod tests;
