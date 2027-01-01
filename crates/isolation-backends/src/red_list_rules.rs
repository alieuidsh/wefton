//! Shared sandbox host red-list rule compiler, expansion, extension parser, and matcher.
//!
//! Used directly by both the Linux bubblewrap sandbox (`host_red_list.rs`) and the code indexer
//! (`wefton-code-index::exclusions`) so both enforce the exact same catalogue, `red-list.txt`
//! dialect (bare patterns + `!` exceptions), `$VAR`/`%VAR%`/XDG expansion, Unicode NFC matching,
//! ancestor semantics, and fail-closed validation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use unicode_normalization::UnicodeNormalization;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const CATALOGUE: &str = include_str!("host_red_list.txt");
pub const MAX_EXTENSION_BYTES: usize = 64 * 1024;
pub const MAX_EXTENSION_LINES: usize = 256;

/// The content look's size, head length and header test, shared with the
/// project walk: one matcher for every scan.
pub use wefton_contracts::project_autorun::{
    PRIVATE_KEY_CONTENT_HEAD_BYTES, PRIVATE_KEY_CONTENT_MAX_BYTES, private_key_header,
};
pub(crate) const GLOB_CHARS: [char; 3] = ['*', '?', '{'];

/// The refusal for a red list that cannot be read. The message is one line for people, English
/// then Traditional Chinese, on every platform; the reason id is only in `details`.
pub(crate) fn refused(reason: &str, line: Option<usize>) -> WeftonError {
    let mut details = BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]);
    let message = if let Some(line) = line {
        details.insert(
            "line".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                line as u64,
            )),
        );
        format!("red-list.txt line {line} is invalid. / red-list.txt 第 {line} 行無效。")
    } else {
        "the red list could not be loaded. / 無法載入隔離路徑清單。".to_string()
    };
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details,
    }
}

pub(crate) fn valid_path(text: &str) -> bool {
    text.starts_with('/')
        && !text.starts_with("//")
        && !text.contains(char::is_control)
        && !text.split('/').any(|part| part == "." || part == "..")
}

pub(crate) fn env_path(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathStyle {
    Unix,
    Windows,
}

/// Common spelling for Windows red-list rules and candidates, including exact
/// paths supplied by the indexer. Never resolve a Git path on the filesystem.
pub fn windows_red_path(text: &str) -> String {
    let folded = text.replace('\\', "/").to_lowercase();
    let mut path = if let Some(unc) = folded.strip_prefix("//?/unc/") {
        format!("//{unc}")
    } else if let Some(drive) = folded.strip_prefix("//?/") {
        drive.to_owned()
    } else {
        folded
    };
    // Preserve the UNC introducer, collapse redundant separators elsewhere.
    let mut previous_slash = false;
    let mut at_start = true;
    path.retain(|ch| {
        let keep = ch != '/' || !previous_slash;
        previous_slash = ch == '/' && !at_start;
        at_start = false;
        keep
    });
    if path.is_ascii() {
        path
    } else {
        path.nfc().collect()
    }
}

impl PathStyle {
    const NATIVE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };

    fn valid(self, path: &str) -> bool {
        if self == Self::Windows {
            if let Some(unc) = path.strip_prefix("//") {
                let Some((server, share)) = unc.split_once('/') else {
                    return false;
                };
                return !server.is_empty()
                    && !share.is_empty()
                    && !share.starts_with('/')
                    && valid_path(&path[1..]);
            }
            if let [letter, b':', b'/', ..] = path.as_bytes()
                && letter.is_ascii_alphabetic()
            {
                return valid_path(&path[2..]);
            }
        }
        valid_path(path)
    }

    fn is_root(self, path: &str) -> bool {
        path == "/" || (self == Self::Windows && matches!(path.as_bytes(), [_, b':', b'/']))
    }

    // Windows substitutions are literal. In particular a Windows directory named
    // "[work]" must not turn into a single-character glob.
    fn literal(self, text: &str) -> Option<String> {
        match self {
            Self::Unix => valid_path(text).then(|| text.to_owned()),
            Self::Windows => {
                let path = windows_red_path(text);
                self.valid(&path).then(|| globset::escape(&path))
            }
        }
    }
}

struct RuleInputs<'a> {
    style: PathStyle,
    homes: &'a [&'a str],
    data: &'a str,
    env_lookup: &'a dyn Fn(&str) -> Option<String>,
    /// Host Windows-drive mounts (empty off WSL): Unix rules under one are
    /// folded to lowercase, matching how DrvFs looks names up.
    drives: &'a [PathBuf],
}

fn expand_with_env(pattern: &str, inputs: &RuleInputs<'_>) -> Result<Vec<String>, ()> {
    let RuleInputs {
        style,
        homes,
        data,
        env_lookup,
        ..
    } = *inputs;
    if let Some(suffix) = pattern.strip_prefix("~/") {
        let mut paths: Vec<_> = homes
            .iter()
            .filter(|home| !style.is_root(home) || !suffix.contains(GLOB_CHARS))
            .map(|home| format!("{}/{suffix}", home.trim_end_matches('/')))
            .collect();
        for (default, variable) in [
            (".config/", "XDG_CONFIG_HOME"),
            (".local/share/", "XDG_DATA_HOME"),
            (".local/state/", "XDG_STATE_HOME"),
        ] {
            if let Some(relative) = suffix.strip_prefix(default)
                && let Some(root) = env_lookup(variable)
                    .and_then(|root| style.literal(&root))
                    .filter(|root| !style.is_root(root))
            {
                paths.push(format!("{}/{relative}", root.trim_end_matches('/')));
            }
        }
        return Ok(paths);
    }
    if let Some(suffix) = pattern.strip_prefix("@data/") {
        return Ok(vec![format!("{}/{suffix}", data.trim_end_matches('/'))]);
    }
    if let Some(name) = pattern
        .strip_prefix('$')
        .or_else(|| pattern.strip_prefix('%'))
    {
        let (name, suffix) = if pattern.starts_with('%') {
            name.split_once('%').ok_or(())?
        } else {
            let boundary = name
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(name.len());
            name.split_at(boundary)
        };
        if name.is_empty()
            || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || !(suffix.is_empty() || suffix.starts_with('/'))
        {
            return Err(());
        }
        let Some(value) = env_lookup(name) else {
            return Ok(Vec::new());
        };
        let value = if name == "KRB5CCNAME" {
            value
                .strip_prefix("FILE:")
                .or_else(|| value.strip_prefix("DIR:"))
                .unwrap_or(&value)
        } else {
            &value
        };
        let items: Vec<_> = if name == "KUBECONFIG" {
            let separator = if style == PathStyle::Windows {
                ';'
            } else {
                ':'
            };
            value.split(separator).collect()
        } else {
            vec![value]
        };
        return Ok(items
            .into_iter()
            .filter_map(|path| style.literal(path))
            .filter(|path| !style.is_root(path))
            .map(|path| format!("{}{suffix}", path.trim_end_matches('/')))
            .collect());
    }
    if pattern.starts_with('/') || pattern.starts_with("**/") {
        return Ok(vec![pattern.to_owned()]);
    }
    // Drive-absolute entries (`C:/...`) are only enforceable by the Windows
    // matcher, which lowercases and validates them below. Other styles
    // refuse them here so a Windows-only spelling cannot silently (or loudly)
    // break launches on a Unix host.
    if style == PathStyle::Windows
        && let [letter, b':', b'/', ..] = pattern.as_bytes()
        && letter.is_ascii_alphabetic()
    {
        return Ok(vec![pattern.to_owned()]);
    }
    if pattern.contains('/') || pattern.starts_with(['~', '@']) {
        return Err(());
    }
    Ok(vec![format!("**/{pattern}")])
}

pub(crate) struct Rules {
    pub(crate) core: GlobSetBuilder,
    pub(crate) broad: GlobSetBuilder,
    pub(crate) exceptions: GlobSetBuilder,
    /// User-added red entries (`red-list.txt` non-`!` lines). They deny exactly
    /// like built-in core rules, but a user exception for the same path does
    /// not lift them: the user red entry wins instead of failing closed.
    pub(crate) user_core: GlobSetBuilder,
    /// Every folded pattern of every set above, for the scan's rule
    /// router: a path no rule names skips the four-way classification. A
    /// set compiled apart (one user exception line) folds in afterwards.
    /// Linux only: only the host scan routes.
    #[cfg(target_os = "linux")]
    pub(crate) any_patterns: Vec<String>,
    pub(crate) roots: BTreeSet<PathBuf>,
    /// How deep below each glob root a rule can match (`None`: a `**` rule, any depth).
    pub(crate) root_depths: BTreeMap<PathBuf, Option<usize>>,
    pub(crate) direct: BTreeSet<PathBuf>,
    pub(crate) expanded_entries: BTreeSet<String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            core: GlobSetBuilder::new(),
            broad: GlobSetBuilder::new(),
            exceptions: GlobSetBuilder::new(),
            user_core: GlobSetBuilder::new(),
            #[cfg(target_os = "linux")]
            any_patterns: Vec::new(),
            roots: BTreeSet::new(),
            root_depths: BTreeMap::new(),
            direct: BTreeSet::new(),
            expanded_entries: BTreeSet::new(),
        }
    }
}

impl Rules {
    #[cfg(target_os = "linux")]
    pub(crate) fn add(
        &mut self,
        kind: &str,
        pattern: &str,
        homes: &[&str],
        data: &str,
        drives: &[PathBuf],
    ) -> Result<(), ()> {
        self.add_with_env(
            kind,
            pattern,
            &RuleInputs {
                style: PathStyle::Unix,
                homes,
                data,
                env_lookup: &env_path,
                drives,
            },
        )
    }

    fn add_with_env(
        &mut self,
        kind: &str,
        pattern: &str,
        inputs: &RuleInputs<'_>,
    ) -> Result<(), ()> {
        if pattern.is_empty()
            || pattern.contains(['\\', '[', ']', '／', '＼'])
            || pattern.contains(char::is_control)
            || pattern.split('/').any(|part| part == "." || part == "..")
        {
            return Err(());
        }
        let pattern = pattern.strip_suffix("/**").unwrap_or(pattern);
        glob(pattern)?;
        for path in expand_with_env(pattern, inputs)? {
            // Fold only after parsing variable names and expanding their values.
            let path = if inputs.style == PathStyle::Windows {
                path.to_lowercase()
            } else {
                crate::wsl::fold_drive_text(&path, inputs.drives).into_owned()
            };
            let anywhere = path.starts_with("**/");
            if !anywhere && (!inputs.style.valid(&path) || inputs.style.is_root(&path)) {
                return Err(());
            }
            // "U" is a user-added red entry: it denies exactly like a built-in
            // force-core ("F") rule and is additionally recorded in
            // `user_core`, so a user exception for the same path loses to it
            // instead of failing the launch closed. The policy fingerprint
            // keeps the "F" tag: the matcher treats both identically.
            match kind {
                "D" | "F" => {
                    self.core.add(glob(&path)?);
                }
                "U" => {
                    self.core.add(glob(&path)?);
                    self.user_core.add(glob(&path)?);
                }
                "B" => {
                    self.broad.add(glob(&path)?);
                }
                "E" => {
                    self.exceptions.add(glob(&path)?);
                }
                _ => return Err(()),
            }
            // The same pattern for the scan's rule router, once.
            #[cfg(target_os = "linux")]
            self.any_patterns.push(path.clone());
            let normalized: String = path.nfc().collect();
            let tag = if kind == "U" { "F" } else { kind };
            self.expanded_entries.insert(format!("{tag}:{normalized}"));
            if kind == "E" || anywhere {
                continue;
            }
            if let Some(index) = path.find(GLOB_CHARS) {
                let prefix = path[..index].rsplit_once('/').ok_or(())?.0;
                if prefix.is_empty() {
                    return Err(());
                }
                let below = &path[prefix.len() + 1..];
                let depth = (!below.contains("**")).then(|| below.split('/').count());
                self.root_depths
                    .entry(PathBuf::from(prefix))
                    .and_modify(|known| {
                        *known = match (*known, depth) {
                            (Some(a), Some(b)) => Some(a.max(b)),
                            _ => None,
                        }
                    })
                    .or_insert(depth);
                self.roots.insert(PathBuf::from(prefix));
            } else {
                self.direct.insert(PathBuf::from(path));
            }
        }
        Ok(())
    }

    /// Fold another set's router patterns into this one's: user exceptions
    /// compile apart (one set per line, for the per-line verdict) but route
    /// here too, so the pre-filter never skips their verdict.
    #[cfg(target_os = "linux")]
    pub(crate) fn absorb_any(&mut self, other: &Rules) {
        self.any_patterns.extend(other.any_patterns.iter().cloned());
    }
}

/// Undo `globset::escape` on a Windows literal (`[*]` -> `*`). `None` if an unescaped glob
/// character is left, which a literal path never has.
fn unescape_literal(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '[' => {
                let inner = chars.next()?;
                (chars.next()? == ']').then_some(())?;
                out.push(inner);
            }
            '*' | '?' | '{' | '}' | ']' => return None,
            other => out.push(other),
        }
    }
    Some(out)
}

/// The data folder as a launch spells it: resolved through links, with
/// forward slashes (the rule dialect's separator on every host).
fn launch_data_text(data_dir: &Path) -> String {
    data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}

/// The folded data folder and the homes `~/` expands against at launch: the
/// given homes plus the data folder, which stands in as one more home so the
/// same credential names are hidden inside it too (`docs/roles.md`, host
/// masks "plus the same classes under the data dir").
fn launch_homes(style: PathStyle, homes: &[String], data: &str) -> (String, Vec<String>) {
    let data = style
        .literal(data)
        .filter(|path| !style.is_root(path))
        .unwrap_or_else(|| "/var/lib/wefton".to_owned());
    let mut out: Vec<_> = homes
        .iter()
        .filter_map(|home| style.literal(home))
        .collect();
    out.push(data.clone());
    (data, out)
}

/// One user-added `red-list.txt` line compiled exactly as a launch on this
/// host compiles it.
pub(crate) struct CompiledUserLine {
    /// The folded data folder the line was compiled against.
    pub(crate) data: String,
    /// Every folded path or glob the line hides at launch.
    pub(crate) rules: Vec<String>,
}

impl CompiledUserLine {
    /// Whether `rule` lies in the data folder (where `~/` also lands).
    pub(crate) fn in_data(&self, rule: &str) -> bool {
        rule == self.data
            || rule
                .strip_prefix(self.data.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Compile one user-added line with the launch compiler: this host's rule
/// style, the launch homes (the data folder included), `%VAR%`/`$VAR`
/// and XDG lookups in the environment, and the glob set build. `Err(())`
/// when a launch would refuse the line, which would refuse every launch.
pub(crate) fn compile_user_line(
    line: &str,
    homes: &[String],
    data_dir: &Path,
) -> Result<CompiledUserLine, ()> {
    let style = PathStyle::NATIVE;
    let (data, homes) = launch_homes(style, homes, &launch_data_text(data_dir));
    let home_refs: Vec<_> = homes.iter().map(String::as_str).collect();
    let drives = crate::wsl::host_windows_drives();
    let inputs = RuleInputs {
        style,
        homes: &home_refs,
        data: &data,
        env_lookup: &env_path,
        drives: &drives,
    };
    let mut rules = Rules::default();
    rules.add_with_env("U", line, &inputs)?;
    rules.core.build().map_err(|_| ())?;
    let data = if style == PathStyle::Windows {
        data.to_lowercase()
    } else {
        data
    };
    Ok(CompiledUserLine {
        data: data.nfc().collect(),
        rules: rules
            .expanded_entries
            .into_iter()
            .filter_map(|entry| entry.strip_prefix("F:").map(str::to_owned))
            .collect(),
    })
}

pub(crate) fn glob(pattern: &str) -> Result<globset::Glob, ()> {
    let normalized: String = pattern.nfc().collect();
    GlobBuilder::new(&normalized)
        .literal_separator(true)
        .build()
        .map_err(|_| ())
}

pub(crate) fn extension(data: &Path) -> Result<String, WeftonError> {
    let unavailable = |_| refused("red_list_extension_unreadable", None);
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(data.join("red-list.txt")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(unavailable(error)),
    };
    if !file.metadata().map_err(unavailable)?.is_file() {
        return Err(refused("red_list_extension_unreadable", None));
    }
    let mut bytes = Vec::new();
    file.take((MAX_EXTENSION_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() > MAX_EXTENSION_BYTES {
        return Err(refused("red_list_extension_too_large", None));
    }
    String::from_utf8(bytes).map_err(|error| {
        let line = bytes_line(error.as_bytes(), error.utf8_error().valid_up_to());
        refused("red_list_extension_invalid", Some(line))
    })
}

fn bytes_line(bytes: &[u8], offset: usize) -> usize {
    bytes[..offset]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
        + 1
}

/// Classification of a single path against the compiled sandbox red list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedListMatch {
    Allowed,
    /// Matched a core (`D`/`F`/SSH key/user `red-list.txt`) rule.
    CoreDenied,
    /// Matched a broad (`B`) rule (not exempted by built-in `E` or user `!` exception).
    BroadDenied,
}

/// Compiled sandbox red-list matcher shared with `wefton-code-index`.
pub struct CompiledRedList {
    style: PathStyle,
    core: GlobSet,
    broad: GlobSet,
    exceptions: GlobSet,
    /// User-added red entries, a subset of `core`. A user exception for a path
    /// matched only here loses: the user red entry wins instead of refusing
    /// the launch with `red_list_core_exception`.
    user_core: GlobSet,
    user_exceptions: Vec<(usize, bool, GlobSet)>,
    expanded_entries: Vec<String>,
    shape_entries: Vec<String>,
    direct: Vec<PathBuf>,
    walk_roots: Vec<(PathBuf, Option<usize>)>,
    /// Host Windows-drive mounts at compile time: candidates under one are
    /// folded before matching, like the rules.
    drives: Vec<PathBuf>,
}

// One entry per querying thread. Always reread the extension and re-expand
// every catalogue input. Only reuse the compiled matchers when all expansions
// are byte-identical and no user extension is active.
type Builtins = (Vec<Vec<String>>, Arc<CompiledRedList>);
thread_local! {
    static BUILTINS: std::cell::RefCell<Option<Builtins>> = const {std::cell::RefCell::new(None)};
}

impl CompiledRedList {
    /// Compile the built-in `HOST_RED_LIST_CATALOGUE` plus optional `<data_dir>/red-list.txt`
    /// using the exact sandbox rule dialect, expansion, and fail-closed validation.
    pub fn compile(
        homes: &[String],
        data_dir: Option<&Path>,
        env_overrides: Option<&BTreeMap<String, String>>,
    ) -> Result<Arc<Self>, WeftonError> {
        Self::compile_inner(homes, data_dir, env_overrides, true)
    }

    /// Compile the built-in catalogue alone, without `<data_dir>/red-list.txt`.
    pub fn compile_catalogue(
        homes: &[String],
        data_dir: Option<&Path>,
        env_overrides: Option<&BTreeMap<String, String>>,
    ) -> Result<Arc<Self>, WeftonError> {
        Self::compile_inner(homes, data_dir, env_overrides, false)
    }

    fn compile_inner(
        homes: &[String],
        data_dir: Option<&Path>,
        env_overrides: Option<&BTreeMap<String, String>>,
        load_ext: bool,
    ) -> Result<Arc<Self>, WeftonError> {
        let env_lookup = |key: &str| -> Option<String> {
            if let Some(map) = env_overrides
                && let Some(v) = map.get(key)
            {
                return Some(v.clone());
            }
            env_path(key)
        };
        let resolved_data = match data_dir {
            Some(dir) => dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()),
            None => PathBuf::from("/var/lib/wefton"),
        };
        let data_norm = match data_dir {
            Some(dir) => launch_data_text(dir),
            None => resolved_data.to_string_lossy().replace('\\', "/"),
        };
        let ext_text = if load_ext {
            data_dir
                .map(|_| extension(&resolved_data))
                .transpose()?
                .unwrap_or_default()
        } else {
            String::new()
        };
        let drives = crate::wsl::host_windows_drives();
        Self::compile_rules(
            PathStyle::NATIVE,
            homes,
            &data_norm,
            &ext_text,
            &env_lookup,
            &drives,
        )
    }

    fn compile_rules(
        style: PathStyle,
        homes: &[String],
        data: &str,
        ext_text: &str,
        env_lookup: &dyn Fn(&str) -> Option<String>,
        drives: &[PathBuf],
    ) -> Result<Arc<Self>, WeftonError> {
        let (data, homes) = launch_homes(style, homes, data);
        let home_refs: Vec<_> = homes.iter().map(String::as_str).collect();
        let catalogue = CATALOGUE
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .map(|line| line.split_once(' ').expect("catalogue row"));
        // Snapshot environment lookups so the cache key and compilation
        // always use the same values, even with explicit test overrides.
        let vars = std::cell::RefCell::new(BTreeMap::new());
        let lookup = |key: &str| {
            vars.borrow_mut()
                .entry(key.to_owned())
                .or_insert_with(|| env_lookup(key))
                .clone()
        };
        let inputs = RuleInputs {
            style,
            homes: &home_refs,
            data: &data,
            env_lookup: &lookup,
            drives,
        };
        let cache_key = if ext_text.is_empty() {
            let mut expanded = Vec::new();
            for (_, pattern) in catalogue.clone() {
                let pattern = pattern.strip_suffix("/**").unwrap_or(pattern);
                expanded.push(
                    expand_with_env(pattern, &inputs)
                        .map_err(|()| refused("red_list_builtin_invalid", None))?,
                );
            }
            // Folded rules depend on the drive mounts too.
            expanded.push(
                drives
                    .iter()
                    .map(|drive| drive.display().to_string())
                    .collect(),
            );
            if let Some(hit) = BUILTINS.with_borrow(|slot| {
                slot.as_ref()
                    .filter(|(key, compiled)| compiled.style == style && *key == expanded)
                    .map(|(_, compiled)| compiled.clone())
            }) {
                return Ok(hit);
            }
            Some(expanded)
        } else {
            None
        };
        let mut rules = Rules::default();
        for (kind, pattern) in catalogue {
            rules
                .add_with_env(kind, pattern, &inputs)
                .map_err(|()| refused("red_list_builtin_invalid", None))?;
        }
        let mut user_exceptions = Vec::new();
        for (index, line) in ext_text.lines().enumerate() {
            if index >= MAX_EXTENSION_LINES {
                return Err(refused("red_list_extension_too_large", Some(index + 1)));
            }
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let invalid = |_| refused("red_list_extension_invalid", Some(index + 1));
            if line.len() > 1024 || line.starts_with('@') {
                return Err(invalid(()));
            }
            if let Some(exception) = line.strip_prefix('!') {
                let mut rule = Rules::default();
                rule.add_with_env("E", exception, &inputs)
                    .map_err(invalid)?;
                let broad_rule = CATALOGUE
                    .lines()
                    .any(|row| row.strip_prefix("B ") == Some(exception));
                for entry in rule.expanded_entries {
                    rules
                        .expanded_entries
                        .insert(format!("UE:{broad_rule}:{entry}"));
                }
                user_exceptions.push((
                    index + 1,
                    broad_rule,
                    rule.exceptions.build().map_err(|_| invalid(()))?,
                ));
            } else {
                rules.add_with_env("U", line, &inputs).map_err(invalid)?;
            }
        }

        let build = |builder: GlobSetBuilder| {
            builder
                .build()
                .map_err(|_| refused("red_list_glob_limit", None))
        };
        let plain = |path: &Path| match style {
            PathStyle::Unix => Some(path.to_path_buf()),
            PathStyle::Windows => unescape_literal(&path.to_string_lossy()).map(PathBuf::from),
        };
        let direct = rules.direct.iter().filter_map(|path| plain(path)).collect();
        let walk_roots = rules
            .root_depths
            .iter()
            .filter_map(|(root, depth)| plain(root).map(|root| (root, *depth)))
            .collect();
        // Location-independent twin of the expanded entries for
        // fingerprinting: the folded data folder reads `@data`, so moving
        // the data dir keeps the same policy shape. Anything that fails to
        // normalize (exact-root matches, non-NFC paths) stays absolute and
        // hence location-sensitive (fail-closed).
        let needle = format!("{data}/");
        let shape_entries: Vec<String> = rules
            .expanded_entries
            .iter()
            .map(|entry| entry.replace(&needle, "@data/"))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let compiled = Arc::new(Self {
            style,
            core: build(rules.core)?,
            broad: build(rules.broad)?,
            exceptions: build(rules.exceptions)?,
            user_core: build(rules.user_core)?,
            user_exceptions,
            expanded_entries: rules.expanded_entries.into_iter().collect(),
            shape_entries,
            direct,
            walk_roots,
            drives: drives.to_vec(),
        });
        if let Some(key) = cache_key {
            BUILTINS.set(Some((key, compiled.clone())));
        }
        Ok(compiled)
    }

    /// Return the fully expanded, NFC-normalized, sorted list of all built-in and user red-list
    /// rules (including home, XDG, `@data`, and `$VAR` expansions). Fingerprinting uses
    /// [`Self::policy_shape_entries`]; these absolute entries stay for matching and debugging.
    pub fn expanded_policy_entries(&self) -> &[String] {
        &self.expanded_entries
    }

    /// Location-independent twin of [`Self::expanded_policy_entries`]:
    /// entries under the folded data folder read `@data/…` instead of the
    /// absolute path, so a data-dir move keeps the same policy shape.
    /// Diagnostics only: the index fingerprint hashes the absolute
    /// entries, because matching depends on the location and a move must
    /// force a full rebuild.
    pub fn policy_shape_entries(&self) -> &[String] {
        &self.shape_entries
    }

    /// Exact paths named by built-in and user rules (no glob), as plain paths. A launch checks
    /// these directly, even inside folders it does not walk.
    pub fn direct_paths(&self) -> &[PathBuf] {
        &self.direct
    }

    /// The literal folder in front of each glob rule, with how many levels below it the rule
    /// can match (`None`: any depth). Rules that match anywhere (`**/name`) have no root.
    pub fn walk_roots(&self) -> &[(PathBuf, Option<usize>)] {
        &self.walk_roots
    }

    /// Whether a built-in `E` or user `!` exception names this path.
    pub fn is_excepted(&self, path: &Path) -> Result<bool, WeftonError> {
        let text = path.to_string_lossy();
        let folded = crate::wsl::fold_drive_text(&text, &self.drives);
        let normalized: std::borrow::Cow<'_, str> = if folded.is_ascii() {
            folded
        } else {
            std::borrow::Cow::Owned(folded.nfc().collect())
        };
        if self.exceptions.is_match(normalized.as_ref()) {
            return Ok(true);
        }
        for (_, _, patterns) in &self.user_exceptions {
            if patterns.is_match(normalized.as_ref()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Classify one path on its own (its ancestors are the caller's business).
    pub fn classify_path(&self, path: &Path) -> Result<RedListMatch, WeftonError> {
        if self.style == PathStyle::Windows {
            self.classify_single(Path::new(&windows_red_path(&path.to_string_lossy())))
        } else {
            self.classify_single(path)
        }
    }

    fn classify_single(&self, path: &Path) -> Result<RedListMatch, WeftonError> {
        let text = path.to_string_lossy();
        let folded = crate::wsl::fold_drive_text(&text, &self.drives);
        let normalized: std::borrow::Cow<'_, str> = if folded.is_ascii() {
            folded
        } else {
            std::borrow::Cow::Owned(folded.nfc().collect())
        };
        let private_ssh_name = Path::new(normalized.as_ref())
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                !name.ends_with(".pub")
                    && ["id_rsa", "id_ed25519", "id_ecdsa"]
                        .iter()
                        .any(|prefix| name.starts_with(prefix))
            });
        // Built-in core matches fail closed against user exceptions. A match
        // from a user-added red entry only (`user_core` without a built-in
        // core match) wins over the exception instead: the path stays red.
        let user_match = self.user_core.is_match(normalized.as_ref());
        let builtin_core =
            private_ssh_name || (self.core.is_match(normalized.as_ref()) && !user_match);
        let core = builtin_core || user_match;
        let mut excepted = self.exceptions.is_match(normalized.as_ref());
        for (line, broad_rule, patterns) in &self.user_exceptions {
            if patterns.is_match(normalized.as_ref()) {
                if builtin_core && !broad_rule {
                    return Err(refused("red_list_core_exception", Some(*line)));
                }
                excepted = true;
            }
        }
        if core {
            return Ok(RedListMatch::CoreDenied);
        }
        if excepted || !self.broad.is_match(normalized.as_ref()) {
            return Ok(RedListMatch::Allowed);
        }
        Ok(RedListMatch::BroadDenied)
    }

    /// One public check for other crates: compile the built-in catalogue plus
    /// `<data_dir>/red-list.txt` and report whether `path` (or an ancestor
    /// above the filesystem root) is red-listed, with the match reason.
    /// Fail-closed: an unreadable or invalid extension refuses with an error.
    pub fn is_red_listed(
        &self,
        path: &Path,
        scope_root: Option<&Path>,
    ) -> Result<(bool, RedListMatch), WeftonError> {
        let verdict = self.classify_with_ancestors(path, scope_root)?;
        Ok((verdict != RedListMatch::Allowed, verdict))
    }

    /// Whether `ancestor` and the scope root name the same folder: on a
    /// Windows drive the two spellings may differ in letter case alone.
    /// Off the drives the fold is the identity, so this agrees with the
    /// exact compare; Windows paths are normalized before the walk.
    fn same_scope_spelling(&self, ancestor: &Path, root: &Path) -> bool {
        if self.style != PathStyle::Unix {
            return false;
        }
        let (Some(left), Some(right)) = (ancestor.to_str(), root.to_str()) else {
            return false;
        };
        crate::wsl::fold_drive_text(left.trim_end_matches('/'), &self.drives)
            == crate::wsl::fold_drive_text(right.trim_end_matches('/'), &self.drives)
    }

    /// Check `path` and every ancestor strictly inside `scope_root` (mirroring sandbox ancestor
    /// denial while exempting the granted repository/worktree root itself from `@data/worktrees`).
    pub fn classify_with_ancestors(
        &self,
        path: &Path,
        scope_root: Option<&Path>,
    ) -> Result<RedListMatch, WeftonError> {
        // Normalize before walking, so verbatim and ordinary spellings stop
        // at the same scope root and both separators delimit ancestors.
        let normalized_path;
        let normalized_root;
        let (path, scope_root) = if self.style == PathStyle::Windows {
            normalized_path = PathBuf::from(windows_red_path(&path.to_string_lossy()));
            normalized_root =
                scope_root.map(|root| PathBuf::from(windows_red_path(&root.to_string_lossy())));
            (normalized_path.as_path(), normalized_root.as_deref())
        } else {
            (path, scope_root)
        };
        let mut worst = RedListMatch::Allowed;
        for ancestor in path.ancestors() {
            if let Some(root) = scope_root
                && (ancestor == root || self.same_scope_spelling(ancestor, root))
            {
                break;
            }
            if ancestor == Path::new("/") || ancestor.as_os_str().is_empty() {
                break;
            }
            match self.classify_single(ancestor)? {
                RedListMatch::CoreDenied => return Ok(RedListMatch::CoreDenied),
                RedListMatch::BroadDenied => worst = RedListMatch::BroadDenied,
                RedListMatch::Allowed => {}
            }
        }
        Ok(worst)
    }
}

/// One public check for other crates: compile the built-in catalogue plus
/// `<data_dir>/red-list.txt` and report whether `path` (or an ancestor above
/// the filesystem root) is red-listed, with the match reason. Fail-closed: an
/// unreadable or invalid extension refuses with an error instead of allowing.
pub fn is_red_listed(
    data_dir: &Path,
    homes: &[String],
    path: &Path,
) -> Result<(bool, RedListMatch), WeftonError> {
    let compiled = CompiledRedList::compile(homes, Some(data_dir), None)?;
    compiled.is_red_listed(path, None)
}

#[cfg(test)]
mod tests;
