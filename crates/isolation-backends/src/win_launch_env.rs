//! Windows restricted-token launch environment (WIN-RESTRICTED-TOKEN-SPEC 2.5 and 3.5).
//!
//! One function derives every folder of an agent space from `<data>\spaces\<agent>`; the
//! environment block is built from an allowlist and never inherited; PATH is computed at setup
//! and stored in `control\launch-env.json`; the working directory is a plain drive-letter path;
//! and the launch preflight checks every ancestor of the work folder under the agent token
//! (through an [`AccessProbe`]) before any process exists.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

/// Folder under the data directory that holds one space per agent.
pub const SPACES_DIR: &str = "spaces";
/// Owner + SYSTEM only folder under the data directory (spec 4.1).
pub const CONTROL_DIR: &str = "control";
/// Setup-time launch environment record inside [`CONTROL_DIR`].
pub const LAUNCH_ENV_FILE: &str = "launch-env.json";
const LAUNCH_ENV_FORMAT: &str = "wefton-launch-env/1";
const LAUNCH_ENV_MAX_BYTES: u64 = 64 * 1024;
const MAX_PATH_ENTRIES: usize = 256;
const MAX_ANCESTORS: usize = 64;
const MAX_AGENT_ID_LEN: usize = 64;

/// Variables passed through from the host when present (spec 2.5, proven set).
pub const PASS_THROUGH: [&str; 16] = [
    "SystemRoot",
    "windir",
    "SystemDrive",
    "ComSpec",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "USERNAME",
    "USERDOMAIN",
    "USERPROFILE",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
    "PSModulePath",
];

/// The folders of one agent space, derived once by [`SpaceLayout::derive`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceLayout {
    /// The data directory the space lives under; creation never leaves it through a link.
    pub data: PathBuf,
    pub root: PathBuf,
    pub work: PathBuf,
    pub home: PathBuf,
    pub tmp: PathBuf,
    pub appdata_local: PathBuf,
    pub appdata_roaming: PathBuf,
    pub out: PathBuf,
}

impl SpaceLayout {
    /// The only place the space folder names are written down.
    pub fn derive(data_dir: &Path, agent_id: &str) -> Result<Self, WeftonError> {
        check_agent_id(agent_id)?;
        let data = plain_path(data_dir);
        if !is_absolute_windows(&data.to_string_lossy()) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "data_dir_not_absolute",
                (
                    "the data directory must be an absolute path",
                    "資料目錄必須是絕對路徑",
                ),
                None,
            ));
        }
        let root = data.join(SPACES_DIR).join(agent_id);
        let appdata = root.join("appdata");
        Ok(Self {
            work: root.join("work"),
            home: root.join("home"),
            tmp: root.join("tmp"),
            appdata_local: appdata.join("Local"),
            appdata_roaming: appdata.join("Roaming"),
            out: root.join("out"),
            root,
            data,
        })
    }

    /// Every folder of the space, in creation order.
    pub fn folders(&self) -> [&Path; 6] {
        [
            &self.work,
            &self.home,
            &self.tmp,
            &self.appdata_local,
            &self.appdata_roaming,
            &self.out,
        ]
    }

    /// Creates the space and all of its folders (agent creation). Idempotent. Every component
    /// under the data directory is checked without following links, created one level at a time
    /// and re-checked; a link (symlink, junction, any reparse point) or a non-directory is refused
    /// with `space_folder_not_plain` before anything is created beneath it.
    pub fn create_all(&self) -> Result<(), WeftonError> {
        for folder in self.folders() {
            let relative = folder
                .strip_prefix(&self.data)
                .map_err(|_| not_plain(folder))?;
            ensure_tree(&self.data, relative, true)?;
        }
        for folder in self.folders() {
            let relative = folder
                .strip_prefix(&self.data)
                .map_err(|_| not_plain(folder))?;
            ensure_tree(&self.data, relative, false)?;
        }
        Ok(())
    }

    /// The launch working directory: `<space>\work` as a plain drive-letter path (no `\\?\`).
    pub fn launch_cwd(&self) -> PathBuf {
        plain_path(&self.work)
    }
}

fn not_plain(path: &Path) -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "space_folder_not_plain",
        (
            "a folder under the data directory is a link or not a plain directory",
            "資料目錄下的資料夾是連結或不是一般資料夾",
        ),
        Some(path),
    )
}

/// True for a symlink, a junction or any other reparse point; never follows it.
fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Checks (no follow) that `path` is a real directory; with `create`, makes a missing one with a
/// single-level `create_dir` and checks it again.
fn real_dir(path: &Path, create: bool) -> Result<(), WeftonError> {
    let check = |meta: std::fs::Metadata| {
        if is_link(&meta) || !meta.is_dir() {
            Err(not_plain(path))
        } else {
            Ok(())
        }
    };
    match std::fs::symlink_metadata(path) {
        Ok(meta) => check(meta),
        Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::create_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_refusal(&error, path)),
            }
            check(std::fs::symlink_metadata(path).map_err(|error| io_refusal(&error, path))?)
        }
        Err(error) => Err(io_refusal(&error, path)),
    }
}

/// Walks `base` then each component of `relative` (root first), refusing at the first link before
/// descending; with `create`, missing levels are made one at a time. `base` itself must exist.
fn ensure_tree(base: &Path, relative: &Path, create: bool) -> Result<(), WeftonError> {
    real_dir(base, false)?;
    let mut current = base.to_path_buf();
    for part in relative.components() {
        match part {
            std::path::Component::Normal(name) => current.push(name),
            _ => return Err(not_plain(&current)),
        }
        real_dir(&current, create)?;
    }
    Ok(())
}

fn check_agent_id(agent_id: &str) -> Result<(), WeftonError> {
    let valid = !agent_id.is_empty()
        && agent_id.len() <= MAX_AGENT_ID_LEN
        && agent_id != "."
        && agent_id != ".."
        && !agent_id.ends_with('.')
        && agent_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if valid {
        Ok(())
    } else {
        Err(refusal(
            ErrorCode::InvalidInput,
            "agent_id_invalid",
            (
                "the agent id must be 1-64 ASCII letters, digits, '_', '-' or '.'",
                "代理 ID 必須是 1 到 64 個 ASCII 英數字、'_'、'-' 或 '.'",
            ),
            None,
        ))
    }
}

/// Removes a `\\?\` or `\\?\UNC\` prefix so the path is a plain drive-letter (or UNC) path.
pub fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path.to_path_buf(),
    }
}

/// How the runtime sees its home (spec 2.5; `redirected` only after the runtime's canary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeMode {
    Real,
    Redirected,
}

/// An `env` login locator (spec 2.6): the variable the vendor CLI documents for its home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginLocator {
    pub variable: String,
    pub folder: PathBuf,
}

/// Everything the launch environment is built from.
pub struct LaunchEnvInputs<'a> {
    pub layout: &'a SpaceLayout,
    pub launch_env: &'a LaunchEnvRecord,
    pub runtime_bin: Option<&'a Path>,
    pub host_env: &'a [(String, String)],
    pub policy_allowlist: &'a [String],
    pub secret_ref_names: &'a [String],
    pub login: Option<&'a LoginLocator>,
    pub home: HomeMode,
}

/// The planned environment, PATH and working directory of one launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEnvPlan {
    pub env: Vec<(String, String)>,
    pub path: String,
    pub cwd: PathBuf,
}

/// Builds the launch environment without touching the host environment of this process.
pub fn prepare_launch_env(inputs: &LaunchEnvInputs<'_>) -> Result<LaunchEnvPlan, WeftonError> {
    let layout = inputs.layout;
    let path = inputs.launch_env.compose_path(inputs.runtime_bin)?;
    let text = |path: &Path| plain_path(path).to_string_lossy().into_owned();
    let mut env: BTreeMap<String, (String, String)> = BTreeMap::new();
    let set = |name: &str, value: String, env: &mut BTreeMap<String, (String, String)>| {
        env.insert(name.to_ascii_uppercase(), (name.to_owned(), value));
    };
    set("PATH", path.clone(), &mut env);
    set("TEMP", text(&layout.tmp), &mut env);
    set("TMP", text(&layout.tmp), &mut env);
    set("APPDATA", text(&layout.appdata_roaming), &mut env);
    set("LOCALAPPDATA", text(&layout.appdata_local), &mut env);
    set("HOME", text(&layout.home), &mut env);
    if inputs.home == HomeMode::Redirected {
        let home = text(&layout.home);
        let (drive, rest) = split_drive(&home);
        set("USERPROFILE", home.clone(), &mut env);
        set("HOMEDRIVE", drive, &mut env);
        set("HOMEPATH", rest, &mut env);
    }
    if let Some(login) = inputs.login {
        check_env_name(&login.variable)?;
        if env.contains_key(&login.variable.to_ascii_uppercase())
            || is_pass_through(&login.variable)
        {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "login_locator_conflict",
                (
                    "the login locator variable collides with a launch variable",
                    "登入位置變數與啟動變數衝突",
                ),
                None,
            ));
        }
        set(&login.variable, text(&login.folder), &mut env);
    }
    for name in PASS_THROUGH {
        let key = name.to_ascii_uppercase();
        if env.contains_key(&key) {
            continue;
        }
        if let Some((_, value)) = inputs
            .host_env
            .iter()
            .find(|(seen, _)| seen.eq_ignore_ascii_case(name))
        {
            set(name, value.clone(), &mut env);
        }
    }
    let host: BTreeMap<String, String> = inputs.host_env.iter().cloned().collect();
    let admitted =
        crate::win_mxc_plan::filter_env(&host, inputs.policy_allowlist, inputs.secret_ref_names);
    for (name, value) in admitted {
        let key = name.to_ascii_uppercase();
        if !env.contains_key(&key) && check_env_name(&name).is_ok() {
            set(&name, value, &mut env);
        }
    }
    let mut block = Vec::with_capacity(env.len());
    for (_, (name, value)) in env {
        if value.chars().any(|c| c == '\0' || c.is_control()) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "env_value_invalid",
                (
                    "an environment value holds a NUL or control character",
                    "環境變數值含有 NUL 或控制字元",
                ),
                None,
            )
            .with_detail("variable", &name));
        }
        block.push((name, value));
    }
    Ok(LaunchEnvPlan {
        env: block,
        path,
        cwd: layout.launch_cwd(),
    })
}

fn is_pass_through(name: &str) -> bool {
    PASS_THROUGH
        .iter()
        .any(|seen| seen.eq_ignore_ascii_case(name))
}

fn check_env_name(name: &str) -> Result<(), WeftonError> {
    let valid = !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'(' | b')'));
    if valid {
        Ok(())
    } else {
        Err(refusal(
            ErrorCode::InvalidInput,
            "env_name_invalid",
            (
                "an environment variable name is not allowed",
                "不允許的環境變數名稱",
            ),
            None,
        ))
    }
}

fn split_drive(path: &str) -> (String, String) {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let rest = &path[2..];
        (
            path[..2].to_owned(),
            if rest.is_empty() {
                "\\".into()
            } else {
                rest.into()
            },
        )
    } else {
        (String::new(), path.to_owned())
    }
}

/// The setup-time PATH record stored in `control\launch-env.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEnvRecord {
    /// `Git\cmd` directory, or `None` when setup found no `git.exe` (`git_missing`).
    pub git_cmd_dir: Option<String>,
    /// `System32`, `Windows`, `System32\WindowsPowerShell\v1.0`.
    pub system: Vec<String>,
    /// Machine and user entries that exist, are not red-listed and are agent-readable.
    pub extra: Vec<String>,
    /// Entries left out, each with its reason code.
    pub dropped: Vec<(String, String)>,
}

/// What setup reads to compute the record.
pub struct PathSources<'a> {
    pub system_root: &'a Path,
    pub machine_path: &'a [String],
    pub user_path: &'a [String],
    pub git_override: Option<&'a Path>,
    pub program_files: &'a [PathBuf],
}

/// Why a PATH entry is left out. `red_listed` is an input predicate until the red list exists.
pub trait PathAdmission {
    fn is_dir(&self, path: &Path) -> bool;
    fn is_file(&self, path: &Path) -> bool;
    fn red_listed(&self, path: &Path) -> bool;
    fn agent_readable(&self, path: &Path) -> bool;
}

/// Resolves `git.exe` to its `cmd` directory only (`usr\bin` is never used). PATH entries are
/// Windows path strings; they are handled with `\` separators on every host.
pub fn resolve_git_cmd_dir(
    sources: &PathSources<'_>,
    admission: &dyn PathAdmission,
) -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    candidates.extend(
        sources
            .git_override
            .and_then(|dir| clean_entry(&dir.to_string_lossy())),
    );
    candidates.extend(
        sources
            .machine_path
            .iter()
            .chain(sources.user_path)
            .filter_map(|entry| clean_entry(entry)),
    );
    candidates.extend(
        sources
            .program_files
            .iter()
            .filter_map(|dir| clean_entry(&dir.to_string_lossy()))
            .map(|dir| win_join(&win_join(&dir, "Git"), "cmd")),
    );
    let has_git = |dir: &str| admission.is_file(Path::new(&win_join(dir, "git.exe")));
    candidates
        .into_iter()
        .take(MAX_PATH_ENTRIES)
        .find_map(|dir| {
            if !has_git(&dir) {
                return None;
            }
            if win_file_name(&dir).eq_ignore_ascii_case("cmd") {
                return Some(dir);
            }
            let parent = win_parent(&dir)?;
            [Some(parent), win_parent(parent)]
                .into_iter()
                .flatten()
                .map(|root| win_join(root, "cmd"))
                .find(|cmd| has_git(cmd))
        })
}

const SEP: char = '\\';

fn clean_entry(entry: &str) -> Option<String> {
    let trimmed = entry.trim().trim_matches('"');
    let plain = plain_path(Path::new(trimmed))
        .to_string_lossy()
        .into_owned();
    let mut text = plain.trim_end_matches([SEP, '/']).to_owned();
    if text.len() == 2 && text.ends_with(':') {
        text.push(SEP);
    }
    let usable = !text.is_empty() && is_absolute_windows(&text) && !text.contains(['\0', ';']);
    usable.then_some(text)
}

fn is_absolute_windows(text: &str) -> bool {
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    (drive && (bytes.len() == 2 || bytes[2] == b'\\'))
        || text.starts_with(r"\\")
        || Path::new(text).is_absolute()
}

fn win_join(base: &str, leaf: &str) -> String {
    format!("{}{SEP}{leaf}", base.trim_end_matches(SEP))
}

fn win_parent(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches(SEP);
    let cut = trimmed.rfind(SEP)?;
    let parent = &trimmed[..cut];
    (!parent.is_empty() && !parent.ends_with(':')).then_some(parent)
}

fn win_file_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(SEP);
    trimmed.rsplit(SEP).next().unwrap_or(trimmed)
}

fn same_entry(a: &str, b: &str) -> bool {
    a.trim_end_matches([SEP, '/'])
        .eq_ignore_ascii_case(b.trim_end_matches([SEP, '/']))
}

/// Computes the setup-time PATH record (spec 2.5): git `cmd`, the three system folders, then the
/// machine and user entries that exist, are not red-listed and are agent-readable.
pub fn compute_launch_env(
    sources: &PathSources<'_>,
    admission: &dyn PathAdmission,
) -> LaunchEnvRecord {
    let git_text = resolve_git_cmd_dir(sources, admission);
    let root = clean_entry(&sources.system_root.to_string_lossy()).unwrap_or_default();
    let system32 = win_join(&root, "System32");
    let system: Vec<String> = vec![
        system32.clone(),
        root.clone(),
        win_join(&win_join(&system32, "WindowsPowerShell"), "v1.0"),
    ];
    let git_root = git_text.as_deref().and_then(win_parent).map(str::to_owned);
    let mut extra: Vec<String> = Vec::new();
    let mut dropped: Vec<(String, String)> = Vec::new();
    let mut skip = |entry: &str, reason: &str| dropped.push((entry.to_owned(), reason.to_owned()));
    for entry in sources
        .machine_path
        .iter()
        .chain(sources.user_path)
        .take(MAX_PATH_ENTRIES)
    {
        let Some(text) = clean_entry(entry) else {
            if !entry.trim().is_empty() {
                skip(entry, "not_absolute");
            }
            continue;
        };
        let seen = system
            .iter()
            .chain(git_text.iter())
            .chain(extra.iter())
            .any(|kept| same_entry(kept, &text));
        if seen {
            continue;
        }
        if let Some(root) = &git_root {
            let prefix = format!("{}{SEP}", root.to_ascii_lowercase());
            if text.to_ascii_lowercase().starts_with(&prefix) {
                skip(&text, "git_internal");
                continue;
            }
        }
        let path = Path::new(&text);
        if !admission.is_dir(path) {
            skip(&text, "missing");
        } else if admission.red_listed(path) {
            skip(&text, "red_listed");
        } else if !admission.agent_readable(path) {
            skip(&text, "not_agent_readable");
        } else {
            extra.push(text);
        }
    }
    LaunchEnvRecord {
        git_cmd_dir: git_text,
        system,
        extra,
        dropped,
    }
}

impl LaunchEnvRecord {
    /// PATH in the specified order: git `cmd`; the runtime's bin; System32; Windows;
    /// WindowsPowerShell\v1.0; then the admitted machine and user entries.
    pub fn compose_path(&self, runtime_bin: Option<&Path>) -> Result<String, WeftonError> {
        let Some(git) = &self.git_cmd_dir else {
            return Err(git_missing());
        };
        let mut entries: Vec<String> = vec![git.clone()];
        if let Some(bin) = runtime_bin {
            entries.push(plain_path(bin).to_string_lossy().into_owned());
        }
        for entry in self.system.iter().chain(&self.extra) {
            if !entries.iter().any(|kept| same_entry(kept, entry)) {
                entries.push(entry.clone());
            }
        }
        if entries.iter().any(|entry| entry.contains([';', '\0'])) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "path_entry_invalid",
                ("a PATH entry holds ';' or NUL", "PATH 項目含有 ';' 或 NUL"),
                None,
            ));
        }
        Ok(entries.join(";"))
    }

    pub fn to_json(&self) -> String {
        let strings = |items: &[String]| {
            serde_json::Value::Array(
                items
                    .iter()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect(),
            )
        };
        let dropped = self
            .dropped
            .iter()
            .map(|(path, reason)| serde_json::json!({"path": path, "reason": reason}))
            .collect::<Vec<_>>();
        serde_json::json!({
            "format": LAUNCH_ENV_FORMAT,
            "gitCmdDir": self.git_cmd_dir,
            "system": strings(&self.system),
            "extra": strings(&self.extra),
            "dropped": dropped,
        })
        .to_string()
    }

    pub fn from_json(text: &str) -> Result<Self, WeftonError> {
        let corrupt = || {
            refusal(
                ErrorCode::IntegrityFailure,
                "launch_env_unreadable",
                (
                    "control\\launch-env.json is unreadable; run `wefton setup`",
                    "control\\launch-env.json 無法讀取；請執行 `wefton setup`",
                ),
                None,
            )
        };
        let value: serde_json::Value = serde_json::from_str(text).map_err(|_| corrupt())?;
        if value.get("format").and_then(|v| v.as_str()) != Some(LAUNCH_ENV_FORMAT) {
            return Err(corrupt());
        }
        let list = |key: &str| -> Result<Vec<String>, WeftonError> {
            value
                .get(key)
                .and_then(|v| v.as_array())
                .ok_or_else(corrupt)?
                .iter()
                .take(MAX_PATH_ENTRIES)
                .map(|item| item.as_str().map(str::to_owned).ok_or_else(corrupt))
                .collect()
        };
        let git_cmd_dir = match value.get("gitCmdDir") {
            Some(serde_json::Value::String(dir)) => Some(dir.clone()),
            Some(serde_json::Value::Null) => None,
            _ => return Err(corrupt()),
        };
        let dropped = value
            .get("dropped")
            .and_then(|v| v.as_array())
            .ok_or_else(corrupt)?
            .iter()
            .take(MAX_PATH_ENTRIES)
            .map(|item| {
                let field = |key: &str| item.get(key).and_then(|v| v.as_str()).map(str::to_owned);
                field("path").zip(field("reason")).ok_or_else(corrupt)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            git_cmd_dir,
            system: list("system")?,
            extra: list("extra")?,
            dropped,
        })
    }
}

/// `<data>\control\launch-env.json`.
pub fn launch_env_path(data_dir: &Path) -> PathBuf {
    plain_path(data_dir).join(CONTROL_DIR).join(LAUNCH_ENV_FILE)
}

/// Writes the record atomically (temporary file, flush, rename). Only `setup` calls this.
pub fn write_launch_env(data_dir: &Path, record: &LaunchEnvRecord) -> Result<PathBuf, WeftonError> {
    use std::io::Write as _;
    let path = launch_env_path(data_dir);
    ensure_tree(&plain_path(data_dir), Path::new(CONTROL_DIR), false)?;
    let staging = path.with_extension("json.tmp");
    match std::fs::symlink_metadata(&staging) {
        Ok(meta) if is_link(&meta) || !meta.is_file() => return Err(not_plain(&staging)),
        Ok(_) => std::fs::remove_file(&staging).map_err(|error| io_refusal(&error, &staging))?,
        Err(_) => {}
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| is_link(&meta) || !meta.is_file()) {
        return Err(not_plain(&path));
    }
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        file.write_all(record.to_json().as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&staging, &path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&staging);
        return Err(io_refusal(&error, &path));
    }
    Ok(path)
}

/// Reads `control\launch-env.json`; a missing record means setup has not computed it.
pub fn read_launch_env(data_dir: &Path) -> Result<LaunchEnvRecord, WeftonError> {
    use std::io::Read as _;
    let path = launch_env_path(data_dir);
    let missing = || {
        refusal(
            ErrorCode::NotFound,
            "launch_env_missing",
            (
                "the launch environment was not computed; run `wefton setup`",
                "尚未計算啟動環境；請執行 `wefton setup`",
            ),
            None,
        )
    };
    match ensure_tree(&plain_path(data_dir), Path::new(CONTROL_DIR), false) {
        Err(error) if error.code == ErrorCode::NotFound => return Err(missing()),
        other => other?,
    }
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| is_link(&meta) || !meta.is_file()) {
        return Err(not_plain(&path));
    }
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(missing()),
        Err(error) => return Err(io_refusal(&error, &path)),
    };
    let mut text = String::new();
    file.take(LAUNCH_ENV_MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|error| io_refusal(&error, &path))?;
    if text.len() as u64 > LAUNCH_ENV_MAX_BYTES {
        return Err(refusal(
            ErrorCode::LimitExceeded,
            "launch_env_unreadable",
            (
                "control\\launch-env.json is too large; run `wefton setup`",
                "control\\launch-env.json 過大；請執行 `wefton setup`",
            ),
            None,
        ));
    }
    LaunchEnvRecord::from_json(&text)
}

/// Red-list predicate until the Windows red list exists: it marks nothing red, so the
/// PATH filter keeps its other checks. Replace this one input when the red list lands.
pub const RED_LIST_PENDING: fn(&Path) -> bool = |_| false;

#[cfg_attr(not(windows), allow(dead_code))]
struct HostAdmission {
    probe: crate::win_agent_token::AgentTokenProbe,
    red: fn(&Path) -> bool,
}

impl PathAdmission for HostAdmission {
    fn is_dir(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
    }
    fn is_file(&self, path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
    }
    fn red_listed(&self, path: &Path) -> bool {
        (self.red)(path)
    }
    fn agent_readable(&self, path: &Path) -> bool {
        self.probe
            .check(path, Access::ReadExecute)
            .is_ok_and(|decision| decision.allowed)
    }
}

/// `setup` step (spec 5.1-4): makes sure `control\` exists as an owner + SYSTEM folder, resolves
/// git, computes PATH from the machine and user registry entries and writes
/// `control\launch-env.json`. Nothing else writes that file.
pub fn setup_launch_env(
    data_dir: &Path,
    git_override: Option<&Path>,
) -> Result<(PathBuf, LaunchEnvRecord), WeftonError> {
    #[cfg(windows)]
    {
        ensure_control_dir(data_dir)?;
        let (machine, user) = host::registry_path_entries();
        let env_dir = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let system_root = env_dir("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let program_files: Vec<PathBuf> = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(env_dir)
            .collect();
        let admission = HostAdmission {
            probe: crate::win_agent_token::AgentTokenProbe::well_known_only(),
            red: RED_LIST_PENDING,
        };
        let record = compute_launch_env(
            &PathSources {
                system_root: &system_root,
                machine_path: &machine,
                user_path: &user,
                git_override,
                program_files: &program_files,
            },
            &admission,
        );
        let path = write_launch_env(data_dir, &record)?;
        Ok((path, record))
    }
    #[cfg(not(windows))]
    {
        let _ = (data_dir, git_override);
        Err(refusal(
            ErrorCode::Unsupported,
            "windows_only",
            (
                "the launch environment is computed on Windows only",
                "啟動環境只在 Windows 上計算",
            ),
            None,
        ))
    }
}

#[cfg(windows)]
fn ensure_control_dir(data_dir: &Path) -> Result<(), WeftonError> {
    let data = plain_path(data_dir);
    let control = data.join(CONTROL_DIR);
    real_dir(&data, false)?;
    let outcome = match std::fs::symlink_metadata(&control) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            crate::win_mxc_os::create_host_only_directory(&data, CONTROL_DIR).map(|_| ())
        }
        Ok(meta) if is_link(&meta) => return Err(not_plain(&control)),
        Ok(_) => crate::win_mxc_os::verify_host_only_directory(&control),
        Err(error) => Err(io_refusal(&error, &control)),
    };
    outcome.map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "control_dir_unusable",
            (
                "the control folder is not an owner-only folder; remove it and run `wefton setup`",
                "control 資料夾不是僅限擁有者的資料夾；請移除後執行 `wefton setup`",
            ),
            Some(&control),
        )
    })
}

#[cfg(windows)]
#[path = "win_launch_env_host.rs"]
mod host;

/// The access an ancestor or a path is checked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// FILE_READ_ATTRIBUTES: what an ancestor of the working directory must answer.
    ReadAttributes,
    /// FILE_GENERIC_READ | FILE_GENERIC_EXECUTE: list, read and traverse.
    ReadExecute,
    Read,
    Write,
}

impl Access {
    pub fn name(self) -> &'static str {
        match self {
            Access::ReadAttributes => "read-attributes",
            Access::ReadExecute => "read-execute",
            Access::Read => "read",
            Access::Write => "write",
        }
    }

    pub fn mask(self) -> u32 {
        match self {
            Access::ReadAttributes => 0x0080,
            Access::ReadExecute => 0x0012_00A9,
            Access::Read => 0x0012_0089,
            Access::Write => 0x0012_0116,
        }
    }
}

/// One OS access-check answer and the rule that decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessDecision {
    pub allowed: bool,
    pub rule: &'static str,
}

/// The OS access check under an agent token; it starts no process.
pub trait AccessProbe {
    fn check(&self, path: &Path, access: Access) -> Result<AccessDecision, WeftonError>;
}

/// The path and each ancestor from the volume root, root first.
pub fn ancestors_from_root(path: &Path) -> Vec<PathBuf> {
    let plain = plain_path(path);
    let mut chain: Vec<PathBuf> = plain
        .ancestors()
        .take(MAX_ANCESTORS)
        .map(Path::to_path_buf)
        .collect();
    chain.reverse();
    chain
}

/// Launch preflight for the ancestor rule (spec 2.5 / 3.5): every folder from the volume root
/// down to `work` must answer read-attributes under the agent token.
pub fn ancestor_preflight(probe: &dyn AccessProbe, work: &Path) -> Result<(), WeftonError> {
    let chain = ancestors_from_root(work);
    if chain.len() >= MAX_ANCESTORS {
        return Err(refusal(
            ErrorCode::LimitExceeded,
            "path_too_deep",
            ("the work folder is nested too deeply", "工作資料夾層級過深"),
            Some(work),
        ));
    }
    for folder in chain {
        let decision = probe.check(&folder, Access::ReadAttributes)?;
        if !decision.allowed {
            return Err(refusal(
                ErrorCode::Forbidden,
                "ancestor_not_listable",
                (
                    "an ancestor of the work folder refuses read-attributes under the agent token; run `wefton setup`",
                    "工作資料夾的上層資料夾在代理身分下拒絕讀取屬性；請執行 `wefton setup`",
                ),
                Some(&folder),
            )
            .with_detail("ancestor", &folder.to_string_lossy())
            .with_detail("rule", decision.rule));
        }
    }
    Ok(())
}

/// The launch sequence of this row: ancestor preflight, then the environment plan, then
/// `spawn`. Nothing is spawned when a check fails.
pub fn launch_with<R>(
    inputs: &LaunchEnvInputs<'_>,
    probe: &dyn AccessProbe,
    spawn: impl FnOnce(&LaunchEnvPlan) -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    ancestor_preflight(probe, &inputs.layout.work)?;
    let plan = prepare_launch_env(inputs)?;
    spawn(&plan)
}

/// Bilingual text for every reason code this module returns or prints.
pub fn reason_text(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "granted_by_agent_sid" => ("granted to this agent's SID", "授權給此代理的 SID"),
        "granted_by_environment_sid" => (
            "granted to the wefton environment SID (any agent)",
            "授權給 wefton 環境 SID（任何代理）",
        ),
        "granted_by_login_sid" => ("granted to the runtime login SID", "授權給執行環境登入 SID"),
        "granted_by_restricted_sid" => (
            "granted to RESTRICTED (S-1-5-12)",
            "授權給 RESTRICTED（S-1-5-12）",
        ),
        "granted_by_users_sid" => (
            "granted to Users (S-1-5-32-545)",
            "授權給 Users（S-1-5-32-545）",
        ),
        "granted_by_everyone_sid" => (
            "granted to Everyone (S-1-1-0)",
            "授權給 Everyone（S-1-1-0）",
        ),
        "granted_by_restricting_sids" => (
            "granted only by several restricting SIDs together",
            "僅由多個限制 SID 合併授權",
        ),
        "owner_denied" => ("the owner itself is denied", "擁有者本身即被拒絕"),
        "integrity_low" => (
            "the object's integrity label blocks a low-integrity token",
            "物件的完整性標籤阻擋低完整性身分",
        ),
        "restricting_check_denied" => (
            "no SID in the agent's restricting list is granted (or one is denied)",
            "代理限制清單中沒有任何 SID 獲得授權（或有 SID 被拒絕）",
        ),
        "path_missing" => ("the path does not exist", "路徑不存在"),
        "security_unreadable" => (
            "the security descriptor could not be read",
            "無法讀取安全描述元",
        ),
        "ancestor_not_listable" => (
            "an ancestor of the work folder refuses read-attributes under the agent token",
            "工作資料夾的上層資料夾在代理身分下拒絕讀取屬性",
        ),
        "git_missing" => (
            "no git.exe found; install Git for Windows, then run `wefton setup`",
            "找不到 git.exe；請安裝 Git for Windows 後執行 `wefton setup`",
        ),
        "missing" => ("does not exist", "不存在"),
        "red_listed" => ("on the red list", "在紅名單上"),
        "not_agent_readable" => ("not readable under an agent token", "代理身分無法讀取"),
        "git_internal" => (
            "inside the Git install (only Git\\cmd is used)",
            "位於 Git 安裝內（只使用 Git\\cmd）",
        ),
        "not_absolute" => ("not an absolute path", "不是絕對路徑"),
        _ => ("unknown rule", "未知規則"),
    }
}

fn git_missing() -> WeftonError {
    let (en, zh) = reason_text("git_missing");
    refusal(ErrorCode::NotFound, "git_missing", (en, zh), None)
}

trait WithDetail {
    fn with_detail(self, key: &str, value: &str) -> Self;
}

impl WithDetail for WeftonError {
    fn with_detail(mut self, key: &str, value: &str) -> Self {
        self.details
            .insert(key.to_owned(), JsonValue::String(value.to_owned()));
        self
    }
}

fn refusal(
    code: ErrorCode,
    reason: &str,
    (en, zh): (&str, &str),
    path: Option<&Path>,
) -> WeftonError {
    let (message, zh_text) = match path {
        Some(path) => {
            let shown = path.display();
            (
                format!("{en} ({shown}) / {zh}（{shown}）"),
                format!("{zh}（{shown}）"),
            )
        }
        None => (format!("{en} / {zh}"), zh.to_owned()),
    };
    let mut details = BTreeMap::new();
    details.insert("reason".to_owned(), JsonValue::String(reason.to_owned()));
    details.insert("message_zh_tw".to_owned(), JsonValue::String(zh_text));
    wefton_error(code, &message, &details, &held_value_registry())
}

fn io_refusal(error: &std::io::Error, path: &Path) -> WeftonError {
    let code = if error.kind() == std::io::ErrorKind::NotFound {
        ErrorCode::NotFound
    } else {
        ErrorCode::IoError
    };
    refusal(
        code,
        "io_error",
        ("a filesystem operation failed", "檔案系統操作失敗"),
        Some(path),
    )
}

#[cfg(test)]
#[path = "win_launch_env_tests.rs"]
mod tests;
