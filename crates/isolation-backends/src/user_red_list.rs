//! User-added machine-wide red-list entries (`<data_dir>/red-list.txt`).
//!
//! The file is the user's own configuration: one rule per line, `#`
//! comments and blank lines ignored, `!` lines are user exceptions, every
//! other line is a red path or glob in the sandbox rule dialect. Entries
//! survive restarts (it is a plain file in the machine-wide data dir) and
//! every change is audited by the `red-list` CLI command.
//!
//! Precedence (also printed by `red-list list --help`): a user-added red
//! entry wins over a user exception for the same path.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::red_list_rules::{
    GLOB_CHARS, MAX_EXTENSION_BYTES, MAX_EXTENSION_LINES, extension, refused,
};
use crate::user_red_list_safety::{
    SafetyContext, canonical_or_best, launch_hides, validate_launch_safety,
};

pub(crate) const RED_LIST_FILE: &str = "red-list.txt";

/// One user-added red path or glob with its 1-based file line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRedListEntry {
    pub line: usize,
    pub pattern: String,
}

/// One user exception (`!` line) with its 1-based file line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserExceptionEntry {
    pub line: usize,
    pub pattern: String,
}

/// The parsed user configuration: entries deny, exceptions narrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedListListing {
    pub file: PathBuf,
    pub entries: Vec<UserRedListEntry>,
    pub exceptions: Vec<UserExceptionEntry>,
}

/// The outcome of an `add` or `remove`: the stored spelling, the spelling
/// the user gave, whether a link was resolved at add time, whether the
/// stored path existed, whether the file changed, the 1-based line of the
/// entry, the entry count after, and (for `add`) every folder the entry
/// hides at launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedListMutation {
    pub file: PathBuf,
    pub entry: String,
    pub given: String,
    pub symlink_resolved: bool,
    pub exists: bool,
    pub changed: bool,
    pub line: Option<usize>,
    pub total_entries: usize,
    /// What a launch hides for this entry, as the launch compiler spells it:
    /// for `~/name` every home's `name` and `name` in the data folder.
    pub hides: Vec<String>,
}

fn io_error(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

/// Read `red-list.txt` like a launch does, with refusals worded for the
/// person editing the list.
pub fn read_list_file(data_dir: &Path) -> Result<String, WeftonError> {
    extension(data_dir).map_err(|error| {
        let line = match error.details.get("line") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(line))) => {
                usize::try_from(*line).ok()
            }
            _ => None,
        };
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) if reason == "red_list_extension_invalid" => {
                let mut error = error;
                error.message = format!(
                    "red-list.txt{} is not valid UTF-8 text; fix or remove that line / red-list.txt{} 不是有效的 UTF-8 文字；請修正或移除該行",
                    line.map_or_else(String::new, |line| format!(" line {line}")),
                    line.map_or_else(String::new, |line| format!(" 第 {line} 行")),
                );
                error
            }
            Some(JsonValue::String(reason)) => file_refused(reason, line),
            _ => error,
        }
    })
}

/// A refusal about `red-list.txt` itself, worded for the person editing the
/// list; the reason stays in the details for scripts.
fn file_refused(reason: &str, line: Option<usize>) -> WeftonError {
    let mut error = refused(reason, line);
    let at = line.map_or_else(String::new, |line| format!(" (line {line})"));
    let at_zh = line.map_or_else(String::new, |line| format!("（第 {line} 行）"));
    error.message = if reason == "red_list_extension_too_large" {
        format!(
            "red-list.txt is over its limit of {MAX_EXTENSION_LINES} lines or {} KiB{at}; remove entries you no longer need / red-list.txt 超過 {MAX_EXTENSION_LINES} 行或 {} KiB 的上限{at_zh}；請移除不再需要的項目",
            MAX_EXTENSION_BYTES / 1024,
            MAX_EXTENSION_BYTES / 1024,
        )
    } else {
        "red-list.txt in the data directory cannot be read as a regular file; make it a plain file you can read / 無法以一般檔案讀取資料目錄中的 red-list.txt；請確認它是可讀取的一般檔案".to_owned()
    };
    error
}

fn write_extension_atomic(data_dir: &Path, content: &str) -> Result<PathBuf, WeftonError> {
    if content.len() > MAX_EXTENSION_BYTES {
        return Err(file_refused("red_list_extension_too_large", None));
    }
    if content.lines().count() > MAX_EXTENSION_LINES {
        return Err(file_refused("red_list_extension_too_large", None));
    }
    fs::create_dir_all(data_dir).map_err(|error| {
        io_error(
            "red_list_write_failed",
            &format!("cannot create data directory: {error}"),
            &format!("無法建立資料目錄：{error}"),
        )
    })?;
    let target = data_dir.join(RED_LIST_FILE);
    // Never follow or replace a symlink: the user configuration must stay a
    // plain file owned by the data directory.
    if let Ok(meta) = fs::symlink_metadata(&target)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(file_refused("red_list_extension_unreadable", None));
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let tmp = data_dir.join(format!(".red-list.tmp.{}.{nanos}", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp).map_err(|error| {
        io_error(
            "red_list_write_failed",
            &format!("cannot create temporary red-list file: {error}"),
            &format!("無法建立暫存紅名單檔案：{error}"),
        )
    })?;
    if let Err(error) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = fs::remove_file(&tmp);
        return Err(io_error(
            "red_list_write_failed",
            &format!("cannot write red-list file: {error}"),
            &format!("無法寫入紅名單檔案：{error}"),
        ));
    }
    drop(file);
    if let Err(error) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(io_error(
            "red_list_write_failed",
            &format!("cannot replace red-list file: {error}"),
            &format!("無法更新紅名單檔案：{error}"),
        ));
    }
    Ok(target)
}

/// Parse `<data_dir>/red-list.txt` into entries and exceptions.
pub fn list_user_entries(data_dir: &Path) -> Result<RedListListing, WeftonError> {
    let text = read_list_file(data_dir)?;
    let mut entries = Vec::new();
    let mut exceptions = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        if index >= MAX_EXTENSION_LINES {
            return Err(file_refused(
                "red_list_extension_too_large",
                Some(index + 1),
            ));
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(pattern) = trimmed.strip_prefix('!') {
            exceptions.push(UserExceptionEntry {
                line: index + 1,
                pattern: pattern.to_owned(),
            });
        } else {
            entries.push(UserRedListEntry {
                line: index + 1,
                pattern: trimmed.to_owned(),
            });
        }
    }
    Ok(RedListListing {
        file: data_dir.join(RED_LIST_FILE),
        entries,
        exceptions,
    })
}

/// How a stored line compares with a given spelling. Windows paths compare
/// like the file system: either separator, any case, with or without a
/// `\\?\` prefix (a line written by hand may still use backslashes).
fn spelling_key<'a>(text: &'a str, drives: &[std::path::PathBuf]) -> std::borrow::Cow<'a, str> {
    if cfg!(windows) {
        let folded = crate::red_list_rules::windows_red_path(text);
        let trimmed = folded.trim_end_matches('/');
        std::borrow::Cow::Owned(if trimmed.len() < folded.len() && trimmed.ends_with(':') {
            folded
        } else {
            trimmed.to_owned()
        })
    } else {
        crate::wsl::fold_drive_text(text, drives)
    }
}

fn same_spelling(left: &str, right: &str, drives: &[std::path::PathBuf]) -> bool {
    spelling_key(left, drives) == spelling_key(right, drives)
}

fn same_entry(stored: &str, normalized: &str, drives: &[std::path::PathBuf]) -> bool {
    fn base(text: &str) -> &str {
        text.strip_suffix("/**").unwrap_or(text)
    }
    let (stored, normalized) = (
        spelling_key(stored, drives),
        spelling_key(normalized, drives),
    );
    stored == normalized || base(&stored) == base(&normalized)
}

/// Length of the literal part: all of it, or the folders before a glob.
fn literal_len(text: &str) -> usize {
    let glob = text.find(GLOB_CHARS);
    glob.map_or(text.len(), |index| text[..index].rfind('/').unwrap_or(0))
}

/// Resolve the literal part of an absolute entry through symbolic links (a
/// not-yet-created tail below a link included) so a launch hides the target
/// like any other entry. `~/`, `**/` and Windows spellings pass through
/// (Windows launches do not apply entries yet).
pub(crate) fn resolve_link_spelling(normalized: &str) -> (String, bool) {
    if cfg!(windows) || !normalized.starts_with('/') {
        return (normalized.to_owned(), false);
    }
    let (literal, rest) = normalized.split_at(literal_len(normalized));
    let real = canonical_or_best(Path::new(literal));
    match real.to_str().map(|real| format!("{real}{rest}")) {
        Some(text) if !literal.is_empty() && text != normalized => (text, true),
        _ => (normalized.to_owned(), false),
    }
}

/// Refuse a `~/` entry (one path under every home) that passes through a link.
fn refuse_home_link(normalized: &str, homes: &[String]) -> Result<(), WeftonError> {
    let suffix = normalized.strip_prefix("~/").filter(|_| !cfg!(windows));
    let literal = suffix.map_or("", |suffix| &suffix[..literal_len(suffix)]);
    for home in homes.iter().map(Path::new).filter(|_| !literal.is_empty()) {
        let (given, real) = (home.join(literal), canonical_or_best(&home.join(literal)));
        if real != canonical_or_best(home).join(literal) {
            let (given, real) = (given.display(), real.display());
            let mut error = refused("red_list_entry_link", None);
            error.message = format!(
                "red-list entry '{normalized}' passes through a symbolic link ({given} -> {real}); add the target path instead / 紅名單項目 '{normalized}' 經過符號連結（{given} -> {real}）；請改為新增目標路徑"
            );
            return Err(error);
        }
    }
    Ok(())
}

/// Whether the stored spelling names something that exists right now.
/// Globs, home-relative and (on Windows) `%VAR%` patterns match at launch
/// time, so they always count as existing here; the launch-time message
/// covers the rest.
fn entry_exists(stored: &str) -> bool {
    let stored = stored.strip_suffix("/**").unwrap_or(stored);
    if stored.contains(GLOB_CHARS)
        || stored.starts_with("~/")
        || stored.starts_with("**/")
        || (cfg!(windows) && stored.starts_with('%'))
    {
        return true;
    }
    fs::symlink_metadata(stored).is_ok()
}

/// Validate and append a user red-list entry. A path that is, or passes
/// through, a symbolic link is stored as its canonical target (after the
/// target passes launch-safety validation too); the returned mutation
/// reports both the spelling given and the spelling stored. Adding an
/// existing entry is a no-op reporting its line.
pub fn add_user_entry(
    data_dir: &Path,
    raw_entry: &str,
    homes: &[String],
    safety: &SafetyContext,
) -> Result<RedListMutation, WeftonError> {
    add_user_entry_with(data_dir, raw_entry, homes, safety, |_, _, body| {
        write_extension_atomic(data_dir, body).map(drop)
    })
}

/// The host can commit the validated replacement and its audit obligation
/// together. A no-op never calls the publisher.
pub fn add_user_entry_with(
    data_dir: &Path,
    raw_entry: &str,
    homes: &[String],
    safety: &SafetyContext,
    publish: impl FnOnce(&RedListMutation, &str, &str) -> Result<(), WeftonError>,
) -> Result<RedListMutation, WeftonError> {
    let normalized = validate_launch_safety(raw_entry, homes, safety)?;
    refuse_home_link(&normalized, homes)?;
    let (stored, symlink_resolved) = resolve_link_spelling(&normalized);
    let stored = if symlink_resolved {
        validate_launch_safety(&stored, homes, safety)?
    } else {
        stored
    };
    let held = wefton_foundation::redact::held_value_registry();
    if [&normalized, &stored]
        .iter()
        .any(|value| wefton_foundation::redact::scrub_secrets(value, &held) != **value)
    {
        return Err(io_error(
            "red_list_secret",
            "the path contains a secret",
            "路徑包含秘密",
        ));
    }
    let exists = entry_exists(&stored);
    let hides = launch_hides(&stored, homes, data_dir);
    let drives = crate::wsl::host_windows_drives();
    let existing = read_list_file(data_dir)?;
    let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();
    let mut total_entries = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        total_entries += 1;
        if same_entry(trimmed, &normalized, &drives) || same_entry(trimmed, &stored, &drives) {
            return Ok(RedListMutation {
                file: data_dir.join(RED_LIST_FILE),
                entry: trimmed.to_owned(),
                given: normalized.clone(),
                symlink_resolved,
                exists,
                changed: false,
                line: Some(index + 1),
                total_entries,
                hides,
            });
        }
    }
    if lines.len() >= MAX_EXTENSION_LINES {
        return Err(file_refused(
            "red_list_extension_too_large",
            Some(lines.len() + 1),
        ));
    }
    lines.push(stored.clone());
    let line = lines.len();
    let mut body = lines.join("\n");
    body.push('\n');
    if body.len() > MAX_EXTENSION_BYTES {
        return Err(file_refused("red_list_extension_too_large", None));
    }
    let mutation = RedListMutation {
        file: data_dir.join(RED_LIST_FILE),
        entry: stored,
        given: normalized,
        symlink_resolved,
        exists,
        changed: true,
        line: Some(line),
        total_entries: total_entries + 1,
        hides,
    };
    publish(&mutation, &existing, &body)?;
    Ok(mutation)
}

/// Remove a user red-list entry by the same spelling used to add it
/// (a trailing `/**` is optional). A link spelling also removes the entry
/// stored under its canonical target. Removing a missing entry is a no-op.
pub fn remove_user_entry(data_dir: &Path, raw_entry: &str) -> Result<RedListMutation, WeftonError> {
    remove_user_entry_with(data_dir, raw_entry, |_, _, body| {
        write_extension_atomic(data_dir, body).map(drop)
    })
}

/// See [`add_user_entry_with`].
pub fn remove_user_entry_with(
    data_dir: &Path,
    raw_entry: &str,
    publish: impl FnOnce(&RedListMutation, &str, &str) -> Result<(), WeftonError>,
) -> Result<RedListMutation, WeftonError> {
    let normalized = crate::user_red_list_safety::normalize_user_entry(raw_entry)?;
    let (stored, _) = resolve_link_spelling(&normalized);
    let drives = crate::wsl::host_windows_drives();
    let existing = read_list_file(data_dir)?;
    let original: Vec<String> = existing.lines().map(str::to_owned).collect();
    let mut kept = Vec::with_capacity(original.len());
    let mut total_entries = 0usize;
    let mut removed_line = None;
    let mut removed_entry = normalized.clone();
    for (index, line) in original.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            kept.push(line.clone());
            continue;
        }
        if removed_line.is_none()
            && (same_entry(trimmed, &normalized, &drives) || same_entry(trimmed, &stored, &drives))
        {
            removed_line = Some(index + 1);
            removed_entry = trimmed.to_owned();
            continue;
        }
        total_entries += 1;
        kept.push(line.clone());
    }
    let changed = removed_line.is_some();
    let symlink_resolved = !same_spelling(&removed_entry, &normalized, &drives);
    let exists = entry_exists(&removed_entry);
    let mutation = RedListMutation {
        file: data_dir.join(RED_LIST_FILE),
        entry: removed_entry,
        given: normalized,
        symlink_resolved,
        exists,
        changed,
        line: removed_line,
        total_entries,
        hides: Vec::new(),
    };
    if changed {
        let mut body = kept.join("\n");
        if !body.is_empty() {
            body.push('\n');
        }
        if body.len() > MAX_EXTENSION_BYTES || kept.len() > MAX_EXTENSION_LINES {
            return Err(file_refused("red_list_extension_too_large", None));
        }
        publish(&mutation, &existing, &body)?;
    }
    Ok(mutation)
}

/// Host home directories for `~/` expansion, without failing when the
/// inventory or environment is unavailable.
pub fn default_user_homes() -> Vec<String> {
    let mut homes = Vec::new();
    #[cfg(target_os = "linux")]
    if let Ok(inventory) = crate::host_inventory::HostInventoryOwner::system().snapshot() {
        homes.extend(inventory.user_homes);
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
        && !homes.contains(&home)
    {
        homes.push(home);
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.is_empty()
    {
        let normalized = profile.replace('\\', "/");
        if !homes.contains(&normalized) {
            homes.push(normalized);
        }
    }
    homes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Self-cleaning scratch data dir under the process temp dir (respects
    /// `TMPDIR`, never assumes `/tmp` or a symlink-free path).
    struct Scratch {
        data: PathBuf,
        root: wefton_testkit::TempDir,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let root = wefton_testkit::TempDir::new(name);
            std::fs::create_dir_all(root.join("data")).expect("create scratch data dir");
            Self {
                data: root.join("data"),
                root,
            }
        }
    }

    fn scratch(name: &str) -> (Scratch, PathBuf) {
        let dir = Scratch::new(name);
        let data = dir.data.clone();
        (dir, data)
    }

    #[test]
    #[cfg(not(windows))]
    fn drive_entries_compare_without_regard_to_case() {
        let drives = [PathBuf::from("/mnt/d")];
        assert!(same_entry("/mnt/d/Secret", "/MNT/D/secret", &drives));
        assert!(same_entry("/mnt/d/Secret/**", "/mnt/d/secret", &drives));
        assert!(!same_entry("/mnt/d2/Secret", "/mnt/d2/secret", &drives));
        assert!(!same_entry("/home/Secret", "/home/secret", &drives));
        assert!(same_spelling("/MNT/D/a.txt", "/mnt/d/A.TXT", &drives));
    }

    /// An absolute path in this host's own form: `/tmp/x` on Unix, `C:/tmp/x`
    /// on Windows (where a Unix path is refused as not enforceable).
    fn abs(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }

    fn safety_for(data: &Path) -> SafetyContext {
        SafetyContext {
            data_dir: data.to_path_buf(),
            wefton_binary: Some(PathBuf::from(abs("/tmp/store-bin/wefton"))),
            protected_work_paths: vec![PathBuf::from(abs("/tmp/store-work/active"))],
            extra_system_paths: Vec::new(),
        }
    }

    #[test]
    #[cfg(unix)]
    fn add_stores_link_target_and_reports_both_spellings() {
        use std::os::unix::fs::symlink;

        let dir = Scratch::new("store-link");
        let data = dir.data.clone();
        let safety = safety_for(&data);
        let target = dir.root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("note"), b"fixture").unwrap();
        let alias = dir.root.join("alias");
        symlink(&target, &alias).unwrap();
        let canon_target = std::fs::canonicalize(&target).unwrap();

        let added = add_user_entry(&data, alias.to_str().unwrap(), &[], &safety).unwrap();
        assert!(added.changed);
        assert!(added.symlink_resolved);
        assert_eq!(added.given, alias.to_string_lossy());
        assert_eq!(added.entry, canon_target.to_string_lossy());
        assert!(added.exists);
        let listing = list_user_entries(&data).unwrap();
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].pattern, canon_target.to_string_lossy());

        // Adding the target itself is now a no-op against the stored line.
        let again = add_user_entry(&data, canon_target.to_str().unwrap(), &[], &safety).unwrap();
        assert!(!again.changed);
        assert_eq!(again.line, Some(1));

        // Removing by the alias spelling removes the stored target.
        let removed = remove_user_entry(&data, alias.to_str().unwrap()).unwrap();
        assert!(removed.changed);
        assert!(list_user_entries(&data).unwrap().entries.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn add_refuses_alias_whose_target_breaks_launch() {
        use std::os::unix::fs::symlink;

        let dir = Scratch::new("store-link-conflict");
        let data = dir.data.clone();
        let safety = safety_for(&data);
        let alias = dir.root.join("alias");
        symlink("/usr", &alias).unwrap();
        let error =
            add_user_entry(&data, alias.to_str().unwrap(), &[], &safety).expect_err("must refuse");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_launch_conflict".into())),
            "{error:?}"
        );
        assert!(!data.join(RED_LIST_FILE).exists());
    }

    #[test]
    #[cfg(unix)]
    fn add_resolves_links_in_glob_prefix_and_missing_tail_and_refuses_home_links() {
        use std::os::unix::fs::symlink;

        let (dir, data) = scratch("store-link-forms");
        let safety = safety_for(&data);
        let (target, alias) = (dir.root.join("target"), dir.root.join("alias"));
        std::fs::create_dir_all(&target).unwrap();
        symlink(&target, &alias).unwrap();
        let real = std::fs::canonicalize(&target).unwrap();
        for tail in ["/**", "/*.key", "/a", "/b/**"] {
            let given = format!("{}{tail}", alias.display());
            let added = add_user_entry(&data, &given, &[], &safety).unwrap();
            assert_eq!(added.entry, format!("{}{tail}", real.display()));
            let exists = matches!(tail, "/**" | "/*.key");
            assert!(added.symlink_resolved && added.exists == exists, "{given}");
        }
        let homes = [dir.root.to_string_lossy().into_owned()];
        let error = add_user_entry(&data, "~/alias/**", &homes, &safety).expect_err("home link");
        let reason = JsonValue::String("red_list_entry_link".into());
        assert_eq!(error.details["reason"], reason);
    }

    #[test]
    #[cfg(windows)]
    fn windows_add_keeps_an_existing_path_as_given() {
        let (_dir, data) = scratch("store-windows-existing");
        let cwd = std::env::current_dir().unwrap();
        let given = cwd.to_string_lossy().replace('\\', "/");
        let added = add_user_entry(&data, &given, &[], &safety_for(&data)).unwrap();
        assert!(added.entry == given && !added.symlink_resolved && added.exists);
    }

    #[test]
    #[cfg(unix)]
    fn add_missing_path_succeeds_and_reports_it() {
        let dir = Scratch::new("store-missing");
        let data = dir.data.clone();
        let safety = safety_for(&data);
        let missing = dir.root.canonicalize().unwrap().join("not-yet-created");
        assert!(!missing.exists());
        let added = add_user_entry(&data, missing.to_str().unwrap(), &[], &safety).unwrap();
        assert!(added.changed);
        assert!(!added.symlink_resolved);
        assert!(!added.exists);
        assert_eq!(added.entry, missing.to_string_lossy());
        assert_eq!(added.given, missing.to_string_lossy());
    }

    #[test]
    fn add_list_remove_round_trip() {
        let (_dir, data) = scratch("store-roundtrip");
        let safety = safety_for(&data);
        let added = add_user_entry(&data, &abs("/tmp/store-projB/**"), &[], &safety).unwrap();
        assert!(added.changed);
        assert_eq!(added.entry, abs("/tmp/store-projB/**"));
        assert_eq!(added.line, Some(1));
        assert_eq!(added.total_entries, 1);
        let same = add_user_entry(&data, &abs("/tmp/store-projB"), &[], &safety).unwrap();
        assert!(!same.changed);
        assert_eq!(same.line, Some(1));
        let listing = list_user_entries(&data).unwrap();
        assert_eq!(listing.entries.len(), 1);
        assert!(listing.exceptions.is_empty());
        let removed = remove_user_entry(&data, &abs("/tmp/store-projB/**")).unwrap();
        assert!(removed.changed);
        assert_eq!(removed.total_entries, 0);
        let listing = list_user_entries(&data).unwrap();
        assert!(listing.entries.is_empty());
        let missing = remove_user_entry(&data, &abs("/tmp/store-projB")).unwrap();
        assert!(!missing.changed);
    }

    #[test]
    fn comments_and_exceptions_survive_mutation() {
        let (_dir, data) = scratch("store-comments");
        std::fs::write(
            data.join(RED_LIST_FILE),
            format!("# operator notes\n!{}\n", abs("/tmp/store-keep")),
        )
        .unwrap();
        let safety = safety_for(&data);
        add_user_entry(&data, &abs("/tmp/store-projB"), &[], &safety).unwrap();
        let listing = list_user_entries(&data).unwrap();
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.exceptions.len(), 1);
        assert_eq!(listing.exceptions[0].line, 2);
        assert_eq!(listing.entries[0].line, 3);
    }

    #[test]
    #[cfg(unix)]
    fn add_refuses_launch_breaking_paths() {
        let (_dir, data) = scratch("store-safety");
        let safety = safety_for(&data);
        for raw in ["/usr", "/tmp/store-work/active", data.to_str().unwrap()] {
            let error = add_user_entry(&data, raw, &[], &safety).expect_err("must refuse");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{raw}"
            );
        }
        assert!(!data.join(RED_LIST_FILE).exists());
    }

    #[test]
    #[cfg(windows)]
    fn windows_add_refuses_launch_breaking_paths() {
        let (_dir, data) = scratch("store-safety-windows");
        let safety = safety_for(&data);
        let system_root = std::env::var("SystemRoot").expect("SystemRoot is set on Windows");
        for raw in [
            r"C:\".to_owned(),
            system_root.clone(),
            format!(r"{system_root}\System32"),
            r"%ProgramFiles%".to_owned(),
            r"%ProgramData%\**".to_owned(),
            r"%USERPROFILE%".to_owned(),
            r"C:\tmp\store-work\active".to_owned(),
            r"c:/TMP/store-bin".to_owned(),
            data.to_string_lossy().into_owned(),
            data.join("worktrees").to_string_lossy().into_owned(),
        ] {
            let error = add_user_entry(&data, &raw, &[], &safety).expect_err("must refuse");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{raw}: {error:?}"
            );
        }
        assert!(!data.join(RED_LIST_FILE).exists());
    }

    #[test]
    #[cfg(windows)]
    fn windows_add_list_remove_match_either_spelling() {
        let (dir, data) = scratch("store-windows-spellings");
        let safety = safety_for(&data);
        let project = dir.root.join("Project-B");
        std::fs::create_dir_all(&project).unwrap();
        let native = project.to_string_lossy().into_owned();
        assert!(native.contains('\\'), "{native}");
        let stored = native.replace('\\', "/");

        let added = add_user_entry(&data, &format!(r"{native}\"), &[], &safety).unwrap();
        assert!(added.changed && added.exists && !added.symlink_resolved);
        assert_eq!(added.entry, stored);
        // Forward slashes, another case, a `\\?\` prefix or a `/**` suffix
        // name the same stored entry.
        for again in [
            stored.to_lowercase(),
            native.to_uppercase(),
            format!(r"\\?\{native}"),
            format!("{stored}/**"),
        ] {
            let same = add_user_entry(&data, &again, &[], &safety).unwrap();
            assert!(!same.changed, "{again}");
            assert_eq!((same.line, same.entry.as_str()), (Some(1), stored.as_str()));
        }
        let variable = add_user_entry(&data, r"%USERPROFILE%\.ssh\", &[], &safety).unwrap();
        assert_eq!(variable.entry, "%USERPROFILE%/.ssh");
        assert!(variable.changed && variable.exists);

        let text = std::fs::read_to_string(data.join(RED_LIST_FILE)).unwrap();
        assert_eq!(text, format!("{stored}\n%USERPROFILE%/.ssh\n"));
        assert!(!text.contains('\\') && !text.contains("//?/"), "{text}");
        let listing = list_user_entries(&data).unwrap();
        let patterns: Vec<_> = listing.entries.iter().map(|e| e.pattern.as_str()).collect();
        assert_eq!(patterns, [stored.as_str(), "%USERPROFILE%/.ssh"]);

        // Removal by the backslash spelling, and by another variable case.
        let removed = remove_user_entry(&data, &native.to_lowercase()).unwrap();
        assert!(removed.changed && !removed.symlink_resolved);
        assert_eq!(removed.entry, stored);
        let removed = remove_user_entry(&data, r"%userprofile%\.ssh").unwrap();
        assert!(removed.changed);
        assert!(list_user_entries(&data).unwrap().entries.is_empty());

        // A line written by hand with backslashes is removed by either spelling.
        std::fs::write(data.join(RED_LIST_FILE), "C:\\Hand\\Written\n").unwrap();
        let removed = remove_user_entry(&data, "c:/hand/written").unwrap();
        assert!(removed.changed);
        assert_eq!(removed.entry, r"C:\Hand\Written");
    }

    #[test]
    fn home_root_entry_is_refused_and_never_stored() {
        let (_dir, data) = scratch("store-home-root");
        let homes = [abs("/home/ada")];
        let error = add_user_entry(&data, "~/**", &homes, &safety_for(&data)).expect_err("~/**");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("red_list_launch_conflict".into())),
            "{error:?}"
        );
        assert!(!data.join(RED_LIST_FILE).exists());
    }

    #[test]
    fn home_entry_reports_every_folder_it_hides() {
        let (_dir, data) = scratch("store-home-hides");
        let homes = [abs("/home/ada")];
        let added = add_user_entry(&data, "~/notes", &homes, &safety_for(&data)).unwrap();
        assert!(added.changed);
        assert_eq!(added.entry, "~/notes");
        let in_data: Vec<_> = added
            .hides
            .iter()
            .filter(|rule| rule.ends_with("/data/notes"))
            .collect();
        assert_eq!(
            in_data.len(),
            1,
            "the data folder copy is named: {:?}",
            added.hides
        );
        assert!(
            added
                .hides
                .iter()
                .any(|rule| rule.ends_with("/home/ada/notes")),
            "{:?}",
            added.hides
        );
        let refused = add_user_entry(&data, "~/projects", &homes, &safety_for(&data))
            .expect_err("the data folder copy would hide wefton's projects");
        assert!(refused.message.contains("projects"), "{refused:?}");
        assert_eq!(list_user_entries(&data).unwrap().entries.len(), 1);
    }

    #[test]
    fn default_homes_include_process_home() {
        let homes = default_user_homes();
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            assert!(homes.contains(&home));
        }
    }
}
