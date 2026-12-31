//! Launch-safety validation for user-added red-list entries.
//!
//! A user entry must never hide a path a sandbox launch needs: required
//! system paths, the `wefton` binary, the data directory, or an active agent
//! worktree or task path. Every conflict is refused with an actionable
//! bilingual error naming the entry and the conflicting path, before the
//! `red-list.txt` file is touched. The check runs on every rule the launch
//! compiler makes of the entry (each home, the data folder, XDG and `%VAR%`
//! roots), so it sees exactly what a launch would hide. Windows keeps its
//! own spelling and system folders in the `windows` submodule.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::red_list_rules::{CompiledUserLine, GLOB_CHARS, compile_user_line, glob};

#[cfg(windows)]
mod windows;

pub(crate) const MAX_PATTERN_BYTES: usize = 1024;

/// Required Linux system roots and files that bubblewrap needs to start an
/// agent sandbox (mirrors the `--ro-bind` set in `bwrap_launch.rs` plus the
/// mounts every agent launch assumes: `/proc`, `/dev`, `/tmp`, `/work`).
#[cfg(target_os = "linux")]
const SYSTEM_ROOTS: &[&str] = &[
    "/",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/etc",
    "/proc",
    "/dev",
    "/sys",
    "/tmp",
    "/run",
    "/run/systemd/resolve",
    "/run/wefton-worker",
    "/work",
    "/host",
];

/// Files an agent sandbox always binds or reads while starting.
#[cfg(target_os = "linux")]
const SYSTEM_FILES: &[&str] = &[
    "/bin/sh",
    "/usr/bin/env",
    "/usr/bin/bwrap",
    "/usr/bin/git",
    "/dev/null",
    "/etc/resolv.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/nsswitch.conf",
    "/etc/ld.so.cache",
    "/etc/ssl/certs/ca-certificates.crt",
    "/lib/x86_64-linux-gnu/libc.so.6",
    "/lib64/ld-linux-x86-64.so.2",
];

/// Paths that must remain accessible for `wefton` and its sandboxes to launch.
#[derive(Debug, Clone, Default)]
pub struct SafetyContext {
    /// Machine-wide data directory holding `red-list.txt`.
    pub data_dir: PathBuf,
    /// Running `wefton` binary; its ancestor directories are protected too.
    pub wefton_binary: Option<PathBuf>,
    /// Active agent worktrees, task workspaces, and granted review paths.
    pub protected_work_paths: Vec<PathBuf>,
    /// Extra system paths (for example the resolved `bwrap` binary).
    pub extra_system_paths: Vec<PathBuf>,
}

fn invalid_entry(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String(reason.into())),
            ("message_zh_tw".into(), JsonValue::String(zh.into())),
        ]),
    }
}

/// A refusal naming the entry, the folder it would hide that a launch needs
/// and, when it differs from the entry, the launch rule that hides it.
fn launch_conflict(
    entry: &str,
    launch_rule: Option<&str>,
    category: &str,
    category_zh: &str,
    conflict: &Path,
) -> WeftonError {
    let conflict_text = conflict.display().to_string();
    let (via, via_zh) = launch_rule.map_or_else(Default::default, |rule| {
        (
            format!(" (at launch '{rule}')"),
            format!("（啟動時為 '{rule}'）"),
        )
    });
    let mut details = BTreeMap::from([
        (
            "reason".into(),
            JsonValue::String("red_list_launch_conflict".into()),
        ),
        ("entry".into(), JsonValue::String(entry.into())),
        ("category".into(), JsonValue::String(category.into())),
        ("conflict".into(), JsonValue::String(conflict_text.clone())),
        (
            "message_zh_tw".into(),
            JsonValue::String(format!(
                "紅名單項目 '{entry}'{via_zh} 與{category_zh}衝突，會導致沙盒無法啟動"
            )),
        ),
    ]);
    if let Some(rule) = launch_rule {
        details.insert("launch_rule".into(), JsonValue::String(rule.into()));
    }
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "red-list entry '{entry}'{via} conflicts with {category} '{conflict_text}' and would break sandbox launches; choose a narrower path / 紅名單項目 '{entry}'{via_zh} 與{category_zh} '{conflict_text}' 衝突，會導致沙盒無法啟動；請改用更精確的路徑"
        ),
        details,
    }
}

fn build_glob(pattern: &str) -> Result<globset::Glob, ()> {
    let normalized: String = pattern.nfc().collect();
    globset::GlobBuilder::new(&normalized)
        .literal_separator(true)
        .build()
        .map_err(|_| ())
}

/// Normalize and validate a user-supplied red-list entry: an absolute path or
/// glob (`/abs/path`, `~/rel`, `**/name`; on Windows the native forms
/// `C:\abs\path`, `C:/abs/path`, `~\rel`, `%VAR%\rel` and `**\name`).
/// Returns the canonical stored spelling.
/// A drive-letter spelling (`C:\...`, `C:/...`) as the Linux path of that
/// drive's mount, when WSL has the drive mounted. A drive spelling for a
/// drive that is not mounted is refused naming the Linux path; off WSL the
/// spelling passes through to the established refusal below.
#[cfg(not(windows))]
fn translate_drive_entry(trimmed: &str) -> Result<std::borrow::Cow<'_, str>, WeftonError> {
    let Some((letter, _)) = crate::wsl::split_drive_prefix(trimmed) else {
        return Ok(std::borrow::Cow::Borrowed(trimmed));
    };
    let drives = crate::wsl::host_windows_drives();
    if let Some(linux) = crate::wsl::translate_drive_path(trimmed, &drives) {
        return Ok(std::borrow::Cow::Owned(linux));
    }
    if drives.is_empty() {
        return Ok(std::borrow::Cow::Borrowed(trimmed));
    }
    Err(invalid_entry(
        "red_list_entry_invalid",
        &format!(
            "red-list entry '{trimmed}' names drive {letter}:, which is not mounted here; pass the Linux path (/mnt/{letter}/...)"
        ),
        &format!(
            "紅名單項目 '{trimmed}' 指定的 {letter}: 磁碟機未掛載；請提供 Linux 路徑（/mnt/{letter}/...）"
        ),
    ))
}

pub fn normalize_user_entry(raw: &str) -> Result<String, WeftonError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entry must not be empty",
            "紅名單項目不可為空",
        ));
    }
    if trimmed.len() > MAX_PATTERN_BYTES {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entry exceeds the 1024-byte limit",
            "紅名單項目超過 1024 位元組上限",
        ));
    }
    if trimmed.starts_with('!') {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "entries starting with '!' are exceptions, not red-list entries; pass an absolute path or glob",
            "以 '!' 開頭的是例外規則而非紅名單項目；請提供絕對路徑或萬用字元",
        ));
    }
    // On WSL a `C:\...` or `C:/...` spelling names a path on a mounted
    // Windows drive, so it is stored as the Linux path of that mount.
    #[cfg(not(windows))]
    let translated = translate_drive_entry(trimmed)?;
    #[cfg(not(windows))]
    let trimmed: &str = &translated;
    // Windows: one stored spelling for the native forms (backslashes, a
    // `\\?\` drive prefix, a lowercase drive letter, repeated separators).
    #[cfg(windows)]
    let native = windows::native_spelling(trimmed)?;
    #[cfg(windows)]
    let trimmed = native.as_str();
    #[cfg(windows)]
    if trimmed.starts_with(['@', '$']) {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            r"red-list entries cannot start with '@' or '$'; pass an absolute path (C:\folder), %VAR%\folder, ~\folder or a glob",
            r"紅名單項目不可使用 '@' 或 '$' 開頭；請提供絕對路徑（C:\folder）、%VAR%\folder、~\folder 或萬用字元",
        ));
    }
    #[cfg(not(windows))]
    if trimmed.starts_with(['@', '$', '%']) {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entries cannot start with '@', '$', or '%'; pass an absolute path or glob",
            "紅名單項目不可使用 '@'、'$' 或 '%' 開頭；請提供絕對路徑或萬用字元",
        ));
    }
    if trimmed.contains(['\\', '[', ']', '／', '＼']) || trimmed.contains(char::is_control) {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entry contains disallowed characters",
            "紅名單項目包含不允許的字元",
        ));
    }
    if trimmed.starts_with("//") {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entry must not start with '//'",
            "紅名單項目不可使用 '//' 開頭",
        ));
    }
    if trimmed.split('/').any(|part| part == "." || part == "..") {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entry must not contain '.' or '..' segments",
            "紅名單項目不可包含 '.' 或 '..' 路徑段",
        ));
    }
    // A Windows drive root keeps its separator so the launch-safety check
    // refuses it as a drive root instead of as a relative path.
    let normalized = if trimmed == "/" || (cfg!(windows) && is_drive_root(trimmed)) {
        trimmed.to_owned()
    } else {
        trimmed.trim_end_matches('/').to_owned()
    };
    let is_abs_unix = normalized.starts_with('/');
    let is_home_rel = normalized.starts_with("~/") && normalized.len() > 2;
    let is_anywhere = normalized.starts_with("**/") && normalized.len() > 3;
    let is_win_abs = normalized.len() >= 3
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':'
        && normalized.as_bytes()[2] == b'/';
    #[cfg(windows)]
    let is_variable = windows::variable_form(&normalized)?;
    #[cfg(not(windows))]
    let is_variable = false;
    if !(is_abs_unix || is_home_rel || is_anywhere || is_win_abs || is_variable) {
        #[cfg(windows)]
        return Err(invalid_entry(
            "red_list_entry_invalid",
            r"red-list entry must be an absolute path or glob (C:\folder, %VAR%\folder, ~\folder or **\name)",
            r"紅名單項目必須是絕對路徑或萬用字元（C:\folder、%VAR%\folder、~\folder 或 **\name）",
        ));
        #[cfg(not(windows))]
        return Err(invalid_entry(
            "red_list_entry_invalid",
            "red-list entry must be an absolute path or glob (starting with '/', '~/', or '**/')",
            "紅名單項目必須是絕對路徑或萬用字元（以 '/'、'~/' 或 '**/' 開頭）",
        ));
    }
    let base = normalized.strip_suffix("/**").unwrap_or(&normalized);
    if base.is_empty() {
        return Ok("/".to_owned());
    }
    if build_glob(base).is_err() {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            &format!("invalid glob syntax in '{normalized}'"),
            &format!("'{normalized}' 的萬用字元語法無效"),
        ));
    }
    if is_abs_unix
        && let Some(index) = base.find(GLOB_CHARS)
        && let Some((prefix, _)) = base[..index].rsplit_once('/')
        && prefix.is_empty()
    {
        return Err(invalid_entry(
            "red_list_launch_conflict",
            &format!(
                "root-level glob '{normalized}' conflicts with '/' and system mounts; use a subdirectory prefix"
            ),
            &format!("根目錄層級萬用字元 '{normalized}' 與 '/' 及系統掛載衝突；請改用子目錄前綴"),
        ));
    }
    if cfg!(windows)
        && is_win_abs
        && let Some(index) = base.find(GLOB_CHARS)
        && let Some((prefix, _)) = base[..index].rsplit_once('/')
        && prefix.len() == 2
    {
        return Err(invalid_entry(
            "red_list_launch_conflict",
            &format!(
                "drive-level glob '{normalized}' conflicts with the drive root and its system folders; use a subdirectory prefix"
            ),
            &format!(
                "磁碟機層級萬用字元 '{normalized}' 與磁碟機根目錄及其系統資料夾衝突；請改用子目錄前綴"
            ),
        ));
    }
    Ok(normalized)
}

/// `X:/`: a Windows drive root in the stored spelling.
fn is_drive_root(text: &str) -> bool {
    matches!(text.as_bytes(), [letter, b':', b'/'] if letter.is_ascii_alphabetic())
}

/// Canonicalize a path, falling back to the deepest existing ancestor plus
/// the remaining tail, so entries for not-yet-created paths still compare.
pub(crate) fn canonical_or_best(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    let mut tail = Vec::new();
    let mut current = path;
    while let Some(name) = current.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        if let Ok(real) = fs::canonicalize(parent) {
            let mut out = real;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        current = parent;
    }
    path.to_path_buf()
}

/// A path in the spelling compiled rules use: forward slashes (on Windows
/// also lowercase, without a `\\?\` prefix), NFC, no trailing separator.
fn fold(text: &str) -> String {
    #[cfg(windows)]
    let folded = crate::red_list_rules::windows_red_path(text);
    #[cfg(not(windows))]
    let folded: String = {
        let drives = crate::wsl::host_windows_drives();
        crate::wsl::fold_drive_text(text, &drives).nfc().collect()
    };
    if folded == "/" || is_drive_root(&folded) {
        folded
    } else {
        folded.trim_end_matches('/').to_owned()
    }
}

/// Every spelling a path is compared by: as given, resolved through links
/// and, on Windows, its 8.3 short form where the volume keeps one.
fn path_keys(path: &Path) -> Vec<String> {
    #[cfg(windows)]
    let aliases = windows::short_forms(path);
    #[cfg(not(windows))]
    let aliases: Vec<PathBuf> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for spelling in [path.to_path_buf(), canonical_or_best(path)]
        .into_iter()
        .chain(aliases)
    {
        let key = fold(&spelling.to_string_lossy());
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// `path` is `folder` or lies inside it (both folded).
fn under(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/') || folder.ends_with('/'))
}

/// The literal folder part of a compiled rule, unescaped, and the byte
/// index where it ends in the rule: all of the rule when it has no glob
/// character, else the folders before the first one (empty for a glob in
/// the first segment). `None` for a `**/` rule, which matches anywhere.
/// Windows rules spell a literal `[`, `]`, `{`, `}`, `*` or `?` as `[c]`.
fn literal_split(rule: &str) -> Option<(String, usize)> {
    if rule.starts_with("**/") {
        return None;
    }
    let mut literal = String::new();
    let mut folder = (0, 0);
    let mut chars = rule.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch == '['
            && let [escaped, b']', ..] = &rule.as_bytes()[index + 1..]
            && b"?*[]{}".contains(escaped)
        {
            literal.push(char::from(*escaped));
            chars.next();
            chars.next();
            continue;
        }
        if matches!(ch, '*' | '?' | '{' | '[') {
            literal.truncate(folder.0);
            return Some((literal, folder.1));
        }
        if ch == '/' {
            folder = (literal.len(), index);
        }
        literal.push(ch);
    }
    Some((literal, rule.len()))
}

/// A literal part naming a root (`/`, a drive) or nothing at all: a rule
/// built on it would hide whole volumes.
fn root_literal(literal: &str) -> Option<PathBuf> {
    match literal.as_bytes() {
        [] | [b'/'] => Some(PathBuf::from("/")),
        [letter, b':'] | [letter, b':', b'/'] if letter.is_ascii_alphabetic() => Some(
            PathBuf::from(format!(r"{}:\", char::from(letter.to_ascii_uppercase()))),
        ),
        _ => None,
    }
}

/// One compiled rule, ready to compare with the folded spellings of the
/// folders a launch needs.
struct RuleView {
    /// The rule itself and, for a glob, the rule rebuilt on every other
    /// spelling of its literal part (resolved through links and aliases).
    matchers: Vec<globset::GlobSet>,
    is_glob: bool,
    /// The literal part in every spelling.
    literals: Vec<String>,
}

impl RuleView {
    fn new(rule: &str) -> Self {
        let split = literal_split(rule);
        let is_glob = split.as_ref().is_none_or(|(_, end)| *end < rule.len());
        // A matcher is built fallibly: the launch compiler already built
        // this rule, and a respelled prefix that cannot be built is skipped.
        let matcher = |pattern: &str| {
            let glob = glob(pattern).ok()?;
            globset::GlobSetBuilder::new().add(glob).build().ok()
        };
        let mut matchers: Vec<_> = matcher(rule).into_iter().collect();
        let mut literals = Vec::new();
        if let Some((literal, end)) = split.filter(|(literal, _)| !literal.is_empty()) {
            literals = path_keys(Path::new(&literal));
            if !literals.contains(&literal) {
                literals.insert(0, literal.clone());
            }
            if is_glob {
                for spelling in literals.iter().filter(|spelling| **spelling != literal) {
                    let rebuilt = format!("{}{}", globset::escape(spelling), &rule[end..]);
                    matchers.extend(matcher(&rebuilt));
                }
            }
        }
        Self {
            matchers,
            is_glob,
            literals,
        }
    }

    /// Whether the rule hides `key` (the folder itself or a folder above it).
    fn covers(&self, key: &str) -> bool {
        if self.is_glob {
            let floor = if is_drive_root(key.get(..3).unwrap_or_default()) {
                2
            } else {
                0
            };
            let mut current = key;
            loop {
                if self
                    .matchers
                    .iter()
                    .any(|matcher| matcher.is_match(current))
                {
                    return true;
                }
                match current.rfind('/') {
                    Some(slash) if slash > floor => current = &current[..slash],
                    _ => return false,
                }
            }
        }
        self.literals.iter().any(|literal| under(key, literal))
    }

    /// Whether the rule's literal part lies inside `key`.
    fn inside(&self, key: &str) -> bool {
        self.literals.iter().any(|literal| under(literal, key))
    }
}

/// One folder a launch needs, with the spellings it is compared by.
struct Protected {
    path: PathBuf,
    keys: Vec<String>,
    category: &'static str,
    category_zh: &'static str,
    /// Entries inside it are refused too.
    below: bool,
}

fn protected(
    path: PathBuf,
    category: &'static str,
    category_zh: &'static str,
    below: bool,
) -> Protected {
    Protected {
        keys: path_keys(&path),
        path,
        category,
        category_zh,
        below,
    }
}

const DATA_DIR: (&str, &str) = ("wefton data dir", "wefton 資料目錄");
const WORK_PATH: (&str, &str) = ("agent worktree or task path", "代理工作樹或任務路徑");

/// What every launch needs, in the order conflicts are named: this host's
/// system folders, then the `wefton` binary (with the folders above it),
/// the data folder (with everything inside it), the names wefton keeps in
/// it, and active agent work paths.
fn protected_folders(homes: &[String], ctx: &SafetyContext) -> Vec<Protected> {
    #[cfg(windows)]
    let mut out = windows::system_folders(homes, ctx);
    #[cfg(not(windows))]
    let mut out: Vec<Protected> = {
        let _ = homes;
        system_paths(ctx)
            .into_iter()
            .map(|path| protected(path, "required system path", "必要系統路徑", false))
            .collect()
    };
    if let Some(binary) = ctx
        .wefton_binary
        .as_ref()
        .filter(|binary| !binary.as_os_str().is_empty())
    {
        out.push(protected(
            binary.clone(),
            "wefton binary",
            "wefton 執行檔",
            false,
        ));
    }
    if !ctx.data_dir.as_os_str().is_empty() {
        out.push(protected(
            ctx.data_dir.clone(),
            DATA_DIR.0,
            DATA_DIR.1,
            true,
        ));
        for name in data_managed() {
            out.push(protected(
                ctx.data_dir.join(name),
                DATA_DIR.0,
                DATA_DIR.1,
                false,
            ));
        }
    }
    for work in ctx
        .protected_work_paths
        .iter()
        .filter(|work| !work.as_os_str().is_empty())
    {
        out.push(protected(work.clone(), WORK_PATH.0, WORK_PATH.1, false));
    }
    out
}

#[cfg(target_os = "linux")]
fn system_paths(ctx: &SafetyContext) -> Vec<PathBuf> {
    SYSTEM_ROOTS
        .iter()
        .map(PathBuf::from)
        .chain(SYSTEM_FILES.iter().map(PathBuf::from))
        .chain(ctx.extra_system_paths.iter().cloned())
        .collect()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn system_paths(ctx: &SafetyContext) -> Vec<PathBuf> {
    ctx.extra_system_paths.clone()
}

/// What wefton keeps in its data folder for launches.
fn data_managed() -> Vec<&'static str> {
    let mut names = vec![
        "wefton.db",
        "authority.json",
        "sandbox.json",
        "runtimes",
        "worktrees",
        "review-copies",
        "projects",
        "red-list.txt",
    ];
    if cfg!(windows) {
        names.extend([
            crate::win_launch_env::SPACES_DIR,
            crate::win_launch_env::CONTROL_DIR,
        ]);
    }
    names
}

/// Compile the entry with the launch compiler and refuse what a launch would
/// refuse: stored, such a line would make every launch refuse the red list.
fn compile_for_launch(
    normalized: &str,
    homes: &[String],
    ctx: &SafetyContext,
) -> Result<CompiledUserLine, WeftonError> {
    let forms = if cfg!(windows) {
        r"C:\folder, %VAR%\folder, ~\folder or **\name"
    } else {
        "an absolute path, ~/folder or **/name"
    };
    compile_user_line(normalized, homes, &ctx.data_dir).map_err(|()| {
        invalid_entry(
            "red_list_entry_invalid",
            &format!(
                "red-list entry '{normalized}' cannot be compiled into a launch rule on this host, and stored it would make every launch refuse the red list; pass {forms}"
            ),
            &format!(
                "紅名單項目 '{normalized}' 無法在此主機上編譯成啟動規則，若儲存會使每次啟動都拒絕紅名單；請提供 {forms}"
            ),
        )
    })
}

/// Check every rule the launch compiler makes of the entry (each home, the
/// data folder, XDG and `%VAR%` roots) against the folders a launch needs.
/// The data-folder copy of a `~/` entry lies inside the data folder by
/// design; it gets the data-copy check instead of the blanket refusal.
fn check_rules(
    normalized: &str,
    compiled: &CompiledUserLine,
    homes: &[String],
    ctx: &SafetyContext,
) -> Result<(), WeftonError> {
    let folders = protected_folders(homes, ctx);
    let home_entry = normalized.starts_with("~/");
    let entry_key = fold(normalized.strip_suffix("/**").unwrap_or(normalized));
    for rule in &compiled.rules {
        let copy = home_entry && compiled.in_data(rule);
        let shown = (*rule != entry_key).then_some(rule.as_str());
        let view = RuleView::new(rule);
        if let Some(root) = literal_split(rule)
            .and_then(|(literal, _)| root_literal(&literal))
            .filter(|_| view.is_glob)
        {
            return Err(launch_conflict(
                normalized,
                shown,
                "required system path",
                "必要系統路徑",
                &root,
            ));
        }
        for folder in &folders {
            let covers = folder.keys.iter().any(|key| view.covers(key));
            let inside = folder.below && !copy && folder.keys.iter().any(|key| view.inside(key));
            if covers || inside {
                return Err(launch_conflict(
                    normalized,
                    shown,
                    folder.category,
                    folder.category_zh,
                    &folder.path,
                ));
            }
        }
        if copy {
            check_data_copy(normalized, rule, compiled, ctx)?;
        }
    }
    Ok(())
}

/// A `~/` entry also hides the same name in the data folder, which a launch
/// treats as one more home. That copy must leave the data folder's content
/// alone. Its literal part (the deepest folder before any glob character)
/// must not be the data folder itself; must not be, lie in or contain a
/// name wefton keeps there or an active work path; and must not exist yet,
/// at any depth, so nothing already in the data folder is hidden.
fn check_data_copy(
    normalized: &str,
    rule: &str,
    compiled: &CompiledUserLine,
    ctx: &SafetyContext,
) -> Result<(), WeftonError> {
    let tail = rule
        .strip_prefix(compiled.data.as_str())
        .unwrap_or_default()
        .trim_start_matches('/');
    let literal = literal_split(tail).map_or_else(String::new, |(literal, _)| literal);
    let conflict = |category: (&'static str, &'static str), path: &Path| {
        launch_conflict(normalized, Some(rule), category.0, category.1, path)
    };
    if literal.is_empty() {
        return Err(conflict(DATA_DIR, &ctx.data_dir));
    }
    let target = literal
        .split('/')
        .fold(ctx.data_dir.clone(), |path, part| path.join(part));
    let first = fold(literal.split('/').next().unwrap_or_default());
    if let Some(name) = data_managed().into_iter().find(|name| fold(name) == first) {
        return Err(conflict(DATA_DIR, &ctx.data_dir.join(name)));
    }
    let target_keys = path_keys(&target);
    for work in ctx
        .protected_work_paths
        .iter()
        .filter(|work| !work.as_os_str().is_empty())
    {
        let work_keys = path_keys(work);
        let related = target_keys.iter().any(|target| {
            work_keys
                .iter()
                .any(|work| under(work, target) || under(target, work))
        });
        if related {
            return Err(conflict(WORK_PATH, work));
        }
    }
    if fs::symlink_metadata(&target).is_ok() {
        return Err(conflict(DATA_DIR, &target));
    }
    Ok(())
}

/// The folders an accepted entry hides at launch, as the launch compiler
/// spells them (a `~/` entry: every home, and the same name in the data
/// folder, which a launch treats as one more home). Empty when the entry
/// cannot be compiled.
pub fn launch_hides(normalized: &str, homes: &[String], data_dir: &Path) -> Vec<String> {
    compile_user_line(normalized, homes, data_dir)
        .map(|compiled| compiled.rules)
        .unwrap_or_default()
}

/// Refuse any user-added entry that would break a sandbox launch.
pub fn validate_launch_safety(
    raw_entry: &str,
    homes: &[String],
    ctx: &SafetyContext,
) -> Result<String, WeftonError> {
    let normalized = normalize_user_entry(raw_entry)?;
    #[cfg(windows)]
    let compiled = windows::check_entry(&normalized, homes, ctx)?;
    #[cfg(not(windows))]
    let compiled = check_entry(&normalized, homes, ctx)?;
    check_rules(&normalized, &compiled, homes, ctx)?;
    Ok(normalized)
}

/// The Unix checks that come before the launch compiler, then the compile.
#[cfg(not(windows))]
fn check_entry(
    normalized: &str,
    homes: &[String],
    ctx: &SafetyContext,
) -> Result<CompiledUserLine, WeftonError> {
    // Drive-absolute spellings are only enforceable by the Windows matcher;
    // accepting one here would write a file that refuses every later launch
    // on this Unix host, so refuse it at add time with an actionable error.
    if normalized.len() >= 3
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':'
        && normalized.as_bytes()[2] == b'/'
    {
        return Err(invalid_entry(
            "red_list_entry_invalid",
            &format!(
                "red-list entry '{normalized}' is a Windows path and cannot be enforced on this host; pass an absolute Unix path or glob"
            ),
            &format!(
                "紅名單項目 '{normalized}' 是 Windows 路徑，無法在此主機上生效；請提供 Unix 絕對路徑或萬用字元"
            ),
        ));
    }
    if normalized == "/" || normalized == "/**" {
        return Err(launch_conflict(
            normalized,
            None,
            "required system path",
            "必要系統路徑",
            Path::new("/"),
        ));
    }
    // `~/**` names every home folder itself, which the launch compiler cannot
    // express and no launch can do without.
    if normalized == "~/**" {
        let home = homes
            .first()
            .cloned()
            .or_else(|| std::env::var("HOME").ok())
            .unwrap_or_else(|| "~".to_owned());
        return Err(launch_conflict(
            normalized,
            None,
            "home folder",
            "家目錄",
            Path::new(&home),
        ));
    }
    compile_for_launch(normalized, homes, ctx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path in this host's own form: `/tmp/x` on Unix, `C:/tmp/x`
    /// on Windows (where a Unix path is refused as not enforceable).
    fn abs(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }

    fn ctx() -> SafetyContext {
        SafetyContext {
            data_dir: PathBuf::from(abs("/tmp/test-data")),
            wefton_binary: Some(PathBuf::from(abs("/tmp/test-bin/wefton"))),
            protected_work_paths: vec![PathBuf::from(abs("/tmp/test-work/active"))],
            extra_system_paths: vec![PathBuf::from(abs("/usr/bin/bwrap"))],
        }
    }

    fn reason(error: &WeftonError) -> Option<&JsonValue> {
        error.details.get("reason")
    }

    /// A drive-letter entry is stored as the Linux path of that drive's
    /// mount; needs a real mounted drive, so WSL-only.
    #[test]
    #[cfg(target_os = "linux")]
    fn drive_spelling_is_stored_as_the_linux_path() {
        let drives = crate::wsl::host_windows_drives();
        let Some(drive) = drives.iter().find(|drive| {
            drive
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic())
        }) else {
            eprintln!("SKIP drive-spelling test: no Windows drive is mounted here");
            return;
        };
        let letter = drive.file_name().and_then(|name| name.to_str()).unwrap();
        let context = ctx();
        for raw in [
            format!("{letter}:\\Some\\Path"),
            format!("{letter}:/Some/Path"),
            format!("{}:\\Some\\Path", letter.to_ascii_uppercase()),
        ] {
            let normalized = validate_launch_safety(&raw, &[], &context).expect("drive entry");
            assert_eq!(
                normalized,
                format!("{}/Some/Path", drive.display()),
                "{raw}"
            );
        }
        // An unmounted drive letter is refused naming the Linux path.
        let missing = ('c'..='z')
            .map(|letter| letter.to_string())
            .find(|letter| {
                !drives.iter().any(|drive| {
                    drive
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.eq_ignore_ascii_case(letter))
                })
            })
            .expect("an unmounted drive letter");
        let error = validate_launch_safety(&format!("{missing}:\\Some\\Path"), &[], &context)
            .expect_err("unmounted drive must be refused");
        assert!(
            error.message.contains(&format!("/mnt/{missing}/")),
            "refusal names the Linux path: {}",
            error.message
        );
    }

    #[test]
    fn rejects_empty_and_exception_spellings() {
        for raw in ["", "   ", "!/projB", "@/data/x", "$HOME/x"] {
            let error = normalize_user_entry(raw).expect_err("must refuse");
            assert_eq!(error.code, ErrorCode::InvalidInput, "{raw}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn rejects_root_and_system_paths() {
        let context = ctx();
        for raw in ["/", "/usr", "/usr/bin", "/bin/sh", "/etc/passwd", "/tmp"] {
            let error = validate_launch_safety(raw, &[], &context).expect_err("must refuse");
            assert_eq!(
                reason(&error),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{raw}"
            );
        }
    }

    #[test]
    fn rejects_binary_data_dir_and_work_paths() {
        let context = ctx();
        for (raw, conflict) in [
            ("/tmp/test-bin/wefton", "/tmp/test-bin/wefton"),
            ("/tmp/test-bin", "/tmp/test-bin"),
            ("/tmp/test-data", "/tmp/test-data"),
            ("/tmp/test-data/worktrees", "/tmp/test-data"),
            ("/tmp/test-work/active", "/tmp/test-work/active"),
        ] {
            let (raw, conflict) = (abs(raw), abs(conflict));
            let error = validate_launch_safety(&raw, &[], &context).expect_err("must refuse");
            assert_eq!(
                reason(&error),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{raw}"
            );
            assert!(error.message.contains(&conflict), "{raw}: {error:?}");
            // The reason is for scripts (in the details); the message is for people.
            assert!(!error.message.contains("red_list_"), "{raw}: {error:?}");
        }
    }

    #[test]
    fn accepts_an_unrelated_project_folder() {
        let context = ctx();
        for raw in ["/tmp/test-projB", "/tmp/test-projB/**"] {
            let raw = abs(raw);
            assert_eq!(validate_launch_safety(&raw, &[], &context).unwrap(), raw);
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn rejects_windows_drive_paths_on_unix_hosts() {
        let context = ctx();
        // Where WSL mounts the C drive the spelling translates to the
        // Linux path instead (see drive_spelling_is_stored_as_the_linux_path).
        if crate::wsl::translate_drive_path("C:/projB", &crate::wsl::host_windows_drives())
            .is_some()
        {
            let normalized = validate_launch_safety("C:/projB", &[], &context).unwrap();
            assert!(
                normalized.starts_with('/') && normalized.ends_with("/projB"),
                "{normalized}"
            );
            return;
        }
        let error = validate_launch_safety("C:/projB", &[], &context).expect_err("must refuse");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("Windows"), "{error:?}");
    }

    #[test]
    fn home_entries_expand_against_homes() {
        let context = ctx();
        let homes = [abs("/home/ada")];
        assert_eq!(
            validate_launch_safety("~/projB", &homes, &context).unwrap(),
            "~/projB"
        );
        let error =
            validate_launch_safety("~", &homes, &context).expect_err("bare ~ is not a path");
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }

    /// A data folder that exists, so the launch compiler and the data-folder
    /// listing see real paths.
    struct DataDir(PathBuf);

    impl DataDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for DataDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn home_root_entry_is_refused_as_the_home_folder() {
        let context = ctx();
        let homes = [abs("/home/ada")];
        // Stored, this line would make every launch refuse the red list: the
        // launch compiler cannot build a rule for `~` itself.
        assert!(compile_user_line("~/**", &homes, &context.data_dir).is_err());
        let error = validate_launch_safety("~/**", &homes, &context).expect_err("~/** is refused");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("red_list_launch_conflict".into())),
            "{error:?}"
        );
        assert!(error.message.contains(&homes[0]), "{error:?}");
    }

    #[test]
    #[cfg(unix)]
    fn entries_the_launch_compiler_refuses_are_refused_at_add_time() {
        // A home the rule compiler cannot turn into a glob makes `~/x`
        // uncompilable; stored, it would make every launch refuse the list.
        let context = ctx();
        let error = validate_launch_safety("~/x", &["/home/a{b".to_owned()], &context)
            .expect_err("uncompilable entry is refused");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("red_list_entry_invalid".into())),
            "{error:?}"
        );
        assert!(
            error
                .message
                .contains("cannot be compiled into a launch rule"),
            "{error:?}"
        );
    }

    #[test]
    fn entries_whose_launch_matcher_cannot_be_built_are_refused() {
        // The glob parses, so the entry's own syntax check passes, but its
        // nesting is too deep for the launch matcher to be built; stored, it
        // would make every launch refuse the red list.
        let depth = 200;
        let raw = format!(
            "{}/{}b{}",
            abs("/tmp/test-projB"),
            "{a,".repeat(depth),
            "}".repeat(depth)
        );
        assert!(raw.len() <= MAX_PATTERN_BYTES);
        let context = ctx();
        assert!(
            normalize_user_entry(&raw).is_ok(),
            "the syntax check passes"
        );
        assert!(compile_user_line(&raw, &[], &context.data_dir).is_err());
        let error = validate_launch_safety(&raw, &[], &context).expect_err("refused at add time");
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String("red_list_entry_invalid".into())),
            "{error:?}"
        );
        assert!(
            error
                .message
                .contains("cannot be compiled into a launch rule"),
            "{error:?}"
        );
        assert!(!error.message.contains("red_list_"), "{error:?}");
    }

    #[test]
    fn literal_part_of_a_rule_reads_escaped_glob_characters_as_text() {
        assert_eq!(literal_split("/a/b"), Some(("/a/b".to_owned(), 4)));
        assert_eq!(literal_split("/a/b*/c"), Some(("/a".to_owned(), 2)));
        assert_eq!(literal_split("/x*"), Some((String::new(), 0)));
        assert_eq!(literal_split("**/id_rsa"), None);
        assert_eq!(
            literal_split("c:/a[[]b[]]/c[*]/d?"),
            Some(("c:/a[b]/c*".to_owned(), 16))
        );
        assert_eq!(
            literal_split("nested/*.key"),
            Some(("nested".to_owned(), 6))
        );
        assert_eq!(root_literal(""), Some(PathBuf::from("/")));
        assert_eq!(root_literal("c:"), Some(PathBuf::from(r"C:\")));
        assert_eq!(root_literal("c:/x"), None);
    }

    #[test]
    fn home_entry_copy_in_the_data_folder_cannot_hide_wefton_files() {
        let data = DataDir::new("red-list-data-copy");
        fs::write(data.0.join("audit.log"), b"x").unwrap();
        fs::create_dir_all(data.0.join("nested")).unwrap();
        fs::write(data.0.join("nested").join("file"), b"x").unwrap();
        let context = SafetyContext {
            data_dir: data.0.clone(),
            ..ctx()
        };
        let homes = [abs("/home/ada")];
        for (raw, conflict) in [
            ("~/projects", "projects"),
            ("~/projects/p1/notes", "projects"),
            ("~/worktrees/**", "worktrees"),
            ("~/red-list.txt", "red-list.txt"),
            ("~/audit.log", "audit.log"),
            // Existing content at any depth stays visible.
            ("~/nested/file", "file"),
            ("~/nested/*.key", "nested"),
            ("~/nested", "nested"),
            // A copy whose literal part is the data folder itself.
            ("~/*", ""),
            ("~/*/file", ""),
        ] {
            let error = validate_launch_safety(raw, &homes, &context).expect_err(raw);
            assert_eq!(
                reason(&error),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{raw}: {error:?}"
            );
            assert!(
                error.message.contains("wefton data dir") && error.message.contains(conflict),
                "{raw}: {error:?}"
            );
        }
        for raw in ["~/.ssh", "~/notes/**", "~/other/file", "~/other/*.key"] {
            assert_eq!(validate_launch_safety(raw, &homes, &context).unwrap(), raw);
        }
        // `~/notes` hides the name in every home and in the data folder.
        let hides = launch_hides("~/notes", &homes, &data.0);
        let fold = |path: &str| {
            if cfg!(windows) {
                crate::red_list_rules::windows_red_path(path)
            } else {
                path.to_owned()
            }
        };
        let data_text = fs::canonicalize(&data.0).unwrap();
        let data_copy = fold(&format!("{}/notes", data_text.to_string_lossy()));
        assert!(hides.contains(&fold(&abs("/home/ada/notes"))), "{hides:?}");
        assert!(hides.contains(&data_copy), "{data_copy} in {hides:?}");
    }

    #[cfg(windows)]
    mod windows_host {
        use super::*;

        fn env(name: &str) -> String {
            std::env::var(name).unwrap_or_else(|_| panic!("{name} is set on Windows"))
        }

        fn conflict(raw: &str, homes: &[String]) -> WeftonError {
            let Err(error) = validate_launch_safety(raw, homes, &ctx()) else {
                panic!("{raw} must be refused");
            };
            assert_eq!(
                reason(&error),
                Some(&JsonValue::String("red_list_launch_conflict".into())),
                "{raw}: {error:?}"
            );
            assert!(
                error.message.contains("would break sandbox launches")
                    || error.message.contains("conflicts with"),
                "{raw}: the refusal names the conflict: {error:?}"
            );
            error
        }

        #[test]
        fn native_spellings_are_stored_in_one_spelling() {
            for (raw, stored) in [
                (r"C:\Data\projB", "C:/Data/projB"),
                ("C:/Data/projB", "C:/Data/projB"),
                (r"c:\Data\projB\", "C:/Data/projB"),
                (r"C:\Data\\projB", "C:/Data/projB"),
                (r"\\?\C:\Data\projB", "C:/Data/projB"),
                (r"C:\Data\projB\**", "C:/Data/projB/**"),
                (r"C:\Data\*.key", "C:/Data/*.key"),
                (r"~\secrets", "~/secrets"),
                (r"%USERPROFILE%\secrets\", "%USERPROFILE%/secrets"),
                ("%APPDATA%", "%APPDATA%"),
                (r"**\id_rsa*", "**/id_rsa*"),
                (r"C:\", "C:/"),
            ] {
                let normalized = normalize_user_entry(raw).unwrap_or_else(|error| {
                    panic!("{raw} must be accepted: {error:?}");
                });
                assert_eq!(normalized, stored, "{raw}");
                assert!(!normalized.contains('\\'), "{raw}");
            }
        }

        #[test]
        fn shares_devices_and_bad_variables_are_refused() {
            for raw in [
                r"\\server\share\x",
                r"\\?\UNC\server\share\x",
                r"\\.\pipe\x",
                r"\\?\C:",
                "%ProgramFiles(x86)%",
                r"%NAME%x",
                "%NAME",
                "%%",
                r"$env:USERPROFILE\x",
                "C:relative",
                "C:",
                r"C:\a\..\b",
                "relative\\x",
            ] {
                let error = normalize_user_entry(raw).expect_err(raw);
                assert_eq!(error.code, ErrorCode::InvalidInput, "{raw}");
                assert_eq!(
                    reason(&error),
                    Some(&JsonValue::String("red_list_entry_invalid".into())),
                    "{raw}: {error:?}"
                );
            }
        }

        #[test]
        fn rejects_drive_roots_and_windows_system_folders() {
            let system_root = env("SystemRoot");
            let profile = env("USERPROFILE");
            let program_files_x86 = std::env::var("ProgramFiles(x86)")
                .unwrap_or_else(|_| format!(r"{}\Program Files (x86)", &system_root[..2]));
            let homes = [profile.clone()];
            for raw in [
                r"C:\".to_owned(),
                "C:/".to_owned(),
                "c:".to_owned() + r"\**",
                r"D:\".to_owned(),
                "C:/*".to_owned(),
                r"C:\*\**".to_owned(),
                "%SystemRoot%".to_owned(),
                system_root.clone(),
                system_root.to_lowercase(),
                format!(r"{system_root}\System32"),
                r"%SystemRoot%\System32\drivers".to_owned(),
                format!(r"{system_root}\Temp\wefton-entry"),
                "%windir%/**".to_owned(),
                "%ProgramFiles%".to_owned(),
                program_files_x86,
                "%ProgramData%".to_owned(),
                "%USERPROFILE%".to_owned(),
                "%USERPROFILE%/**".to_owned(),
                profile.clone(),
                format!(r"{}\Users", &system_root[..2]),
                "~/**".to_owned(),
                "**/windows".to_owned(),
                "**/Users".to_owned(),
            ] {
                conflict(&raw, &homes);
            }
        }

        #[test]
        fn accepts_folders_inside_the_profile_and_program_folders() {
            let homes = [env("USERPROFILE")];
            for (raw, stored) in [
                (
                    r"%USERPROFILE%\.ssh".to_owned(),
                    "%USERPROFILE%/.ssh".to_owned(),
                ),
                (r"~\secrets\**".to_owned(), "~/secrets/**".to_owned()),
                (
                    format!(r"{}\wefton-vendor-keys", env("ProgramFiles")),
                    format!(r"{}\wefton-vendor-keys", env("ProgramFiles")).replace('\\', "/"),
                ),
                (
                    format!(r"{}\.aws", env("USERPROFILE")),
                    format!(r"{}\.aws", env("USERPROFILE")).replace('\\', "/"),
                ),
            ] {
                assert_eq!(
                    validate_launch_safety(&raw, &homes, &ctx()).unwrap(),
                    stored,
                    "{raw}"
                );
            }
        }

        #[test]
        fn data_dir_binary_and_work_paths_match_either_spelling() {
            let context = ctx();
            for (raw, conflict_path) in [
                (r"C:\tmp\test-bin", "C:/tmp/test-bin/wefton"),
                (r"c:\TMP\Test-Data\worktrees\a", "C:/tmp/test-data"),
                (r"\\?\C:\tmp\test-work", "C:/tmp/test-work/active"),
                (r"C:\tmp\test-data\*.db", "C:/tmp/test-data"),
            ] {
                let error = validate_launch_safety(raw, &[], &context).expect_err(raw);
                assert_eq!(
                    reason(&error),
                    Some(&JsonValue::String("red_list_launch_conflict".into())),
                    "{raw}: {error:?}"
                );
                assert!(error.message.contains(conflict_path), "{raw}: {error:?}");
            }
        }

        /// An active worktree under a folder with an 8.3 short name: an entry
        /// that reaches it through the alias, a glob over the alias or a
        /// glob that only the alias matches, is refused; and the same with
        /// the worktree recorded by its alias and the entry in long form.
        #[test]
        fn short_alias_of_an_active_worktree_is_refused() {
            let base = DataDir::new("red-list-alias");
            let long_parent = base.0.join("Long Folder Name");
            let worktree = long_parent.join("active");
            fs::create_dir_all(&worktree).unwrap();
            let Some(short_parent) = super::windows::short_forms(&long_parent)
                .into_iter()
                .find(|short| short.file_name() != long_parent.file_name())
            else {
                println!(
                    "skipped: {} has no 8.3 short name (the volume keeps none)",
                    long_parent.display()
                );
                return;
            };
            let short_name = short_parent
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let (stem, _) = short_name.split_once('~').expect("an 8.3 alias has '~'");
            let long_base = base.0.to_string_lossy().into_owned();
            let short_text = short_parent.to_string_lossy().into_owned();
            let mut entries = vec![
                format!(r"{short_text}\active"),
                format!(r"{short_text}\act*"),
                format!(r"{short_text}\*\**"),
                format!(r"{long_base}\{stem}~?\active"),
                format!(r"{long_base}\{stem}*\act*"),
            ];
            // A junction is one more alias of the same folder.
            let junction = base.0.join("jn");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&junction)
                .arg(&long_parent)
                .output()
                .is_ok_and(|output| output.status.success());
            if made {
                entries.push(format!(r"{}\act*", junction.display()));
            } else {
                println!(
                    "junction case skipped: mklink /J could not create {}",
                    junction.display()
                );
            }
            for (recorded, label) in [
                (worktree.clone(), "long"),
                (short_parent.join("active"), "short"),
            ] {
                let context = SafetyContext {
                    protected_work_paths: vec![recorded.clone()],
                    ..ctx()
                };
                for raw in &entries {
                    let error = validate_launch_safety(raw, &[], &context)
                        .expect_err(&format!("{raw} with the worktree recorded in {label} form"));
                    assert_eq!(
                        reason(&error),
                        Some(&JsonValue::String("red_list_launch_conflict".into())),
                        "{raw}: {error:?}"
                    );
                    assert!(
                        error.message.contains(&recorded.display().to_string()),
                        "{raw}: names the worktree: {error:?}"
                    );
                }
                // A sibling of the worktree stays allowed in either spelling.
                for raw in [
                    format!(r"{short_text}\other"),
                    format!(r"{long_base}\{stem}*\other"),
                ] {
                    validate_launch_safety(&raw, &[], &context)
                        .unwrap_or_else(|error| panic!("{raw} ({label}): {error:?}"));
                }
            }
        }

        #[test]
        fn unix_paths_and_unset_variables_are_refused_as_not_enforceable() {
            let context = ctx();
            for raw in ["/usr", "/tmp/test-projB", "/"] {
                let error = validate_launch_safety(raw, &[], &context).expect_err(raw);
                assert_eq!(
                    reason(&error),
                    Some(&JsonValue::String("red_list_entry_invalid".into())),
                    "{raw}: {error:?}"
                );
                assert!(error.message.contains("Unix path"), "{raw}: {error:?}");
            }
            let raw = r"%WEFTON_TEST_UNSET_VARIABLE_7F3A%\x";
            let error = validate_launch_safety(raw, &[], &context).expect_err(raw);
            assert!(error.message.contains("names no folder"), "{error:?}");
            let error = validate_launch_safety(r"~\projB", &[], &context).expect_err("no home");
            assert!(error.message.contains("names no folder"), "{error:?}");
        }
    }
}
