use std::path::Path;

use sha2::{Digest, Sha256};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_policy_rules::artifact_fp::{
    PathContentEntry, PathEntryKind, compute_worktree_fingerprint,
};
use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind, FilesystemBoundary};

use super::{Res, ReviewHistory, fail, git};

const REPORT_EXCLUDES: [&str; 2] = [":(top,exclude)TASK_REPORT", ":(top,exclude)TASK_REPORT.md"];

fn open_boundary(history: &ReviewHistory, worktree: &Path) -> Res<Box<dyn FilesystemBoundary>> {
    let pinned = history.filesystem.checked_path(worktree, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let identity = pinned
        .identity()
        .filter(|id| matches!(id.kind, EntryKind::Directory))
        .ok_or_else(|| fail(ErrorCode::NotFound, "worktree missing"))?;
    history.filesystem.acquire(&AcquisitionRequest {
        registered_source: worktree.to_path_buf(),
        authorized_identity: identity,
    })
}

fn names(bytes: &[u8]) -> Vec<String> {
    let mut found: Vec<String> = bytes
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .filter(|name| name != "TASK_REPORT" && name != "TASK_REPORT.md")
        .collect();
    found.sort();
    found.dedup();
    found
}

fn untracked_entry(boundary: &dyn FilesystemBoundary, name: &str) -> Res<PathContentEntry> {
    let relative = Path::new(name);
    let entry = |entry_kind, content_hash| PathContentEntry {
        path: name.to_string(),
        entry_kind,
        executable: false,
        content_hash,
        link_target: None,
    };

    match boundary.stat(relative)? {
        Some(identity) if matches!(identity.kind, EntryKind::File) => {
            let bytes = boundary.read(relative)?;
            Ok(entry(
                PathEntryKind::Regular,
                Some(hex(&Sha256::digest(&bytes))),
            ))
        }
        Some(_) => Ok(entry(PathEntryKind::Directory, None)),
        None => Ok(entry(PathEntryKind::Missing, None)),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn text(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(map) => match map.get(key)? {
            JsonValue::String(text) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub fn artifact_fingerprint(
    history: &ReviewHistory,
    worktree: &Path,
    now: Option<std::time::SystemTime>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Res<JsonValue> {
    let boundary = open_boundary(history, worktree)?;
    let (_, head_bytes) = git(history, worktree, &["rev-parse", "HEAD"], false, whose)?;
    let head = String::from_utf8_lossy(&head_bytes).trim().to_string();
    if head.is_empty() {
        return Err(fail(ErrorCode::IoError, "worktree has no HEAD"));
    }
    let mut diff_args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--binary",
        "HEAD",
        "--",
        ".",
    ];
    diff_args.extend(REPORT_EXCLUDES);
    let (_, diff) = git(history, worktree, &diff_args, false, whose)?;
    let (_, others) = git(
        history,
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        false,
        whose,
    )?;
    let untracked = names(&others);
    let entries = untracked
        .iter()
        .map(|name| untracked_entry(boundary.as_ref(), name))
        .collect::<Res<Vec<PathContentEntry>>>()?;
    let mut changed_args = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--name-only",
        "--no-renames",
        "-z",
        "HEAD",
        "--",
        ".",
    ];
    changed_args.extend(REPORT_EXCLUDES);
    let (_, tracked) = git(history, worktree, &changed_args, false, whose)?;
    let mut changed = names(&tracked);
    changed.extend(untracked);
    changed.sort();
    changed.dedup();
    let fingerprint = compute_worktree_fingerprint(
        &head,
        &diff,
        &entries,
        now.unwrap_or(std::time::SystemTime::UNIX_EPOCH),
    );
    let digest = fingerprint
        .diff_sha256
        .ok_or_else(|| fail(ErrorCode::IntegrityFailure, "fingerprint digest missing"))?;
    let mut object = std::collections::BTreeMap::new();
    object.insert(
        "format".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    object.insert("head".to_string(), JsonValue::String(head));
    object.insert("diffSha256".to_string(), JsonValue::String(digest));
    object.insert(
        "files".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(changed.len() as u64)),
    );
    if let Some(stamp) = now.and_then(crate::review_record::iso_time) {
        object.insert("at".to_string(), JsonValue::String(stamp));
    }
    Ok(JsonValue::Object(object))
}

pub fn fingerprint_matches(recorded: &JsonValue, current: &JsonValue) -> bool {
    let format = |value: &JsonValue| match value {
        JsonValue::Object(map) => matches!(
            map.get("format"),
            Some(JsonValue::Number(
                JsonNumber::Unsigned(2) | JsonNumber::Signed(2)
            ))
        ),
        _ => false,
    };
    if !format(recorded) || !format(current) || text(recorded, "scope").as_deref() == Some("paths")
    {
        return false;
    }
    let head = text(recorded, "head");
    let digest = text(recorded, "diffSha256");
    head.is_some()
        && digest.is_some()
        && head == text(current, "head")
        && digest == text(current, "diffSha256")
}
