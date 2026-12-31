use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};

const NAME_MESSAGE: &str = "the login folder name must be a plain lower-case folder name (letters, digits, dot, dash, underscore)";

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum LoginsDirReason {
    LoginsDirFlag,
    LoginsDirEnv,
    UserDefault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginsDirSelection {
    pub path: String,
    pub reason: crate::store_plan::LoginsDirReason,
}

pub fn resolve_logins_dir(
    _override: Option<&str>,
    _env: &wefton_contracts::child_env::ChildEnvironment,
    _home: &std::path::Path,
    _working_dir: &std::path::Path,
) -> Result<crate::store_plan::LoginsDirSelection, wefton_foundation::core_error::WeftonError> {
    if let Some(path) = _override.filter(|value| !value.is_empty()) {
        return Ok(selection(path, LoginsDirReason::LoginsDirFlag));
    }
    if let Some(path) = non_empty_env(_env, "WEFTON_LOGINS_DIR") {
        return Ok(selection(path, LoginsDirReason::LoginsDirEnv));
    }
    let home = match non_empty_env(_env, "HOME").or_else(|| non_empty_env(_env, "USERPROFILE")) {
        Some(value) => forward(value),
        None => forward(&_home.to_string_lossy()),
    };
    let base = if home.ends_with('/') {
        home
    } else {
        format!("{home}/")
    };
    Ok(LoginsDirSelection {
        path: format!("{base}.wefton/logins"),
        reason: LoginsDirReason::UserDefault,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Copy)]
pub enum LoginStorage {
    Folder,
    Volume,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginFolderEntry {
    pub plugin_id: String,
    pub folder: String,
}

pub fn login_folders_of(
    _table: &wefton_foundation::core_error::JsonValue,
) -> Vec<crate::store_plan::LoginFolderEntry> {
    let JsonValue::Object(top) = _table else {
        return Vec::new();
    };
    let Some(JsonValue::Object(runtimes)) = top.get("runtimes") else {
        return Vec::new();
    };
    runtimes
        .iter()
        .map(|(plugin_id, spec)| LoginFolderEntry {
            plugin_id: plugin_id.clone(),
            folder: folder_of(spec),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginFolderDecision {
    pub path: String,
    pub name: String,
    pub create: bool,
    pub reused: bool,
}

pub fn decide_login_folder(
    _logins_dir: &str,
    _name: &str,
    _protected_folders: &[String],
    _force_reuse: bool,
    _fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<crate::store_plan::LoginFolderDecision, wefton_foundation::core_error::WeftonError> {
    if !is_absolute(_logins_dir) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "the logins folder must be an absolute path",
            "logins_dir_invalid",
            None,
        ));
    }
    if !is_plain_name(_name) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            NAME_MESSAGE,
            "login_folder_name_invalid",
            None,
        ));
    }
    if is_protected(_name, _protected_folders) {
        let message = format!(
            "{_name} is a host-derived login folder that running projects may mount: it is never used by wefton login"
        );
        return Err(refusal(
            ErrorCode::Forbidden,
            &message,
            "login_folder_protected",
            None,
        ));
    }
    let root = forward(_logins_dir);
    let path = format!("{}/{_name}", root.trim_end_matches('/'));
    let pinned = _fs.checked_path(Path::new(&path), true)?;
    let existing = pinned.identity();
    pinned.close()?;
    let Some(identity) = existing else {
        return Ok(decision(path, _name, true, false));
    };
    if matches!(identity.kind, EntryKind::File) {
        let message = format!("{path} exists and is not a folder");
        return Err(refusal(
            ErrorCode::InvalidInput,
            &message,
            "login_folder_not_a_folder",
            Some(&path),
        ));
    }
    let boundary = _fs.acquire(&AcquisitionRequest {
        registered_source: PathBuf::from(&path),
        authorized_identity: identity,
    })?;
    let inspected = leftover_entries(boundary.as_ref());
    let closed = boundary.close();
    let leftovers = inspected?;
    closed?;
    if leftovers.is_empty() {
        return Ok(decision(path, _name, false, false));
    }
    if !_force_reuse {
        let message = format!(
            "{path} is not empty: it holds {} (choose another --name, or pass --force-reuse to log in again in this folder)",
            leftovers.join(", ")
        );
        return Err(refusal(
            ErrorCode::InvalidInput,
            &message,
            "login_folder_not_empty",
            Some(&path),
        ));
    }
    Ok(decision(path, _name, false, true))
}

pub fn login_volume_name(
    _plugin_id: &str,
    _name: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if !is_plain_name(_name) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            NAME_MESSAGE,
            "login_folder_name_invalid",
            None,
        ));
    }
    Ok(format!("wefton-login-{_plugin_id}-{_name}"))
}

pub fn plan_login_store(
    _storage: crate::store_plan::LoginStorage,
    _plugin_id: &str,
    _name: &str,
    _logins_dir: Option<&crate::store_plan::LoginsDirSelection>,
    _protected_folders: &[String],
    _force_reuse: bool,
    _fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<crate::store_plan::LoginFolderDecision, wefton_foundation::core_error::WeftonError> {
    match _storage {
        LoginStorage::Volume => {
            let volume = login_volume_name(_plugin_id, _name)?;
            Ok(decision(format!("volume:{volume}"), _name, true, false))
        }
        LoginStorage::Folder => match _logins_dir {
            Some(root) => {
                decide_login_folder(&root.path, _name, _protected_folders, _force_reuse, _fs)
            }
            None => Err(refusal(
                ErrorCode::InvalidInput,
                "no logins folder is selected for folder storage",
                "logins_dir_invalid",
                None,
            )),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginVolumeLabels {
    pub wefton_login: bool,
    pub wefton_runtime: String,
    pub wefton_login_name: String,
}

pub fn login_volume_owned(
    _labels: &crate::store_plan::LoginVolumeLabels,
    _plugin_id: &str,
    _name: &str,
) -> bool {
    _labels.wefton_login
        && _labels.wefton_runtime == _plugin_id
        && _labels.wefton_login_name == _name
}

fn forward(path: &str) -> String {
    path.replace('\\', "/")
}

fn non_empty_env<'a>(env: &'a ChildEnvironment, key: &str) -> Option<&'a str> {
    env.get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

fn selection(path: &str, reason: LoginsDirReason) -> LoginsDirSelection {
    LoginsDirSelection {
        path: forward(path),
        reason,
    }
}

fn is_absolute(path: &str) -> bool {
    match path.as_bytes() {
        [b'/' | b'\\', ..] => true,
        [drive, b':', b'/' | b'\\', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    }
}

fn is_plain_name(name: &str) -> bool {
    match name.as_bytes() {
        [first, rest @ ..] => {
            rest.len() <= 63
                && (first.is_ascii_lowercase() || first.is_ascii_digit())
                && rest.iter().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(*byte, b'.' | b'_' | b'-')
                })
        }
        [] => false,
    }
}

fn is_protected(name: &str, protected: &[String]) -> bool {
    let lowered = name.to_lowercase();
    protected
        .iter()
        .any(|folder| folder.to_lowercase() == lowered)
}

fn refusal(code: ErrorCode, message: &str, reason: &str, path: Option<&str>) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    if let Some(path) = path {
        details.insert("path".to_string(), JsonValue::String(path.to_string()));
    }
    wefton_error(code, message, &details, &held_value_registry())
}

fn decision(path: String, name: &str, create: bool, reused: bool) -> LoginFolderDecision {
    LoginFolderDecision {
        path,
        name: name.to_string(),
        create,
        reused,
    }
}

fn folder_of(spec: &JsonValue) -> String {
    match spec {
        JsonValue::Object(fields) => match fields.get("folder") {
            Some(JsonValue::String(folder)) => folder.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

struct FolderEntry {
    name: String,
    directory: bool,
    empty: bool,
}

fn leftover_names(entries: &[FolderEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| {
            !(entry.directory && entry.empty && matches!(entry.name.as_str(), "log" | "tmp"))
        })
        .map(|entry| entry.name.clone())
        .collect()
}

fn leftover_entries(boundary: &dyn FilesystemBoundary) -> Result<Vec<String>, WeftonError> {
    let mut found = Vec::new();
    for entry in boundary.list(Path::new("."))? {
        let Some(name) = entry
            .file_name()
            .map(|text| text.to_string_lossy().into_owned())
        else {
            continue;
        };
        let Some(identity) = boundary.stat(&entry)? else {
            continue;
        };
        let directory = matches!(identity.kind, EntryKind::Directory);
        let empty = directory && boundary.list(&entry)?.is_empty();
        found.push(FolderEntry {
            name,
            directory,
            empty,
        });
    }
    Ok(leftover_names(&found))
}
