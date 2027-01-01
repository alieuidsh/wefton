//! One pack line when the code index failed or is behind the current commit.
//! Sessions cannot depend on the code-index crate; the files under
//! `<data>/index/<project>/` are the record.

use std::path::{Path, PathBuf};

use serde_json::Value;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_state_ports::filesystem::{FilesystemBoundary, FilesystemPort};

use super::research_report::boundary;

const READ_CAP: usize = 64 * 1024;
const LAST_BUILD: &str = "LAST_BUILD_STATUS.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoticeLang {
    En,
    ZhTw,
}

pub(super) fn notice_lang(env: &ChildEnvironment) -> NoticeLang {
    for key in ["WEFTON_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(value) = env.get(key) {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                continue;
            }
            return if trimmed
                .get(..2)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("zh"))
            {
                NoticeLang::ZhTw
            } else {
                NoticeLang::En
            };
        }
    }
    NoticeLang::En
}

fn read_capped(root: &dyn FilesystemBoundary, path: &Path) -> Option<String> {
    let bytes = root.read_bounded(path, READ_CAP).ok()?;
    String::from_utf8(bytes).ok()
}

fn repo_rel(project_id: &str) -> Option<PathBuf> {
    let ok = !project_id.is_empty()
        && project_id.len() <= 128
        && !project_id.starts_with('.')
        && project_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    ok.then(|| PathBuf::from("index").join(project_id))
}

#[derive(Default)]
pub(super) struct IndexStatus {
    pub present: bool,
    pub notice: Option<String>,
}

/// The index pointer is read once, both for the prompt hint and for status.
/// Emits a single language matching `lang`.
pub(super) fn index_status(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    project_id: &str,
    current_commit: Option<&str>,
    lang: NoticeLang,
) -> IndexStatus {
    let Some(rel) = repo_rel(project_id) else {
        return IndexStatus::default();
    };
    let Ok(root) = boundary(fs, data_dir) else {
        return IndexStatus::default();
    };
    let last = read_capped(root.as_ref(), &rel.join(LAST_BUILD))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let failure = last
        .as_ref()
        .filter(|value| value.get("ok").and_then(Value::as_bool) == Some(false))
        .map(|value| {
            value
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("build_failed")
        });
    let pointer = rel.join("CURRENT");
    let unavailable = |reason: &str| IndexStatus {
        present: false,
        notice: Some(match lang {
            NoticeLang::En => format!("Code index unavailable ({reason})."),
            NoticeLang::ZhTw => format!("程式碼索引無法使用（{reason}）。"),
        }),
    };
    let text = match read_capped(root.as_ref(), &pointer) {
        Some(text) => text,
        None => {
            return match root.stat(&pointer) {
                Ok(None) => failure.map_or_else(IndexStatus::default, unavailable),
                _ => unavailable("pointer_unreadable"),
            };
        }
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return unavailable("pointer_unreadable");
    };
    let Some(commit) = value.get("commit").and_then(Value::as_str) else {
        return unavailable("pointer_unreadable");
    };
    let notice = if let Some(reason) = failure {
        Some(match lang {
            NoticeLang::En => format!(
                "Code index rebuild failed ({reason}). The index at {commit} is still available."
            ),
            NoticeLang::ZhTw => {
                format!("程式碼索引重建失敗（{reason}）。仍可使用提交 {commit} 的索引。")
            }
        })
    } else {
        current_commit
            .filter(|current| *current != commit)
            .map(|current| match lang {
                NoticeLang::En => {
                    format!("Code index is old (indexed {commit}, now {current}).")
                }
                NoticeLang::ZhTw => {
                    format!("程式碼索引已過時（索引為 {commit}，目前為 {current}）。")
                }
            })
    };
    IndexStatus {
        present: true,
        notice,
    }
}
