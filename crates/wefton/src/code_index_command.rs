//! CLI and MCP handlers for `wefton find` and `wefton index`.

use std::io::Write;
use std::path::PathBuf;

use wefton_cli::cli_output::ExitCode;
use wefton_code_index::bounds::{IndexBounds, IsolatedParserSession};
use wefton_code_index::builder::read_index_status;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{
    DEFAULT_PRUNE_GRACE_MS, NoopPublishHook, RepoIndexPaths, prune_generations,
};
use wefton_code_index::incremental::{
    IncrementalBuildRequest, OverlayBuildRequest, build_incremental_base_with, build_space_overlay,
    verify_index,
};
use wefton_code_index::query::{FindRequest, FindSubcommand, execute_find_with};
use wefton_code_index::query_live::DEFAULT_BYTE_BUDGET;
use wefton_code_index::savings::{
    PassRuleThresholds, TaskSetFile, run_experiment, write_experiment_outputs,
};
use wefton_code_index::savings_drivers::{LocalSmokeDriver, UsageLedgerDriver};
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_isolation_backends::code_index_mount::{INDEX_DIR_ENV, INDEX_REPO_ENV, INDEX_SPACE_ENV};

fn translated_outline_relative(
    path: &str,
    root: Option<&std::path::Path>,
) -> Result<String, WeftonError> {
    let invalid = || {
        bilingual(
            ErrorCode::InvalidInput,
            "find_outline_outside_root",
            "the path must be inside the worktree",
            "路徑必須位於工作目錄內",
        )
    };
    let relative = std::path::Path::new(path)
        .strip_prefix(root.ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if relative
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(invalid());
    }
    Ok(relative.to_string_lossy().into_owned())
}

fn bilingual(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn render_error(out: &mut dyn Write, err: &WeftonError) -> Result<ExitCode, WeftonError> {
    let reason = err
        .details
        .get("reason")
        .and_then(|v| match v {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        })
        .unwrap_or("code_index_error");
    let code_label = if err.code == ErrorCode::InvalidInput {
        "InvalidArgument"
    } else {
        "RuntimeFailure"
    };
    let exit = if err.code == ErrorCode::InvalidInput {
        2
    } else {
        1
    };
    let payload = crate::refusal_shape::refusal(
        exit,
        reason,
        &err.message,
        serde_json::json!({"code": code_label}),
    );
    writeln!(out, "{payload}").map_err(|e| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    })?;
    Ok(if err.code == ErrorCode::InvalidInput {
        ExitCode::UsageError
    } else {
        ExitCode::RuntimeFailure
    })
}

fn default_repo_id(context: &GlobalContext, repo_flag: Option<String>) -> String {
    repo_flag
        .or_else(|| std::env::var(INDEX_REPO_ENV).ok().filter(|s| !s.is_empty()))
        .or_else(|| context.project.clone())
        .unwrap_or_else(|| "default".to_owned())
}

fn parse_data_dir_override(argv: &[String], context: &GlobalContext) -> PathBuf {
    let mut selected: Option<PathBuf> = None;
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        if let Some(val) = arg.strip_prefix("--data-dir=") {
            selected = Some(PathBuf::from(val));
        } else if arg == "--data-dir"
            && let Some(val) = iter.next()
        {
            selected = Some(PathBuf::from(val));
        }
    }
    selected.unwrap_or_else(|| context.data_dir.clone())
}

fn split_long_flag(arg: &str) -> Option<(&str, Option<&str>)> {
    let rest = arg.strip_prefix("--")?;
    match rest.split_once('=') {
        Some((name, val)) => Some((name, Some(val))),
        None => Some((rest, None)),
    }
}

/// A `--path` filter in stored form: slashes normalized, like indexed paths.
fn normalize_path_prefix(raw: &str) -> String {
    let slashes = raw.replace('\\', "/");
    let prefix = slashes.trim_start_matches("./").trim_end_matches('/');
    if prefix == "." {
        String::new()
    } else {
        prefix.into()
    }
}

/// Indexed paths start at the worktree, so a full path is turned into one of them.
fn prefix_inside_root(
    prefix: Option<String>,
    root: Option<&std::path::Path>,
) -> Result<Option<String>, WeftonError> {
    match prefix {
        Some(path) if std::path::Path::new(&path).is_absolute() => Ok(Some(normalize_path_prefix(
            &translated_outline_relative(&path, root)?,
        ))),
        other => Ok(other),
    }
}

fn cwd_if_git_checkout() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut cur: Option<&std::path::Path> = Some(cwd.as_path());
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn resolve_readonly_index_paths(
    data_dir: &std::path::Path,
    repo_id: &str,
    index_dir_flag: Option<PathBuf>,
) -> Result<RepoIndexPaths, WeftonError> {
    if let Some(dir) = index_dir_flag {
        Ok(RepoIndexPaths {
            data_dir: data_dir.to_path_buf(),
            repo_id: repo_id.to_owned(),
            repo_dir: dir,
        })
    } else if let Ok(env_dir) = std::env::var(INDEX_DIR_ENV)
        && !env_dir.is_empty()
    {
        Ok(RepoIndexPaths {
            data_dir: data_dir.to_path_buf(),
            repo_id: repo_id.to_owned(),
            repo_dir: PathBuf::from(env_dir),
        })
    } else {
        RepoIndexPaths::new(data_dir, repo_id)
    }
}

/// Dispatch `wefton find <symbol|refs|callers|callees|impact|text|files|related|outline>`.
pub fn find_run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    match execute_find_cli(argv, context) {
        Ok(encoded_json) => {
            writeln!(out, "{encoded_json}").map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            Ok(ExitCode::Success)
        }
        Err(err) => render_error(out, &err),
    }
}

// gitrepo-reviewed: execute_find_cli
fn execute_find_cli(argv: &[String], context: &GlobalContext) -> Result<String, WeftonError> {
    let sub_raw = argv.get(1).map(String::as_str).unwrap_or("");
    let Some(subcommand) = FindSubcommand::parse(sub_raw) else {
        let mut query = String::new();
        for word in argv.iter().skip(1).take_while(|s| !s.starts_with('-')) {
            if !query.is_empty() {
                query.push(' ');
            }
            if word.len() > 128usize.saturating_sub(query.len()) || word.contains(char::is_control)
            {
                query.clear();
                break;
            }
            query.push_str(word);
        }
        if !sub_raw.is_empty() && !query.is_empty() {
            let refs = wefton_foundation::next_command::PrintedCommand::wefton(&["find", "refs"])
                .arg(query);
            return Err(bilingual(
                ErrorCode::InvalidInput,
                "find_unknown_subcommand",
                &format!("Try {refs}"),
                "請用此指令查詢參照",
            ));
        }
        return Err(bilingual(
            ErrorCode::InvalidInput,
            "find_unknown_subcommand",
            &format!(
                "unknown find subcommand `{sub_raw}`; valid: symbol, refs, callers, callees, impact, text, files, related, outline"
            ),
            &format!(
                "未知的 find 子命令 `{sub_raw}`；可用：symbol, refs, callers, callees, impact, text, files, related, outline"
            ),
        ));
    };

    let mut query_words: Vec<String> = Vec::new();
    let mut repo_flag: Option<String> = None;
    let mut repo_root: Option<PathBuf> = None;
    let mut worktree_root: Option<PathBuf> = None;
    let mut index_dir_flag: Option<PathBuf> = None;
    let mut space_id: Option<String> = None;
    let mut is_regex = false;
    let mut byte_budget = DEFAULT_BYTE_BUDGET;
    let mut cursor: Option<String> = None;
    let mut path_prefix: Option<String> = None;
    let mut kind: Option<String> = None;

    let mut args = argv.iter().skip(2);
    while let Some(arg) = args.next() {
        if arg == "--json" {
            continue;
        }
        if arg == "--regex" {
            if !matches!(subcommand, FindSubcommand::Text | FindSubcommand::Files) {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "find_unknown_option",
                    &format!(
                        "`--regex` is only supported for `find text` and `find files`, not `find {}`",
                        subcommand.as_str()
                    ),
                    &format!(
                        "`--regex` 僅支援 `find text` 與 `find files`，不支援 `find {}`",
                        subcommand.as_str()
                    ),
                ));
            }
            is_regex = true;
            continue;
        }
        if arg.starts_with("--data-dir=") {
            continue;
        }
        if arg == "--data-dir" {
            args.next().ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "missing_data_dir",
                    "--data-dir requires a value",
                    "--data-dir 需要路徑參數",
                )
            })?;
            continue;
        }
        if !arg.starts_with('-') {
            query_words.push(arg.clone());
            continue;
        }
        let (flag_name, inline_val) = split_long_flag(arg).ok_or_else(|| {
            bilingual(
                ErrorCode::InvalidInput,
                "find_unknown_option",
                &format!("unknown find option `{arg}`"),
                &format!("未知的 find 選項 `{arg}`"),
            )
        })?;
        let flag = flags::find(flags::CODE_FIND, flag_name).ok_or_else(|| {
            bilingual(
                ErrorCode::InvalidInput,
                "find_unknown_option",
                &format!("unknown find option `{arg}`"),
                &format!("未知的 find 選項 `{arg}`"),
            )
        })?;
        let val = if let Some(v) = inline_val {
            v.to_owned()
        } else {
            args.next()
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "find_missing_option_value",
                        &format!("option `{arg}` requires a value"),
                        &format!("選項 `{arg}` 需要數值"),
                    )
                })?
                .clone()
        };
        let val = if flag.value == Some("path") {
            crate::context_defaults::translate_cli_path(&val)?
        } else {
            val
        };
        match flag.name {
            "repo" => repo_flag = Some(val),
            "repo-root" => repo_root = Some(PathBuf::from(val)),
            "worktree" => worktree_root = Some(PathBuf::from(val)),
            "index-dir" => index_dir_flag = Some(PathBuf::from(val)),
            "space" => space_id = Some(val),
            "cursor" => cursor = Some(val),
            "path" => path_prefix = Some(normalize_path_prefix(&val)),
            "kind" => {
                if !matches!(subcommand, FindSubcommand::Symbol | FindSubcommand::Refs) {
                    return Err(bilingual(
                        ErrorCode::InvalidInput,
                        "find_unknown_option",
                        "`--kind` is only supported for `find symbol` and `find refs`: narrow with `--path`",
                        "`--kind` 僅支援 `find symbol` 與 `find refs`：請改用 `--path` 縮小範圍",
                    ));
                }
                kind = Some(val);
            }
            "byte-budget" => {
                byte_budget = val.parse::<usize>().map_err(|_| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "find_byte_budget_invalid",
                        "byte-budget must be a positive integer",
                        "byte-budget 必須是正整數",
                    )
                })?;
            }
            _ => {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "find_unknown_option",
                    &format!("unknown find option `{arg}`"),
                    &format!("未知的 find 選項 `{arg}`"),
                ));
            }
        }
    }

    let query = query_words.join(" ");
    if query.is_empty() && !matches!(subcommand, FindSubcommand::Files | FindSubcommand::Outline) {
        return Err(bilingual(
            ErrorCode::InvalidInput,
            "find_missing_query",
            &format!("find {} requires a query argument", subcommand.as_str()),
            &format!("find {} 需要查詢參數", subcommand.as_str()),
        ));
    }

    let data_dir = parse_data_dir_override(argv, context);
    let data_dir = PathBuf::from(crate::context_defaults::translate_cli_path(
        &data_dir.to_string_lossy(),
    )?);
    let repo_id = default_repo_id(context, repo_flag);
    let index_dir = if let Some(explicit) = index_dir_flag {
        explicit
    } else if let Ok(env_dir) = std::env::var(INDEX_DIR_ENV)
        && !env_dir.is_empty()
    {
        PathBuf::from(env_dir)
    } else {
        RepoIndexPaths::new(&data_dir, &repo_id)?.repo_dir
    };
    let effective_space = space_id.or_else(|| {
        std::env::var(INDEX_SPACE_ENV)
            .ok()
            .filter(|s| !s.is_empty())
    });
    // An explicit repository supplies indexed blobs. Only an explicit
    // worktree can override it with live files from another checkout.
    let effective_worktree = match (worktree_root, &repo_root) {
        (None, None) => cwd_if_git_checkout(),
        (worktree, _) => worktree,
    };

    let absolute_root = effective_worktree
        .as_deref()
        .or(repo_root.as_deref())
        .and_then(|path| std::path::absolute(path).ok());
    let root = absolute_root.as_deref();
    let root = root.map(|path| {
        path.ancestors()
            .find(|dir| dir.join(".git").exists())
            .unwrap_or(path)
    });
    let path_prefix = prefix_inside_root(path_prefix, root)?;
    let query = if subcommand == FindSubcommand::Outline && !query.is_empty() {
        let translated = crate::context_defaults::translate_cli_path(&query)?;
        if translated != query {
            translated_outline_relative(&translated, root)?
        } else {
            query
        }
    } else {
        query
    };
    let mut req = FindRequest::new(subcommand, query, repo_id, index_dir);
    req.is_regex = is_regex;
    req.space_id = effective_space;
    req.data_dir = Some(data_dir);
    req.worktree_root = effective_worktree;
    req.repo_root = repo_root;
    req.byte_budget = byte_budget;
    req.cursor = cursor;
    req.path_prefix = path_prefix.filter(|p| !p.is_empty());
    req.kind = kind.filter(|k| !k.is_empty());

    let bounds = IndexBounds::default();
    let isolated_session = production_isolated_parser(&bounds)?;
    let backend = Fts5TrigramBackend::default();
    let whose = match req.repo_root.as_deref().or(req.worktree_root.as_deref()) {
        Some(root) => GitRepo::person_argument(root),
        None => GitRepo::wefton_made(),
    };
    let resp = execute_find_with(&req, &backend, &isolated_session, &whose)?;
    if resp.total_matched == 0
        && let Some(root) = req.data_dir.as_deref()
    {
        crate::guide_hint::missed(root, &req.repo_id, &req.query);
    }
    if subcommand == FindSubcommand::Callers && !argv.iter().any(|a| a == "--json") {
        return Ok(resp.concise_callers());
    }
    Ok(resp.encoded_json)
}

/// Dispatch `wefton index <build|status|verify|prune>`.
pub fn index_run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    match execute_index_cli(argv, context) {
        Ok(value) => {
            writeln!(out, "{value}").map_err(|e| WeftonError {
                code: ErrorCode::IoError,
                message: e.to_string(),
                details: Default::default(),
            })?;
            Ok(ExitCode::Success)
        }
        Err(err) => render_error(out, &err),
    }
}

// gitrepo-reviewed: execute_index_cli
fn execute_index_cli(
    argv: &[String],
    context: &GlobalContext,
) -> Result<serde_json::Value, WeftonError> {
    let sub = argv.get(1).map(String::as_str).unwrap_or("");
    let route = match sub {
        "build" => flags::CODE_INDEX_BUILD,
        "status" => flags::CODE_INDEX_STATUS,
        "verify" => flags::CODE_INDEX_VERIFY,
        "prune" => flags::CODE_INDEX_PRUNE,
        "experiment" => flags::CODE_INDEX_EXPERIMENT,
        _ => {
            return Err(bilingual(
                ErrorCode::InvalidInput,
                "index_unknown_subcommand",
                &format!(
                    "unknown index subcommand `{sub}`; valid: build, status, verify, prune, experiment"
                ),
                &format!(
                    "未知的 index 子命令 `{sub}`；可用：build, status, verify, prune, experiment"
                ),
            ));
        }
    };

    let mut repo_flag: Option<String> = None;
    let mut repo_root: Option<PathBuf> = None;
    let mut rev: Option<String> = None;
    let mut space_id: Option<String> = None;
    let mut index_dir_flag: Option<PathBuf> = None;
    let mut force_full = false;
    let mut excludes: Vec<String> = Vec::new();
    let mut grace_ms = DEFAULT_PRUNE_GRACE_MS;
    let mut task_set_path: Option<PathBuf> = None;
    let mut out_json_path: Option<PathBuf> = None;
    let mut out_table_path: Option<PathBuf> = None;
    let mut usage_records_path: Option<PathBuf> = None;
    let mut offline_smoke = false;

    let mut args = argv.iter().skip(2);
    while let Some(arg) = args.next() {
        if arg == "--json" {
            continue;
        }
        if arg == "--force-full" {
            if sub != "build" {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "index_unknown_option",
                    &format!("`--force-full` is only valid on `index build`, not `index {sub}`"),
                    &format!("`--force-full` 僅適用於 `index build`，不適用於 `index {sub}`"),
                ));
            }
            force_full = true;
            continue;
        }
        if arg == "--offline-smoke" {
            if sub != "experiment" {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "index_unknown_option",
                    &format!(
                        "`--offline-smoke` is only valid on `index experiment`, not `index {sub}`"
                    ),
                    &format!(
                        "`--offline-smoke` 僅適用於 `index experiment`，不適用於 `index {sub}`"
                    ),
                ));
            }
            offline_smoke = true;
            continue;
        }
        if arg.starts_with("--data-dir=") {
            continue;
        }
        if arg == "--data-dir" {
            args.next().ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "missing_data_dir",
                    "--data-dir requires a value",
                    "--data-dir 需要路徑參數",
                )
            })?;
            continue;
        }
        let (flag_name, inline_val) = split_long_flag(arg).ok_or_else(|| {
            bilingual(
                ErrorCode::InvalidInput,
                "index_unknown_option",
                &format!("unknown index option `{arg}`"),
                &format!("未知的 index 選項 `{arg}`"),
            )
        })?;
        let flag = flags::find(route, flag_name).ok_or_else(|| {
            bilingual(
                ErrorCode::InvalidInput,
                "index_unknown_option",
                &format!("unknown index option `{arg}`"),
                &format!("未知的 index 選項 `{arg}`"),
            )
        })?;
        let val = if let Some(v) = inline_val {
            v.to_owned()
        } else {
            args.next()
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "index_missing_option_value",
                        &format!("option `{arg}` requires a value"),
                        &format!("選項 `{arg}` 需要數值"),
                    )
                })?
                .clone()
        };
        let val = if flag.value == Some("path") {
            crate::context_defaults::translate_cli_path(&val)?
        } else {
            val
        };
        match flag.name {
            "repo" => repo_flag = Some(val),
            "repo-root" => repo_root = Some(PathBuf::from(val)),
            "rev" => rev = Some(val),
            "space" => space_id = Some(val),
            "index-dir" => index_dir_flag = Some(PathBuf::from(val)),
            "exclude" => excludes.push(val),
            "grace-ms" => {
                grace_ms = val.parse::<u64>().map_err(|_| {
                    bilingual(
                        ErrorCode::InvalidInput,
                        "index_grace_invalid",
                        "grace-ms must be a non-negative integer",
                        "grace-ms 必須是非負整數",
                    )
                })?;
            }
            "task-set" => task_set_path = Some(PathBuf::from(val)),
            "out-json" => out_json_path = Some(PathBuf::from(val)),
            "out-table" => out_table_path = Some(PathBuf::from(val)),
            "usage-records" => usage_records_path = Some(PathBuf::from(val)),
            _ => {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "index_unknown_option",
                    &format!("unknown index option `{arg}`"),
                    &format!("未知的 index 選項 `{arg}`"),
                ));
            }
        }
    }

    let data_dir = parse_data_dir_override(argv, context);
    let data_dir = PathBuf::from(crate::context_defaults::translate_cli_path(
        &data_dir.to_string_lossy(),
    )?);
    let repo_id = default_repo_id(context, repo_flag);

    match sub {
        "build" => {
            // A generation is a store write: refused on a store a newer
            // wefton owns, like every other write command.
            let pin = if data_dir.join("wefton.db").exists() {
                Some(wefton_storage::st_must_exist::pin_data_dir(&data_dir)?)
            } else {
                None
            };
            // Nested store reads under the format writer are refused. Read the
            // project through the same pin first, propagating any read error.
            let base_project = if let (Some(pin), None, None) = (&pin, &rev, &space_id) {
                use wefton_state_ports::store::StorePort;
                use wefton_storage::st_store::{FileStoreOptions, open_pinned_file_store};
                let options = FileStoreOptions {
                    dir: data_dir.clone(),
                    lock_timeout: std::time::Duration::from_secs(10),
                    max_cache_bytes: 0,
                };
                open_pinned_file_store(pin, options).get("projects", &repo_id)?
            } else {
                None
            };
            let write = || -> Result<serde_json::Value, WeftonError> {
                let root = repo_root
                    .or_else(|| std::env::current_dir().ok())
                    .ok_or_else(|| {
                        bilingual(
                            ErrorCode::InvalidInput,
                            "index_missing_repo_root",
                            "--repo-root is required",
                            "需要 --repo-root 參數",
                        )
                    })?;
                let excl = ExclusionConfig {
                    data_dir: Some(data_dir.clone()),
                    user_homes: Vec::new(),
                    user_patterns: excludes,
                    extra_red_paths: Vec::new(),
                    ..Default::default()
                };
                let bounds = IndexBounds::default();
                let isolated_session = production_isolated_parser(&bounds)
                    .and_then(|session| {
                        session.ensure_containment_available()?;
                        Ok(session)
                    })
                    .inspect_err(|error| {
                        use wefton_code_index::lock_lease::RepoLock;
                        if space_id.is_none()
                            && data_dir.is_dir()
                            && let Ok(paths) = RepoIndexPaths::new(&data_dir, &repo_id)
                            && let Ok(_held) = RepoLock::acquire(&paths, "index_build_preflight")
                        {
                            let identity = rev.as_deref().and_then(|rev| {
                                let commit = wefton_code_index::git_objects::resolve_commit(
                                    &root,
                                    rev,
                                    &GitRepo::person_argument(&root),
                                )
                                .ok()?;
                                let request = IncrementalBuildRequest {
                                    data_dir: data_dir.clone(),
                                    repo_id: repo_id.clone(),
                                    repo_root: root.clone(),
                                    rev: commit.clone(),
                                    exclusions: excl.clone(),
                                    bounds: bounds.clone(),
                                    force_full,
                                    published_at_ms: None,
                                };
                                wefton_code_index::incremental::base_build_identity(
                                    &request, &commit,
                                )
                                .ok()
                            });
                            wefton_code_index::lock_lease::record_build_outcome_with_identity(
                                &paths,
                                false,
                                Some("index_build_preflight_failed"),
                                Some(&error.message),
                                identity.as_deref(),
                            );
                        }
                    })?;
                let backend = Fts5TrigramBackend::default();
                let whose = GitRepo::person_argument(&root);
                if let Some(sid) = space_id {
                    let req = OverlayBuildRequest {
                        data_dir,
                        repo_id,
                        space_id: sid,
                        repo_root: root,
                        space_rev: rev.unwrap_or_else(|| "HEAD".into()),
                        exclusions: excl,
                        bounds,
                        published_at_ms: None,
                    };
                    let report = build_space_overlay(&req, &backend, &isolated_session, &whose)?;
                    Ok(serde_json::json!({ "ok": true, "data": report.to_json() }))
                } else {
                    let target_rev = match rev {
                        Some(explicit) => explicit,
                        None => {
                            let has_project = base_project.is_some();
                            match base_project.and_then(|mut p| p.fields.remove("mainRef")) {
                                Some(JsonValue::String(stored_ref)) if !stored_ref.is_empty() => {
                                    wefton_feature_ports::main_ref::resolve_project_main(
                                        &repo_id,
                                        Some(&stored_ref),
                                        |reference| {
                                            Ok(wefton_code_index::git_objects::resolve_commit(
                                                &root, reference, &whose,
                                            )
                                            .ok())
                                        },
                                    )?
                                    .oid
                                }
                                _ => {
                                    // Only resolve through main_ref when repo_id is a known project.
                                    if has_project {
                                        wefton_feature_ports::main_ref::resolve_project_main(
                                            &repo_id,
                                            None,
                                            |reference| {
                                                Ok(wefton_code_index::git_objects::resolve_commit(
                                                    &root, reference, &whose,
                                                )
                                                .ok())
                                            },
                                        )?
                                        .oid
                                    } else {
                                        "HEAD".into()
                                    }
                                }
                            }
                        }
                    };
                    let req = IncrementalBuildRequest {
                        data_dir,
                        repo_id,
                        repo_root: root,
                        rev: target_rev,
                        exclusions: excl,
                        bounds,
                        force_full,
                        published_at_ms: None,
                    };
                    let mut hook = NoopPublishHook;
                    let report = build_incremental_base_with(
                        &req,
                        &backend,
                        &isolated_session,
                        &mut hook,
                        &whose,
                    )?;
                    Ok(serde_json::json!({ "ok": true, "data": report.to_json() }))
                }
            };
            match pin {
                Some(pin) => wefton_storage::st_store::with_pinned_format_write(&pin, write),
                None => write(),
            }
        }
        "status" => {
            let paths = resolve_readonly_index_paths(&data_dir, &repo_id, index_dir_flag)?;
            let status = read_index_status(&paths);
            Ok(serde_json::json!({ "ok": true, "data": status.to_json() }))
        }
        "verify" => {
            let paths = resolve_readonly_index_paths(&data_dir, &repo_id, index_dir_flag)?;
            let report = verify_index(&paths)?;
            Ok(serde_json::json!({ "ok": report.ok, "data": report.to_json() }))
        }
        "prune" => {
            // Deleting generations is a store write, like building them.
            let pin = if data_dir.join("wefton.db").exists() {
                Some(wefton_storage::st_must_exist::pin_data_dir(&data_dir)?)
            } else {
                None
            };
            let write = || -> Result<serde_json::Value, WeftonError> {
                let paths = RepoIndexPaths::new(&data_dir, &repo_id)?;
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let report = prune_generations(&paths, now_ms, grace_ms)?;
                Ok(serde_json::json!({
                    "ok": true,
                    "data": {
                        "repo_id": repo_id,
                        "kept": report.kept,
                        "removed": report.removed,
                    }
                }))
            };
            match pin {
                Some(pin) => wefton_storage::st_store::with_pinned_format_write(&pin, write),
                None => write(),
            }
        }
        "experiment" => {
            let task_set_file = task_set_path.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "experiment_missing_task_set",
                    "--task-set <path> is required",
                    "需要 --task-set <path> 參數",
                )
            })?;
            let out_json = out_json_path.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "experiment_missing_out_json",
                    "--out-json <path> is required",
                    "需要 --out-json <path> 參數",
                )
            })?;
            let out_table = out_table_path.ok_or_else(|| {
                bilingual(
                    ErrorCode::InvalidInput,
                    "experiment_missing_out_table",
                    "--out-table <path> is required",
                    "需要 --out-table <path> 參數",
                )
            })?;
            let task_set = TaskSetFile::load_from_path(&task_set_file)?;
            let thresholds = PassRuleThresholds::default();
            let report = if let Some(usage_path) = usage_records_path {
                let mut driver = UsageLedgerDriver::load_from_path(&usage_path)?;
                run_experiment(&task_set, &mut driver, &thresholds)?
            } else if offline_smoke {
                let scratch = std::env::temp_dir();
                let mut driver = LocalSmokeDriver::prepare(&scratch)?;
                run_experiment(&task_set, &mut driver, &thresholds)?
            } else {
                return Err(bilingual(
                    ErrorCode::InvalidInput,
                    "experiment_driver_required",
                    "specify --usage-records <path> (production host usage records) or --offline-smoke (offline smoke fixture; zero paid calls)",
                    "請指定 --usage-records <path>（正式用量紀錄）或 --offline-smoke（離線煙霧測試，無付費呼叫）",
                ));
            };
            write_experiment_outputs(&report, &out_json, &out_table)?;
            Ok(serde_json::json!({
                "ok": true,
                "data": {
                    "schema_version": report.schema_version,
                    "v1_pass_rule_evaluated": report.v1_pass_rule_evaluated,
                    "v1_notice": report.v1_notice,
                    "all_rules_passed": report.all_rules_passed,
                    "out_json": out_json.display().to_string(),
                    "out_table": out_table.display().to_string(),
                }
            }))
        }
        _ => unreachable!(),
    }
}

/// Always construct the isolated child parser session (`<current_exe> --wefton-code-parse-child --batch`)
/// independent of executable filename so production builds and live structural queries ALWAYS parse
/// untrusted files inside `bwrap --unshare-net` + `prlimit` and fail closed if containment is unavailable.
pub(crate) fn production_isolated_parser(
    bounds: &IndexBounds,
) -> Result<IsolatedParserSession, WeftonError> {
    let exe = wefton_isolation_backends::self_executable::self_executable().map_err(|e| {
        bilingual(
            ErrorCode::Unsupported,
            "containment_unavailable",
            &format!("cannot resolve current executable for isolated parser: {e}"),
            &format!("無法取得目前執行檔路徑以啟動隔離解析子程序：{e}"),
        )
    })?;
    Ok(IsolatedParserSession::for_wefton_binary(exe, bounds))
}

#[cfg(test)]
mod wsl_outline_tests {
    #[test]
    fn translated_outline_is_inside_root() {
        use std::path::Path;
        let root = Path::new("/mnt/c/Project Name");
        assert_eq!(
            super::translated_outline_relative("/mnt/c/Project Name/src/a.rs", Some(root)).unwrap(),
            "src/a.rs"
        );
        assert!(
            super::translated_outline_relative("/mnt/c/Project Name/../other.rs", Some(root))
                .is_err()
        );
        assert!(
            super::translated_outline_relative("/mnt/c/Project Name-other/a.rs", Some(root))
                .is_err()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{execute_find_cli, normalize_path_prefix};
    use wefton_feature_ports::commands::GlobalContext;
    #[test]
    fn kind_flag_outside_symbol_and_refs_is_a_bilingual_error() {
        let context = GlobalContext {
            data_dir: std::env::temp_dir(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "test".into(),
        };
        for argv in [
            ["find", "text", "foo", "--kind=call"].as_slice(),
            ["find", "text", "foo", "--kind", "call"].as_slice(),
        ] {
            let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
            let err = execute_find_cli(&argv, &context).unwrap_err();
            assert!(
                err.message.contains("`--kind` is only supported")
                    && err.message.contains("僅支援"),
                "kind refusal stays bilingual: {}",
                err.message
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_full_path_filter_is_taken_from_the_worktree() {
        let root = std::path::Path::new("/mnt/c/Project Name");
        let inside = |path: &str| super::prefix_inside_root(Some(path.into()), Some(root));
        assert_eq!(
            inside("/mnt/c/Project Name/crates/store").unwrap().unwrap(),
            "crates/store"
        );
        assert_eq!(inside("crates/store").unwrap().unwrap(), "crates/store");
        assert!(inside("/mnt/c/Other/crates").is_err());
    }

    #[test]
    fn backslash_path_prefix_is_normalized() {
        assert_eq!(normalize_path_prefix("crates\\store\\"), "crates/store");
    }
}
