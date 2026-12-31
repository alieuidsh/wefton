use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::name_bounds::is_js_space;
use wefton_foundation::redact::held_value_registry;
use wefton_foundation::sha256_hex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedInstructions {
    pub text: String,
    pub sha256: String,
    pub bytes: usize,
    pub file: std::path::PathBuf,
}

const PRIMING_HEAD: &str = "Below is your identity in this wefton session and any shared instructions (if present). Remember them and follow them in every later turn. You need not do anything this turn; reply OK only.";

const DEFAULT_INSTRUCTIONS_NAME: &str = "AGENT.md";

fn instructions_io_error(message: &str, reason: &str, file: &std::path::Path) -> WeftonError {
    let file_text = file.to_string_lossy().into_owned();
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    details.insert("file".to_string(), JsonValue::String(file_text));
    wefton_error(
        ErrorCode::IoError,
        message,
        &details,
        &held_value_registry(),
    )
}

pub fn default_instructions_file() -> std::path::PathBuf {
    std::path::PathBuf::from(DEFAULT_INSTRUCTIONS_NAME)
}

pub fn load_instructions(
    state: &dyn wefton_state_ports::store::StatePorts,
    file: &std::path::Path,
) -> Result<crate::instructions::LoadedInstructions, wefton_foundation::core_error::WeftonError> {
    let unreadable = || {
        instructions_io_error(
            "instructions file cannot be read",
            "instructions_unreadable",
            file,
        )
    };
    let name = file.file_name().ok_or_else(unreadable)?;
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let filesystem = state.filesystem();
    let pinned = filesystem
        .checked_path(parent, false)
        .map_err(|_| unreadable())?;
    let identity = pinned.identity().ok_or_else(unreadable)?;
    let boundary = filesystem
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: parent.to_path_buf(),
            authorized_identity: identity,
        })
        .map_err(|_| unreadable())?;
    let data = boundary
        .read(std::path::Path::new(name))
        .map_err(|_| unreadable())?;
    let text = String::from_utf8_lossy(&data).into_owned();
    let resolved = filesystem
        .real_path(file)
        .unwrap_or_else(|_| file.to_path_buf());
    if text.chars().all(is_js_space) {
        return Err(instructions_io_error(
            "instructions file is empty",
            "instructions_empty",
            &resolved,
        ));
    }
    Ok(LoadedInstructions {
        text,
        sha256: sha256_hex(&data),
        bytes: data.len(),
        file: resolved,
    })
}

pub fn priming_prompt(text: &str) -> String {
    format!("{PRIMING_HEAD}\n\n---\n\n{text}")
}
