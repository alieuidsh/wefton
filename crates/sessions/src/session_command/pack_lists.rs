use super::BriefGuard;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::StorePort;

const BM25_NOTE: &str = "(BM25 over closed tasks)";

pub(super) fn similar_field(store: &dyn StorePort, project: &str, brief: &str, k: usize) -> String {
    match wefton_messages::similar_orders::similar_orders(store, project, brief, k, None) {
        Err(_) => "unknown".into(),
        Ok(orders) if orders.is_empty() => "none".into(),
        Ok(orders) => format!(
            "{BM25_NOTE}\n{}",
            wefton_messages::similar_orders::render_similar(&orders)
        ),
    }
}

fn path_candidates(brief: &str) -> Vec<String> {
    const TRIM: &[char] = &[
        '"', '\'', '`', '(', ')', '[', ']', '{', '}', '<', '>', ',', ';', ':', '!', '?',
    ];
    let mut out = Vec::new();
    for token in brief.split_whitespace().take(200) {
        // A leading dot belongs to the path (./file, .github/file); only a
        // trailing one is sentence punctuation.
        let candidate = token
            .trim_start_matches(TRIM)
            .trim_end_matches(|c| c == '.' || TRIM.contains(&c))
            .replace('\\', "/");
        if candidate.len() >= 3
            && candidate.len() <= 256
            && candidate.contains('/')
            && candidate.bytes().all(|b| b >= 0x20 && b != 0x7f)
            && let Some(first) = candidate.chars().next()
            && first != '-'
            && candidate.chars().any(|c| c.is_alphanumeric())
            && !out.contains(&candidate)
        {
            out.push(candidate);
            if out.len() >= 20 {
                break;
            }
        }
    }
    out
}

pub(super) struct BriefFile {
    pub path: std::path::PathBuf,
    pub seat_path: String,
    pub spec: bool,
}

pub(super) fn slash_text(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn seat_relative_path(
    root: &std::path::Path,
    canonical_root: Option<&std::path::Path>,
    resolved: &std::path::Path,
) -> Option<String> {
    for base in [canonical_root, Some(root)].into_iter().flatten() {
        if let Ok(rel) = resolved.strip_prefix(base)
            && !rel.as_os_str().is_empty()
        {
            return Some(slash_text(rel));
        }
    }
    None
}

pub(super) fn shown_path(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
        && rest.as_bytes()[0].is_ascii_alphabetic()
    {
        return rest.to_string();
    }
    text.into_owned()
}

#[test]
fn shown_paths_drop_the_verbatim_prefix_only() {
    use std::path::Path;
    assert_eq!(
        shown_path(Path::new(r"\\?\C:\data\reports\t1.md")),
        r"C:\data\reports\t1.md"
    );
    assert_eq!(
        shown_path(Path::new(r"\\?\UNC\host\share\r.md")),
        r"\\host\share\r.md"
    );
    assert_eq!(
        shown_path(Path::new(r"\\?\Volume{x}\r.md")),
        r"\\?\Volume{x}\r.md"
    );
    assert_eq!(
        shown_path(Path::new("/data/reports/t1.md")),
        "/data/reports/t1.md"
    );
}

pub(super) fn brief_files(
    filesystem: &dyn FilesystemPort,
    worktree: Option<&str>,
    brief: &str,
    guard: Option<&BriefGuard>,
) -> Vec<BriefFile> {
    let root = match worktree.filter(|w| !w.is_empty() && *w != "unknown") {
        Some(root) => std::path::PathBuf::from(root),
        None => return Vec::new(),
    };
    let canonical_root = filesystem.real_path(&root).ok();
    let mut kept = Vec::new();
    for candidate in path_candidates(brief) {
        let path = std::path::PathBuf::from(candidate.strip_prefix("./").unwrap_or(&candidate));
        let probe = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        match filesystem.probe_path(&probe) {
            Ok(Some((resolved, false))) => {
                let Some(seat_path) =
                    seat_relative_path(&root, canonical_root.as_deref(), &resolved)
                else {
                    continue;
                };
                // A protected file never reaches a pack: not its body,
                // not even its row. The name stays in the brief text
                // that named it, but the pack confirms nothing.
                if let Some(guard) = guard
                    && guard(canonical_root.as_deref().unwrap_or(&root), &seat_path)
                {
                    continue;
                }
                let text = resolved.to_string_lossy().into_owned();
                if kept
                    .iter()
                    .any(|kept: &BriefFile| kept.path.to_string_lossy() == text)
                {
                    continue;
                }
                kept.push(BriefFile {
                    spec: wefton_session_rules::role_context::is_spec_path(&slash_text(&resolved)),
                    seat_path,
                    path: resolved,
                });
            }
            Ok(_) => {}
            Err(_) => return kept,
        }
    }
    kept
}

pub(super) const FILE_READ_LIMIT: usize = 1048577;

pub(super) enum FileRead {
    Ready { body: String, bytes: u64 },
    TooLarge,
    Unavailable { body: String },
}

fn unavailable(code: wefton_foundation::core_error::ErrorCode) -> FileRead {
    FileRead::Unavailable {
        body: format!("content unavailable ({code:?})"),
    }
}

pub(super) fn read_brief_file(
    filesystem: &dyn FilesystemPort,
    resolved: &std::path::Path,
) -> FileRead {
    use wefton_state_ports::filesystem::AcquisitionRequest;
    let (parent, name) = match resolved
        .parent()
        .zip(resolved.file_name().map(|name| name.to_string_lossy()))
    {
        Some((parent, name)) => (parent.to_path_buf(), name.into_owned()),
        None => {
            return unavailable(wefton_foundation::core_error::ErrorCode::InvalidInput);
        }
    };
    let pinned = match filesystem.checked_path(&parent, false) {
        Ok(pinned) => pinned,
        Err(error) => return unavailable(error.code),
    };
    let identity = match pinned.identity() {
        Some(identity) => identity,
        None => {
            return unavailable(wefton_foundation::core_error::ErrorCode::IntegrityFailure);
        }
    };
    let boundary = match filesystem.acquire(&AcquisitionRequest {
        registered_source: parent.clone(),
        authorized_identity: identity,
    }) {
        Ok(boundary) => boundary,
        Err(error) => return unavailable(error.code),
    };
    let bytes = match boundary.read_bounded(std::path::Path::new(&name), FILE_READ_LIMIT) {
        Ok(bytes) => bytes,
        Err(error) => return unavailable(error.code),
    };
    if bytes.len() >= FILE_READ_LIMIT {
        return FileRead::TooLarge;
    }
    FileRead::Ready {
        body: String::from_utf8_lossy(&bytes).into_owned(),
        bytes: bytes.len() as u64,
    }
}

pub(super) fn changed_files(body: &JsonValue) -> String {
    const MAX_LISTED: usize = 20;
    let record = match body {
        JsonValue::Object(fields) => match fields.get("changedFiles") {
            Some(JsonValue::Object(record)) => record,
            _ => return "unknown".into(),
        },
        _ => return "unknown".into(),
    };
    let paths = match record.get("paths") {
        Some(JsonValue::Array(paths)) => paths
            .iter()
            .filter_map(|path| match path {
                JsonValue::String(path) if !path.is_empty() => Some(path.clone()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        _ => return "unknown".into(),
    };
    if paths.is_empty() {
        return "none".into();
    }
    let recorded = match record.get("count") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => {
            usize::try_from(*n).unwrap_or(paths.len())
        }
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n))) => {
            usize::try_from(*n).unwrap_or(paths.len())
        }
        _ => paths.len(),
    };
    let total = recorded.max(paths.len());
    let mut lines: Vec<String> = paths.into_iter().take(MAX_LISTED).collect();
    if total > MAX_LISTED {
        lines.push(format!("... ({total} total)"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod pack_lists_tests {
    use super::*;
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    fn failing_fs() -> impl FilesystemPort {
        struct FailingFs;
        impl FilesystemPort for FailingFs {
            fn entry_stat(
                &self,
                _path: &std::path::Path,
            ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
                Err(refused())
            }
            fn real_path(
                &self,
                _path: &std::path::Path,
            ) -> Result<std::path::PathBuf, WeftonError> {
                Err(refused())
            }
            fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
                Err(refused())
            }
            fn checked_path(
                &self,
                _path: &std::path::Path,
                _allow_missing: bool,
            ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError>
            {
                Err(refused())
            }
            fn acquire(
                &self,
                _request: &wefton_state_ports::filesystem::AcquisitionRequest,
            ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError>
            {
                Err(refused())
            }
            fn allocate_disposable_copy(
                &self,
                _source: &wefton_state_ports::filesystem::AcquisitionRequest,
                _cwd: &std::path::Path,
                _parent: &std::path::Path,
            ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
                Err(refused())
            }
            fn probe_path(
                &self,
                _path: &std::path::Path,
            ) -> Result<Option<(std::path::PathBuf, bool)>, WeftonError> {
                Err(refused())
            }
        }
        fn refused() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "fixture io error".into(),
                details: Default::default(),
            }
        }
        FailingFs
    }

    fn body_with(paths: &[&str], count: Option<u64>) -> JsonValue {
        let mut record = BTreeMap::new();
        record.insert(
            "paths".to_string(),
            JsonValue::Array(
                paths
                    .iter()
                    .map(|path| JsonValue::String(path.to_string()))
                    .collect(),
            ),
        );
        if let Some(count) = count {
            record.insert(
                "count".to_string(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(count)),
            );
        }
        let mut body = BTreeMap::new();
        body.insert("changedFiles".to_string(), JsonValue::Object(record));
        JsonValue::Object(body)
    }

    #[test]
    fn brief_files_probe_error_ends_resolution() {
        let files = brief_files(&failing_fs(), Some("/work"), "fix crates/a.rs now", None);
        assert!(files.is_empty());
    }

    #[test]
    fn brief_files_without_worktree_resolves_nothing() {
        let files = brief_files(&failing_fs(), None, "fix crates/a.rs now", None);
        assert!(files.is_empty());
    }

    /// A scripted filesystem: `specs/red.md` resolves inside the
    /// worktree, `link.md` resolves outside it (as a followed link would).
    /// No real files; the seat check and the guard decide on paths alone.
    fn scripted_fs() -> impl FilesystemPort {
        struct ScriptedFs;
        impl FilesystemPort for ScriptedFs {
            fn entry_stat(
                &self,
                _path: &std::path::Path,
            ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
                Err(refused())
            }
            fn real_path(&self, path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
                Ok(path.to_path_buf())
            }
            fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
                Err(refused())
            }
            fn checked_path(
                &self,
                _path: &std::path::Path,
                _allow_missing: bool,
            ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError>
            {
                Err(refused())
            }
            fn acquire(
                &self,
                _request: &wefton_state_ports::filesystem::AcquisitionRequest,
            ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError>
            {
                Err(refused())
            }
            fn allocate_disposable_copy(
                &self,
                _source: &wefton_state_ports::filesystem::AcquisitionRequest,
                _cwd: &std::path::Path,
                _parent: &std::path::Path,
            ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
                Err(refused())
            }
            fn probe_path(
                &self,
                path: &std::path::Path,
            ) -> Result<Option<(std::path::PathBuf, bool)>, WeftonError> {
                let text = path.to_string_lossy();
                if text.ends_with("specs/red.md") {
                    return Ok(Some((path.to_path_buf(), false)));
                }
                if text.ends_with("link.md") {
                    return Ok(Some((
                        std::path::PathBuf::from("/safelib-outside/secret.md"),
                        false,
                    )));
                }
                Ok(None)
            }
        }
        fn refused() -> WeftonError {
            WeftonError {
                code: ErrorCode::IoError,
                message: "fixture io error".into(),
                details: Default::default(),
            }
        }
        ScriptedFs
    }

    /// A brief that names a protected spec file must not put
    /// it into a role pack; the guard drops it before it is read.
    /// Without the guard the same file is kept, which is the leak this
    /// cures: red-listed bodies used to inline into role packs.
    #[test]
    fn brief_files_withhold_protected_spec_body() {
        let filesystem = scripted_fs();
        let worktree = "/safelib-seat";
        let brief = "see specs/red.md for the plan";
        // Unguarded, the file is kept: the leak.
        let unguarded = brief_files(&filesystem, Some(worktree), brief, None);
        assert_eq!(unguarded.len(), 1);
        assert_eq!(unguarded[0].seat_path, "specs/red.md");
        // Guarded, it is dropped before it is read.
        let guard: BriefGuard =
            std::sync::Arc::new(|_root: &std::path::Path, rel: &str| rel == "specs/red.md");
        let guarded = brief_files(&filesystem, Some(worktree), brief, Some(&guard));
        assert!(
            guarded.is_empty(),
            "a protected spec file must not reach the pack"
        );
        // A path that resolves out of the worktree never reaches the
        // pack either: the seat check drops it with or without a guard.
        let linked = brief_files(
            &filesystem,
            Some(worktree),
            "see link.md for the plan",
            Some(&guard),
        );
        assert!(
            linked.is_empty(),
            "a link out of the worktree must not leak"
        );
    }

    #[test]
    fn changed_files_marker_falls_back_to_listed_paths() {
        let field = changed_files(&body_with(&["a.rs", "b.rs", "c.rs"], Some(1)));
        assert_eq!(field, "a.rs\nb.rs\nc.rs");
        let field = changed_files(&body_with(&["a.rs"], None));
        assert_eq!(field, "a.rs");
    }
}
