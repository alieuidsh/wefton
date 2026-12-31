//! The files and folders of the home that the leader opened, read-only, to
//! agents of one project or of one task. The list lives at
//! `<data-dir>/home-openings.json`; `wefton home open|close|list` (in the
//! `wefton` crate) writes it, launches and checks read it here so both see
//! the same openings.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub use wefton_foundation::data_layout::HOME_OPENINGS_FILE as FILE;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Opening {
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub task: Option<String>,
    pub path: PathBuf,
    pub by: String,
    /// When it was opened, UTC.
    #[serde(default)]
    pub at: String,
}

fn failure(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub fn read(data_dir: &Path) -> Result<Vec<Opening>, WeftonError> {
    let unreadable = || {
        failure(
            ErrorCode::InvalidInput,
            "home_openings_unreadable",
            "the list of opened home paths cannot be read",
            "無法讀取已開放的家目錄路徑清單",
        )
    };
    match std::fs::read(data_dir.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| unreadable()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(unreadable()),
    }
}

/// What a launch of `agent` in `project` also gets: the project's openings and
/// the openings of a task that agent holds.
pub fn for_launch(
    data_dir: &Path,
    project: Option<&str>,
    holds_task: &dyn Fn(&str) -> bool,
) -> Result<Vec<PathBuf>, WeftonError> {
    Ok(read(data_dir)?
        .into_iter()
        .filter(|opening| Some(opening.project.as_str()) == project)
        .filter(|opening| opening.task.as_deref().is_none_or(holds_task))
        .map(|opening| opening.path)
        .collect())
}
