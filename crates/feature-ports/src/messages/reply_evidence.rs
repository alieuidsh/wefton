use std::path::{Path, PathBuf};

// Retention and task lookups work on a bounded inventory. Publication can
// temporarily overrun the directory budget while maintenance is busy.
pub const MAX_FILES: usize = 32_768;
pub const MAX_NAME_BYTES: usize = MAX_FILES * 255;
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const COLLECTION: &str = "reply-evidence";
pub const DIRECTORY: &str = "evidence";
pub const REPLIES: &str = "reply-evidence";
pub const REMOVED_AT: &str = "removedAt";
pub const FILE_ID: &str = "fileId";
pub const BUSY: &str = "reply_evidence_busy";

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn turn_from_name(name: &Path) -> Option<&str> {
    let stem = name
        .to_str()?
        .strip_prefix("reply-")?
        .strip_suffix(".txt")?;
    let turn = match stem.split_once('.') {
        Some((turn, id)) if valid_file_id(id) => turn,
        Some(_) => return None,
        None => stem,
    };
    valid_id(turn).then_some(turn)
}

pub fn path(project: &str, turn: &str) -> Option<PathBuf> {
    path_with_id(project, turn, None)
}

fn valid_file_id(id: &str) -> bool {
    id.starts_with("reply_") && wefton_foundation::core_ids::validate_id(id).is_ok()
}

fn file_id(row: &wefton_state_ports::store::StoredRecord) -> Option<Option<&str>> {
    use wefton_foundation::core_error::JsonValue;
    match row.fields.get(FILE_ID) {
        None => Some(None),
        Some(JsonValue::String(id)) if valid_file_id(id) => Some(Some(id)),
        _ => None,
    }
}

fn path_with_id(project: &str, turn: &str, id: Option<&str>) -> Option<PathBuf> {
    if !valid_id(project) || !valid_id(turn) {
        return None;
    }
    let name = match id {
        Some(id) => format!("reply-{turn}.{id}.txt"),
        None => format!("reply-{turn}.txt"),
    };
    Some(Path::new(DIRECTORY).join(project).join(REPLIES).join(name))
}

pub fn bound_path(project: &str, row: &wefton_state_ports::store::StoredRecord) -> Option<PathBuf> {
    path_with_id(project, &row.id, file_id(row)?)
}

/// Staging files name their destination so retention can leave an unfinished
/// publication for recovery, then reclaim its staging files after it finishes.
pub fn staged_destination(name: &Path) -> Option<&Path> {
    let (target, id) = name.to_str()?.strip_prefix('.')?.rsplit_once(".tmp-")?;
    let target = Path::new(target);
    (valid_file_id(id) && turn_from_name(target).is_some()).then_some(target)
}

pub struct SavedReply {
    project: String,
    turn: String,
    pub truncated: bool,
    pub saved_during_contention: bool,
}

impl SavedReply {
    pub fn new(project: &str, turn: &str, truncated: bool) -> Option<Self> {
        (valid_id(project) && valid_id(turn)).then(|| Self {
            project: project.into(),
            turn: turn.into(),
            truncated,
            saved_during_contention: false,
        })
    }

    pub fn from_binding(
        project: &str,
        row: &wefton_state_ports::store::StoredRecord,
        truncated: bool,
    ) -> Option<Self> {
        let mut saved = Self::new(project, &row.id, truncated)?;
        saved.saved_during_contention = file_id(row)?.is_some();
        Some(saved)
    }

    pub fn command(&self) -> String {
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "reply"])
            .arg(&self.turn)
            .flag("project", &self.project)
            .to_string()
    }
}

/// Turns the task itself names, including replies that were associated
/// with it after launch.
pub fn task_turns(task: &wefton_state_ports::store::StoredRecord) -> impl Iterator<Item = &str> {
    use wefton_foundation::core_error::JsonValue;
    let replies = match task.fields.get("workerTurnReplies") {
        Some(JsonValue::Array(replies)) => replies.as_slice(),
        _ => &[],
    };
    replies.iter().filter_map(|entry| {
        let JsonValue::Object(fields) = entry else {
            return None;
        };
        match fields.get("turnId") {
            Some(JsonValue::String(turn)) => Some(turn.as_str()),
            _ => None,
        }
    })
}
