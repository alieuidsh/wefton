//! One line when the code index failed or is behind the current commit.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::Value;

use crate::generations::{GenerationPointer, RepoIndexPaths};
use crate::lock_lease::LAST_BUILD_STATUS_FILE;

const READ_CAP: u64 = 64 * 1024;

fn read_capped(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut text = String::new();
    file.take(READ_CAP).read_to_string(&mut text).ok()?;
    Some(text)
}

fn last_failure(paths: &RepoIndexPaths) -> Option<String> {
    let text = read_capped(&paths.repo_dir.join(LAST_BUILD_STATUS_FILE))?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if value.get("ok").and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let reason = value
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("build_failed");
    let message = value.get("message").and_then(Value::as_str).unwrap_or("");
    Some(if message.is_empty() {
        reason.to_owned()
    } else {
        format!("{reason}: {message}")
    })
}

fn pointer_commit(paths: &RepoIndexPaths) -> Result<Option<String>, ()> {
    let path = paths.base_pointer_path();
    if !path.is_file() {
        return Ok(None);
    }
    let text = read_capped(&path).ok_or(())?;
    let value: Value = serde_json::from_str(&text).map_err(|_| ())?;
    let pointer = GenerationPointer::from_json(&value).map_err(|_| ())?;
    Ok(Some(pointer.commit))
}

/// The one line for a failed or old index; `None` when the index is current.
pub fn index_notice(
    data_dir: &Path,
    project_id: &str,
    current_commit: Option<&str>,
) -> Option<String> {
    let paths = RepoIndexPaths::new(data_dir, project_id).ok()?;
    if let Some(reason) = last_failure(&paths) {
        return Some(format!(
            "Code index failed ({reason}); agents continue without it. / 程式碼索引失敗（{reason}），代理在沒有索引的情況下繼續。"
        ));
    }
    match pointer_commit(&paths) {
        Err(()) => Some(
            "Code index failed (pointer unreadable); agents continue without it. / 程式碼索引失敗（指標無法讀取），代理在沒有索引的情況下繼續。"
                .into(),
        ),
        Ok(None) => None,
        Ok(Some(commit)) => current_commit
            .filter(|current| *current != commit)
            .map(|current| {
                format!(
                    "Code index is old (indexed {commit}, now {current}). / 程式碼索引已過期（已索引 {commit}，目前 {current}）。"
                )
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn failed_and_old_each_give_one_line() {
        let dir = std::env::temp_dir().join(format!(
            "wefton-index-notice-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let project = "proj_notice";
        let paths = RepoIndexPaths::new(&dir, project).unwrap();
        fs::create_dir_all(&paths.repo_dir).unwrap();
        fs::write(
            paths.repo_dir.join(LAST_BUILD_STATUS_FILE),
            r#"{"ok":false,"reason":"parser_missing","message":"prlimit"}"#,
        )
        .unwrap();
        let failed = index_notice(&dir, project, Some("abc1234")).unwrap();
        assert!(failed.contains("parser_missing"), "{failed}");
        assert_eq!(failed.lines().count(), 1);

        fs::write(
            paths.repo_dir.join(LAST_BUILD_STATUS_FILE),
            r#"{"ok":true}"#,
        )
        .unwrap();
        fs::write(
            paths.base_pointer_path(),
            r#"{"filename":"base-aaa1111.db","repo_id":"proj_notice","commit":"aaa1111","generation_kind":"base","schema_version":"1","grammar_version":"1","published_at_ms":1}"#,
        )
        .unwrap();
        let old = index_notice(&dir, project, Some("bbb2222")).unwrap();
        assert!(old.contains("aaa1111") && old.contains("bbb2222"), "{old}");
        assert!(index_notice(&dir, project, Some("aaa1111")).is_none());
        fs::write(paths.base_pointer_path(), "{}").unwrap();
        assert!(
            index_notice(&dir, project, Some("aaa1111"))
                .unwrap()
                .contains("pointer unreadable")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
