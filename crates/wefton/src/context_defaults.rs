use std::path::{Path, PathBuf};
use wefton_cli::ui_text::pick;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{Principal, parse_principal};
use wefton_state_ports::store::StorePort;

pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

fn non_blank(env: EnvLookup<'_>, name: &str) -> Option<String> {
    env(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub fn default_actor(env: EnvLookup<'_>, _is_tty: bool) -> Option<String> {
    if let Some(actor) = env("WEFTON_ACTOR").filter(|value| !value.is_empty()) {
        return match parse_principal(&actor) {
            Principal::Human(_) if non_blank(env, "WEFTON_AGENT_ID").is_some() => None,
            Principal::Human(_) | Principal::Agent(_) => Some(actor),
            Principal::Invalid => None,
        };
    }
    if let Some(id) = non_blank(env, "WEFTON_AGENT_ID") {
        return Some(format!("agent:{id}"));
    }
    None
}

pub fn invalid_terminal_actor() -> WeftonError {
    usage_error(pick(
        "WEFTON_ACTOR must be human:<name>; agent actors cannot use terminal defaults",
        "WEFTON_ACTOR 必須是 human:<name>；agent 不能使用終端機預設值",
    ))
}

pub fn terminal_defaults(
    env: &std::collections::BTreeMap<String, String>,
    saved: &wefton_cli::cli_context::SavedContext,
) -> Result<(Option<String>, Option<String>), WeftonError> {
    let actor = if wefton_cli::cli_context::has_agent_identity(env) {
        None
    } else {
        match env.get("WEFTON_ACTOR") {
            Some(text) if !text.is_empty() => {
                if !wefton_cli::cli_context::is_valid_human_actor(text) {
                    return Err(invalid_terminal_actor());
                }
                Some(text.clone())
            }
            _ => saved.actor.clone(),
        }
    };
    let project = match env.get("WEFTON_PROJECT") {
        Some(text) if !text.is_empty() => Some(text.clone()),
        _ => match env
            .get("WEFTON_PROJECT_ID")
            .map(|text| text.trim().to_owned())
        {
            Some(text) if !text.is_empty() => Some(text),
            _ => saved.project.clone(),
        },
    };
    Ok((actor, project))
}

fn is_broken_pointer(error: &wefton_foundation::core_error::WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(wefton_foundation::core_error::JsonValue::String(reason)) if reason == "pointer_file_broken"
    )
}

/// The refusal for a broken pointer file, when the command would have used it.
pub fn broken_pointer_refusal(
    argv: &[String],
    context: &GlobalContext,
) -> Option<wefton_foundation::core_error::WeftonError> {
    let word = argv.first().map(String::as_str);
    let explains = matches!(
        word,
        None | Some("doctor" | "version" | "update" | "help" | "--help" | "-h" | "--version")
    ) || argv
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h") || arg.starts_with("--data-dir"));
    if context.data_source != "broken-pointer" || explains {
        return None;
    }
    wefton_host_state::core_locations::resolve_data_dir(None).err()
}

pub fn global_context_from(env: EnvLookup<'_>, is_tty: bool) -> GlobalContext {
    use wefton_host_state::core_locations::{LocationSource, resolve_data_dir};
    let resolved = resolve_data_dir(None);
    // A broken pointer file is kept apart from "no data folder": commands stop.
    let missing = match &resolved {
        Err(error) if is_broken_pointer(error) => "broken-pointer",
        _ => "none",
    };
    let resolved = resolved.ok();
    let data_source = resolved
        .as_ref()
        .map_or(missing, |location| match location.source {
            LocationSource::Environment => "env",
            LocationSource::Default => "default",
            LocationSource::Pointer => "pointer",
            LocationSource::Flag => "flag",
            LocationSource::DataFolder => "data-folder",
        });
    let data_dir = resolved.map(|location| location.path).unwrap_or_default();
    GlobalContext {
        data_dir,
        data_source: if data_source.is_empty() {
            "none"
        } else {
            data_source
        }
        .into(),
        actor: default_actor(env, is_tty),
        // Same precedence as `resolve_saved_or_env`: `WEFTON_PROJECT`
        // wins, then `WEFTON_PROJECT_ID`. One path read the first name and
        // this one ignored it.
        project: non_blank(env, "WEFTON_PROJECT").or_else(|| non_blank(env, "WEFTON_PROJECT_ID")),
        json_output: false,
        platform: if cfg!(windows) {
            "win32"
        } else {
            std::env::consts::OS
        }
        .into(),
    }
}

pub fn global_context() -> GlobalContext {
    use std::io::IsTerminal;
    global_context_from(
        &|name| std::env::var(name).ok(),
        std::io::stdin().is_terminal(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectGuess {
    Found(String),
    Tie(Vec<String>),
    NotFound,
}

fn stored_text(
    fields: &std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

pub(crate) fn read_only_store(
    pin: &wefton_storage::st_must_exist::DataDirPin,
    dir: PathBuf,
) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_pinned_file_store(
        pin,
        wefton_storage::st_store::FileStoreOptions {
            dir,
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        },
    )
}

pub fn project_for_dir(data_dir: &Path, cwd: &Path) -> Result<ProjectGuess, WeftonError> {
    if !data_dir.is_dir() {
        return Ok(ProjectGuess::NotFound);
    }
    let Ok(cwd) = cwd.canonicalize() else {
        return Ok(ProjectGuess::NotFound);
    };
    let Ok(pin) = wefton_storage::st_must_exist::pin_data_dir(data_dir) else {
        return Ok(ProjectGuess::NotFound);
    };
    let root = read_only_store(&pin, data_dir.to_path_buf());
    let candidates = |store: &dyn StorePort, collection: &str| match store.list_bounded(
        collection,
        &|_| true,
        4096,
        4096,
    )? {
        wefton_state_ports::store::Bounded::Complete(rows) => Ok(rows),
        wefton_state_ports::store::Bounded::Exceeded { .. } => Err(usage_error(pick(
            "Project lookup limit reached. Specify --project <id>.",
            "已達專案查找上限，請指定 --project <識別碼>。",
        ))),
    };
    let mut best: Option<(usize, Vec<String>)> = None;
    for project in candidates(&root, "projects")? {
        let mut paths: Vec<String> = stored_text(&project.fields, "repo").into_iter().collect();
        // The first copy is published on the project before any agent has a seat.
        paths.extend(stored_text(&project.fields, "worktree"));
        let project_dir = data_dir.join("projects").join(&project.id);
        if wefton_foundation::core_ids::validate_id(&project.id).is_ok() && project_dir.is_dir() {
            let agents = candidates(&read_only_store(&pin, project_dir), "agents")?;
            paths.extend(
                agents
                    .iter()
                    .filter_map(|agent| stored_text(&agent.fields, "worktree")),
            );
        }
        let depth = paths
            .iter()
            .filter_map(|path| Path::new(path).canonicalize().ok())
            .filter(|path| cwd.starts_with(path))
            .map(|path| path.components().count())
            .max();
        let Some(depth) = depth else { continue };
        match &mut best {
            Some((seen, ids)) if *seen == depth => ids.push(project.id.clone()),
            Some((seen, _)) if *seen > depth => {}
            _ => best = Some((depth, vec![project.id.clone()])),
        }
    }
    Ok(match best {
        None => ProjectGuess::NotFound,
        Some((_, mut ids)) if ids.len() == 1 => ProjectGuess::Found(ids.remove(0)),
        Some((_, ids)) => ProjectGuess::Tie(ids),
    })
}

pub fn project_guess(
    flag: Option<&str>,
    context: &GlobalContext,
) -> Result<ProjectGuess, WeftonError> {
    let cwd = std::env::current_dir().ok();
    project_guess_at(flag, context, cwd.as_deref())
}

pub fn project_guess_at(
    flag: Option<&str>,
    context: &GlobalContext,
    cwd: Option<&Path>,
) -> Result<ProjectGuess, WeftonError> {
    if let Some(project) = flag.or(context.project.as_deref()) {
        return Ok(ProjectGuess::Found(project.to_owned()));
    }
    match cwd {
        Some(cwd) if !context.data_dir.as_os_str().is_empty() => {
            project_for_dir(&context.data_dir, cwd)
        }
        _ => Ok(ProjectGuess::NotFound),
    }
}

/// The last `--name value` or `--name=value` in `args`, which is how the
/// session flag parser reads a repeated flag.
pub fn last_flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let mut found = None;
    let mut rest = args.iter().peekable();
    while let Some(arg) = rest.next() {
        if arg == name {
            let value = rest.next_if(|value| !value.starts_with("--"));
            found = value.map(String::as_str).or(found);
        } else if let Some(value) = arg.strip_prefix(name).and_then(|v| v.strip_prefix('=')) {
            found = Some(value);
        }
    }
    found
}

/// The stored id of an agent named by id or name, looked up in the selected
/// project (id or name). An unknown reference is returned unchanged.
pub fn stored_agent_id(
    handles: &wefton_feature_ports::compose::ServiceHandles,
    reference: &str,
    project: Option<&str>,
) -> Result<String, WeftonError> {
    use wefton_feature_ports::agents::AgentService as _;
    use wefton_feature_ports::projects::ProjectService as _;
    let project = match project {
        Some(selected) => Some(
            handles
                .projects()?
                .into_iter()
                .find(|row| row.id == selected || row.name == selected)
                .map_or_else(|| selected.to_owned(), |row| row.id),
        ),
        None => None,
    };
    handles.resolve_agent_id(reference, project.as_deref())
}

pub fn optional_project(flag: Option<&str>, context: &GlobalContext) -> Option<String> {
    match project_guess(flag, context) {
        Ok(ProjectGuess::Found(project)) => Some(project),
        _ => None,
    }
}

pub fn found_or_tie(guess: ProjectGuess) -> Result<Option<String>, WeftonError> {
    match guess {
        ProjectGuess::Found(project) => Ok(Some(project)),
        ProjectGuess::NotFound => Ok(None),
        ProjectGuess::Tie(ids) => Err(missing_project(&ids)),
    }
}

pub fn project_or_tie(
    flag: Option<&str>,
    context: &GlobalContext,
) -> Result<Option<String>, WeftonError> {
    found_or_tie(project_guess(flag, context)?)
}

pub fn required_project(
    flag: Option<&str>,
    context: &GlobalContext,
) -> Result<String, WeftonError> {
    project_or_tie(flag, context)?.ok_or_else(|| missing_project(&[]))
}

pub fn usage_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: [("reason".to_owned(), JsonValue::String("usage_error".into()))].into(),
    }
}

pub fn missing_project(candidates: &[String]) -> WeftonError {
    let base = pick(
        "missing input: project (--project); run `wefton project open` in your project folder first",
        "缺少輸入：project（--project）；請先在專案資料夾執行 `wefton project open`",
    );
    if candidates.is_empty() {
        return crate::app_entry::readiness::missing_project(usage_error(base));
    }
    let named = candidates.join(", ");
    let tail = pick(
        "the current directory belongs to several projects",
        "目前目錄同時屬於多個專案",
    );
    usage_error(&format!("{base}; {tail}: {named}"))
}

pub fn missing_actor() -> WeftonError {
    usage_error(pick(
        "missing input: actor (--actor agent:<leader-id>|human:<name>)",
        "缺少輸入：actor（--actor agent:<負責人>|human:<名稱>）",
    ))
}

/// A command-line path that may use a Windows spelling: `C:\...` and
/// `C:/...` become the Linux path of that drive's mount when WSL has the
/// drive mounted, and anything else passes through untouched. A drive
/// spelling for a drive that is not mounted is refused with a message
/// that names the Linux path. On native Windows every spelling passes
/// through untouched: native paths need no translation.
pub fn translate_cli_path(value: &str) -> Result<String, WeftonError> {
    #[cfg(windows)]
    return Ok(value.to_owned());
    #[cfg(not(windows))]
    translate_cli_path_on_unix(value)
}

/// [`translate_cli_path`] off Windows, where a drive spelling must map
/// onto this host's WSL mounts.
#[cfg(not(windows))]
fn translate_cli_path_on_unix(value: &str) -> Result<String, WeftonError> {
    if wefton_isolation_backends::wsl::detect().is_none() {
        return Ok(value.to_owned());
    }
    translate_cli_path_in_wsl(
        value,
        &wefton_isolation_backends::wsl::host_windows_drives(),
    )
}

#[cfg(not(windows))]
fn translate_cli_path_in_wsl(
    value: &str,
    drives: &[std::path::PathBuf],
) -> Result<String, WeftonError> {
    if value.starts_with(r"\\") || value.starts_with("//") {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Windows network paths are not supported; pass a Linux path / 不支援 Windows 網路路徑；請提供 Linux 路徑".to_owned(),
            details: [("reason".to_owned(), JsonValue::String("windows_network_path".into()))].into(),
        });
    }
    let Some((letter, rest)) = wefton_isolation_backends::wsl::split_drive_prefix(value) else {
        return Ok(value.to_owned());
    };
    let mut components = Vec::new();
    for component in rest.split(['/', '\\']) {
        match component {
            "" | "." => {},
            ".." if components.is_empty() => return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "Windows path escapes its drive; pass a Linux path / Windows 路徑超出磁碟機；請提供 Linux 路徑".to_owned(),
                details: [("reason".to_owned(), JsonValue::String("windows_path_escape".into()))].into(),
            }),
            ".." => { components.pop(); },
            _ => components.push(component),
        }
    }
    let normalized = format!("{letter}:/{}", components.join("/"));
    if let Some(linux) = wefton_isolation_backends::wsl::translate_drive_path(&normalized, drives) {
        return Ok(linux);
    }
    Err(WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "'{value}' names drive {letter}:, which is not mounted here; pass the Linux path (/mnt/{letter}/...) / '{value}' 指定的 {letter}: 磁碟機未掛載；請提供 Linux 路徑（/mnt/{letter}/...）"
        ),
        details: [(
            "reason".to_owned(),
            JsonValue::String("windows_drive_unmounted".into()),
        )]
        .into(),
    })
}

pub fn missing_data_dir() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: pick(
            "missing input: data dir (--data-dir, WEFTON_DATA_DIR or a home folder)",
            "缺少輸入：資料目錄（--data-dir、WEFTON_DATA_DIR 或家目錄）",
        )
        .to_owned(),
        details: [(
            "reason".to_owned(),
            JsonValue::String("data_dir_missing".into()),
        )]
        .into(),
    }
}

#[cfg(test)]
#[path = "context_defaults_tests.rs"]
mod tests;
