use super::{refuse, text};
use wefton_feature_ports::CheckError;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

const MAX_STATUS_BYTES: usize = 1024 * 1024;
const MAX_SHOWN_PATHS: usize = 50;
const MAX_SHOWN_PATH_BYTES: usize = 128;
/// How many untracked names a filed report lists: the line stays one line.
#[cfg(target_os = "linux")]
pub(crate) const MAX_UNTRACKED_SHOWN: usize = 5;

fn unconfirmed() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "worktree_unconfirmed",
        "Could not confirm the worktree status / 無法確認工作區狀態",
    )
}

/// The sibling source of a Python bytecode cache, when `path` has the
/// shape a Python test run itself writes: `<dir>/__pycache__/<module>.<tag>.pyc`
/// (or `.pyo`). Returns `<dir>/<module>.py`. Every other shape returns
/// `None`: a name alone never proves a file is a throw-away, so tracked
/// work, source files and unproven `.pyc` files all stay work.
pub(crate) fn python_cache_sibling(path: &str) -> Option<String> {
    if path.contains('\\') {
        return None;
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == ".." || *part == ".")
    {
        return None;
    }
    let (file, rest) = parts.split_last()?;
    let dir = rest.last()?;
    if *dir != "__pycache__" {
        return None;
    }
    let stem = file
        .strip_suffix(".pyc")
        .or_else(|| file.strip_suffix(".pyo"))?;
    let (module, tag) = stem.split_once('.')?;
    if module.is_empty() || tag.is_empty() {
        return None;
    }
    let parent = &rest[..rest.len() - 1];
    if parent.is_empty() {
        Some(format!("{module}.py"))
    } else {
        Some(format!("{}/{module}.py", parent.join("/")))
    }
}

/// Whether one status entry is a proven throw-away of a test run: it is
/// untracked (`??`), it has the cache shape above, and the sibling source
/// it was compiled from is still there. This one function is the rule for
/// the report guard and for the seat-commit probe; tracked changes,
/// deletions and staged changes always count as work.
pub(crate) fn is_python_cache_leftover(
    xy: &[u8],
    path: &[u8],
    source_exists: &dyn Fn(&str) -> bool,
) -> bool {
    if xy != b"??" {
        return false;
    }
    let Ok(path) = std::str::from_utf8(path) else {
        return false;
    };
    python_cache_sibling(path).is_some_and(|sibling| source_exists(&sibling))
}

#[cfg(target_os = "linux")]
impl crate::task_lifecycle::TaskLifecycle {
    /// Use the same unquoted, individual paths for precheck and report.
    pub const WORKER_STATUS: &'static [&'static str] = &[
        "-c",
        "core.untrackedCache=false",
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "--no-renames",
    ];

    /// Check the output of WORKER_STATUS against the report guard's cache rule.
    pub fn worker_status_clean(worktree: &std::path::Path, bytes: &[u8]) -> bool {
        require_clean(bytes, &|source| worktree.join(source).is_file()).is_ok()
    }
}

pub(super) fn require_clean(
    bytes: &[u8],
    source_exists: &dyn Fn(&str) -> bool,
) -> Result<usize, CheckError> {
    if bytes.is_empty() {
        return Ok(0);
    }
    if bytes.len() > MAX_STATUS_BYTES {
        let mut error = refuse(
            ErrorCode::Conflict,
            "worktree_status_limit",
            "Worktree status exceeded the report guard byte limit",
        );
        error
            .details
            .insert("totalBytes".into(), number(bytes.len()));
        return Err(CheckError::refused(bytes, error));
    }
    let mut paths = Vec::new();
    let mut count = 0;
    let mut leftovers = 0;
    let mut entries = bytes
        .strip_suffix(b"\0")
        .ok_or_else(|| CheckError::Machine(unconfirmed()))?
        .split(|b| *b == 0);
    let mut add_path = |xy: &[u8], path: &[u8]| -> Result<(), CheckError> {
        if path.is_empty() {
            return Err(CheckError::Machine(unconfirmed()));
        }
        if is_python_cache_leftover(xy, path, source_exists) {
            leftovers += 1;
            return Ok(());
        }
        count += 1;
        if paths.len() < MAX_SHOWN_PATHS {
            paths.push(display_path(path));
        }
        Ok(())
    };
    while let Some(entry) = entries.next() {
        let path = entry
            .get(3..)
            .ok_or_else(|| CheckError::Machine(unconfirmed()))?;
        if entry[2] != b' '
            || !entry[..2].iter().all(|b| b" MADTCUR?".contains(b))
            || entry.starts_with(b"  ")
        {
            return Err(CheckError::Machine(unconfirmed()));
        }
        add_path(&entry[..2], path)?;
        if entry[..2].iter().any(|b| matches!(b, b'R' | b'C')) {
            // The origin of a rename or copy is tracked work by definition.
            add_path(
                b"R ",
                entries
                    .next()
                    .ok_or_else(|| CheckError::Machine(unconfirmed()))?,
            )?;
        }
    }
    if count == 0 {
        return Ok(leftovers);
    }
    let preview = paths.join(", ");
    let mut error = refuse(
        ErrorCode::Conflict,
        "worktree_dirty",
        &format!(
            "Worktree has {count} changed paths ({} status bytes, showing {}): {preview}; commit the work you mean to report, or remove the listed leftovers in your worktree and report again; no leader is needed for this / 工作區有 {count} 個變更路徑；請提交要回報的工作，或在工作區移除所列殘留後再回報；此事不需負責人",
            bytes.len(),
            paths.len()
        ),
    );
    error.details.insert("pathCount".into(), number(count));
    error
        .details
        .insert("totalBytes".into(), number(bytes.len()));
    error.details.insert(
        "paths".into(),
        JsonValue::Array(paths.iter().map(|path| text(path)).collect()),
    );
    Err(CheckError::refused(bytes, error))
}

/// One status path for a message: single-line, bounded, secrets scrubbed
/// where the platform holds them. Shared by both dirt rules below.
fn display_path(path: &[u8]) -> String {
    let mut display: String = path
        .iter()
        .copied()
        .take(MAX_SHOWN_PATH_BYTES)
        .flat_map(std::ascii::escape_default)
        .map(char::from)
        .collect();
    if path.len() > MAX_SHOWN_PATH_BYTES {
        display.push_str("...");
    }
    #[cfg(windows)]
    let display = wefton_foundation::redact::scrub_secrets(
        &display,
        &wefton_foundation::redact::held_value_registry(),
    );
    display
}

/// What a `-z` status holds, split the way the Linux report guard judges
/// it: changed tracked files stop a COMPLETE, untracked names ride along
/// in the filed report (the merge takes only the commit), proven Python
/// cache leftovers are only counted. The Windows collector keeps
/// `require_clean`: any dirt stops it.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct ClassifiedStatus {
    pub tracked_count: usize,
    pub tracked_shown: Vec<String>,
    pub untracked_count: usize,
    pub untracked_shown: Vec<String>,
    pub caches: usize,
    pub total_bytes: usize,
}

#[cfg(target_os = "linux")]
pub(crate) fn classify_status(
    bytes: &[u8],
    source_exists: &dyn Fn(&str) -> bool,
) -> Result<ClassifiedStatus, CheckError> {
    let mut classified = ClassifiedStatus {
        tracked_count: 0,
        tracked_shown: Vec::new(),
        untracked_count: 0,
        untracked_shown: Vec::new(),
        caches: 0,
        total_bytes: bytes.len(),
    };
    if bytes.is_empty() {
        return Ok(classified);
    }
    if bytes.len() > MAX_STATUS_BYTES {
        let mut error = refuse(
            ErrorCode::Conflict,
            "worktree_status_limit",
            "Worktree status exceeded the report guard byte limit",
        );
        error
            .details
            .insert("totalBytes".into(), number(bytes.len()));
        return Err(CheckError::refused(bytes, error));
    }
    let mut entries = bytes
        .strip_suffix(b"\0")
        .ok_or_else(|| CheckError::Machine(unconfirmed()))?
        .split(|b| *b == 0);
    // Same entry shape as `require_clean`: an origin of a rename or copy
    // is tracked work by definition.
    let add_path = |xy: &[u8], path: &[u8], classified: &mut ClassifiedStatus| {
        if is_python_cache_leftover(xy, path, source_exists) {
            classified.caches += 1;
        } else if xy == b"??" {
            classified.untracked_count += 1;
            if classified.untracked_shown.len() < MAX_UNTRACKED_SHOWN {
                classified.untracked_shown.push(display_path(path));
            }
        } else {
            classified.tracked_count += 1;
            if classified.tracked_shown.len() < MAX_SHOWN_PATHS {
                classified.tracked_shown.push(display_path(path));
            }
        }
    };
    while let Some(entry) = entries.next() {
        let path = entry
            .get(3..)
            .filter(|path| !path.is_empty())
            .ok_or_else(|| CheckError::Machine(unconfirmed()))?;
        if entry[2] != b' '
            || !entry[..2].iter().all(|b| b" MADTCUR?".contains(b))
            || entry.starts_with(b"  ")
        {
            return Err(CheckError::Machine(unconfirmed()));
        }
        add_path(&entry[..2], path, &mut classified);
        if entry[..2].iter().any(|b| matches!(b, b'R' | b'C')) {
            add_path(
                b"R ",
                entries
                    .next()
                    .filter(|origin| !origin.is_empty())
                    .ok_or_else(|| CheckError::Machine(unconfirmed()))?,
                &mut classified,
            );
        }
    }
    Ok(classified)
}

/// The refusal for uncommitted changes to tracked files: one sentence
/// that names them and says what to do. Untracked files may stay; the
/// filed report lists them as not committed.
#[cfg(target_os = "linux")]
pub(crate) fn tracked_dirty_refusal(classified: &ClassifiedStatus) -> CheckError {
    let preview = classified.tracked_shown.join(", ");
    let untracked = if classified.untracked_count == 0 {
        String::new()
    } else {
        format!(
            "; of {} untracked files, only unrelated ones may stay",
            classified.untracked_count
        )
    };
    let untracked_zh = if classified.untracked_count == 0 {
        String::new()
    } else {
        format!(
            "；{} 個未追蹤檔案中，不相關的可保留",
            classified.untracked_count
        )
    };
    let mut error = refuse(
        ErrorCode::Conflict,
        "worktree_dirty",
        &format!(
            "Worktree has uncommitted changes to {} tracked files (showing {}): {preview}; inspect `git status`, resolve conflicts and handle changes inside submodules first, stage intended changes including new and renamed files, use `git commit -am \"<message>\"` only if all tracked and staged changes belong to this task, then report again{untracked} / 工作區有 {} 個已追蹤檔案尚未提交（顯示 {} 個）：{preview}；請用 `git status` 檢查，先解決衝突並處理子模組內的變更，暫存要交付的變更（含新增和重新命名的檔案），僅在所有已追蹤和已暫存的變更都屬於此任務時才用 `git commit -am \"<訊息>\"` 提交，然後重新回報{untracked_zh}",
            classified.tracked_count,
            classified.tracked_shown.len(),
            classified.tracked_count,
            classified.tracked_shown.len(),
        ),
    );
    error
        .details
        .insert("pathCount".into(), number(classified.tracked_count));
    error
        .details
        .insert("totalBytes".into(), number(classified.total_bytes));
    error.details.insert(
        "paths".into(),
        JsonValue::Array(
            classified
                .tracked_shown
                .iter()
                .map(|path| text(path))
                .collect(),
        ),
    );
    error
        .details
        .insert("untrackedCount".into(), number(classified.untracked_count));
    error.details.insert(
        "untracked".into(),
        JsonValue::Array(
            classified
                .untracked_shown
                .iter()
                .map(|path| text(path))
                .collect(),
        ),
    );
    CheckError::refused(&classified.total_bytes, error)
}

fn number(value: usize) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proven_cache_leftovers_never_stop_a_report_and_are_counted() {
        // `mod.py` (and `pkg/mod.py`) are on disk, so their tagged caches
        // under `__pycache__` are proven throw-aways of a test run.
        let exists = |sibling: &str| matches!(sibling, "mod.py" | "pkg/mod.py");
        assert_eq!(
            require_clean(b"?? __pycache__/mod.cpython-312.pyc\0", &exists).unwrap(),
            1
        );
        assert_eq!(
            require_clean(b"?? pkg/__pycache__/mod.cpython-312.pyo\0", &exists).unwrap(),
            1
        );
        // The same cache shape without its source on disk proves nothing.
        let nothing = |_: &str| false;
        let error = CheckError::into_result(require_clean(
            b"?? __pycache__/mod.cpython-312.pyc\0",
            &nothing,
        ))
        .unwrap_err();
        assert_eq!(error.details["pathCount"], number(1));
    }

    #[test]
    fn cache_shaped_work_always_stops_a_report() {
        // The five cases of the review, each on its own: no file is left
        // out because of its name.
        let exists = |_: &str| true;
        for bytes in [
            &b" M tracked.pyc\0"[..],                     // tracked bytecode, modified
            &b" M __pycache__/tracked.py\0"[..],          // tracked source under __pycache__
            &b"?? __pycache__/new.py\0"[..],              // untracked source under __pycache__
            &b"?? new.pyc\0"[..],                         // untracked bytecode, no cache shape
            &b"?? __pycache__/leftover.pyc\0"[..],        // untracked, no tag and no source
            &b"A  __pycache__/mod.cpython-312.pyc\0"[..], // staged cache is tracked work
            &b" D tracked.pyc\0"[..],                     // a deletion is work
        ] {
            let error = CheckError::into_result(require_clean(bytes, &exists))
                .expect_err("cache-shaped work must stop a report");
            assert_eq!(error.details["reason"], text("worktree_dirty"), "{bytes:?}");
            assert_eq!(error.details["pathCount"], number(1), "{bytes:?}");
        }
        // A dirty report names the real work, not the proven cache beside it.
        let mixed = |sibling: &str| sibling == "mod.py";
        let error = CheckError::into_result(require_clean(
            b"?? __pycache__/mod.cpython-312.pyc\0?? real.py\0",
            &mixed,
        ))
        .unwrap_err();
        assert_eq!(error.details["pathCount"], number(1));
        assert!(error.message.contains("real.py"), "{}", error.message);
        assert!(
            error.message.contains("no leader is needed"),
            "{}",
            error.message
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn untracked_files_never_stop_a_report_and_are_listed_at_most_five() {
        let none = |_: &str| false;
        let one = classify_status(b"?? turn-1.mark\0", &none).unwrap();
        assert_eq!(one.tracked_count, 0);
        assert_eq!(one.untracked_count, 1);
        assert_eq!(one.untracked_shown, ["turn-1.mark"]);
        assert_eq!(one.caches, 0);
        let mut many = Vec::new();
        for n in 0..7 {
            many.extend(format!("?? turn-{n}.mark\0").bytes());
        }
        let capped = classify_status(&many, &none).unwrap();
        assert_eq!(capped.tracked_count, 0);
        assert_eq!(capped.untracked_count, 7);
        assert_eq!(capped.untracked_shown.len(), MAX_UNTRACKED_SHOWN);
        assert_eq!(capped.untracked_shown[0], "turn-0.mark");
        // A proven cache is still only counted, never listed as untracked.
        let proven = |sibling: &str| sibling == "mod.py";
        let cache = classify_status(b"?? __pycache__/mod.cpython-312.pyc\0", &proven).unwrap();
        assert_eq!(cache.caches, 1);
        assert_eq!(cache.untracked_count, 0);
        assert_eq!(cache.tracked_count, 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tracked_changes_stop_a_report_and_name_only_tracked() {
        let none = |_: &str| false;
        let mixed = classify_status(b" M tracked\0?? new\0", &none).unwrap();
        assert_eq!(mixed.tracked_count, 1);
        assert_eq!(mixed.tracked_shown, ["tracked"]);
        assert_eq!(mixed.untracked_count, 1);
        assert_eq!(mixed.untracked_shown, ["new"]);
        let error = CheckError::into_result::<()>(Err(tracked_dirty_refusal(&mixed))).unwrap_err();
        assert_eq!(error.details["reason"], text("worktree_dirty"));
        assert_eq!(error.details["pathCount"], number(1));
        assert_eq!(error.details["untrackedCount"], number(1));
        assert!(error.message.contains("tracked files"), "{}", error.message);
        assert!(error.message.contains("tracked"), "{}", error.message);
        assert!(
            error.message.contains("git commit -am"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("resolve conflicts") && !error.message.contains("checkout -- ."),
            "{}",
            error.message
        );
        assert!(error.message.contains("may stay"), "{}", error.message);
        assert!(!error.message.contains('\n'), "{}", error.message);
        // Staged, deleted and renamed paths are tracked work too.
        for (bytes, count) in [
            (&b"A  staged\0"[..], 1),
            (&b"UU conflicted\0"[..], 1),
            (&b" M submodule\0"[..], 1),
            (&b" D gone\0"[..], 1),
            (&b"R  renamed\0original\0"[..], 2),
        ] {
            let classified = classify_status(bytes, &none).unwrap();
            assert_eq!(classified.tracked_count, count, "{bytes:?}");
            assert_eq!(classified.untracked_count, 0, "{bytes:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn classify_rejects_malformed_status_like_require_clean() {
        let check =
            |bytes: &[u8]| CheckError::into_result(classify_status(bytes, &|_| false)).unwrap_err();
        assert_eq!(
            check(b"?? truncated").details["reason"],
            text("worktree_unconfirmed")
        );
        assert_eq!(
            check(b"XX path\0").details["reason"],
            text("worktree_unconfirmed")
        );
        assert_eq!(
            check(b"R  renamed\0").details["reason"],
            text("worktree_unconfirmed")
        );
        assert_eq!(
            check(&vec![0; MAX_STATUS_BYTES + 1]).details["reason"],
            text("worktree_status_limit")
        );
    }

    #[test]
    fn status_preview_is_bounded_and_single_line() {
        let check =
            |bytes: &[u8]| CheckError::into_result(require_clean(bytes, &|_| false)).unwrap_err();
        let mut output = b" M tracked\0?? new\nfile\0".to_vec();
        for _ in 0..60 {
            output.extend(b"?? more\0");
        }
        let error = check(&output);
        assert_eq!(error.details["reason"], text("worktree_dirty"));
        assert_eq!(error.details["pathCount"], number(62));
        assert_eq!(error.details["totalBytes"], number(output.len()));
        let JsonValue::Array(paths) = &error.details["paths"] else {
            panic!("paths")
        };
        assert_eq!(paths.len(), 50);
        assert_eq!(paths[1], text("new\\nfile"));
        assert!(!error.message.contains('\n'));
        assert_eq!(
            check(b"R  renamed\0original\0").details["pathCount"],
            number(2)
        );
        assert_eq!(
            check(b"R  renamed\0").details["reason"],
            text("worktree_unconfirmed")
        );
        assert_eq!(
            check(b"?? truncated").details["reason"],
            text("worktree_unconfirmed")
        );
        assert_eq!(
            check(&vec![0; MAX_STATUS_BYTES + 1]).details["reason"],
            text("worktree_status_limit")
        );
    }
}
