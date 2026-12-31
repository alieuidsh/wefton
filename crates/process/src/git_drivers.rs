//! Configuration-level neutralization for every git command wefton runs.
//!
//! Instead of judging driver commands or guessing which `.gitattributes`
//! entry applies, we read the configured driver and program-setting names
//! from every scope (system, global, repository, worktree, includes, and
//! caller `GIT_CONFIG_*` pairs; reading starts no program) and override
//! every non-allow-listed entry for this one git call through
//! `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_n` / `GIT_CONFIG_VALUE_n`:
//!
//! - `filter.<x>`: `clean = ""`, `smudge = ""`, `process = ""`,
//!   `required = "true"`, so git runs nothing and stops itself as soon as
//!   a path actually uses the filter (never storing unfiltered bytes).
//! - `merge.<x>.driver = "false"`, so a path that uses it becomes an
//!   ordinary conflict.
//! - `diff.<x>.textconv = "cat"` and `diff.<x>.command = "false"` (plus
//!   `--no-ext-diff` / `--no-textconv` on diff-showing commands).
//! - All fixed program settings (`core.hooksPath`, `core.fsmonitor`,
//!   `core.sshCommand`, `gpg.*`, editors, pager, credential helper,
//!   `uploadpack.packObjectsHook`, protocols, etc.) plus dynamic
//!   `alias.*`, `pager.*`, `submodule.*.update`, `credential.*.helper`,
//!   `gpg.*.program`, `difftool.*.cmd`, `mergetool.*.cmd`,
//!   `browser.*.cmd`, `remote.*.uploadpack`, `remote.*.receivepack`.
//!
//! The allow-list is exact and has two entries only: `git-lfs` and
//! `git-crypt` resolved outside the project and worker-writable folders.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Hard cap on any single config file read (bytes).
const MAX_CONFIG_BYTES: u64 = 256 * 1024;
/// Maximum transitive include depth.
const MAX_INCLUDE_DEPTH: usize = 8;
/// Maximum number of config files visited during one scan.
const MAX_CONFIG_FILES: usize = 64;
/// Maximum entries kept in the per-process parsed config file cache.
const MAX_CACHE_ENTRIES: usize = 128;
/// Maximum caller `GIT_CONFIG_COUNT` entries honored or preserved.
const MAX_GIT_CONFIG_COUNT: usize = 64;

/// A parsed git config entry key: `(section_lower, subsection_case_sensitive, key_lower)`.
pub(crate) type ConfigKey = (String, String, String);

/// Start of the refusal sentence, in both languages. Runners show a
/// refusal containing this prefix as the message itself, and promotion
/// matches it to hold the batch instead of failing it.
pub const DRIVER_REFUSAL_PREFIX: &str = "This project's git settings run its own program";

/// Machine reason attached to a neutralized-driver refusal.
pub const DRIVER_REFUSAL_REASON: &str = "git_driver_refused";

/// Substring identifying the one-line merge-driver conflict note.
pub const MERGE_DRIVER_CONFLICT_MARKER: &str = "was not run (merge.";

/// Whether `text` is a neutralized-driver refusal sentence.
pub fn is_driver_refusal(text: &str) -> bool {
    text.contains(DRIVER_REFUSAL_PREFIX)
}

/// One-line bilingual note appended to stderr when git reports a conflict
/// and one or more merge drivers were neutralized for this call.
pub fn merge_driver_conflict_note(drivers: &[String]) -> String {
    let names = drivers.join(", ");
    let first = drivers.first().map(String::as_str).unwrap_or("driver");
    format!(
        "Note: merge driver '{names}' was not run (merge.{first}.driver) because an agent could have changed it, so git left an ordinary conflict. / 注意：未執行合併驅動 '{names}'（merge.{first}.driver），因為代理人可能已更改它，因此 git 留下一般衝突。"
    )
}

/// File identity used to validate cached config parses.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    mtime_sec: i64,
    mtime_nsec: u32,
    #[cfg(unix)]
    ctime_sec: i64,
    #[cfg(unix)]
    ctime_nsec: u32,
}

impl FileStamp {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        let (mtime_sec, mtime_nsec) = match modified {
            Some(d) => (d.as_secs() as i64, d.subsec_nanos()),
            None => (0, 0),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                dev: meta.dev(),
                ino: meta.ino(),
                len: meta.len(),
                mtime_sec,
                mtime_nsec,
                ctime_sec: meta.ctime(),
                ctime_nsec: meta.ctime_nsec() as u32,
            }
        }
        #[cfg(not(unix))]
        {
            Self {
                len: meta.len(),
                mtime_sec,
                mtime_nsec,
            }
        }
    }
}

type ParsedFile = BTreeMap<ConfigKey, Vec<String>>;

struct CachedConfig {
    stamp: FileStamp,
    parsed: ParsedFile,
}

fn config_cache() -> &'static Mutex<HashMap<PathBuf, CachedConfig>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedConfig>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Read and parse one config file (with bounded no-follow/non-blocking open
/// on the canonicalized target, following symlinks as git does). Returns
/// `Ok(None)` when absent; `Err` when present but unreadable, non-regular,
/// oversized, or malformed.
fn load_config_file(path: &Path) -> io::Result<Option<(PathBuf, ParsedFile)>> {
    let canon = match std::fs::canonicalize(path) {
        Ok(canon) => canon,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if let Ok(meta) = std::fs::metadata(&canon) {
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "git config path is not a regular file",
            ));
        }
        let stamp = FileStamp::from_meta(&meta);
        if let Ok(guard) = config_cache().lock()
            && let Some(cached) = guard.get(&canon)
            && cached.stamp == stamp
        {
            return Ok(Some((canon, cached.parsed.clone())));
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(&canon)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "git config path is not a regular file",
        ));
    }
    let stamp = FileStamp::from_meta(&meta);
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "git config exceeds size cap",
        ));
    }
    let Some(parsed) = parse_git_config(&bytes) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "git config is malformed",
        ));
    };
    if let Ok(mut guard) = config_cache().lock() {
        if guard.len() >= MAX_CACHE_ENTRIES && !guard.contains_key(&canon) {
            guard.clear();
        }
        guard.insert(
            canon.clone(),
            CachedConfig {
                stamp,
                parsed: parsed.clone(),
            },
        );
    }
    Ok(Some((canon, parsed)))
}

/// Normalize `.` and `..` without touching the filesystem.
pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Decode a git config value (handling quotes, escapes, inline comments, and
/// trailing whitespace outside quotes) from the raw remainder after `=`.
fn parse_value(raw: &str) -> String {
    let raw = raw.trim_start();
    let mut out = String::new();
    let mut in_quotes = false;
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if !in_quotes && (ch == '#' || ch == ';') {
            break;
        }
        match ch {
            '"' => in_quotes = !in_quotes,
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('b') => out.push('\x08'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => out.push(other),
                None => {}
            },
            other => out.push(other),
        }
    }
    if raw.starts_with('"') {
        out.trim_end().to_owned()
    } else {
        out.trim().to_owned()
    }
}

/// Find the closing `]` of a section header line, ignoring `]` inside double
/// quotes (and handling `\"` / `\\` escapes inside quotes).
fn find_header_end(rest: &str) -> Option<usize> {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ']' {
            return Some(idx);
        }
    }
    None
}

/// Parse `[section]` or `[section "subsection"]` header text (without outer brackets).
fn parse_section_header(header: &str) -> Option<(String, String)> {
    let trimmed = header.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((sec, rest)) = trimmed.split_once(char::is_whitespace) {
        let sec = sec.to_ascii_lowercase();
        let rest = rest.trim();
        let sub = if let Some(inner) = rest.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = inner.chars();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => {
                        closed = true;
                        break;
                    }
                    '\\' => {
                        if let Some(esc) = chars.next() {
                            out.push(esc);
                        }
                    }
                    other => out.push(other),
                }
            }
            if !closed {
                return None;
            }
            out
        } else {
            rest.to_owned()
        };
        Some((sec, sub))
    } else if let Some((sec, sub)) = trimmed.split_once('.') {
        Some((sec.to_ascii_lowercase(), sub.to_owned()))
    } else {
        Some((trimmed.to_ascii_lowercase(), String::new()))
    }
}

/// Parse raw git config bytes into `(section_lower, subsection, key_lower) -> Vec<value>`.
/// Returns `None` if malformed (unclosed header or invalid UTF-8).
pub(crate) fn parse_git_config(bytes: &[u8]) -> Option<ParsedFile> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut map: ParsedFile = BTreeMap::new();
    let mut section: Option<(String, String)> = None;
    let mut lines = text.lines().peekable();

    while let Some(first) = lines.next() {
        let mut combined = String::from(first);
        while ends_with_unescaped_backslash(&combined) {
            combined.pop();
            if let Some(next) = lines.next() {
                combined.push_str(next);
            } else {
                break;
            }
        }
        let trimmed = combined.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            let end = find_header_end(rest)?;
            section = Some(parse_section_header(&rest[..end])?);
            let after = rest[end + 1..].trim_start();
            if !after.is_empty() && !after.starts_with('#') && !after.starts_with(';') {
                if let Some((k, v)) = parse_kv(after) {
                    if let Some((sec, sub)) = &section {
                        map.entry((sec.clone(), sub.clone(), k))
                            .or_default()
                            .push(v);
                    }
                } else {
                    return None;
                }
            }
            continue;
        }
        let Some((sec, sub)) = &section else {
            return None;
        };
        let (key, value) = parse_kv(trimmed)?;
        map.entry((sec.clone(), sub.clone(), key))
            .or_default()
            .push(value);
    }
    Some(map)
}

fn ends_with_unescaped_backslash(s: &str) -> bool {
    let mut count = 0usize;
    for b in s.bytes().rev() {
        if b == b'\\' {
            count += 1;
        } else {
            break;
        }
    }
    count % 2 == 1
}

fn parse_kv(line: &str) -> Option<(String, String)> {
    let line = line.trim_start();
    if let Some((k, v)) = line.split_once('=') {
        let key = k.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        Some((key, parse_value(v)))
    } else {
        let key = line
            .split(['#', ';'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        Some((key, "true".to_owned()))
    }
}

/// One config value tagged with whether it originated from system/global scope
/// (which the confined sandbox hides behind `GIT_CONFIG_GLOBAL=/dev/null`).
#[derive(Debug, Clone)]
pub(crate) struct ConfigValue {
    pub(crate) value: String,
    pub(crate) external_scope: bool,
}

/// Merged settings git would read across system, global, repo, worktree,
/// transitive includes, and caller `GIT_CONFIG_*` pairs.
#[derive(Debug, Default)]
pub(crate) struct MergedConfig {
    pub(crate) values: BTreeMap<ConfigKey, Vec<ConfigValue>>,
}

/// Expand leading `~/` against `home`.
fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = home
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// Seed files with scope flag (`external_scope = true` for system/global).
/// Returned high-precedence first so pushing onto a LIFO stack visits
/// system -> global -> admin.
fn seed_files(admin_dirs: &[PathBuf], env: &BTreeMap<String, String>) -> Vec<(PathBuf, bool)> {
    let mut seeds: Vec<(PathBuf, bool)> = Vec::new();
    for admin in admin_dirs {
        seeds.push((admin.join("config"), false));
        seeds.push((admin.join("config.worktree"), false));
    }
    let home = env
        .get("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    if let Some(global) = env.get("GIT_CONFIG_GLOBAL") {
        if !global.is_empty() && global != "/dev/null" {
            seeds.push((PathBuf::from(global), true));
        }
    } else if let Some(ref h) = home {
        seeds.push((h.join(".gitconfig"), true));
        if let Some(xdg) = env
            .get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            seeds.push((xdg.join("git/config"), true));
        } else {
            seeds.push((h.join(".config/git/config"), true));
        }
    }
    let no_system = env
        .get("GIT_CONFIG_NOSYSTEM")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !no_system {
        if let Some(system) = env.get("GIT_CONFIG_SYSTEM") {
            if !system.is_empty() && system != "/dev/null" {
                seeds.push((PathBuf::from(system), true));
            }
        } else {
            #[cfg(unix)]
            seeds.push((PathBuf::from("/etc/gitconfig"), true));
        }
    }
    seeds
}

/// Split a `GIT_CONFIG_KEY_n` name into `(section_lower, subsection, key_lower)`,
/// splitting on the FIRST and LAST `.` so subsections with dots, spaces, or `=`
/// are preserved exactly as git parses them.
fn parse_config_key_name(name: &str) -> Option<ConfigKey> {
    let first = name.find('.')?;
    let last = name.rfind('.')?;
    let section = name[..first].to_ascii_lowercase();
    let key = name[last + 1..].to_ascii_lowercase();
    if section.is_empty() || key.is_empty() {
        return None;
    }
    let sub = if first == last {
        String::new()
    } else {
        name[first + 1..last].to_owned()
    };
    Some((section, sub, key))
}

/// Read and merge every config file git would read (system, global, admin,
/// `config.worktree`, transitive includes, plus caller `GIT_CONFIG_*` pairs).
pub(crate) fn collect_merged_config(
    admin_dirs: &[PathBuf],
    env: &BTreeMap<String, String>,
) -> io::Result<MergedConfig> {
    let home = env
        .get("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let mut merged = MergedConfig::default();
    let mut ordered: Vec<(ParsedFile, bool)> = Vec::new();
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let mut stack: Vec<(PathBuf, usize, bool)> = seed_files(admin_dirs, env)
        .into_iter()
        .map(|(p, external)| (p, 0, external))
        .collect();

    while let Some((cfg_path, depth, external)) = stack.pop() {
        if depth > MAX_INCLUDE_DEPTH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "git config include depth exceeds bound",
            ));
        }
        if visited.len() >= MAX_CONFIG_FILES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "git config file count exceeds bound",
            ));
        }
        let canon_hint = std::fs::canonicalize(&cfg_path).unwrap_or_else(|_| lexical(&cfg_path));
        if visited.contains(&canon_hint) {
            continue;
        }
        let Some((canon, parsed)) = load_config_file(&cfg_path)? else {
            visited.insert(canon_hint);
            continue;
        };
        if !visited.insert(canon.clone()) {
            continue;
        }
        let base_dir = canon
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("/"));
        for ((sec, _sub, key), values) in &parsed {
            if (sec == "include" || sec == "includeif") && key == "path" {
                for raw in values {
                    if raw.is_empty() || raw == "/dev/null" {
                        continue;
                    }
                    let expanded = expand_tilde(raw, home.as_deref());
                    let resolved = if expanded.is_absolute() {
                        expanded
                    } else {
                        base_dir.join(expanded)
                    };
                    stack.push((resolved, depth + 1, external));
                }
            }
        }
        ordered.push((parsed, external));
    }
    for (parsed, external_scope) in ordered {
        for (key, values) in parsed {
            let entry = merged.values.entry(key).or_default();
            for value in values {
                entry.push(ConfigValue {
                    value,
                    external_scope,
                });
            }
        }
    }
    // Include caller-supplied GIT_CONFIG_* pairs so any driver named only
    // there is neutralized too (our overrides are appended after them).
    if let Some(count) = env
        .get("GIT_CONFIG_COUNT")
        .and_then(|n| n.parse::<usize>().ok())
    {
        for idx in 0..count.min(MAX_GIT_CONFIG_COUNT) {
            if let (Some(key), Some(value)) = (
                env.get(&format!("GIT_CONFIG_KEY_{idx}")),
                env.get(&format!("GIT_CONFIG_VALUE_{idx}")),
            ) && let Some(parsed_key) = parse_config_key_name(key)
            {
                merged
                    .values
                    .entry(parsed_key)
                    .or_default()
                    .push(ConfigValue {
                        value: value.clone(),
                        external_scope: true,
                    });
            }
        }
    }
    Ok(merged)
}

/// Resolve `candidate` to an absolute lexical path and keep it only if it is
/// strictly inside `worktree_root` and not inside any git admin folder.
#[cfg(target_os = "linux")]
fn inside_worktree_only(
    candidate: &Path,
    worktree_root: &Path,
    admin_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let lex = lexical(candidate);
    if !lex.is_absolute() || lex == worktree_root || !lex.starts_with(worktree_root) {
        return None;
    }
    if admin_dirs
        .iter()
        .any(|adm| lex == *adm || lex.starts_with(adm))
    {
        return None;
    }
    if let Ok(real) = std::fs::canonicalize(&lex) {
        if real == worktree_root || !real.starts_with(worktree_root) {
            return None;
        }
        if admin_dirs
            .iter()
            .any(|adm| real == *adm || real.starts_with(adm))
        {
            return None;
        }
        return Some(real);
    }
    Some(lex)
}

/// Collect `core.hooksPath`, `include.path`, and `includeIf.*.path` targets
/// that resolve strictly inside `worktree_root` (not inside any admin
/// folder), so Wall 1 can mount them read-only when present.
#[cfg(target_os = "linux")]
pub(crate) fn worktree_instruction_paths(
    worktree_root: &Path,
    admin_dirs: &[PathBuf],
    merged: &MergedConfig,
    env: &BTreeMap<String, String>,
) -> Vec<PathBuf> {
    let worktree_real =
        std::fs::canonicalize(worktree_root).unwrap_or_else(|_| lexical(worktree_root));
    let home = env
        .get("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());

    let mut found: BTreeSet<PathBuf> = BTreeSet::new();
    for ((sec, _sub, key), values) in &merged.values {
        if sec == "core" && key == "hookspath" {
            for cv in values {
                let raw = cv.value.as_str();
                if raw.is_empty() || raw == "/dev/null" {
                    continue;
                }
                let expanded = expand_tilde(raw, home.as_deref());
                let resolved = if expanded.is_absolute() {
                    expanded
                } else {
                    worktree_real.join(expanded)
                };
                if let Some(target) = inside_worktree_only(&resolved, &worktree_real, admin_dirs) {
                    found.insert(target);
                }
            }
        } else if (sec == "include" || sec == "includeif") && key == "path" {
            for cv in values {
                let raw = cv.value.as_str();
                if raw.is_empty() || raw == "/dev/null" {
                    continue;
                }
                let expanded = expand_tilde(raw, home.as_deref());
                let mut candidates = vec![worktree_real.join(&expanded)];
                for admin in admin_dirs {
                    candidates.push(admin.join(&expanded));
                }
                if expanded.is_absolute() {
                    candidates.push(expanded.clone());
                }
                for resolved in candidates {
                    if let Some(target) =
                        inside_worktree_only(&resolved, &worktree_real, admin_dirs)
                    {
                        found.insert(target);
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

// ============================================================================
// Exact 2-entry allow-list: git-lfs and git-crypt only.
// ============================================================================

/// Which allow-listed tool matched a driver setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllowedTool {
    GitLfs,
    GitCrypt,
}

impl AllowedTool {
    fn binary_name(self) -> &'static str {
        match self {
            Self::GitLfs => "git-lfs",
            Self::GitCrypt => "git-crypt",
        }
    }
}

/// An exact allow-list match: the tool and the canonical trailing arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AllowedMatch {
    tool: AllowedTool,
    args: Vec<String>,
}

/// Reject control chars, NUL, newline, and shell metacharacters.
fn has_forbidden_chars(raw: &str) -> bool {
    const BANNED: &[char] = &[
        ';', '&', '|', '<', '>', '$', '`', '(', ')', '\\', '*', '?', '[', ']', '{', '}', '~', '\'',
        '\n', '\r', '\0',
    ];
    raw.chars()
        .any(|ch| ch.is_control() || BANNED.contains(&ch))
}

fn is_valid_key_name(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key != "."
        && key != ".."
        && !key.starts_with('-')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Match an exact `git-lfs` or `git-crypt` driver command.
/// Anything else (wrappers, paths, extra flags, shell chars, quotes around
/// anything except the bare tool name) returns `None`.
fn match_allowed_command(section: &str, key: &str, raw: &str) -> Option<AllowedMatch> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_forbidden_chars(trimmed) {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    if section == "filter" {
        // Entry 1: git-lfs (or `git lfs`)
        let lfs_rest = if matches!(tokens[0], "git-lfs" | "\"git-lfs\"") {
            Some(&tokens[1..])
        } else if tokens.len() >= 2 && tokens[0] == "git" && tokens[1] == "lfs" {
            Some(&tokens[2..])
        } else {
            None
        };
        if let Some(rest) = lfs_rest {
            let ok = match key {
                "clean" => matches!(
                    rest,
                    ["clean", "--", "%f"] | ["clean", "--skip", "--", "%f"]
                ),
                "smudge" => matches!(
                    rest,
                    ["smudge", "--", "%f"] | ["smudge", "--skip", "--", "%f"]
                ),
                "process" => matches!(rest, ["filter-process"] | ["filter-process", "--skip"]),
                _ => false,
            };
            if ok {
                return Some(AllowedMatch {
                    tool: AllowedTool::GitLfs,
                    args: rest.iter().map(|s| (*s).to_owned()).collect(),
                });
            }
            return None;
        }
    }
    // Entry 2: git-crypt (filter.clean, filter.smudge, diff.textconv)
    let crypt_key_ok = (section == "filter" && matches!(key, "clean" | "smudge"))
        || (section == "diff" && key == "textconv");
    if crypt_key_ok && matches!(tokens[0], "git-crypt" | "\"git-crypt\"") {
        let expected_sub = if section == "diff" { "diff" } else { key };
        let rest = &tokens[1..];
        let valid = match rest {
            [sub] => *sub == expected_sub,
            [a, b] => {
                (*a == expected_sub && b.strip_prefix("--key-name=").is_some_and(is_valid_key_name))
                    || (*b == expected_sub
                        && a.strip_prefix("--key-name=").is_some_and(is_valid_key_name))
            }
            [a, b, c] => {
                (*a == expected_sub && matches!(*b, "--key-name" | "-k") && is_valid_key_name(c))
                    || (*c == expected_sub
                        && matches!(*a, "--key-name" | "-k")
                        && is_valid_key_name(b))
            }
            _ => false,
        };
        if valid {
            return Some(AllowedMatch {
                tool: AllowedTool::GitCrypt,
                args: rest.iter().map(|s| (*s).to_owned()).collect(),
            });
        }
    }
    None
}

/// Whether `path` lies at or below one of `roots` (all canonical).
fn below_any(path: &Path, roots: &[PathBuf]) -> bool {
    roots
        .iter()
        .any(|root| path == root || path.starts_with(root))
}

/// Whether `path` is already inside the read-only system folders bound into
/// the Linux git sandbox.
fn is_system_binary(path: &Path) -> bool {
    #[cfg(unix)]
    {
        ["/usr", "/bin", "/lib", "/lib64", "/etc/alternatives"]
            .iter()
            .any(|prefix| path.starts_with(prefix))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

/// The work paths of linked worktrees named by their `gitdir` files.
fn linked_worktree_paths(admin_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for admin in admin_dirs.iter().take(64) {
        let worktrees = admin.join("worktrees");
        let Ok(entries) = std::fs::read_dir(&worktrees) else {
            continue;
        };
        for entry in entries.flatten().take(64) {
            let gitdir = entry.path().join("gitdir");
            let Ok(text) = std::fs::read_to_string(&gitdir) else {
                continue;
            };
            let path = PathBuf::from(text.trim());
            if path.is_absolute()
                && let Ok(canon) = std::fs::canonicalize(&path)
            {
                out.push(canon);
            }
            if out.len() >= 64 {
                break;
            }
        }
    }
    out
}

/// Resolve an allow-listed binary (`git-lfs` or `git-crypt`) from the
/// caller's absolute `PATH` entries (followed by system folders on Unix).
/// Fails closed if the first hit lies inside a banned folder or is not a
/// regular executable file.
fn resolve_allowed_binary(
    tool: AllowedTool,
    banned: &[PathBuf],
    env: &BTreeMap<String, String>,
) -> Option<(PathBuf, PathBuf)> {
    let name = tool.binary_name();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut dirs: Vec<PathBuf> = env
        .get("PATH")
        .map(|path| {
            std::env::split_paths(path)
                .filter(|dir| dir.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    #[cfg(unix)]
    for sys in ["/usr/local/bin", "/usr/bin", "/bin"] {
        let path = PathBuf::from(sys);
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.symlink_metadata().is_err() {
            continue;
        }
        let canon = std::fs::canonicalize(&candidate).ok()?;
        let meta = canon.symlink_metadata().ok()?;
        if !meta.is_file() || meta.is_symlink() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        if below_any(&canon, banned) {
            return None;
        }
        return Some((candidate, canon));
    }
    None
}

/// Format an allowed canonical binary + exact args as a git filter/textconv
/// command string. Double-quotes the binary path if it contains spaces.
fn format_allowed_command(canon: &Path, args: &[String]) -> String {
    let bin = canon.to_string_lossy();
    let mut out = if bin.contains(' ') || bin.contains('\t') {
        format!("\"{}\"", bin.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        bin.into_owned()
    };
    for arg in args {
        out.push(' ');
        out.push_str(arg);
    }
    out
}

/// Metadata for a filter driver that was neutralized for this git call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NeutralizedFilter {
    pub(crate) name: String,
    pub(crate) configured_keys: Vec<String>,
}

/// All configuration overrides and metadata computed for one git call.
#[derive(Debug, Default, Clone)]
pub(crate) struct DriverNeutralization {
    pub(crate) overrides: Vec<(String, String)>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) extra_ro_binds: Vec<PathBuf>,
    pub(crate) neutralized_filters: Vec<NeutralizedFilter>,
    pub(crate) neutralized_merge_drivers: Vec<String>,
    pub(crate) has_allowed_textconv: bool,
}

/// Fixed program settings applied to EVERY git call through `GIT_CONFIG_COUNT`.
const FIXED_NEUTER_SETTINGS: &[(&str, &str)] = &[
    ("core.hooksPath", "/dev/null"),
    ("core.fsmonitor", "false"),
    ("core.sshCommand", "false"),
    ("core.askPass", "false"),
    ("core.gitProxy", ""),
    ("core.alternateRefsCommand", ""),
    ("core.pager", "cat"),
    ("core.editor", "false"),
    ("sequence.editor", "false"),
    ("core.gpgprogram", "false"),
    ("gpg.program", "false"),
    ("gpg.openpgp.program", "false"),
    ("gpg.x509.program", "false"),
    ("gpg.ssh.program", "false"),
    ("gpg.ssh.defaultKeyCommand", "false"),
    ("credential.helper", ""),
    ("diff.external", ""),
    ("uploadpack.packObjectsHook", ""),
    ("protocol.git.allow", "never"),
    ("protocol.http.allow", "never"),
    ("protocol.https.allow", "never"),
    ("protocol.ssh.allow", "never"),
    ("protocol.ext.allow", "never"),
    ("submodule.recurse", "false"),
    ("diff.submodule", "short"),
    ("status.submoduleSummary", "false"),
    ("core.longpaths", "true"),
];

/// Build the full `GIT_CONFIG_COUNT` override list for one git call.
pub(crate) fn build_neutralization(
    root: &Path,
    data: &Path,
    admins: &[PathBuf],
    merged: &MergedConfig,
    env: &BTreeMap<String, String>,
) -> DriverNeutralization {
    let mut out = DriverNeutralization::default();
    for &(key, value) in FIXED_NEUTER_SETTINGS {
        out.overrides.push((key.to_owned(), value.to_owned()));
    }
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| lexical(root));
    let mut banned = vec![root_canon];
    if !data.as_os_str().is_empty() {
        banned.push(std::fs::canonicalize(data).unwrap_or_else(|_| lexical(data)));
    }
    for admin in admins {
        banned.push(std::fs::canonicalize(admin).unwrap_or_else(|_| lexical(admin)));
        if admin.file_name().is_some_and(|name| name == ".git")
            && let Some(parent) = admin.parent()
        {
            banned.push(std::fs::canonicalize(parent).unwrap_or_else(|_| lexical(parent)));
        }
    }
    banned.extend(linked_worktree_paths(admins));

    // Group filter.<name>.{clean,smudge,process} entries.
    let mut filters: BTreeMap<&str, Vec<(&str, &Vec<ConfigValue>)>> = BTreeMap::new();
    let mut merge_drivers: BTreeSet<&str> = BTreeSet::new();
    let mut diff_textconv: BTreeMap<&str, &Vec<ConfigValue>> = BTreeMap::new();
    let mut diff_commands: BTreeSet<&str> = BTreeSet::new();
    let mut aliases: BTreeSet<&str> = BTreeSet::new();
    let mut pagers: BTreeSet<&str> = BTreeSet::new();
    let mut sub_updates: BTreeSet<&str> = BTreeSet::new();
    let mut cred_helpers: BTreeSet<&str> = BTreeSet::new();
    let mut gpg_progs: BTreeSet<&str> = BTreeSet::new();
    let mut difftools: BTreeSet<&str> = BTreeSet::new();
    let mut mergetools: BTreeSet<&str> = BTreeSet::new();
    let mut browsers: BTreeSet<&str> = BTreeSet::new();
    let mut remote_upload: BTreeSet<&str> = BTreeSet::new();
    let mut remote_receive: BTreeSet<&str> = BTreeSet::new();

    for ((sec, sub, key), values) in &merged.values {
        let has_non_empty = values.iter().any(|cv| !cv.value.trim().is_empty());
        match (sec.as_str(), key.as_str()) {
            ("filter", "clean" | "smudge" | "process") if !sub.is_empty() && has_non_empty => {
                filters
                    .entry(sub.as_str())
                    .or_default()
                    .push((key.as_str(), values));
            }
            ("merge", "driver") if !sub.is_empty() && has_non_empty => {
                merge_drivers.insert(sub.as_str());
            }
            ("diff", "textconv") if !sub.is_empty() && has_non_empty => {
                diff_textconv.insert(sub.as_str(), values);
            }
            ("diff", "command") if !sub.is_empty() && has_non_empty => {
                diff_commands.insert(sub.as_str());
            }
            ("alias", _) if sub.is_empty() && !key.is_empty() && has_non_empty => {
                aliases.insert(key.as_str());
            }
            ("pager", _) if sub.is_empty() && !key.is_empty() && has_non_empty => {
                pagers.insert(key.as_str());
            }
            ("submodule", "update")
                if !sub.is_empty() && values.iter().any(|cv| cv.value.trim().starts_with('!')) =>
            {
                sub_updates.insert(sub.as_str());
            }
            ("credential", "helper") if !sub.is_empty() && has_non_empty => {
                cred_helpers.insert(sub.as_str());
            }
            ("gpg", "program") if !sub.is_empty() && has_non_empty => {
                gpg_progs.insert(sub.as_str());
            }
            ("difftool", "cmd") if !sub.is_empty() && has_non_empty => {
                difftools.insert(sub.as_str());
            }
            ("mergetool", "cmd") if !sub.is_empty() && has_non_empty => {
                mergetools.insert(sub.as_str());
            }
            ("browser", "cmd") if !sub.is_empty() && has_non_empty => {
                browsers.insert(sub.as_str());
            }
            ("remote", "uploadpack") if !sub.is_empty() && has_non_empty => {
                remote_upload.insert(sub.as_str());
            }
            ("remote", "receivepack") if !sub.is_empty() && has_non_empty => {
                remote_receive.insert(sub.as_str());
            }
            _ => {}
        }
    }

    let mut extra_ro_seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut record_ro_bind = |candidate: PathBuf, canon: PathBuf, binds: &mut Vec<PathBuf>| {
        if !is_system_binary(&canon) {
            if extra_ro_seen.insert(canon.clone()) {
                binds.push(canon.clone());
            }
            if candidate != canon && extra_ro_seen.insert(candidate.clone()) {
                binds.push(candidate);
            }
        }
    };

    let mut resolved_cache: BTreeMap<&str, Option<(PathBuf, PathBuf)>> = BTreeMap::new();
    let mut get_binary = |tool: AllowedTool| -> Option<(PathBuf, PathBuf)> {
        resolved_cache
            .entry(tool.binary_name())
            .or_insert_with(|| resolve_allowed_binary(tool, &banned, env))
            .clone()
    };

    // 1. Filters: allow only when every non-empty configured command matches
    // the exact 2-entry allow-list AND its binary resolves outside banned dirs.
    for (name, entries) in filters {
        let mut allowed_rewrites: Vec<(String, String)> = Vec::new();
        let mut all_allowed = true;
        let mut configured_keys: Vec<String> = Vec::new();
        let mut pending_binds: Vec<(PathBuf, PathBuf)> = Vec::new();

        for (key, values) in &entries {
            configured_keys.push((*key).to_owned());
            let mut key_match: Option<(AllowedMatch, bool)> = None;
            let mut cleared_external = false;
            for cv in *values {
                if cv.value.trim().is_empty() {
                    if key_match.as_ref().is_some_and(|(_, ext)| *ext) {
                        cleared_external = true;
                    }
                    key_match = None;
                    continue;
                }
                let Some(matched) = match_allowed_command("filter", key, &cv.value) else {
                    all_allowed = false;
                    break;
                };
                cleared_external = false;
                if let Some((prev, prev_ext)) = &mut key_match {
                    // Preserve last value's args (matching git's precedence)
                    // while remembering if any value came from external scope.
                    *prev = matched;
                    *prev_ext |= cv.external_scope;
                } else {
                    key_match = Some((matched, cv.external_scope));
                }
            }
            if !all_allowed {
                break;
            }
            if let Some((matched, from_external)) = key_match {
                let Some((candidate, canon)) = get_binary(matched.tool) else {
                    all_allowed = false;
                    break;
                };
                let non_sys = !is_system_binary(&canon);
                if non_sys {
                    pending_binds.push((candidate, canon.clone()));
                }
                if non_sys || from_external || matched.tool == AllowedTool::GitLfs {
                    allowed_rewrites.push((
                        format!("filter.{name}.{key}"),
                        format_allowed_command(&canon, &matched.args),
                    ));
                }
            } else if cleared_external {
                allowed_rewrites.push((format!("filter.{name}.{key}"), String::new()));
            }
        }

        if all_allowed {
            for (cand, canon) in pending_binds {
                record_ro_bind(cand, canon, &mut out.extra_ro_binds);
            }
            out.overrides.extend(allowed_rewrites);
        } else {
            out.overrides
                .push((format!("filter.{name}.clean"), String::new()));
            out.overrides
                .push((format!("filter.{name}.smudge"), String::new()));
            out.overrides
                .push((format!("filter.{name}.process"), String::new()));
            out.overrides
                .push((format!("filter.{name}.required"), "true".to_owned()));
            out.neutralized_filters.push(NeutralizedFilter {
                name: name.to_owned(),
                configured_keys,
            });
        }
    }

    // 2. Merge drivers: always neutralized to `false` (ordinary conflict).
    for name in merge_drivers {
        out.overrides
            .push((format!("merge.{name}.driver"), "false".to_owned()));
        out.neutralized_merge_drivers.push(name.to_owned());
    }

    // 3. Diff textconv: allow only exact `git-crypt diff` outside banned dirs;
    // otherwise override to harmless `cat`.
    for (name, values) in diff_textconv {
        let mut all_allowed = true;
        let mut matched_last: Option<(AllowedMatch, bool)> = None;
        for cv in values {
            if cv.value.trim().is_empty() {
                continue;
            }
            let Some(matched) = match_allowed_command("diff", "textconv", &cv.value) else {
                all_allowed = false;
                break;
            };
            if let Some((prev, prev_ext)) = &mut matched_last {
                *prev = matched;
                *prev_ext |= cv.external_scope;
            } else {
                matched_last = Some((matched, cv.external_scope));
            }
        }
        if all_allowed
            && let Some((matched, from_external)) = matched_last
            && let Some((candidate, canon)) = get_binary(matched.tool)
        {
            out.has_allowed_textconv = true;
            let non_sys = !is_system_binary(&canon);
            if non_sys {
                record_ro_bind(candidate, canon.clone(), &mut out.extra_ro_binds);
            }
            if non_sys || from_external {
                out.overrides.push((
                    format!("diff.{name}.textconv"),
                    format_allowed_command(&canon, &matched.args),
                ));
            }
        } else {
            out.overrides
                .push((format!("diff.{name}.textconv"), "cat".to_owned()));
        }
    }

    // 4. Diff external commands: always neutralized.
    for name in diff_commands {
        out.overrides
            .push((format!("diff.{name}.command"), "false".to_owned()));
    }

    // 5. All other dynamic program settings.
    for name in aliases {
        out.overrides.push((format!("alias.{name}"), String::new()));
    }
    for cmd in pagers {
        out.overrides
            .push((format!("pager.{cmd}"), "false".to_owned()));
    }
    for name in sub_updates {
        out.overrides
            .push((format!("submodule.{name}.update"), "!false".to_owned()));
    }
    for url in cred_helpers {
        out.overrides
            .push((format!("credential.{url}.helper"), String::new()));
    }
    for fmt in gpg_progs {
        out.overrides
            .push((format!("gpg.{fmt}.program"), "false".to_owned()));
    }
    for name in difftools {
        out.overrides
            .push((format!("difftool.{name}.cmd"), "false".to_owned()));
    }
    for name in mergetools {
        out.overrides
            .push((format!("mergetool.{name}.cmd"), "false".to_owned()));
    }
    for name in browsers {
        out.overrides
            .push((format!("browser.{name}.cmd"), "false".to_owned()));
    }
    for name in remote_upload {
        out.overrides.push((
            format!("remote.{name}.uploadpack"),
            "git-upload-pack".to_owned(),
        ));
    }
    for name in remote_receive {
        out.overrides.push((
            format!("remote.{name}.receivepack"),
            "git-receive-pack".to_owned(),
        ));
    }

    out
}

/// Append `overrides` to `env` as `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_n` /
/// `GIT_CONFIG_VALUE_n` (preserving any valid existing entries `0..base`),
/// so our settings override every config file and every caller `GIT_CONFIG_*`.
pub(crate) fn apply_config_overrides(
    env: &mut BTreeMap<String, String>,
    overrides: &[(String, String)],
) {
    env.remove("GIT_CONFIG_PARAMETERS");
    let base = env
        .get("GIT_CONFIG_COUNT")
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_GIT_CONFIG_COUNT);
    for (offset, (key, value)) in overrides.iter().enumerate() {
        let idx = base + offset;
        env.insert(format!("GIT_CONFIG_KEY_{idx}"), key.clone());
        env.insert(format!("GIT_CONFIG_VALUE_{idx}"), value.clone());
    }
    env.insert(
        "GIT_CONFIG_COUNT".to_owned(),
        (base + overrides.len()).to_string(),
    );
}

// ============================================================================
// Post-failure refusal & merge-driver conflict note helpers.
// ============================================================================

/// Strip leading internal flags (`-C <dir>`, `-c <kv>`, `--git-dir`,
/// `--work-tree`, `--no-pager`, `--no-replace-objects`) so the refusal's
/// `Do this step yourself: git ...` command is clean and directly runnable.
pub(crate) fn user_display_args(args: &[OsString]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut in_leading = true;
    while i < args.len() {
        let word = args[i].to_string_lossy();
        if in_leading {
            if matches!(word.as_ref(), "-C" | "-c" | "--git-dir" | "--work-tree") {
                i += 2;
                continue;
            }
            if word == "--no-pager"
                || word == "--no-replace-objects"
                || word.starts_with("--git-dir=")
                || word.starts_with("--work-tree=")
            {
                i += 1;
                continue;
            }
            if !word.starts_with('-') {
                in_leading = false;
            }
        }
        out.push(word.into_owned());
        i += 1;
    }
    out
}

/// Shell-quote one word for the refusal's exact command.
fn shell_quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b))
    {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Parse one git filter failure line:
/// - `fatal: <path>: clean filter '<name>' failed`
/// - `fatal: <path>: smudge filter <name> failed`
///
/// Accepts quoted or unquoted `<name>` for both clean and smudge.
fn parse_filter_failure_line(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.trim().strip_prefix("fatal: ")?;
    for (marker, kind) in [(": clean filter ", "clean"), (": smudge filter ", "smudge")] {
        if let Some(pos) = rest.rfind(marker) {
            let path = &rest[..pos];
            let tail = rest[pos + marker.len()..].strip_suffix(" failed")?;
            let name = tail
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .unwrap_or(tail);
            if !path.is_empty() && !name.is_empty() {
                return Some((path, kind, name));
            }
        }
    }
    None
}

/// Inspect git's stderr after a non-zero exit. When git stopped because of a
/// filter we neutralized, return the bilingual refusal naming the driver,
/// the path, and the exact git command the person can run themselves.
pub(crate) fn detect_neutralized_filter_stop(
    stderr: &[u8],
    neutralized: &[NeutralizedFilter],
    display_args: &[String],
) -> Option<String> {
    if neutralized.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(stderr);
    for line in text.lines() {
        let Some((path, kind, name)) = parse_filter_failure_line(line) else {
            continue;
        };
        let Some(entry) = neutralized.iter().find(|f| f.name == name) else {
            continue;
        };
        let chosen_key = if entry.configured_keys.iter().any(|k| k == kind) {
            kind
        } else if entry.configured_keys.iter().any(|k| k == "process") {
            "process"
        } else {
            kind
        };
        let setting = format!("filter.{name}.{chosen_key}");
        let sub = display_args
            .iter()
            .find(|w| !w.starts_with('-'))
            .map(String::as_str)
            .unwrap_or("");
        let (during_en, during_zh) = if sub == "merge" {
            ("a merge".to_owned(), "合併".to_owned())
        } else if sub.is_empty() {
            ("this step".to_owned(), "此步驟".to_owned())
        } else {
            (format!("git {sub}"), format!("git {sub}"))
        };
        let mut command = String::from("git");
        for arg in display_args {
            command.push(' ');
            command.push_str(&shell_quote(arg));
        }
        return Some(format!(
            "{DRIVER_REFUSAL_PREFIX} during {during_en}: {setting} (path: {path}). wefton does not run it, because an agent could have changed it. Do this step yourself: {command} / 此專案的 git 設定會在{during_zh}期間執行自己的程式：{setting}（路徑：{path}）。wefton 不會執行它，因為代理人可能已更改它。請親自執行此步驟：{command}"
        ));
    }
    None
}

/// Append a one-line bilingual explanation to `stderr` when git stops with an
/// ordinary conflict and one or more merge drivers were neutralized for this call.
/// Never touches `stdout` (which carries NUL-delimited records for `merge-tree`).
pub(crate) fn maybe_append_merge_driver_note(
    stderr: &mut Vec<u8>,
    stdout: &[u8],
    exit_code: i32,
    neutralized_merge_drivers: &[String],
    display_args: &[String],
) {
    if exit_code != 1 || neutralized_merge_drivers.is_empty() {
        return;
    }
    let sub = display_args
        .iter()
        .find(|w| !w.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("");
    if !matches!(sub, "merge" | "merge-tree" | "cherry-pick" | "rebase") {
        return;
    }
    let has_conflict = String::from_utf8_lossy(stderr).contains("CONFLICT")
        || String::from_utf8_lossy(stdout).contains("CONFLICT");
    if !has_conflict {
        return;
    }
    if !stderr.is_empty() && !stderr.ends_with(b"\n") {
        stderr.push(b'\n');
    }
    stderr.extend_from_slice(merge_driver_conflict_note(neutralized_merge_drivers).as_bytes());
    stderr.push(b'\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_config_handles_dots_spaces_equals_in_subsection() {
        let bytes = br#"[filter "a.b c=d"]
	clean = sh -c "echo hi"
	smudge = "git-crypt" smudge --key-name=my_key
[merge "m.1=2"]
	driver = ./merge.sh %O %A %B
"#;
        let parsed = parse_git_config(bytes).expect("parse config");
        assert_eq!(
            parsed
                .get(&(
                    "filter".to_owned(),
                    "a.b c=d".to_owned(),
                    "clean".to_owned()
                ))
                .unwrap(),
            &vec!["sh -c echo hi".to_owned()]
        );
        assert_eq!(
            parsed
                .get(&(
                    "filter".to_owned(),
                    "a.b c=d".to_owned(),
                    "smudge".to_owned()
                ))
                .unwrap(),
            &vec!["git-crypt smudge --key-name=my_key".to_owned()]
        );
        assert_eq!(
            parsed
                .get(&("merge".to_owned(), "m.1=2".to_owned(), "driver".to_owned()))
                .unwrap(),
            &vec!["./merge.sh %O %A %B".to_owned()]
        );
        assert!(parse_git_config(b"[oops\nkey = 1\n").is_none());
    }

    #[test]
    fn parse_config_handles_bracket_inside_quoted_subsection() {
        let bytes = b"[filter \"a]b=c\"]\n\tclean = cat\n";
        let parsed = parse_git_config(bytes).expect("parse config");
        assert_eq!(
            parsed
                .get(&("filter".to_owned(), "a]b=c".to_owned(), "clean".to_owned()))
                .unwrap(),
            &vec!["cat".to_owned()]
        );
    }

    #[test]
    fn parse_value_trims_leading_whitespace_before_quotes() {
        assert_eq!(parse_value(" \"git-crypt\" clean "), "git-crypt clean");
        assert_eq!(
            parse_value("  git-lfs clean -- %f  "),
            "git-lfs clean -- %f"
        );
    }

    #[test]
    fn parse_config_key_name_preserves_special_subsections() {
        assert_eq!(
            parse_config_key_name("filter.a.b c=d.clean"),
            Some((
                "filter".to_owned(),
                "a.b c=d".to_owned(),
                "clean".to_owned()
            ))
        );
        assert_eq!(
            parse_config_key_name("core.fsmonitor"),
            Some(("core".to_owned(), String::new(), "fsmonitor".to_owned()))
        );
        assert_eq!(parse_config_key_name("nodot"), None);
    }

    #[test]
    fn allow_list_accepts_only_exact_lfs_and_crypt_forms() {
        for (sec, key, cmd) in [
            ("filter", "clean", "git-lfs clean -- %f"),
            ("filter", "clean", "git-lfs clean --skip -- %f"),
            ("filter", "smudge", "git-lfs smudge -- %f"),
            ("filter", "smudge", "git-lfs smudge --skip -- %f"),
            ("filter", "process", "git-lfs filter-process"),
            ("filter", "process", "git-lfs filter-process --skip"),
            ("filter", "clean", "git lfs clean -- %f"),
            ("filter", "smudge", "git lfs smudge --skip -- %f"),
            ("filter", "process", "git lfs filter-process"),
            ("filter", "clean", "git-crypt clean"),
            ("filter", "smudge", "git-crypt smudge"),
            ("diff", "textconv", "git-crypt diff"),
            ("filter", "clean", "\"git-crypt\" clean"),
            ("filter", "smudge", "git-crypt smudge --key-name=my.key_1-a"),
            ("filter", "clean", "git-crypt clean --key-name mykey"),
            ("filter", "smudge", "git-crypt smudge -k mykey"),
            ("diff", "textconv", "git-crypt diff --key-name=prod"),
        ] {
            assert!(
                match_allowed_command(sec, key, cmd).is_some(),
                "should allow ({sec}, {key}): {cmd}"
            );
        }
        for (sec, key, cmd) in [
            ("filter", "clean", "/usr/bin/git-lfs clean -- %f"),
            ("filter", "clean", "./git-lfs clean -- %f"),
            ("filter", "clean", "nice git-lfs clean -- %f"),
            ("filter", "clean", "timeout 30 make -s t"),
            ("filter", "clean", "nohup make -s t"),
            ("filter", "clean", "setsid -w make -s t"),
            ("filter", "clean", "stdbuf -o0 make -s t"),
            ("filter", "clean", "git-lfs clean -- %f; touch /tmp/x"),
            ("filter", "clean", "git-lfs clean --extra -- %f"),
            ("filter", "smudge", "git-lfs clean -- %f"),
            ("filter", "process", "git-lfs clean -- %f"),
            ("filter", "clean", "git-crypt clean --key-name=../bad"),
            ("filter", "clean", "git-crypt clean --key-name=-bad"),
            ("filter", "clean", "sh tools/x.sh"),
            ("filter", "clean", "/usr/bin/tr a-z A-Z"),
            ("filter", "clean", "/bin/cat"),
            ("diff", "textconv", "git-lfs clean -- %f"),
            ("diff", "textconv", "sh tools/t.sh"),
            ("filter", "clean", "git-crypt diff"),
        ] {
            assert!(
                match_allowed_command(sec, key, cmd).is_none(),
                "should reject ({sec}, {key}): {cmd}"
            );
        }
    }

    #[test]
    fn detect_filter_stop_parses_clean_and_smudge() {
        let neutralized = vec![
            NeutralizedFilter {
                name: "a.b=c".to_owned(),
                configured_keys: vec!["clean".to_owned(), "smudge".to_owned()],
            },
            NeutralizedFilter {
                name: "proc".to_owned(),
                configured_keys: vec!["process".to_owned()],
            },
        ];
        let args = vec![
            "merge".to_owned(),
            "--ff-only".to_owned(),
            "side".to_owned(),
        ];
        let msg = detect_neutralized_filter_stop(
            b"fatal: z.dat: clean filter 'a.b=c' failed\n",
            &neutralized,
            &args,
        )
        .expect("detect clean");
        assert!(is_driver_refusal(&msg));
        assert!(msg.contains("filter.a.b=c.clean"), "{msg}");
        assert!(msg.contains("z.dat"), "{msg}");
        assert!(msg.contains("git merge --ff-only side"), "{msg}");

        let msg = detect_neutralized_filter_stop(
            b"fatal: dir/f.bin: smudge filter a.b=c failed\n",
            &neutralized,
            &args,
        )
        .expect("detect smudge");
        assert!(msg.contains("filter.a.b=c.smudge"), "{msg}");
        assert!(msg.contains("dir/f.bin"), "{msg}");

        let msg = detect_neutralized_filter_stop(
            b"fatal: p.bin: clean filter 'proc' failed\n",
            &neutralized,
            &args,
        )
        .expect("detect process-only");
        assert!(msg.contains("filter.proc.process"), "{msg}");
    }

    #[test]
    fn merge_driver_note_only_on_conflict_stderr() {
        let drivers = vec!["ours".to_owned()];
        let mut stderr =
            b"Auto-merging a.txt\nCONFLICT (content): Merge conflict in a.txt\n".to_vec();
        maybe_append_merge_driver_note(
            &mut stderr,
            b"",
            1,
            &drivers,
            &["merge".to_owned(), "side".to_owned()],
        );
        let text = String::from_utf8_lossy(&stderr);
        assert!(text.contains(MERGE_DRIVER_CONFLICT_MARKER), "{text}");
        assert!(text.contains("merge.ours.driver"), "{text}");

        // Not appended on clean exit 0.
        let mut stderr0 = Vec::new();
        maybe_append_merge_driver_note(
            &mut stderr0,
            b"",
            0,
            &drivers,
            &["merge".to_owned(), "side".to_owned()],
        );
        assert!(stderr0.is_empty());
    }

    #[test]
    fn external_filter_process_cleared_by_repo_empty_override() {
        let mut merged = MergedConfig::default();
        merged.values.insert(
            ("filter".to_owned(), "lfs".to_owned(), "process".to_owned()),
            vec![
                ConfigValue {
                    value: "git-lfs filter-process".to_owned(),
                    external_scope: true,
                },
                ConfigValue {
                    value: String::new(),
                    external_scope: false,
                },
            ],
        );
        let neut = build_neutralization(
            Path::new("/tmp/does-not-exist-repo"),
            Path::new(""),
            &[],
            &merged,
            &BTreeMap::new(),
        );
        assert!(
            neut.neutralized_filters.is_empty(),
            "repo empty override of external filter.lfs.process must stay allowed: {:?}",
            neut.neutralized_filters
        );
        assert!(
            neut.overrides
                .iter()
                .any(|(k, v)| k == "filter.lfs.process" && v.is_empty()),
            "must emit filter.lfs.process=\"\": {:?}",
            neut.overrides
        );
    }
}
