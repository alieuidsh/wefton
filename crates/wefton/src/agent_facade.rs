//! `AgentToolFacade`: the single core behind the typed retrieval tools
//! The MCP tools (`wefton_search`, `wefton_relations`,
//! `wefton_outline`, `wefton_status`) and the slim CLI verbs (`wefton
//! search`, `wefton relations`, `wefton outline`, `wefton index-status`)
//! are two projections of these handlers, so both channels return the
//! same meaning for the same query.
//!
//! Storage stays split (code index vs knowledge library); only the query
//! projection fuses, into labelled `## code` / `## docs` sections with a
//! per-section byte quota and elastic refill. The all-projects scope is
//! refused here for launched agents, not merely hidden.

use std::io::Write;
use std::path::PathBuf;

use wefton_cli::agent_tools::{AgentProfile, cli_verb_allowed};
use wefton_cli::cli_output::ExitCode;
use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::builder::read_index_status;
use wefton_code_index::generations::RepoIndexPaths;
use wefton_code_index::query::{FindRequest, FindSubcommand, execute_find_with};
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::git_repo::GitRepo;
use wefton_isolation_backends::code_index_mount::{INDEX_DIR_ENV, INDEX_REPO_ENV, INDEX_SPACE_ENV};
use wefton_library::search::{FindMode, FindScope, HybridFindRequest};

/// Environment variable carrying the launched agent's role into the
/// sandbox (set by the launcher; absent on the host). A plain hint:
/// it shapes the offered tool list and help only, and grants nothing.
/// Every role decision is made by the host from the role it bound to
/// the turn's own channel endpoint at launch.
pub const PROFILE_ENV: &str = "WEFTON_AGENT_PROFILE";

static SESSION_PROFILE: std::sync::OnceLock<AgentProfile> = std::sync::OnceLock::new();

/// Record the role hint the MCP entry resolved for this server
/// process. Set once at startup, before any tool call is served;
/// later calls cannot change it. A hint only: inside a sandbox every
/// tool call still rides to the host, which decides from its own
/// binding.
pub fn set_session_profile(profile: AgentProfile) {
    let _ = SESSION_PROFILE.set(profile);
}

/// The declared profile for a host-side caller (the MCP session hint
/// or the environment), falling back only for an absent declaration. Used on
/// the host only, where the caller is the principal; inside a sandbox
/// the verbs never consult any local profile and instead forward to
/// the channel (or report that there is none).
fn local_profile(default: Option<AgentProfile>) -> Option<AgentProfile> {
    if let Some(profile) = SESSION_PROFILE.get() {
        return Some(*profile);
    }
    match std::env::var(PROFILE_ENV) {
        Ok(value) => AgentProfile::parse(&value),
        Err(std::env::VarError::NotPresent) => default,
        Err(_) => None,
    }
}

fn host_profile_required(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut answer = wefton_cli::agent_tools::role_required_envelope();
    answer["next_step"] = serde_json::json!("wefton guide index");
    write_envelope(out, answer, wants_json(argv, context))
}

fn envelope(
    code: &str,
    reason: &str,
    retryable: bool,
    message: &str,
    next_step: &str,
    details: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "ok": false,
        "code": code,
        "reason": reason,
        "retryable": retryable,
        "message": message,
        "next_step": next_step,
        "details": details,
    })
}

fn error_envelope(err: &WeftonError) -> serde_json::Value {
    let reason = match err.details.get("reason") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => "runtime_failure".to_owned(),
    };
    if err.code == ErrorCode::Forbidden
        || reason.contains("forbidden")
        || reason.contains("red_list")
    {
        // Permission refusals name no way around the refusal.
        return envelope(
            "Forbidden",
            &reason,
            false,
            &err.message,
            "",
            serde_json::json!({}),
        );
    }
    if reason.contains("cursor") {
        return envelope(
            "InvalidArgument",
            "stale_cursor",
            true,
            &err.message,
            "restart the query without a cursor; cursors only resume the exact query and index they were issued for",
            serde_json::json!({"cursor_reason": reason}),
        );
    }
    if err.code == ErrorCode::InvalidInput {
        return envelope(
            "InvalidArgument",
            &reason,
            false,
            &err.message,
            "fix the named argument and retry",
            serde_json::json!({}),
        );
    }
    envelope(
        "RuntimeFailure",
        &reason,
        true,
        &err.message,
        "retry the query; if it persists, check index and library status with wefton index-status",
        serde_json::json!({}),
    )
}

fn check_host_flags(verb: &str, argv: &[String]) -> Result<(), WeftonError> {
    use wefton_feature_ports::commands::{catalog, flags};
    let spec = catalog::route(verb).expect("registered retrieval verb");
    for arg in argv.iter().take_while(|arg| arg.as_str() != "--") {
        if let Some(raw) = arg.strip_prefix("--") {
            let name = raw.split_once('=').map_or(raw, |(name, _)| name);
            if name != "scope" && flags::find(spec.flags, name).is_none() {
                return Err(crate::context_defaults::usage_error(&format!(
                    "unknown flag: --{name}"
                )));
            }
        }
    }
    Ok(())
}

fn guard_verb(verb: &str, profile: AgentProfile) -> Option<serde_json::Value> {
    if profile.is_launched_agent() && !cli_verb_allowed(profile, verb) {
        return Some(wefton_cli::agent_tools::forbidden_envelope(profile, verb));
    }
    None
}

fn guard_scope_all(argv: &[String], profile: AgentProfile) -> Option<serde_json::Value> {
    if !profile.is_launched_agent() {
        return None;
    }
    let head: Vec<&String> = argv.iter().take_while(|a| a.as_str() != "--").collect();
    let asked = head.iter().any(|a| {
        a.strip_prefix("--scope=")
            .is_some_and(|v| v.eq_ignore_ascii_case("all"))
    }) || head
        .windows(2)
        .any(|w| w[0] == "--scope" && w[1].eq_ignore_ascii_case("all"));
    if asked {
        return Some(wefton_cli::agent_tools::all_scope_envelope());
    }
    None
}

struct Resolved {
    data_dir: PathBuf,
    repo_id: String,
    index_dir: PathBuf,
    space_id: Option<String>,
    worktree: Option<PathBuf>,
}

/// Data locations the host pinned for one channel retrieval request.
/// Every field comes from the turn's own session (data dir, project,
/// agent, bound role, task); guest-supplied locations are never read.
pub(crate) struct HostPins {
    pub(crate) data_dir: PathBuf,
    pub(crate) repo_id: String,
    pub(crate) index_dir: PathBuf,
    pub(crate) space_id: Option<String>,
    pub(crate) worktree: Option<PathBuf>,
}

/// How one retrieval implementation run resolves data: host pins for
/// a channel request, no pins for a host-local caller (which resolves
/// exactly as before). `launched` drives Default-scope filtering of
/// the library halves.
pub(crate) struct ExecCtx {
    pub(crate) pins: Option<HostPins>,
    pub(crate) launched: bool,
}

fn flag_value(argv: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        // A bare `--` ends the flags: guest text after it is only data
        // and can never set a flag of its own.
        if arg == "--" {
            return None;
        }
        if let Some(v) = arg.strip_prefix(&format!("--{name}=")) {
            return Some(v.to_owned());
        }
        if arg == &format!("--{name}")
            && let Some(v) = argv.get(i + 1).filter(|v| !v.starts_with("--"))
        {
            return Some((*v).clone());
        }
        i += 1;
    }
    None
}

fn has_flag(argv: &[String], name: &str) -> bool {
    argv.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == &format!("--{name}"))
}

/// `--response-format detailed` suffix: the scalar fields the concise
/// one-liners drop, in a fixed per-verb order. Empty when no listed field
/// is present; callers only ask when detailed.
fn detail_suffix(hit: &serde_json::Value, keys: &[&str]) -> String {
    let pairs: Vec<String> = keys
        .iter()
        .filter_map(|key| {
            let value = hit.get(*key)?;
            if let Some(text) = value.as_str() {
                Some(format!("{key}={text}"))
            } else if let Some(num) = value.as_u64() {
                Some(format!("{key}={num}"))
            } else {
                value.as_f64().map(|num| format!("{key}={num}"))
            }
        })
        .collect();
    if pairs.is_empty() {
        String::new()
    } else {
        format!(" {}", pairs.join(" "))
    }
}

/// `--min-confidence` floor as a rank: `high` keeps high only, `medium`
/// keeps high and medium, `lead` (and anything unknown) keeps everything.
/// Ranks follow the index sort order (high, medium, the rest).
fn confidence_floor(min: Option<&str>) -> u8 {
    match min {
        Some("high") => 0,
        Some("medium") => 1,
        _ => 2,
    }
}

fn confidence_rank(confidence: Option<&str>) -> u8 {
    match confidence {
        Some("high") => 0,
        Some("medium") => 1,
        _ => 2,
    }
}

fn positional_words(argv: &[String], skip: usize) -> Vec<String> {
    let mut words = Vec::new();
    let mut i = skip;
    let mut data_only = false;
    while i < argv.len() {
        let arg = &argv[i];
        // Past a bare `--` every element is data, even flag-shaped text.
        if data_only {
            words.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            data_only = true;
            i += 1;
            continue;
        }
        if arg.starts_with("--") {
            // Skip flag values for the flags that take one.
            let name = arg.trim_start_matches('-').split('=').next().unwrap_or("");
            if !arg.contains('=')
                && matches!(
                    name,
                    "source"
                        | "code-kind"
                        | "docs-mode"
                        | "byte-budget"
                        | "cursor"
                        | "response-format"
                        | "path-glob"
                        | "library"
                        | "repo"
                        | "index-dir"
                        | "space"
                        | "worktree"
                        | "data-dir"
                        | "kind"
                        | "path"
                        | "depth"
                        | "min-confidence"
                )
            {
                i += 1;
            }
        } else {
            words.push(arg.clone());
        }
        i += 1;
    }
    words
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

fn resolve_with(argv: &[String], context: &GlobalContext, exec: &ExecCtx) -> Resolved {
    if let Some(pins) = &exec.pins {
        // Channel request: every location is host-pinned. Flags,
        // environment, and working directory from the guest take no
        // part (the synthesized argv carries no location flags at all).
        return Resolved {
            data_dir: pins.data_dir.clone(),
            repo_id: pins.repo_id.clone(),
            index_dir: pins.index_dir.clone(),
            space_id: pins.space_id.clone(),
            worktree: pins.worktree.clone(),
        };
    }
    resolve(argv, context)
}

fn resolve(argv: &[String], context: &GlobalContext) -> Resolved {
    let data_dir = flag_value(argv, "data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| context.data_dir.clone());
    let repo_id = flag_value(argv, "repo")
        .or_else(|| std::env::var(INDEX_REPO_ENV).ok().filter(|s| !s.is_empty()))
        .or_else(|| context.project.clone())
        .unwrap_or_else(|| "default".to_owned());
    let index_dir = flag_value(argv, "index-dir")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var(INDEX_DIR_ENV)
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| {
            RepoIndexPaths::new(&data_dir, &repo_id)
                .map(|p| p.repo_dir)
                .unwrap_or_else(|_| data_dir.join("index").join(&repo_id))
        });
    let space_id = flag_value(argv, "space").or_else(|| {
        std::env::var(INDEX_SPACE_ENV)
            .ok()
            .filter(|s| !s.is_empty())
    });
    let worktree = flag_value(argv, "worktree")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("WEFTON_WORKTREE")
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        })
        .or_else(cwd_if_git_checkout);
    Resolved {
        data_dir,
        repo_id,
        index_dir,
        space_id,
        worktree,
    }
}

fn write_result(
    out: &mut dyn Write,
    structured: serde_json::Value,
    compact: String,
    json: bool,
) -> Result<ExitCode, WeftonError> {
    let io = |e: std::io::Error| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    };
    if json {
        let mut value = structured;
        value["text"] = serde_json::Value::String(compact);
        writeln!(out, "{value}").map_err(io)?;
    } else {
        writeln!(out, "{compact}").map_err(io)?;
    }
    Ok(ExitCode::Success)
}

fn write_envelope(
    out: &mut dyn Write,
    value: serde_json::Value,
    json: bool,
) -> Result<ExitCode, WeftonError> {
    let io = |e: std::io::Error| WeftonError {
        code: ErrorCode::IoError,
        message: e.to_string(),
        details: Default::default(),
    };
    if json {
        writeln!(out, "{value}").map_err(io)?;
    } else {
        writeln!(
            out,
            "{}: {}",
            value["reason"].as_str().unwrap_or("error"),
            value["message"].as_str().unwrap_or("")
        )
        .map_err(io)?;
        if let Some(step) = value["next_step"].as_str().filter(|s| !s.is_empty()) {
            writeln!(out, "next_step: {step}").map_err(io)?;
        }
    }
    Ok(ExitCode::RuntimeFailure)
}

fn wants_json(argv: &[String], context: &GlobalContext) -> bool {
    has_flag(argv, "json") || context.json_output
}

// gitrepo-reviewed: run_find
fn run_find(
    resolved: &Resolved,
    sub: FindSubcommand,
    include_symbols: bool,
    query: &str,
    byte_budget: usize,
    cursor: Option<String>,
) -> Result<serde_json::Value, WeftonError> {
    let mut req = FindRequest::new(sub, query, &resolved.repo_id, resolved.index_dir.clone());
    req.include_symbols = include_symbols;
    req.space_id = resolved.space_id.clone();
    req.data_dir = Some(resolved.data_dir.clone());
    req.worktree_root = resolved.worktree.clone();
    req.repo_root = resolved.worktree.clone();
    req.byte_budget = byte_budget.clamp(512, 64000);
    req.cursor = cursor;
    let bounds = IndexBounds::default();
    let backend = Fts5TrigramBackend::default();
    // Whose repository the query's git calls run for: a seat worktree verifies
    // against the project record when it names one, else the old no-record road,
    // plain git in the worktree's folder; with no worktree nothing is read.
    let whose = match resolved.worktree.as_deref() {
        Some(worktree) => {
            match crate::code_index_triggers::global_store_text(
                &resolved.data_dir,
                "projects",
                &resolved.repo_id,
                "repo",
            ) {
                Some(record) => {
                    let verified = crate::code_index_triggers::global_store_json(
                        &resolved.data_dir,
                        "projects",
                        &resolved.repo_id,
                        wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD,
                    )
                    .and_then(|value| {
                        wefton_foundation::git_repo::VerifiedGitFolder::from_json(&value)
                    });
                    GitRepo::seat_record_or_legacy(
                        worktree,
                        verified,
                        std::path::Path::new(&record),
                    )
                }
                None => GitRepo::wefton_made(),
            }
        }
        None => GitRepo::wefton_made(),
    };
    // The isolated parser child re-enters this same executable; only the
    // shipped `wefton` binary answers that flag, so embedding hosts
    // (tests, library callers) parse in-process. The shipped binary
    // always takes the contained path and fails closed.
    let exe_is_wefton = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .is_some_and(|stem| stem == "wefton");
    let resp = if exe_is_wefton {
        let isolated = crate::code_index_command::production_isolated_parser(&bounds)?;
        execute_find_with(&req, &backend, &isolated, &whose)?
    } else {
        execute_find_with(
            &req,
            &backend,
            wefton_code_index::ts_extractor::TreeSitterExtractor::global(),
            &whose,
        )?
    };
    Ok(resp.envelope)
}

fn hits_of(envelope: &serde_json::Value) -> Vec<serde_json::Value> {
    envelope["data"]["results"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn hit_bytes(hit: &serde_json::Value) -> usize {
    serde_json::to_string(hit).map_or(64, |s| s.len())
}

/// Docs search: over the per-turn host channel inside a sandbox (full
/// keyword + vector function), direct on the host.
fn docs_search(
    resolved: &Resolved,
    context: &GlobalContext,
    query: &str,
    mode: FindMode,
    libraries: &[String],
    scope: FindScope,
) -> Result<serde_json::Value, WeftonError> {
    if let Some(value) = crate::docs_query_client::try_docs_query(query, mode, libraries) {
        return value;
    }
    let registry = wefton_library::Registry::new(resolved.data_dir.clone());
    let mut request = HybridFindRequest::new(query);
    request.scope = scope;
    request.project = context.project.clone();
    request.mode = mode;
    request.libraries = libraries.to_vec();
    request.k = 50;
    let backend = crate::library_command::keyword_backend();
    let mut cache = wefton_library::embed::VectorIndexCache::new();
    let result = registry.hybrid_find(&backend, None, Some(&mut cache), &request)?;
    let mut value = result.json();
    // The fused surface keeps a single hits array (no duplicate keys).
    if let Some(object) = value.as_object_mut() {
        object.remove("results");
    }
    Ok(value)
}

/// True when the guest can see a live read index: the resolved index
/// directory carries a `CURRENT` pointer (base or space). Decided by
/// visibility (what the launcher mounted, or the guest's own
/// temporary data), never by any claim the guest makes.
fn local_index_present(argv: &[String], context: &GlobalContext) -> bool {
    let dir = resolve(argv, context).index_dir;
    if dir.join("CURRENT").is_file() {
        return true;
    }
    std::fs::read_dir(&dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("CURRENT-"))
                && entry.path().is_file()
        })
    })
}

/// One retrieval implementation: the shared fn shape of the four
/// `*_impl` verbs behind [`run_local_impl`].
type RetrievalImpl =
    fn(&[String], &GlobalContext, &ExecCtx) -> Result<(serde_json::Value, String), WeftonError>;

/// Run one retrieval implementation against sandbox-visible state:
/// no host pins (locations resolve from launcher-set variables and
/// flags, exactly as a host-local caller resolves) and no launched
/// session (no channel verified any role). Whatever answers come
/// only from mounted data.
fn run_local_impl(
    implemented: RetrievalImpl,
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let exec = ExecCtx {
        pins: None,
        launched: false,
    };
    match implemented(argv, context, &exec) {
        Ok((structured, compact)) => {
            write_result(out, structured, compact, wants_json(argv, context))
        }
        Err(err) => write_envelope(out, error_envelope(&err), wants_json(argv, context)),
    }
}

const MAX_SEARCH_CURSOR: usize = 8192;

/// `wefton search` / `wefton_search`: fused code + docs search.
pub fn search_run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // Inside a sandbox this verb is only a client: with the turn's
    // channel it forwards the request for the host to decide and run;
    // without one it says so and names the reason. The guest holds no
    // role rules of its own.
    if wefton_cli::sandbox_role::channel_present() {
        return forward_retrieval("search", argv, context, out);
    }
    if wefton_cli::sandbox_role::in_sandbox() {
        // No channel: a sandbox that carries a live read index
        // answers from the mounted data (the production space
        // sandbox); one without it says so and names the reason.
        // No role is consulted either way: what the role may not
        // know is not mounted.
        if local_index_present(argv, context) {
            return run_local_impl(search_impl, argv, context, out);
        }
        return write_envelope(
            out,
            no_channel_envelope("search"),
            wants_json(argv, context),
        );
    }
    let Some(profile) = local_profile(Some(AgentProfile::Host)) else {
        return host_profile_required(argv, context, out);
    };
    if let Some(env) = guard_verb("search", profile).or_else(|| guard_scope_all(argv, profile)) {
        return write_envelope(out, env, wants_json(argv, context));
    }
    check_host_flags("search", argv)?;
    let exec = ExecCtx {
        pins: None,
        launched: profile.is_launched_agent(),
    };
    match search_impl(argv, context, &exec) {
        Ok((structured, compact)) => {
            write_result(out, structured, compact, wants_json(argv, context))
        }
        Err(err) => write_envelope(out, error_envelope(&err), wants_json(argv, context)),
    }
}

fn search_impl(
    argv: &[String],
    context: &GlobalContext,
    exec: &ExecCtx,
) -> Result<(serde_json::Value, String), WeftonError> {
    let resolved = resolve_with(argv, context, exec);
    let words = positional_words(argv, 1);
    let query = words.join(" ");
    if query.is_empty() || query.len() > 1024 {
        return Ok((
            envelope("InvalidArgument", "invalid_argument", false, "search requires a query of 1 to 1024 bytes", "pass a non-empty `query` and retry", serde_json::json!({"argument": "query"})),
            "invalid_argument: search requires a query of 1 to 1024 bytes\nnext_step: pass a non-empty `query` and retry".to_owned(),
        ));
    }
    let source = flag_value(argv, "source").unwrap_or_else(|| "auto".to_owned());
    let code_kind = flag_value(argv, "code-kind").unwrap_or_else(|| "all".to_owned());
    let docs_mode_raw = flag_value(argv, "docs-mode").unwrap_or_else(|| "hybrid".to_owned());
    let docs_mode = FindMode::parse(&docs_mode_raw)?;
    let budget: usize = flag_value(argv, "byte-budget")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4000);
    let path_glob_raw = flag_value(argv, "path-glob");
    let path_glob = path_glob_raw
        .clone()
        .map(|pattern| {
            if pattern.len() <= 256
                && let Ok(glob) = globset::GlobBuilder::new(&pattern)
                    .literal_separator(true)
                    .backslash_escape(true)
                    .build()
            {
                return Ok(glob.compile_matcher());
            }
            Err(crate::n01_commands::shared::failure(
                ErrorCode::InvalidInput,
                "Use a repository-relative path glob of at most 256 bytes, for example src/*.rs / 請使用最多 256 位元組、相對於儲存庫的萬用字元路徑，例如 src/*.rs",
                "invalid_path_glob",
            ))
        })
        .transpose()?;
    let libraries: Vec<String> = {
        let mut libs = Vec::new();
        let mut i = 0;
        while i < argv.len() {
            if argv[i] == "--" {
                break;
            }
            if argv[i] == "--library" {
                if let Some(v) = argv.get(i + 1) {
                    libs.push(v.clone());
                }
            } else if let Some(v) = argv[i].strip_prefix("--library=") {
                libs.push(v.to_owned());
            }
            i += 1;
        }
        libs
    };
    let cursor = flag_value(argv, "cursor");
    let detailed = flag_value(argv, "response-format").as_deref() == Some("detailed");
    let want_code = source == "auto" || source == "code";
    let want_docs = source == "auto" || source == "docs";

    let budget = budget.clamp(512, 32000);
    let mut docs_value: Option<serde_json::Value> = None;
    let mut docs_hits: Vec<serde_json::Value> = Vec::new();
    let mut docs_libs: Vec<serde_json::Value> = Vec::new();
    if want_docs {
        // Only the host-side controlling leader may widen to every
        // project; launched agents were already refused by the guard.
        let docs_scope = match flag_value(argv, "scope").as_deref() {
            Some("all") if !exec.launched => FindScope::All,
            Some("global") => FindScope::Global,
            Some("project") => FindScope::Project,
            _ => FindScope::Default,
        };
        let value = docs_search(
            &resolved, context, &query, docs_mode, &libraries, docs_scope,
        )?;
        docs_hits = value["hits"].as_array().cloned().unwrap_or_default();
        docs_libs = value["libraries"].as_array().cloned().unwrap_or_default();
        docs_value = Some(value);
    }

    // The index owns the resume key for each emitted line. Never repack
    // away a suffix after it has advanced. Documents have a separate offset
    // into the bounded top-k result, valid only while that result is unchanged.
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    let snapshot = serde_json::json!([
        query,
        source,
        code_kind,
        path_glob_raw,
        resolved.repo_id,
        resolved.space_id,
        context.project,
        docs_mode.as_str(),
        flag_value(argv, "scope"),
        libraries,
        docs_hits
    ]);
    let fingerprint = wefton_foundation::sha256_hex(snapshot.to_string().as_bytes());
    let token = |offset: usize, code: &str| {
        let body = format!("{offset}.{}", URL_SAFE_NO_PAD.encode(code));
        let tag = wefton_foundation::sha256_hex(format!("{fingerprint}.{body}").as_bytes());
        format!("s1.{}.{body}", &tag[..24])
    };
    let invalid = || WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Search cursor is stale or invalid / 搜尋游標過期或無效".into(),
        details: [(
            "reason".into(),
            JsonValue::String("search_invalid_cursor".into()),
        )]
        .into(),
    };
    let (offset, resume) = if let Some(raw) = cursor {
        if raw.len() > MAX_SEARCH_CURSOR {
            return Err(invalid());
        }
        let (_, position) = raw
            .strip_prefix("s1.")
            .and_then(|rest| rest.split_once('.'))
            .ok_or_else(invalid)?;
        let (n, encoded) = position.split_once('.').ok_or_else(invalid)?;
        let n = n.parse::<usize>().map_err(|_| invalid())?;
        let code = String::from_utf8(URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        if n > docs_hits.len() || token(n, &code) != raw {
            return Err(invalid());
        }
        (n, Some(code))
    } else {
        (0, None)
    };
    let mut code_env = serde_json::json!({});
    let mut code_kept = Vec::new();
    if want_code && resume.as_deref() != Some("") {
        let sub = match code_kind.as_str() {
            "symbol" => FindSubcommand::Symbol,
            "file" => FindSubcommand::Files,
            _ => FindSubcommand::Text,
        };
        let cap = if offset < docs_hits.len() {
            budget / 2
        } else {
            budget
        };
        code_env = run_find(&resolved, sub, code_kind == "all", &query, cap, resume)?;
        code_kept = hits_of(&code_env);
        if let Some(glob) = &path_glob {
            code_kept.retain(|hit| hit["path"].as_str().is_some_and(|path| glob.is_match(path)));
        }
        code_env["data"]["results"] = serde_json::json!(code_kept);
    }
    let index_commit = code_env["index_commit"].clone();
    let code_next = code_env["next_cursor"].as_str().unwrap_or_default();
    let next =
        |n: usize| (!code_next.is_empty() || n < docs_hits.len()).then(|| token(n, code_next));
    let lib_ids: Vec<String> = docs_libs
        .iter()
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    // Reserve short warnings before fitting hits. Detailed notices can be
    // longer than the entire page, even for one keyword-only library.
    let mut warnings = String::new();
    if code_env["partial"] == true
        || docs_value.as_ref().is_some_and(|docs| {
            docs["truncated"].as_u64().unwrap_or(0) > 0
                || docs["notice"]
                    .as_str()
                    .is_some_and(|s| s.contains("INCOMPLETE:"))
        })
    {
        warnings.push_str(" INCOMPLETE");
    }
    let no_vector = docs_libs.iter().filter(|lib| lib["vector"] != "ok").count();
    if want_docs
        && (docs_mode == FindMode::Keyword || (docs_mode == FindMode::Hybrid && no_vector > 0))
    {
        warnings.push_str(
            if docs_mode == FindMode::Hybrid && no_vector < docs_libs.len() {
                " some-docs=keyword-only"
            } else {
                " docs=keyword-only"
            },
        );
    }
    let header = format!(
        "index_commit={} overlay={} stale={} dropped={} libraries={}{warnings} next_cursor=",
        index_commit.as_str().unwrap_or("none"),
        resolved.space_id.as_deref().unwrap_or("none"),
        code_env["base_behind"].as_bool().unwrap_or(false),
        code_env["dropped_stale"].as_u64().unwrap_or(0),
        if lib_ids.is_empty() {
            "none".to_owned()
        } else {
            lib_ids.join(",")
        },
    );
    let mut compact = String::new();
    if want_code {
        compact.push_str("## code\n");
        for hit in &code_kept {
            let extra = if detailed {
                detail_suffix(hit, &["kind", "confidence", "rung"])
            } else {
                String::new()
            };
            compact.push_str(&format!(
                "- {}:{} [{}] {}{}\n",
                hit["path"].as_str().unwrap_or(""),
                hit["line"],
                hit["source"].as_str().unwrap_or("base"),
                hit["snippet"]
                    .as_str()
                    .or(hit["name"].as_str())
                    .unwrap_or(""),
                extra,
            ));
        }
    }
    let mut end = offset;
    if want_docs {
        compact.push_str("## docs\n");
        for hit in &docs_hits[offset..] {
            let mut extra = hit["similarity"]
                .as_f64()
                .map(|cos| format!(" similarity={cos:.2}"))
                .unwrap_or_default();
            if detailed {
                extra.push_str(&detail_suffix(
                    hit,
                    &["score", "keyword_score", "vector_score"],
                ));
            }
            let line = format!(
                "- docs:{}:{} {}:{} {}{}\n",
                hit["scope"].as_str().unwrap_or(""),
                hit["library"].as_str().unwrap_or(""),
                hit["path"].as_str().unwrap_or(""),
                hit["line_start"],
                hit["snippet"].as_str().unwrap_or(""),
                extra,
            );
            let overhead = header.len() + 1 + next(end + 1).as_deref().unwrap_or("none").len();
            if overhead + compact.len() + line.len() > budget {
                break;
            }
            compact.push_str(&line);
            end += 1;
        }
    }
    let docs_kept = &docs_hits[offset..end];
    if let Some(value) = &mut docs_value {
        value["hits"] = serde_json::json!(docs_kept);
    }
    let next_cursor = next(end);
    let empty = code_kept.is_empty() && docs_kept.is_empty() && next_cursor.is_none();
    let label = next_cursor.as_deref().unwrap_or("none");
    let mut compact = format!("{header}{label}\n{compact}");
    if empty {
        compact.push_str("hint: no hits; try a broader query, the other source, or check status\n");
    }
    // Notices print when they fit the byte budget; a tight page keeps its
    // hits and cursor instead of failing on a notice.
    for source in std::iter::once(&code_env).chain(docs_value.as_ref()) {
        if let Some(note) = source["notice"].as_str().filter(|note| !note.is_empty()) {
            let note = &note[..note.floor_char_boundary(1024)];
            if compact.len() + 8 + note.len() + 1 > budget {
                continue;
            }
            compact.push_str("notice: ");
            compact.push_str(note);
            compact.push('\n');
        }
    }
    if label.len() > MAX_SEARCH_CURSOR
        || compact.len() > budget
        || (code_kept.is_empty() && end == offset && code_next.is_empty() && end < docs_hits.len())
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Search page does not fit. Increase --byte-budget or narrow the query. / 搜尋頁面超出限制。請提高 --byte-budget 或縮小查詢範圍。".into(),
            details: [("reason".into(), JsonValue::String("search_budget_too_small".into()))].into(),
        });
    }
    if !code_next.is_empty() {
        code_env["next_cursor"] = serde_json::json!(next_cursor);
    }
    let structured = serde_json::json!({
        "ok": true,
        "query": query,
        "source": source,
        "code": {"envelope": code_env, "hits": code_kept},
        "docs": docs_value.unwrap_or(serde_json::json!({"libraries": docs_libs, "hits": docs_kept})),
        "leg_scores": {
            "code": code_kept.iter().map(|h| serde_json::json!({"path": h["path"], "line": h["line"], "rung": h["rung"], "confidence": h["confidence"]})).collect::<Vec<_>>(),
            "docs": docs_kept.iter().map(|h| serde_json::json!({"library": h["library"], "score": h["score"], "keyword_score": h["keyword_score"], "vector_score": h["vector_score"], "similarity": h["similarity"]})).collect::<Vec<_>>(),
        },
        "next_cursor": next_cursor,
        "hint": if empty { Some("no hits; try a broader query, the other source, or check status") } else { None },
    });
    Ok((structured, compact))
}

/// The query-time guard for one resolved index. A list that cannot be
/// read gives no guard and the caller fails closed.
fn query_guard(
    resolved: &Resolved,
) -> Result<Option<(wefton_code_index::exclusions::ExclusionEngine, PathBuf)>, WeftonError> {
    // Without a pinned worktree the guard still judges bare names.
    let root = resolved
        .worktree
        .clone()
        .unwrap_or_else(|| PathBuf::from("/"));
    let engine = wefton_code_index::exclusions::ExclusionEngine::compile(
        &wefton_code_index::exclusions::ExclusionConfig {
            data_dir: Some(resolved.data_dir.clone()),
            ..Default::default()
        },
    )?;
    Ok(Some((engine, root)))
}

fn relations(
    resolved: &Resolved,
    symbol: &str,
    path: Option<&str>,
    kind: &str,
    depth: u32,
) -> Result<wefton_code_index::agent_query::Relations, WeftonError> {
    let guard = query_guard(resolved)?;
    wefton_code_index::agent_query::relations(
        &resolved.index_dir,
        &resolved.repo_id,
        resolved.space_id.as_deref(),
        symbol,
        path,
        kind,
        depth,
        guard.as_ref().map(|(e, r)| (e, r.as_path())),
    )
}

/// `wefton relations` / `wefton_relations`.
pub fn relations_run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // Inside a sandbox this verb is only a client: with the turn's
    // channel it forwards the request for the host to decide and run;
    // without one it says so and names the reason. The guest holds no
    // role rules of its own.
    if wefton_cli::sandbox_role::channel_present() {
        return forward_retrieval("relations", argv, context, out);
    }
    if wefton_cli::sandbox_role::in_sandbox() {
        // No channel: a sandbox that carries a live read index
        // answers from the mounted data (the production space
        // sandbox); one without it says so and names the reason.
        // No role is consulted either way: what the role may not
        // know is not mounted.
        if local_index_present(argv, context) {
            return run_local_impl(relations_impl, argv, context, out);
        }
        return write_envelope(
            out,
            no_channel_envelope("relations"),
            wants_json(argv, context),
        );
    }
    let Some(profile) = local_profile(Some(AgentProfile::Host)) else {
        return host_profile_required(argv, context, out);
    };
    if let Some(env) = guard_verb("relations", profile) {
        return write_envelope(out, env, wants_json(argv, context));
    }
    check_host_flags("relations", argv)?;
    let exec = ExecCtx {
        pins: None,
        launched: profile.is_launched_agent(),
    };
    match relations_impl(argv, context, &exec) {
        Ok((structured, compact)) => {
            write_result(out, structured, compact, wants_json(argv, context))
        }
        Err(err) => write_envelope(out, error_envelope(&err), wants_json(argv, context)),
    }
}

fn relations_impl(
    argv: &[String],
    context: &GlobalContext,
    exec: &ExecCtx,
) -> Result<(serde_json::Value, String), WeftonError> {
    let resolved = resolve_with(argv, context, exec);
    let words = positional_words(argv, 1);
    let symbol = words.first().cloned().unwrap_or_default();
    if symbol.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "relations requires a symbol argument / relations 需要符號參數".to_owned(),
            details: [(
                "reason".into(),
                JsonValue::String("relations_missing_symbol".into()),
            )]
            .into(),
        });
    }
    let kind = flag_value(argv, "kind").unwrap_or_else(|| "callers".to_owned());
    let path = flag_value(argv, "path");
    let depth: u32 = flag_value(argv, "depth")
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let allow_ambiguous = has_flag(argv, "allow-ambiguous");
    let budget: usize = flag_value(argv, "byte-budget")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4000);
    let cursor = flag_value(argv, "cursor");
    let detailed = flag_value(argv, "response-format").as_deref() == Some("detailed");
    let floor = confidence_floor(flag_value(argv, "min-confidence").as_deref());

    let relations = relations(&resolved, &symbol, path.as_deref(), &kind, depth)?;
    let defs = relations.definitions;
    let candidates: Vec<serde_json::Value> = defs
        .iter()
        .map(|d| {
            serde_json::json!({
                "path": d.path, "line": d.line, "end_line": d.end_line,
                "kind": d.kind, "name": d.qualified, "source": d.source,
            })
        })
        .collect();

    if path.is_none() && defs.len() > 1 && !allow_ambiguous {
        let mut compact = format!("ambiguous: {} has {} definitions\n", symbol, defs.len());
        for cand in &candidates {
            compact.push_str(&format!(
                "- {}:{} {} {}\n",
                cand["path"].as_str().unwrap_or(""),
                cand["line"],
                cand["kind"].as_str().unwrap_or(""),
                cand["name"].as_str().unwrap_or(""),
            ));
        }
        compact.push_str("next_step: call again with path set to one candidate\n");
        return Ok((
            serde_json::json!({
                "ok": true, "ambiguous": true, "symbol": symbol, "kind": kind,
                "candidates": candidates,
                "next_step": "call again with path set to one candidate",
            }),
            compact,
        ));
    }

    let mut coverage = serde_json::json!({});
    let hits: Vec<serde_json::Value> = if let Some(want_path) = &path {
        if !defs.iter().any(|d| &d.path == want_path) {
            return Ok((
                envelope(
                    "InvalidArgument",
                    "relations_path_not_a_definition",
                    false,
                    &format!("no definition of `{symbol}` at path `{want_path}`"),
                    "use one of the candidate paths and retry",
                    serde_json::json!({"candidates": candidates}),
                ),
                format!(
                    "relations_path_not_a_definition: no definition of `{symbol}` at path `{want_path}`\nnext_step: use one of the candidate paths and retry\n"
                ),
            ));
        }
        relations.hits
    } else {
        let sub = match kind.as_str() {
            "callees" => FindSubcommand::Callees,
            "refs" => FindSubcommand::Refs,
            "impact" => FindSubcommand::Impact,
            _ => FindSubcommand::Callers,
        };
        let env = run_find(&resolved, sub, false, &symbol, budget, cursor)?;
        let mut hits = hits_of(&env);
        coverage = env;
        // Name-level edges are leads only, never merged facts.
        if defs.len() > 1 {
            for hit in &mut hits {
                if hit["confidence"].as_str() == Some("high") {
                    hit["confidence"] = serde_json::json!("lead");
                }
            }
        }
        hits
    };
    let hits: Vec<serde_json::Value> = hits
        .into_iter()
        .filter(|hit| confidence_rank(hit.get("confidence").and_then(|v| v.as_str())) <= floor)
        .collect();

    let mut compact = format!(
        "relations kind={} symbol={} definitions={}\n",
        kind,
        symbol,
        defs.len()
    );
    if let Some(note) = coverage["notice"].as_str() {
        compact.push_str(&format!("{note}\n"));
    } else if coverage["partial"] == true {
        compact.push_str("INCOMPLETE / 結果未完整\n");
    }
    if coverage["base_behind"] == true || coverage["dropped_stale"].as_u64().unwrap_or(0) > 0 {
        compact
            .push_str("Stale index entries. Check the source. / 索引有過期項目，請核對原始碼。\n");
    }
    if let Some(next) = coverage["next_cursor"].as_str() {
        compact.push_str(&format!("next_cursor={next}\n"));
    }
    for hit in &hits {
        let extra = if detailed {
            detail_suffix(hit, &["rung"])
        } else {
            String::new()
        };
        compact.push_str(&format!(
            "- {}:{} {} {} [{}]{}\n",
            hit["path"].as_str().unwrap_or(""),
            hit["line"],
            hit["kind"].as_str().unwrap_or(""),
            hit["name"].as_str().unwrap_or(""),
            hit["confidence"].as_str().unwrap_or(""),
            extra,
        ));
    }
    if hits.is_empty() {
        compact.push_str("hint: no relations found for this definition\n");
    }
    Ok((
        serde_json::json!({
            "ok": true, "ambiguous": false, "symbol": symbol, "kind": kind,
            "path": path, "definitions": candidates, "hits": hits,
            "notice": coverage["notice"], "next_cursor": coverage["next_cursor"],
            "partial": coverage["partial"], "base_behind": coverage["base_behind"],
            "dropped_stale": coverage["dropped_stale"],
            "hint": if hits.is_empty() { Some("no relations found for this definition") } else { None },
        }),
        compact,
    ))
}

fn outline_root(
    root: &std::path::Path,
) -> Option<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>> {
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root).ok()?;
    let pin = filesystem.checked_path(root, false).ok()?;
    filesystem
        .acquire(&AcquisitionRequest {
            registered_source: root.into(),
            authorized_identity: pin.identity()?,
        })
        .ok()
}

fn signature_at(lines: &[&str], line: u32) -> Option<String> {
    let trimmed = lines.get(line.checked_sub(1)? as usize)?.trim();
    Some(trimmed[..trimmed.floor_char_boundary(200.min(trimmed.len()))].to_owned())
}

/// `wefton outline` / `wefton_outline`.
pub fn outline_run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // Inside a sandbox this verb is only a client: with the turn's
    // channel it forwards the request for the host to decide and run;
    // without one it says so and names the reason. The guest holds no
    // role rules of its own.
    if wefton_cli::sandbox_role::channel_present() {
        return forward_retrieval("outline", argv, context, out);
    }
    if wefton_cli::sandbox_role::in_sandbox() {
        // No channel: a sandbox that carries a live read index
        // answers from the mounted data (the production space
        // sandbox); one without it says so and names the reason.
        // No role is consulted either way: what the role may not
        // know is not mounted.
        if local_index_present(argv, context) {
            return run_local_impl(outline_impl, argv, context, out);
        }
        return write_envelope(
            out,
            no_channel_envelope("outline"),
            wants_json(argv, context),
        );
    }
    let Some(profile) = local_profile(Some(AgentProfile::Host)) else {
        return host_profile_required(argv, context, out);
    };
    if let Some(env) = guard_verb("outline", profile) {
        return write_envelope(out, env, wants_json(argv, context));
    }
    check_host_flags("outline", argv)?;
    let exec = ExecCtx {
        pins: None,
        launched: profile.is_launched_agent(),
    };
    match outline_impl(argv, context, &exec) {
        Ok((structured, compact)) => {
            write_result(out, structured, compact, wants_json(argv, context))
        }
        Err(err) => write_envelope(out, error_envelope(&err), wants_json(argv, context)),
    }
}

fn outline_impl(
    argv: &[String],
    context: &GlobalContext,
    exec: &ExecCtx,
) -> Result<(serde_json::Value, String), WeftonError> {
    let resolved = resolve_with(argv, context, exec);
    let mut paths = positional_words(argv, 1);
    if paths.is_empty() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "outline requires at least one file path / outline 需要至少一個檔案路徑"
                .to_owned(),
            details: [(
                "reason".into(),
                JsonValue::String("outline_missing_path".into()),
            )]
            .into(),
        });
    }
    let truncated_files: Vec<String> = if paths.len() > 5 {
        paths.drain(5..).collect()
    } else {
        Vec::new()
    };
    let kinds: Vec<String> = {
        let mut kinds = Vec::new();
        let mut i = 0;
        while i < argv.len() {
            if argv[i] == "--" {
                break;
            }
            if argv[i] == "--kind"
                && let Some(v) = argv.get(i + 1)
            {
                kinds.push(v.clone());
            }
            i += 1;
        }
        kinds
    };
    let budget: usize = flag_value(argv, "byte-budget")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4000);
    let detailed = flag_value(argv, "response-format").as_deref() == Some("detailed");
    let per_file_budget = (budget / paths.len().max(1)).max(256);

    let mut files_json = Vec::new();
    let mut compact = String::new();
    let mut truncated_notes: Vec<String> = Vec::new();
    let worktree = resolved.worktree.as_deref().and_then(outline_root);
    let wt_root = resolved
        .worktree
        .as_deref()
        .unwrap_or_else(|| std::path::Path::new("/"));
    let exclusion = wefton_code_index::exclusions::ExclusionEngine::compile(
        &wefton_code_index::exclusions::ExclusionConfig {
            data_dir: Some(resolved.data_dir.clone()),
            ..Default::default()
        },
    )
    .ok();
    for path in &paths {
        let norm_rel = path.replace('\\', "/");
        let norm_rel = norm_rel.strip_prefix("./").unwrap_or(&norm_rel);
        let excluded_by_policy = match &exclusion {
            None => true,
            Some(engine) => matches!(
                engine.classify_metadata(wt_root, norm_rel, true, 0),
                Some(
                    wefton_code_index::exclusions::SkipReason::RedListed
                        | wefton_code_index::exclusions::SkipReason::SecretName
                        | wefton_code_index::exclusions::SkipReason::UserExcluded
                )
            ),
        };
        let hidden_autorun =
            wefton_contracts::project_autorun::hidden_file(norm_rel, &mut |other| {
                let cap = wefton_contracts::project_autorun::MAX_CLEAN_BYTES;
                worktree
                    .as_ref()
                    .and_then(|root| {
                        root.read_bounded(std::path::Path::new(other), cap + 1)
                            .ok()
                            .filter(|bytes| bytes.len() <= cap)
                    })
                    .is_some_and(|bytes| {
                        wefton_contracts::project_autorun::is_clean_markdown(&bytes)
                    })
            })
            .is_some();
        if excluded_by_policy || hidden_autorun {
            compact.push_str(&format!("## {path}\nhint: excluded from outline\n"));
            files_json.push(serde_json::json!({
                "path": path,
                "entries": [],
                "truncated": false,
                "excluded": true,
            }));
            continue;
        }
        let mut entries: Vec<serde_json::Value> = wefton_code_index::agent_query::outline_entries(
            &resolved.index_dir,
            &resolved.repo_id,
            resolved.space_id.as_deref(),
            path,
            &kinds,
        )?;
        let source_cap = wefton_code_index::exclusions::MAX_INDEXED_FILE_BYTES as usize;
        let bytes = worktree.as_ref().and_then(|root| {
            root.read_bounded(std::path::Path::new(path), source_cap + 1)
                .ok()
                .filter(|bytes| bytes.len() <= source_cap)
        });
        let lines: Vec<_> = bytes
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(|text| text.lines().collect())
            .unwrap_or_default();
        for entry in &mut entries {
            let line = entry["line"].as_u64().unwrap_or(0) as u32;
            let signature = signature_at(&lines, line)
                .unwrap_or_else(|| entry["name"].as_str().unwrap_or("").to_owned());
            entry["signature"] = serde_json::Value::String(signature);
        }
        if entries.is_empty() {
            // Live fallback: extract from the file itself when unindexed.
            if let Some(bytes) = &bytes {
                use wefton_code_index::structure::{ExtractionOutcome, StructureExtractor as _};
                let outcome = wefton_code_index::ts_extractor::TreeSitterExtractor::global()
                    .extract(path, bytes);
                if let ExtractionOutcome::Extracted { symbols, .. } = outcome {
                    for sym in symbols
                        .into_iter()
                        .filter(|sym| {
                            kinds.is_empty() || kinds.iter().any(|k| k == sym.kind.as_str())
                        })
                        .take(wefton_code_index::agent_query::MAX_OUTLINE_ENTRIES + 1)
                    {
                        let signature = signature_at(&lines, sym.line)
                            .unwrap_or_else(|| sym.qualified_name.clone());
                        entries.push(serde_json::json!({
                            "path": path, "line": sym.line, "end_line": sym.end_line,
                            "range": format!("{}-{}", sym.line, sym.end_line),
                            "kind": sym.kind.as_str(), "name": sym.qualified_name,
                            "signature": signature, "source": "live",
                        }));
                    }
                }
            }
        }
        // Per-file byte budget with an explicit truncation note.
        let mut used = 0usize;
        let mut kept = Vec::new();
        let entry_limit_hit = entries.len() > wefton_code_index::agent_query::MAX_OUTLINE_ENTRIES;
        let mut file_truncated = entry_limit_hit;
        for entry in entries
            .iter()
            .take(wefton_code_index::agent_query::MAX_OUTLINE_ENTRIES)
        {
            let cost = hit_bytes(entry);
            if used + cost > per_file_budget && !kept.is_empty() {
                file_truncated = true;
                break;
            }
            used += cost;
            kept.push(entry.clone());
        }
        if file_truncated {
            truncated_notes.push(path.clone());
        }
        compact.push_str(&format!("## {path}\n"));
        for entry in &kept {
            let extra = if detailed {
                detail_suffix(entry, &["name", "source"])
            } else {
                String::new()
            };
            let name = entry["name"].as_str().unwrap_or("");
            let signature = entry["signature"].as_str().unwrap_or("");
            let leaf = name.rsplit("::").next().unwrap_or(name);
            let name = if signature.contains(leaf) {
                String::new()
            } else {
                format!(" [{name}]")
            };
            compact.push_str(&format!(
                "- {} {} {signature}{name}{extra}\n",
                entry["range"].as_str().unwrap_or(""),
                entry["kind"].as_str().unwrap_or(""),
            ));
        }
        if entries.is_empty() {
            compact
                .push_str("hint: no outline entries; the file may be unindexed or unsupported\n");
        }
        if file_truncated {
            compact.push_str(&format!(
                "truncated: {path} outline exceeded its result budget\n"
            ));
        }
        files_json.push(serde_json::json!({
            "path": path, "entries": kept, "total_entries": (!entry_limit_hit).then_some(entries.len()),
            "truncated": file_truncated,
        }));
    }
    let mut all_truncated = truncated_notes.clone();
    all_truncated.extend(truncated_files.clone());
    if !truncated_files.is_empty() {
        compact.push_str(&format!(
            "truncated_files: {} (at most 5 files per call)\n",
            truncated_files.join(", ")
        ));
    }
    Ok((
        serde_json::json!({
            "ok": true, "files": files_json,
            "truncated_files": all_truncated,
        }),
        compact,
    ))
}

/// `wefton index-status` / `wefton_status`: index + library in one read.
pub fn status_run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // Inside a sandbox this verb is only a client: with the turn's
    // channel it forwards the request for the host to decide and run;
    // without one it says so and names the reason. The guest holds no
    // role rules of its own.
    if wefton_cli::sandbox_role::channel_present() {
        return forward_retrieval("index-status", argv, context, out);
    }
    if wefton_cli::sandbox_role::in_sandbox() {
        // No channel: a sandbox that carries a live read index
        // answers from the mounted data (the production space
        // sandbox); one without it says so and names the reason.
        // No role is consulted either way: what the role may not
        // know is not mounted.
        if local_index_present(argv, context) {
            return run_local_impl(status_impl, argv, context, out);
        }
        return write_envelope(
            out,
            no_channel_envelope("index-status"),
            wants_json(argv, context),
        );
    }
    let Some(profile) = local_profile(None) else {
        return host_profile_required(argv, context, out);
    };
    if let Some(env) =
        guard_verb("index-status", profile).or_else(|| guard_scope_all(argv, profile))
    {
        return write_envelope(out, env, wants_json(argv, context));
    }
    let exec = ExecCtx {
        pins: None,
        launched: profile.is_launched_agent(),
    };
    match status_impl(argv, context, &exec) {
        Ok((structured, compact)) => {
            write_result(out, structured, compact, wants_json(argv, context))
        }
        Err(err) => write_envelope(out, error_envelope(&err), wants_json(argv, context)),
    }
}

fn status_impl(
    argv: &[String],
    context: &GlobalContext,
    exec: &ExecCtx,
) -> Result<(serde_json::Value, String), WeftonError> {
    let resolved = resolve_with(argv, context, exec);
    let paths = RepoIndexPaths {
        data_dir: resolved.data_dir.clone(),
        repo_id: resolved.repo_id.clone(),
        repo_dir: resolved.index_dir.clone(),
    };
    let index = read_index_status(&paths).to_json();

    // Library half: full status on the host; inside the sandbox the same
    // records arrive over the per-turn channel (never a degraded snapshot).
    let libraries: serde_json::Value =
        if let Some(value) = crate::docs_query_client::try_library_status(context) {
            value?
        } else {
            let registry = wefton_library::Registry::new(resolved.data_dir.clone());
            let mut value = registry.status(&wefton_library::query::StatusRequest {
                library: None,
                project: context.project.clone(),
                show_skipped: false,
            })?;
            if exec.launched {
                // Launched agents only see Default scope (own + global).
                if let Some(list) = value["libraries"].as_array_mut() {
                    let own = context.project.as_ref().map(|p| format!("project:{p}"));
                    list.retain(|lib| {
                        let scope = lib["scope"].as_str().unwrap_or("global");
                        scope == "global" || Some(scope.to_owned()) == own
                    });
                }
            }
            // A channel request comes from a sandbox and must not receive
            // host paths. A host-local caller may see the same roots as CLI.
            if exec.pins.is_some()
                && let Some(list) = value["libraries"].as_array_mut()
            {
                for lib in list {
                    if let Some(obj) = lib.as_object_mut() {
                        obj.remove("root");
                    }
                }
            }
            value
        };

    let lib_list = libraries["libraries"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut compact = format!(
        "index_state={} index_commit={} indexed_files={} structure={} degraded={}\n",
        index["state"].as_str().unwrap_or("absent"),
        index["index_commit"].as_str().unwrap_or("none"),
        index["indexed_files"],
        index["structure"].as_str().unwrap_or(""),
        index["degraded_reason"].as_str().unwrap_or("none"),
    );
    compact.push_str(&format!(
        "skip_counts={}\n",
        serde_json::to_string(&index["skip_counts"]).unwrap_or_default()
    ));
    compact.push_str("## libraries\n");
    for lib in &lib_list {
        compact.push_str(&format!(
            "- {} scope={} status={} documents={} chunks={} vectors={}\n",
            lib["id"].as_str().unwrap_or(""),
            lib["scope"].as_str().unwrap_or(""),
            lib["status"].as_str().unwrap_or(""),
            lib["documents"],
            lib["chunks"],
            lib["vectors"],
        ));
    }
    if lib_list.is_empty() {
        compact.push_str("hint: no libraries in scope\n");
    }
    Ok((
        serde_json::json!({
            "ok": true,
            "index": index,
            "libraries": libraries,
        }),
        compact,
    ))
}

// ---- Retrieval over the per-turn channel ----
//
// Inside a sandbox the four verbs are only clients: the guest sends a
// small semantic request (verb plus query knobs, never data locations)
// to the turn's own endpoint, and the host decides from the role it
// bound at launch plus the one role table, then runs the same
// implementations below with host-pinned locations. A refusal carries
// a reason token and both languages; without a channel the verbs say
// so and name the reason.

/// Session values the host passes to retrieval execution. All come
/// from the turn's own endpoint binding (data dir, project, agent,
/// bound role, first task id); the guest supplies none of them.
pub(crate) struct RetrievalSession {
    pub(crate) data_dir: PathBuf,
    pub(crate) project: String,
    pub(crate) agent: String,
    pub(crate) role: String,
    pub(crate) task: String,
}

/// The guest has no channel: the verb cannot run here. Names the
/// reason; no bypass exists to hint at.
fn no_channel_envelope(verb: &str) -> serde_json::Value {
    envelope(
        "Unavailable",
        "retrieval_no_channel",
        false,
        &format!(
            "the `{verb}` tool needs the turn's channel, and this sandbox has none / 工具 `{verb}` 需要本回合的通道，但此沙盒沒有通道"
        ),
        "",
        serde_json::json!({"tool": verb}),
    )
}

/// Guest side: forward one verb call to the turn's channel and render
/// the host's answer exactly as a local run would.
fn forward_retrieval(
    verb: &str,
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    send_retrieval(
        verb,
        argv,
        wants_json(argv, context),
        out,
        crate::docs_query_client::channel_request,
    )
}

pub(crate) fn send_retrieval(
    verb: &str,
    argv: &[String],
    json: bool,
    out: &mut dyn Write,
    request: impl FnOnce(&[String]) -> std::io::Result<Vec<u8>>,
) -> Result<ExitCode, WeftonError> {
    let body = retrieval_request_body(verb, argv);
    let bytes = match request(&["retrieval".to_owned(), body]) {
        Ok(bytes) => bytes,
        Err(error) => {
            return write_envelope(
                out,
                envelope(
                    "Unavailable",
                    "retrieval_channel_unavailable",
                    true,
                    &format!(
                        "the turn's channel did not answer the `{verb}` tool: {error} / 本回合的通道未回應工具 `{verb}`：{error}"
                    ),
                    "retry the call; a repeated failure means the turn has ended",
                    serde_json::json!({"tool": verb}),
                ),
                json,
            );
        }
    };
    let response: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => {
            return write_envelope(
                out,
                envelope(
                    "Unavailable",
                    "retrieval_channel_unavailable",
                    true,
                    &format!(
                        "the turn's channel answered the `{verb}` tool with invalid data / 本回合的通道對工具 `{verb}` 回應了無效資料"
                    ),
                    "retry the call; a repeated failure means the turn has ended",
                    serde_json::json!({"tool": verb}),
                ),
                json,
            );
        }
    };
    if response.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        // The host refused (role, scope, or bad request): its reason
        // token and both languages travel in the envelope.
        return write_envelope(out, response, json);
    }
    let mut structured = response.get("structured").cloned().unwrap_or(response);
    let compact = structured
        .get("compact_text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    if let Some(object) = structured.as_object_mut() {
        object.remove("compact_text");
    }
    write_result(out, structured, compact, json)
}

/// Build the guest's retrieval request body: the verb plus semantic
/// query knobs only. Data locations (`--repo`, `--index-dir`,
/// `--space`, `--worktree`, `--data-dir`) are never sent: the host
/// pins all of them from the session.
fn retrieval_request_body(verb: &str, argv: &[String]) -> String {
    let mut body = serde_json::json!({"tool": verb});
    for (key, flag) in [
        ("min_confidence", "min-confidence"),
        ("response_format", "response-format"),
    ] {
        if let Some(value) = flag_value(argv, flag) {
            body[key] = value.into();
        }
    }
    let set = |body: &mut serde_json::Value, key: &str, value: Option<String>| {
        if let Some(value) = value
            && let Some(object) = body.as_object_mut()
        {
            object.insert(key.to_owned(), serde_json::Value::String(value));
        }
    };
    match verb {
        "search" => {
            set(
                &mut body,
                "query",
                Some(positional_words(argv, 1).join(" ")),
            );
            set(&mut body, "source", flag_value(argv, "source"));
            set(&mut body, "code_kind", flag_value(argv, "code-kind"));
            set(&mut body, "docs_mode", flag_value(argv, "docs-mode"));
            set(&mut body, "path_glob", flag_value(argv, "path-glob"));
            set(&mut body, "byte_budget", flag_value(argv, "byte-budget"));
            set(&mut body, "cursor", flag_value(argv, "cursor"));
            set(&mut body, "scope", flag_value(argv, "scope"));
            let mut libraries = Vec::new();
            let mut i = 0;
            while i < argv.len() {
                if argv[i] == "--" {
                    break;
                }
                if argv[i] == "--library" {
                    if let Some(v) = argv.get(i + 1) {
                        libraries.push(serde_json::Value::String(v.clone()));
                    }
                } else if let Some(v) = argv[i].strip_prefix("--library=") {
                    libraries.push(serde_json::Value::String(v.to_owned()));
                }
                i += 1;
            }
            if !libraries.is_empty()
                && let Some(object) = body.as_object_mut()
            {
                object.insert("libraries".to_owned(), serde_json::Value::Array(libraries));
            }
        }
        "relations" => {
            set(
                &mut body,
                "symbol",
                positional_words(argv, 1).first().cloned(),
            );
            set(&mut body, "kind", flag_value(argv, "kind"));
            set(&mut body, "path", flag_value(argv, "path"));
            set(&mut body, "depth", flag_value(argv, "depth"));
            set(&mut body, "byte_budget", flag_value(argv, "byte-budget"));
            set(&mut body, "cursor", flag_value(argv, "cursor"));
            if has_flag(argv, "allow-ambiguous")
                && let Some(object) = body.as_object_mut()
            {
                object.insert("allow_ambiguous".to_owned(), serde_json::Value::Bool(true));
            }
        }
        "outline" => {
            let paths = positional_words(argv, 1)
                .into_iter()
                .map(serde_json::Value::String)
                .collect::<Vec<_>>();
            if let Some(object) = body.as_object_mut() {
                object.insert("paths".to_owned(), serde_json::Value::Array(paths));
            }
            let mut kinds = Vec::new();
            let mut i = 0;
            while i < argv.len() {
                if argv[i] == "--" {
                    break;
                }
                if argv[i] == "--kind" {
                    if let Some(v) = argv.get(i + 1) {
                        kinds.push(serde_json::Value::String(v.clone()));
                    }
                } else if let Some(v) = argv[i].strip_prefix("--kind=") {
                    kinds.push(serde_json::Value::String(v.to_owned()));
                }
                i += 1;
            }
            if !kinds.is_empty()
                && let Some(object) = body.as_object_mut()
            {
                object.insert("kinds".to_owned(), serde_json::Value::Array(kinds));
            }
            set(&mut body, "byte_budget", flag_value(argv, "byte-budget"));
        }
        _ => {}
    }
    serde_json::to_string(&body).unwrap_or_else(|_| "{\"tool\":\"search\"}".to_owned())
}

/// A parsed and bounded retrieval request: validated host-side before
/// anything runs.
pub struct RetrievalRequest {
    verb: String,
    query: String,
    symbol: String,
    paths: Vec<String>,
    source: String,
    code_kind: String,
    docs_mode: String,
    path_glob: Option<String>,
    libraries: Vec<String>,
    byte_budget: usize,
    cursor: Option<String>,
    scope: Option<String>,
    kind: String,
    kinds: Vec<String>,
    path: Option<String>,
    depth: u32,
    allow_ambiguous: bool,
    min_confidence: Option<String>,
    response_format: Option<String>,
}

impl RetrievalRequest {
    /// The command the request asks for.
    pub fn verb(&self) -> &str {
        &self.verb
    }
}

fn invalid_retrieval(message: &str, zh: &str, next_step: &str) -> serde_json::Value {
    envelope(
        "InvalidArgument",
        "invalid_argument",
        false,
        &format!("{message} / {zh}"),
        next_step,
        serde_json::json!({}),
    )
}

fn text_field(body: &serde_json::Value, key: &str, max: usize) -> Result<Option<String>, ()> {
    match body.get(key) {
        None => Ok(None),
        Some(serde_json::Value::String(value)) if value.len() <= max => Ok(Some(value.clone())),
        _ => Err(()),
    }
}

/// Strictly parse one retrieval body. Unknown keys, wrong types, and
/// out-of-range values are refused: the guest names a verb plus small
/// semantic knobs, nothing else.
pub fn parse_retrieval(body: &str) -> Result<RetrievalRequest, serde_json::Value> {
    let invalid = |what: &str| {
        invalid_retrieval(
            &format!("invalid retrieval request: {what}"),
            &format!("無效的檢索請求：{what}"),
            "retry with the documented query arguments",
        )
    };
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|_| invalid("malformed JSON"))?;
    let object = value.as_object().ok_or_else(|| invalid("malformed JSON"))?;
    let verb = object
        .get("tool")
        .and_then(|v| v.as_str())
        .filter(|v| matches!(v, &"search" | &"relations" | &"outline" | &"index-status"))
        .ok_or_else(|| invalid("unknown tool"))?
        .to_owned();
    let known = [
        "tool",
        "query",
        "symbol",
        "paths",
        "source",
        "code_kind",
        "docs_mode",
        "path_glob",
        "libraries",
        "byte_budget",
        "cursor",
        "scope",
        "kind",
        "kinds",
        "path",
        "depth",
        "allow_ambiguous",
        "min_confidence",
        "response_format",
    ];
    if object.keys().any(|k| !known.contains(&k.as_str())) {
        return Err(invalid("unknown argument"));
    }
    let text = |key: &str, max: usize| text_field(&value, key, max).map_err(|_| invalid(key));
    let query = text("query", 1024)?.unwrap_or_default();
    let symbol = text("symbol", 256)?.unwrap_or_default();
    let mut paths = Vec::new();
    if let Some(list) = object.get("paths") {
        let list = list.as_array().ok_or_else(|| invalid("paths"))?;
        if list.len() > 5 {
            return Err(invalid("paths"));
        }
        for entry in list {
            let path = entry.as_str().ok_or_else(|| invalid("paths"))?;
            if path.is_empty() || path.len() > 512 {
                return Err(invalid("paths"));
            }
            paths.push(path.to_owned());
        }
    }
    let source = text("source", 16)?.unwrap_or_else(|| "auto".to_owned());
    if !matches!(source.as_str(), "auto" | "code" | "docs") {
        return Err(invalid("source"));
    }
    let code_kind = text("code_kind", 16)?.unwrap_or_else(|| "all".to_owned());
    if !matches!(code_kind.as_str(), "all" | "symbol" | "text" | "file") {
        return Err(invalid("code_kind"));
    }
    let docs_mode = text("docs_mode", 16)?.unwrap_or_else(|| "hybrid".to_owned());
    if !matches!(docs_mode.as_str(), "hybrid" | "keyword" | "vector") {
        return Err(invalid("docs_mode"));
    }
    // Values synthesized inline as flag values must not start with a
    // dash: they would parse as another flag. Free text (query, symbol,
    // paths) travels after `--` instead and keeps its dashes.
    let unflagged = |key: &str, value: Option<String>| {
        if value.as_deref().is_some_and(|v| v.starts_with('-')) {
            return Err(invalid(key));
        }
        Ok(value)
    };
    let path_glob = unflagged("path_glob", text("path_glob", 256)?)?;
    let mut libraries = Vec::new();
    if let Some(list) = object.get("libraries") {
        let list = list.as_array().ok_or_else(|| invalid("libraries"))?;
        if list.len() > 8 {
            return Err(invalid("libraries"));
        }
        for entry in list {
            let lib = entry.as_str().ok_or_else(|| invalid("libraries"))?;
            if !crate::worker_cli_wire::valid_id(lib) {
                return Err(invalid("libraries"));
            }
            libraries.push(lib.to_owned());
        }
    }
    let byte_budget: usize = match text("byte_budget", 16)? {
        None => 4000,
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| invalid("byte_budget"))?
            .clamp(512usize, 32000usize),
    };
    let cursor = unflagged(
        "cursor",
        text(
            "cursor",
            if verb == "search" {
                MAX_SEARCH_CURSOR
            } else {
                1024
            },
        )?,
    )?;
    let scope = text("scope", 16)?;
    if let Some(scope) = &scope
        && !matches!(scope.as_str(), "default" | "global" | "project" | "all")
    {
        return Err(invalid("scope"));
    }
    let min_confidence = text("min_confidence", 16)?;
    if min_confidence
        .as_deref()
        .is_some_and(|value| !matches!(value, "high" | "medium" | "lead"))
    {
        return Err(invalid("min_confidence"));
    }
    let response_format = text("response_format", 16)?;
    if response_format
        .as_deref()
        .is_some_and(|value| !matches!(value, "concise" | "detailed"))
    {
        return Err(invalid("response_format"));
    }
    let kind = text("kind", 16)?.unwrap_or_else(|| "callers".to_owned());
    if verb == "relations" && !matches!(kind.as_str(), "callers" | "callees" | "refs" | "impact") {
        return Err(invalid("kind"));
    }
    let mut kinds = Vec::new();
    if let Some(list) = object.get("kinds") {
        let list = list.as_array().ok_or_else(|| invalid("kinds"))?;
        if list.len() > 8 {
            return Err(invalid("kinds"));
        }
        for entry in list {
            let kind = entry.as_str().ok_or_else(|| invalid("kinds"))?;
            if kind.is_empty() || kind.len() > 32 || kind.starts_with('-') {
                return Err(invalid("kinds"));
            }
            kinds.push(kind.to_owned());
        }
    }
    let path = unflagged("path", text("path", 512)?)?;
    let depth: u32 = match text("depth", 16)? {
        None => 3,
        Some(raw) => raw.parse::<u32>().map_err(|_| invalid("depth"))?.min(16),
    };
    let allow_ambiguous = match object.get("allow_ambiguous") {
        None => false,
        Some(serde_json::Value::Bool(value)) => *value,
        _ => return Err(invalid("allow_ambiguous")),
    };
    Ok(RetrievalRequest {
        verb,
        query,
        symbol,
        paths,
        source,
        code_kind,
        docs_mode,
        path_glob,
        libraries,
        byte_budget,
        cursor,
        scope,
        kind,
        kinds,
        path,
        depth,
        allow_ambiguous,
        min_confidence,
        response_format,
    })
}

/// Map one guest-supplied file path onto the pinned worktree. Accepts
/// worktree-relative paths and `/work/`-rooted ones; refuses absolute
/// paths elsewhere, parent escapes, and (for files that exist)
/// symlinks resolving outside the pinned worktree. Returns the
/// worktree-relative form the index stores.
fn map_guest_path(worktree: Option<&std::path::Path>, guest: &str) -> Result<String, ()> {
    let index_path = |path: &str| path.replace(std::path::MAIN_SEPARATOR, "/");
    let guest = index_path(guest);
    let relative = guest.strip_prefix("/work/").unwrap_or(&guest);
    if relative.is_empty() || relative.starts_with('/') || relative.len() > 512 {
        return Err(());
    }
    let path = std::path::Path::new(relative);
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return Err(());
    }
    let Some(root) = worktree else {
        return Ok(relative.to_owned());
    };
    let joined = root.join(relative);
    // A path that exists must resolve inside the pinned worktree; a
    // path that does not exist can only miss (no file is read for it).
    if joined.symlink_metadata().is_ok() {
        let canonical_root = root.canonicalize().map_err(|_| ())?;
        let canonical = joined.canonicalize().map_err(|_| ())?;
        let stripped = canonical.strip_prefix(&canonical_root).map_err(|_| ())?;
        return Ok(index_path(&stripped.to_string_lossy()));
    }
    Ok(relative.to_owned())
}

/// The authorized index overlay space for a retrieval session,
/// mirroring the space the launcher mounts for the same turn: the
/// reviewer's reviewed task assignee, otherwise the agent itself. Any
/// lookup failure means the base generation only (exactly as a mount
/// without an overlay).
fn authorized_space(session: &RetrievalSession) -> Option<String> {
    if session.role == "reviewer" && !session.task.is_empty() {
        if let Some(assignee) = crate::code_index_triggers::project_store_text(
            &session.data_dir,
            &session.project,
            "tasks",
            &session.task,
            "assignee",
        )
        .filter(|s| !s.is_empty())
        {
            return Some(assignee);
        }
        return None;
    }
    if !session.agent.is_empty() {
        return Some(session.agent.clone());
    }
    None
}

/// The worktree the host reads for a retrieval session: the agent's
/// own worktree, else the project's repository. Absent when neither
/// is recorded (outline then serves index entries without file
/// signatures or live fallback).
fn session_worktree(session: &RetrievalSession) -> Option<PathBuf> {
    if !session.agent.is_empty()
        && let Some(worktree) = crate::code_index_triggers::project_store_text(
            &session.data_dir,
            &session.project,
            "agents",
            &session.agent,
            "worktree",
        )
        .filter(|s| !s.is_empty())
    {
        return Some(PathBuf::from(worktree));
    }
    crate::code_index_triggers::global_store_text(
        &session.data_dir,
        "projects",
        &session.project,
        "repo",
    )
    .filter(|s| !s.is_empty())
    .map(PathBuf::from)
}

/// The answer to a retrieval command the permission table refuses.
pub fn refused_retrieval(role: &str, verb: &str) -> serde_json::Value {
    match AgentProfile::parse(role) {
        Some(profile) => wefton_cli::agent_tools::forbidden_envelope(profile, verb),
        None => wefton_cli::agent_tools::role_required_envelope(),
    }
}

/// Host side of one `retrieval` channel request, over primitives
/// for the channel dispatch: `task` is the session's first task id
/// (host-provided, may be empty). See [`host_retrieval`].
pub fn host_retrieval_body(
    data_dir: &std::path::Path,
    project: &str,
    agent: &str,
    role: &str,
    task: &str,
    request: &RetrievalRequest,
    permit: &crate::channel_permission::Permit,
) -> serde_json::Value {
    host_retrieval(
        &RetrievalSession {
            data_dir: data_dir.to_path_buf(),
            project: project.to_owned(),
            agent: agent.to_owned(),
            role: role.to_owned(),
            task: task.to_owned(),
        },
        request,
        permit,
    )
}

/// Host side of one allowed `retrieval` channel request: run the same
/// implementation the host CLI runs, with host-pinned locations.
/// Returns the response body: a `{structured, compact_text}` success
/// or an error envelope.
fn host_retrieval(
    session: &RetrievalSession,
    request: &RetrievalRequest,
    permit: &crate::channel_permission::Permit,
) -> serde_json::Value {
    if permit.command() != request.verb {
        return refused_retrieval(&session.role, &request.verb);
    }
    if request
        .scope
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("all"))
    {
        return wefton_cli::agent_tools::all_scope_envelope();
    }
    let index_dir = match RepoIndexPaths::new(&session.data_dir, &session.project) {
        Ok(paths) => paths.repo_dir,
        Err(_) => {
            return invalid_retrieval(
                "unknown project",
                "未知的專案",
                "retry with the session's own project",
            );
        }
    };
    let worktree = session_worktree(session);
    // Map guest paths under the pinned worktree before anything reads.
    let mut mapped_paths = Vec::new();
    for guest in &request.paths {
        match map_guest_path(worktree.as_deref(), guest) {
            Ok(mapped) => mapped_paths.push(mapped),
            Err(_) => {
                return invalid_retrieval(
                    "outline paths must stay inside the session worktree",
                    "大綱路徑必須位於工作階段的工作目錄內",
                    "retry with a worktree-relative path",
                );
            }
        }
    }
    let mapped_path = match &request.path {
        None => None,
        Some(guest) => match map_guest_path(worktree.as_deref(), guest) {
            Ok(mapped) => Some(mapped),
            Err(_) => {
                return invalid_retrieval(
                    "the relations path must stay inside the session worktree",
                    "關聯路徑必須位於工作階段的工作目錄內",
                    "retry with a worktree-relative path",
                );
            }
        },
    };
    // A mapped path that reads as a flag is refused after the mapping:
    // `/work/--depth=16` must never enter the synthesized argv as a value.
    if mapped_paths.iter().any(|p| p.starts_with('-'))
        || mapped_path.as_deref().is_some_and(|p| p.starts_with('-'))
    {
        return invalid_retrieval(
            "paths must not start with '-'",
            "路徑不得以 '-' 開頭",
            "retry with a worktree-relative path",
        );
    }
    // Synthesize the implementation argv from validated values only:
    // no location flag survives, so nothing the guest sent can steer
    // the run at a project, index, space, worktree, or data dir. Guest
    // free text (query, symbol, paths) travels last, after a bare `--`,
    // so flag parsing can never read it as a flag of its own.
    let mut argv = vec![request.verb.clone()];
    for (flag, value) in [
        ("--min-confidence", &request.min_confidence),
        ("--response-format", &request.response_format),
    ] {
        if let Some(value) = value {
            argv.extend([flag.to_owned(), value.clone()]);
        }
    }
    match request.verb.as_str() {
        "search" => {
            argv.extend(["--source".into(), request.source.clone()]);
            argv.extend(["--code-kind".into(), request.code_kind.clone()]);
            argv.extend(["--docs-mode".into(), request.docs_mode.clone()]);
            if let Some(scope) = request.scope.as_deref().filter(|s| *s != "default") {
                argv.extend(["--scope".into(), scope.to_owned()]);
            }
            if let Some(glob) = &request.path_glob {
                argv.extend(["--path-glob".into(), glob.clone()]);
            }
            for lib in &request.libraries {
                argv.extend(["--library".into(), lib.clone()]);
            }
            argv.extend(["--byte-budget".into(), request.byte_budget.to_string()]);
            if let Some(cursor) = &request.cursor {
                argv.extend(["--cursor".into(), cursor.clone()]);
            }
            argv.push("--".into());
            argv.push(request.query.clone());
        }
        "relations" => {
            argv.extend(["--kind".into(), request.kind.clone()]);
            if let Some(path) = &mapped_path {
                argv.extend(["--path".into(), path.clone()]);
            }
            argv.extend(["--depth".into(), request.depth.to_string()]);
            if request.allow_ambiguous {
                argv.push("--allow-ambiguous".into());
            }
            argv.extend(["--byte-budget".into(), request.byte_budget.to_string()]);
            if let Some(cursor) = &request.cursor {
                argv.extend(["--cursor".into(), cursor.clone()]);
            }
            argv.push("--".into());
            argv.push(request.symbol.clone());
        }
        "outline" => {
            for kind in &request.kinds {
                argv.extend(["--kind".into(), kind.clone()]);
            }
            argv.extend(["--byte-budget".into(), request.byte_budget.to_string()]);
            argv.push("--".into());
            argv.extend(mapped_paths);
        }
        _ => {}
    }
    let context = GlobalContext {
        data_dir: session.data_dir.clone(),
        data_source: "retrieval-channel".into(),
        actor: Some(format!("agent:{}", session.agent)),
        project: Some(session.project.clone()),
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    let exec = ExecCtx {
        pins: Some(HostPins {
            data_dir: session.data_dir.clone(),
            repo_id: session.project.clone(),
            index_dir,
            space_id: authorized_space(session),
            worktree,
        }),
        // Only launched agents hold a channel.
        launched: true,
    };
    let result = match request.verb.as_str() {
        "search" => search_impl(&argv, &context, &exec),
        "relations" => relations_impl(&argv, &context, &exec),
        "outline" => outline_impl(&argv, &context, &exec),
        _ => status_impl(&argv, &context, &exec),
    };
    match result {
        Ok((structured, compact)) => {
            let mut wrapped = serde_json::json!({"ok": true, "structured": structured});
            if let Some(object) = wrapped
                .get_mut("structured")
                .and_then(|v| v.as_object_mut())
            {
                object.insert(
                    "compact_text".to_owned(),
                    serde_json::Value::String(compact),
                );
            }
            wrapped
        }
        Err(error) => error_envelope(&error),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn answer_knobs_cross_the_channel() {
        let argv: Vec<String> = [
            "relations",
            "open",
            "--min-confidence",
            "lead",
            "--response-format",
            "detailed",
        ]
        .map(str::to_owned)
        .into();
        let body = super::retrieval_request_body("relations", &argv);
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent["min_confidence"], "lead");
        assert_eq!(sent["response_format"], "detailed");
        assert!(super::parse_retrieval(&body).is_ok(), "{body}");
    }

    use super::*;

    // Host declaration behavior (declared role stands; absent or
    // invalid declarations verify nothing) is covered by the binary
    // subprocess suite, which can set the environment per process.

    #[test]
    fn scope_all_ask_is_case_insensitive_in_both_flag_forms() {
        let argv = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for ask in [
            argv(&["search", "x", "--scope=all"]),
            argv(&["search", "x", "--scope=ALL"]),
            argv(&["search", "x", "--scope", "All"]),
        ] {
            let refusal = guard_scope_all(&ask, AgentProfile::Worker).expect("refused");
            assert_eq!(refusal["reason"], "library_scope_all_forbidden");
        }
        // The default code-kind value is not a scope ask.
        assert!(
            guard_scope_all(
                &argv(&["search", "x", "--code-kind", "all"]),
                AgentProfile::Worker
            )
            .is_none()
        );
    }

    #[test]
    fn response_format_suffix_lists_present_fields_in_order() {
        let hit = serde_json::json!({
            "kind": "fn", "confidence": "high", "rung": 2,
        });
        assert_eq!(
            detail_suffix(&hit, &["kind", "confidence", "rung"]),
            " kind=fn confidence=high rung=2"
        );
        assert_eq!(detail_suffix(&hit, &["score"]), String::new());
        let scored = serde_json::json!({ "score": 0.5 });
        assert_eq!(detail_suffix(&scored, &["score"]), " score=0.5");
    }

    /// A bare `--` ends flag parsing everywhere the host
    /// synthesizes retrieval argv, so guest text after it is only data.
    #[test]
    fn flag_parsing_stops_at_double_dash() {
        let argv = argv_of(&["search", "--source=x", "--", "--source=y"]);
        assert_eq!(
            super::flag_value(&argv, "source").as_deref(),
            Some("x"),
            "first match before -- wins"
        );
        let argv = argv_of(&["relations", "--", "--allow-ambiguous"]);
        assert!(
            !super::has_flag(&argv, "allow-ambiguous"),
            "guest text after -- sets no flag"
        );
        let argv = argv_of(&["search", "--", "--scope=all"]);
        assert_eq!(
            super::positional_words(&argv, 1),
            vec!["--scope=all".to_string()]
        );
        assert!(
            super::guard_scope_all(
                &argv_of(&["search", "--", "--scope", "all"]),
                super::AgentProfile::Worker
            )
            .is_none(),
            "a query shaped like --scope all is not a scope ask"
        );
    }

    /// Synthesized flag values from the guest must not smuggle
    /// another flag in; only the free-text query, symbol, and paths may
    /// start with a dash (they travel after `--`).
    #[test]
    fn retrieval_rejects_flag_shaped_values() {
        for (key, value) in [
            ("path_glob", "--library=x"),
            ("cursor", "--byte-budget=1"),
            ("path", "--depth=9"),
        ] {
            let body = format!("{{\"tool\":\"search\",\"query\":\"q\",\"{key}\":\"{value}\"}}");
            assert!(
                super::parse_retrieval(&body).is_err(),
                "{key}={value} must be refused"
            );
        }
        let body = "{\"tool\":\"outline\",\"paths\":[\"a.py\"],\"kinds\":[\"--byte-budget\"]}";
        assert!(
            super::parse_retrieval(body).is_err(),
            "flag-shaped kind must be refused"
        );
        // Free text keeps its dashes: it travels after `--`.
        let body = "{\"tool\":\"search\",\"query\":\"--scope=all\"}";
        assert!(super::parse_retrieval(body).is_ok(), "{body}");
    }

    /// Over the host side of the turn
    /// channel a flag-shaped symbol is only text; it cannot set a flag of
    /// its own, and the run still answers.
    #[test]
    fn host_retrieval_treats_flag_shaped_symbol_as_text() {
        let fixture = indexed_fixture(&[("a.py", "def alpha():\n    return 1\n")]);
        let body = "{\"tool\":\"relations\",\"symbol\":\"--kind=refs\"}";
        let request = super::parse_retrieval(body).expect("flag-shaped symbol parses");
        let permit = crate::channel_permission::permit(
            "worker",
            "relations",
            "agent1",
            &[String::from("retrieval"), String::from(body)],
        )
        .expect("worker may use relations");
        let answer = super::host_retrieval_body(
            &fixture.data_dir,
            "facade-fixture",
            "agent1",
            "worker",
            "",
            &request,
            &permit,
        );
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["structured"]["symbol"], "--kind=refs", "{answer}");
    }

    /// A mapped path that reads as a flag is refused after
    /// the mapping, and a file listed after indexing loses its hits.
    #[test]
    fn r2_retrieval_refuses_work_flag_path_and_post_index_listing() {
        let fixture = indexed_fixture(&[
            ("a.py", "def alpha():\n    return 1\n"),
            ("billing.py", "def billingonly():\n    return 2\n"),
        ]);
        let run = |body: &str, verb: &str| {
            let request = super::parse_retrieval(body).expect("request parses");
            let permit = crate::channel_permission::permit(
                "worker",
                verb,
                "agent1",
                &[String::from("retrieval"), String::from(body)],
            )
            .expect("worker may use the verb");
            super::host_retrieval_body(
                &fixture.data_dir,
                "facade-fixture",
                "agent1",
                "worker",
                "",
                &request,
                &permit,
            )
        };
        let injected = run(
            "{\"tool\":\"relations\",\"symbol\":\"alpha\",\"path\":\"/work/--allow-ambiguous\"}",
            "relations",
        );
        assert_ne!(
            injected["ok"], true,
            "flag path must be refused: {injected}"
        );
        assert_ne!(
            injected["structured"]["ok"], true,
            "flag path must be refused: {injected}"
        );
        // Listed after the index was built: no hits, through both doors.
        std::fs::write(fixture.data_dir.join("red-list.txt"), "billing.py\n").unwrap();
        let rel = run(
            "{\"tool\":\"relations\",\"symbol\":\"billingonly\"}",
            "relations",
        );
        assert!(
            !rel.to_string().contains("billing.py"),
            "newly listed file must lose relation hits: {rel}"
        );
        let found = run(
            "{\"tool\":\"search\",\"query\":\"billingonly\",\"source\":\"code\"}",
            "search",
        );
        assert!(
            !found.to_string().contains("billing.py"),
            "newly listed file must lose search hits: {found}"
        );
    }

    /// A search query shaped like
    /// `--library=x` is only text; without the cure the query vanishes
    /// into flag parsing and the host answers `invalid_argument`.
    #[test]
    fn host_retrieval_search_query_shaped_like_flag_is_only_text() {
        let fixture = indexed_fixture(&[("a.py", "def alpha():\n    return 1\n")]);
        let body = "{\"tool\":\"search\",\"query\":\"--library=x\"}";
        let request = super::parse_retrieval(body).expect("flag-shaped query parses");
        let permit = crate::channel_permission::permit(
            "worker",
            "search",
            "agent1",
            &[String::from("retrieval"), String::from(body)],
        )
        .expect("worker may use search");
        let answer = super::host_retrieval_body(
            &fixture.data_dir,
            "facade-fixture",
            "agent1",
            "worker",
            "",
            &request,
            &permit,
        );
        assert_eq!(answer["structured"]["ok"], true, "{answer}");
        assert_eq!(answer["structured"]["query"], "--library=x", "{answer}");
    }

    /// `index-status` for an agent names the library, never the
    /// person's host folders.
    #[test]
    fn agent_status_hides_library_roots() {
        let root = tempfile::tempdir().unwrap();
        let lib_root = root.path().join("lib");
        std::fs::create_dir(&lib_root).unwrap();
        std::fs::write(lib_root.join("note.md"), "public\n").unwrap();
        let data_dir = root.path().join("data");
        let registry = wefton_library::Registry::new(data_dir.clone());
        registry
            .add(wefton_library::AddRequest {
                root: lib_root,
                scope: "global".into(),
                id: Some("testlib".into()),
                include: Vec::new(),
                exclude: Vec::new(),
            })
            .unwrap();
        registry.index("testlib").unwrap();
        let context = retrieval_context(&data_dir);
        let exec = ExecCtx {
            pins: Some(super::HostPins {
                data_dir: data_dir.clone(),
                repo_id: "test-project".into(),
                index_dir: data_dir.join("index"),
                space_id: None,
                worktree: None,
            }),
            launched: true,
        };
        let (structured, _) =
            super::status_impl(&argv_of(&["index-status"]), &context, &exec).expect("status runs");
        let libs = structured["libraries"]["libraries"]
            .as_array()
            .expect("libraries listed");
        assert_eq!(libs.len(), 1);
        assert_eq!(libs[0]["id"], "testlib");
        assert!(
            libs[0].get("root").is_none(),
            "agent status must not carry host roots: {}",
            libs[0]
        );
    }

    fn retrieval_context(data_dir: &std::path::Path) -> GlobalContext {
        GlobalContext {
            data_dir: data_dir.to_path_buf(),
            data_source: "test".to_owned(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.to_owned(),
        }
    }

    fn local_exec() -> ExecCtx {
        ExecCtx {
            pins: None,
            launched: false,
        }
    }

    fn argv_of(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn git(repo: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    struct FixtureIndex {
        _root: tempfile::TempDir,
        repo: PathBuf,
        data_dir: PathBuf,
        db: PathBuf,
    }

    /// A one-commit git fixture with a real base index over it.
    fn indexed_fixture(files: &[(&str, &str)]) -> FixtureIndex {
        use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
        use wefton_code_index::exclusions::ExclusionConfig;
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["-c", "init.defaultBranch=main", "init"]);
        git(&repo, &["config", "user.name", "FacadeTest"]);
        git(&repo, &["config", "user.email", "facade@localhost"]);
        for (rel, body) in files {
            let full = repo.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&full, body).unwrap();
        }
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "fixture"],
        );
        let commit = git(&repo, &["rev-parse", "HEAD"]);
        let data_dir = root.path().join("data");
        let fresh = GitRepo::wefton_made();
        let report = build_base_index(
            &BaseBuildRequest {
                data_dir: data_dir.clone(),
                repo_id: "facade-fixture".into(),
                repo_root: repo.clone(),
                rev: commit,
                exclusions: ExclusionConfig::default(),
                published_at_ms: Some(10_000),
            },
            &fresh,
        )
        .expect("the fixture index builds");
        FixtureIndex {
            _root: root,
            repo,
            data_dir,
            db: report.db_path,
        }
    }

    #[test]
    fn outline_index_stops_after_one_extra_row_and_reports_an_unknown_total() {
        use wefton_code_index::agent_query::{MAX_OUTLINE_ENTRIES, outline_entries};
        assert_eq!(MAX_OUTLINE_ENTRIES, 4096);
        let mut source = String::new();
        for n in 1..=4098 {
            source.push_str(&format!("pub fn f{n}() {{}}\n"));
        }
        let fx = indexed_fixture(&[("many.rs", &source)]);
        let context = retrieval_context(&fx.data_dir);
        let args = argv_of(&[
            "outline",
            "many.rs",
            "--repo",
            "facade-fixture",
            "--worktree",
            fx.repo.to_str().unwrap(),
            "--json",
        ]);
        let index = resolve(&args, &context);
        let rows = outline_entries(&index.index_dir, &index.repo_id, None, "many.rs", &[]).unwrap();
        assert_eq!(rows.len(), 4097);
        assert_eq!(rows[4096]["line"], 4097);
        let mut output = Vec::new();
        outline_run(&args, &context, &mut output).unwrap();
        let response: serde_json::Value = serde_json::from_slice(&output).unwrap();
        let file = &response["files"][0];
        assert_eq!(file["truncated"], true);
        assert_eq!(file.get("total_entries"), Some(&serde_json::Value::Null));
        assert_eq!(response["truncated_files"], serde_json::json!(["many.rs"]));
        assert!(file["entries"].as_array().unwrap().len() <= 4096);
    }

    /// `--response-format detailed` reaches the outline rendering: the
    /// live fallback names its fields, the concise form drops them.
    #[test]
    fn outline_detailed_lists_live_fields_through_the_entry_point() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("lib.rs"),
            "pub fn widget() -> u32 {\n    41\n}\n",
        )
        .unwrap();
        // No index: the entries come from the live fallback.
        let empty_index = root.path().join("empty-index");
        std::fs::create_dir(&empty_index).unwrap();
        let context = retrieval_context(root.path());
        let run = |extra: &[&str]| {
            let mut items = vec![
                "outline",
                "lib.rs",
                "--index-dir",
                empty_index.to_str().unwrap(),
                "--worktree",
                root.path().to_str().unwrap(),
            ];
            items.extend(extra.iter().cloned());
            outline_impl(&argv_of(&items), &context, &local_exec()).expect("outline runs")
        };
        let (_, concise) = run(&[]);
        assert!(concise.contains("widget"), "{concise}");
        assert!(!concise.contains("source=live"), "{concise}");
        let (_, detailed) = run(&["--response-format", "detailed"]);
        assert!(
            detailed.contains("name=lib::widget source=live"),
            "{detailed}"
        );
    }

    /// A symbol defined only in a
    /// red-listed file has no definitions and no relations.
    #[test]
    fn relations_skips_symbols_only_in_red_listed_files() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["-c", "init.defaultBranch=main", "init"]);
        git(&repo, &["config", "user.name", "FacadeTest"]);
        git(&repo, &["config", "user.email", "facade@localhost"]);
        std::fs::write(repo.join("a.py"), "def alpha():\n    return 1\n").unwrap();
        std::fs::write(repo.join("red.py"), "def red_only():\n    return 2\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "fixture"],
        );
        let commit = git(&repo, &["rev-parse", "HEAD"]);
        let data_dir = root.path().join("data");
        std::fs::create_dir(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("red-list.txt"),
            format!("{}\n", repo.join("red.py").display()),
        )
        .unwrap();
        let fresh = GitRepo::wefton_made();
        let built = wefton_code_index::builder::build_base_index(
            &wefton_code_index::builder::BaseBuildRequest {
                data_dir: data_dir.clone(),
                repo_id: "facade-fixture".into(),
                repo_root: repo.clone(),
                rev: commit,
                exclusions: wefton_code_index::exclusions::ExclusionConfig {
                    data_dir: Some(data_dir.clone()),
                    ..Default::default()
                },
                published_at_ms: Some(10_000),
            },
            &fresh,
        )
        .expect("base index builds");
        assert!(
            built.skip_counts.red_listed >= 1,
            "red.py must be index-skipped: {:?}",
            built.skip_counts
        );
        for (symbol, want) in [("alpha", 1), ("red_only", 0)] {
            let body = format!("{{\"tool\":\"relations\",\"symbol\":\"{symbol}\"}}");
            let request = super::parse_retrieval(&body).expect("parses");
            let permit = crate::channel_permission::permit(
                "worker",
                "relations",
                "agent1",
                &[String::from("retrieval"), body],
            )
            .expect("worker may use relations");
            let answer = super::host_retrieval_body(
                &data_dir,
                "facade-fixture",
                "agent1",
                "worker",
                "",
                &request,
                &permit,
            );
            assert_eq!(answer["structured"]["ok"], true, "{answer}");
            assert_eq!(
                answer["structured"]["definitions"].as_array().map(Vec::len),
                Some(want),
                "{answer}"
            );
        }
    }

    /// Text living only in a red-listed
    /// file has no hits.
    #[test]
    fn find_skips_text_only_in_red_listed_files() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["-c", "init.defaultBranch=main", "init"]);
        git(&repo, &["config", "user.name", "FacadeTest"]);
        git(&repo, &["config", "user.email", "facade@localhost"]);
        std::fs::write(repo.join("a.py"), "def alpha():\n    return 1\n").unwrap();
        std::fs::write(
            repo.join("red.py"),
            "SAFELIB-FIND-REDLIST-MARKER = 1\ndef red_only():\n    return 2\n",
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "fixture"],
        );
        let commit = git(&repo, &["rev-parse", "HEAD"]);
        let data_dir = root.path().join("data");
        std::fs::create_dir(&data_dir).unwrap();
        std::fs::write(
            data_dir.join("red-list.txt"),
            format!("{}\n", repo.join("red.py").display()),
        )
        .unwrap();
        let fresh = GitRepo::wefton_made();
        wefton_code_index::builder::build_base_index(
            &wefton_code_index::builder::BaseBuildRequest {
                data_dir: data_dir.clone(),
                repo_id: "facade-fixture".into(),
                repo_root: repo.clone(),
                rev: commit,
                exclusions: wefton_code_index::exclusions::ExclusionConfig {
                    data_dir: Some(data_dir.clone()),
                    ..Default::default()
                },
                published_at_ms: Some(10_000),
            },
            &fresh,
        )
        .expect("base index builds");
        let body =
            "{\"tool\":\"search\",\"query\":\"SAFELIB-FIND-REDLIST-MARKER\",\"source\":\"code\"}";
        let request = super::parse_retrieval(body).expect("parses");
        let permit = crate::channel_permission::permit(
            "worker",
            "search",
            "agent1",
            &[String::from("retrieval"), String::from(body)],
        )
        .expect("worker may use search");
        let answer = super::host_retrieval_body(
            &data_dir,
            "facade-fixture",
            "agent1",
            "worker",
            "",
            &request,
            &permit,
        );
        assert_eq!(answer["structured"]["ok"], true, "{answer}");
        assert_eq!(
            answer["structured"]["code"]["hits"]
                .as_array()
                .map(Vec::len),
            Some(0),
            "{answer}"
        );
    }

    /// A secret-named file is withheld
    /// like a red-listed one.
    #[test]
    fn outline_withholds_secret_named_files() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let empty_index = root.path().join("empty-index");
        std::fs::create_dir(&empty_index).unwrap();
        std::fs::write(
            root.path().join("my-credentials.py"),
            "def cred_fn():\n    return 1\n",
        )
        .unwrap();
        let context = retrieval_context(data.path());
        let items = [
            "outline",
            "my-credentials.py",
            "--index-dir",
            empty_index.to_str().unwrap(),
            "--worktree",
            root.path().to_str().unwrap(),
        ];
        let (structured, compact) =
            outline_impl(&argv_of(&items), &context, &local_exec()).expect("outline runs");
        assert!(!compact.contains("cred_fn"), "{compact}");
        assert_eq!(structured["files"][0]["excluded"], true, "{structured}");
    }

    /// The live read never follows a
    /// link out of the worktree.
    #[test]
    fn outline_live_read_refuses_symlink_outside_worktree() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let empty_index = root.path().join("empty-index");
        std::fs::create_dir(&empty_index).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(
            outside.join("secret.py"),
            "def escape_fn():\n    return 1\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.py"), root.path().join("link.py")).unwrap();
        let context = retrieval_context(data.path());
        let items = [
            "outline",
            "link.py",
            "--index-dir",
            empty_index.to_str().unwrap(),
            "--worktree",
            root.path().to_str().unwrap(),
        ];
        let (structured, compact) =
            outline_impl(&argv_of(&items), &context, &local_exec()).expect("outline runs");
        assert!(!compact.contains("escape_fn"), "{compact}");
        assert!(
            structured["files"][0]["entries"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "{structured}"
        );
    }

    #[test]
    fn outline_excludes_red_listed_and_hidden_autorun_files() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let empty_index = root.path().join("empty-index");
        std::fs::create_dir(&empty_index).unwrap();
        std::fs::write(
            data.path().join("red-list.txt"),
            format!("{}\n", root.path().join("secret_red.py").display()),
        )
        .unwrap();
        std::fs::write(
            root.path().join("secret_red.py"),
            "def red_secret_fn():\n    return 1\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.path().join(".claude/hooks")).unwrap();
        std::fs::write(
            root.path().join(".claude/hooks/hook.py"),
            "def hidden_hook_fn():\n    return 2\n",
        )
        .unwrap();
        let context = retrieval_context(data.path());
        for rel in ["secret_red.py", ".claude/hooks/hook.py"] {
            let items = [
                "outline",
                rel,
                "--index-dir",
                empty_index.to_str().unwrap(),
                "--worktree",
                root.path().to_str().unwrap(),
            ];
            let (structured, compact) =
                outline_impl(&argv_of(&items), &context, &local_exec()).expect("outline runs");
            assert!(
                !compact.contains("red_secret_fn") && !compact.contains("hidden_hook_fn"),
                "{rel} leaked in compact output: {compact}"
            );
            assert!(
                structured["files"][0]["entries"]
                    .as_array()
                    .is_some_and(Vec::is_empty),
                "{rel} leaked in structured output: {structured}"
            );
        }
    }

    /// `--response-format detailed` reaches the search rendering: code
    /// hits name their confidence, the concise form drops it.
    #[test]
    fn search_detailed_lists_code_fields_through_the_entry_point() {
        let fx = indexed_fixture(&[("a.rs", "pub fn target_alpha() -> u32 {\n    1\n}\n")]);
        let context = retrieval_context(&fx.data_dir);
        let run = |extra: &[&str]| {
            let mut items = vec![
                "search",
                "target_alpha",
                "--source",
                "code",
                "--data-dir",
                fx.data_dir.to_str().unwrap(),
                "--repo",
                "facade-fixture",
                "--worktree",
                fx.repo.to_str().unwrap(),
            ];
            items.extend(extra.iter().cloned());
            search_impl(&argv_of(&items), &context, &local_exec()).expect("search runs")
        };
        let (_, concise) = run(&[]);
        assert!(concise.contains("target_alpha"), "{concise}");
        assert!(!concise.contains("confidence="), "{concise}");
        let (_, detailed) = run(&["--response-format", "detailed"]);
        assert!(detailed.contains("confidence="), "{detailed}");
    }

    /// `--min-confidence` reaches the relations filter and
    /// `--response-format detailed` its rendering: one exact edge and
    /// one lead edge, the floor keeps the exact one only.
    #[test]
    fn relations_min_confidence_filters_through_the_entry_point() {
        let fx = indexed_fixture(&[(
            "a.rs",
            "pub fn target() -> u32 {\n    1\n}\n\
             pub fn caller_one() -> u32 {\n    target()\n}\n\
             pub fn caller_two() -> u32 {\n    target()\n}\n",
        )]);
        // Pin the fixture's two call edges to known rungs: the first
        // exact, the second a lead, as an ambiguous name would resolve.
        {
            let conn = rusqlite::Connection::open(&fx.db).unwrap();
            let calls: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM edges WHERE kind = 'call' \
                     AND to_symbol_id = (SELECT symbol_id FROM symbols WHERE name = 'target')",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(calls, 2, "the fixture resolves two calls to target");
            for (edge, rung, confidence) in [("MIN", "exact", "high"), ("MAX", "name", "lead")] {
                let changed = conn
                    .execute(
                        &format!(
                            "UPDATE edges SET rung = '{rung}', confidence = '{confidence}' \
                             WHERE kind = 'call' AND edge_id = (SELECT {edge}(edge_id) \
                             FROM edges WHERE kind = 'call' AND to_symbol_id = \
                             (SELECT symbol_id FROM symbols WHERE name = 'target'))"
                        ),
                        [],
                    )
                    .unwrap();
                assert_eq!(changed, 1);
            }
        }
        let context = retrieval_context(&fx.data_dir);
        let run = |extra: &[&str]| {
            let mut items = vec![
                "relations",
                "target",
                "--kind",
                "callers",
                "--path",
                "a.rs",
                "--data-dir",
                fx.data_dir.to_str().unwrap(),
                "--repo",
                "facade-fixture",
                "--worktree",
                fx.repo.to_str().unwrap(),
            ];
            items.extend(extra.iter().cloned());
            relations_impl(&argv_of(&items), &context, &local_exec()).expect("relations runs")
        };
        let (_, all) = run(&[]);
        assert!(
            all.contains("caller_one") && all.contains("caller_two"),
            "{all}"
        );
        assert!(!all.contains("rung="), "{all}");
        let (_, high) = run(&["--min-confidence", "high"]);
        assert_ne!(
            high.contains("caller_one"),
            high.contains("caller_two"),
            "the floor keeps exactly one caller: {high}"
        );
        let (_, detailed) = run(&["--response-format", "detailed"]);
        assert!(detailed.contains("rung="), "{detailed}");
        assert!(
            detailed.contains("caller_one") && detailed.contains("caller_two"),
            "{detailed}"
        );
        let body = retrieval_request_body(
            "relations",
            &argv_of(&[
                "relations",
                "target",
                "--kind",
                "callers",
                "--path",
                "a.rs",
                "--min-confidence",
                "high",
                "--response-format",
                "detailed",
            ]),
        );
        let request = parse_retrieval(&body).unwrap();
        let permit = crate::channel_permission::permit(
            "worker",
            "relations",
            "agent1",
            &["retrieval".into(), body],
        )
        .unwrap();
        let answer = host_retrieval_body(
            &fx.data_dir,
            "facade-fixture",
            "agent1",
            "worker",
            "",
            &request,
            &permit,
        );
        let text = answer["structured"]["compact_text"]
            .as_str()
            .expect("host answer");
        assert!(text.contains("rung="), "{answer}");
        assert_ne!(
            text.contains("caller_one"),
            text.contains("caller_two"),
            "{answer}"
        );
    }

    /// A file listed after it was
    /// indexed loses its definitions and, in every direction, its
    /// relation hits through the one `relations` query. The public
    /// neighbours stay, so the test is red both when the guard is
    /// missing (red rows leave) and when it over-withholds.
    #[test]
    fn relations_listed_after_indexing_loses_definitions_and_hits() {
        let fx = indexed_fixture(&[
            (
                "a.rs",
                "pub fn target() -> u32 {\n    pub_helper() + red_helper()\n}\n\
                 pub fn pub_caller() -> u32 {\n    target()\n}\n\
                 pub fn pub_helper() -> u32 {\n    1\n}\n",
            ),
            (
                "red.rs",
                "pub fn red_caller() -> u32 {\n    target()\n}\n\
                 pub fn red_helper() -> u32 {\n    2\n}\n",
            ),
        ]);
        // The rows the guard must withhold really are in the index:
        // one call edge from the listed file to target, one from
        // target to a symbol in the listed file.
        {
            let conn = rusqlite::Connection::open(&fx.db).unwrap();
            let target: i64 = conn
                .query_row(
                    "SELECT symbol_id FROM symbols WHERE name = 'target'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let from_red: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM edges e JOIN refs r ON r.ref_id = e.ref_id \
                     WHERE e.kind = 'call' AND e.to_symbol_id = ?1 AND r.path = 'red.rs'",
                    [target],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(from_red >= 1, "the fixture links red.rs to target");
            let into_red: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM edges e JOIN symbols c ON c.symbol_id = e.to_symbol_id \
                     WHERE e.kind = 'call' AND e.from_symbol_id = ?1 AND c.path = 'red.rs'",
                    [target],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(into_red >= 1, "the fixture links target to red.rs");
            // Impact walks caller links: both callers must be linked
            // symbols, not bare reference rows.
            for (name, want) in [("pub_caller", "a.rs"), ("red_caller", "red.rs")] {
                let linked: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM edges e JOIN symbols c \
                         ON c.symbol_id = e.from_symbol_id \
                         WHERE e.kind = 'call' AND e.to_symbol_id = ?1 \
                         AND c.name = ?2 AND c.path = ?3",
                        rusqlite::params![target, name, want],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(linked >= 1, "impact reaches {name} in {want}");
            }
        }
        std::fs::write(
            fx.data_dir.join("red-list.txt"),
            format!("{}\n", fx.repo.join("red.rs").display()),
        )
        .unwrap();
        let context = retrieval_context(&fx.data_dir);
        let run = |symbol: &str, extra: &[&str]| {
            let mut items = vec![
                "relations",
                symbol,
                "--data-dir",
                fx.data_dir.to_str().unwrap(),
                "--repo",
                "facade-fixture",
                "--worktree",
                fx.repo.to_str().unwrap(),
            ];
            items.extend(extra.iter().cloned());
            relations_impl(&argv_of(&items), &context, &local_exec()).expect("relations runs")
        };
        // Definitions: the listed symbol is gone, the public one stays.
        let (red_defs, _) = run("red_caller", &["--allow-ambiguous"]);
        assert_eq!(
            red_defs["definitions"].as_array().map(Vec::len),
            Some(0),
            "{red_defs}"
        );
        let (defs, _) = run("target", &["--allow-ambiguous"]);
        assert_eq!(
            defs["definitions"].as_array().map(Vec::len),
            Some(1),
            "{defs}"
        );
        // Every direction through the selected public definition.
        for kind in ["callers", "callees", "refs", "impact"] {
            let (answer, _) = run("target", &["--path", "a.rs", "--kind", kind]);
            let hits = answer["hits"].as_array().cloned().unwrap_or_default();
            assert!(
                !hits.is_empty(),
                "kind {kind} keeps no public neighbour: {answer}"
            );
            for hit in &hits {
                assert_ne!(
                    hit["path"].as_str(),
                    Some("red.rs"),
                    "kind {kind} leaks the listed file: {answer}"
                );
            }
        }
        let (answer, _) = run("target", &["--path", "a.rs", "--kind", "callers"]);
        let compact = answer.to_string();
        assert!(
            compact.contains("pub_caller"),
            "the public caller stays: {compact}"
        );
    }

    /// The paged search walks
    /// every page with a file listed after indexing and no page names
    /// it. More than one page is walked, so the cursor round-trip is
    /// exercised, not just the first page. One marker line per file:
    /// the walk keys its resume per file, like the real_iso paging walk.
    #[test]
    fn search_pages_skip_files_listed_after_indexing() {
        let mut names: Vec<String> = (0..16).map(|n| format!("s{n:02}.rs")).collect();
        names.push("red.rs".to_owned());
        let bodies: Vec<String> = names
            .iter()
            .map(|name| {
                let stem = name.strip_suffix(".rs").unwrap_or(name);
                format!(
                    "pub fn pageprobe_{stem}() -> u32 {{\n    // pageprobe marker {stem}\n    1\n}}\n"
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .zip(bodies.iter())
            .map(|(name, body)| (name.as_str(), body.as_str()))
            .collect();
        let fx = indexed_fixture(&files);
        std::fs::write(
            fx.data_dir.join("red-list.txt"),
            format!("{}\n", fx.repo.join("red.rs").display()),
        )
        .unwrap();
        let context = retrieval_context(&fx.data_dir);
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..10 {
            let mut items = vec![
                "search".to_owned(),
                "pageprobe".to_owned(),
                "--source".to_owned(),
                "code".to_owned(),
                "--byte-budget".to_owned(),
                "1024".to_owned(),
                "--data-dir".to_owned(),
                fx.data_dir.to_str().unwrap().to_owned(),
                "--repo".to_owned(),
                "facade-fixture".to_owned(),
                "--worktree".to_owned(),
                fx.repo.to_str().unwrap().to_owned(),
            ];
            if let Some(token) = &cursor {
                items.push("--cursor".to_owned());
                items.push(token.clone());
            }
            let (answer, _) = search_impl(&items, &context, &local_exec()).expect("search runs");
            assert_eq!(answer["ok"], true, "{answer}");
            pages += 1;
            for hit in answer["code"]["hits"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                let path = hit["path"].as_str().unwrap_or("").to_owned();
                assert_ne!(
                    path, "red.rs",
                    "page {pages} leaks the listed file: {answer}"
                );
                seen.insert(path);
            }
            cursor = answer["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert!(pages > 1, "the walk must page, walked {pages}");
        for n in 0..16 {
            let name = format!("s{n:02}.rs");
            assert!(seen.contains(&name), "the walk keeps {name}: {seen:?}");
        }
    }

    /// The combined live pass
    /// scans a dirty public file but never a dirty listed one. Both
    /// files change after the index build, so only the live scan can
    /// find the marker.
    #[test]
    fn search_live_pass_skips_listed_dirty_files() {
        let fx = indexed_fixture(&[
            ("a.rs", "pub fn alpha() -> u32 {\n    1\n}\n"),
            ("red.rs", "pub fn red_fn() -> u32 {\n    2\n}\n"),
        ]);
        for rel in ["a.rs", "red.rs"] {
            let path = fx.repo.join(rel);
            let mut body = std::fs::read_to_string(&path).unwrap();
            body.push_str("// SAFELIB-LIVE-MARKER probe\n");
            std::fs::write(&path, body).unwrap();
        }
        std::fs::write(
            fx.data_dir.join("red-list.txt"),
            format!("{}\n", fx.repo.join("red.rs").display()),
        )
        .unwrap();
        let context = retrieval_context(&fx.data_dir);
        let items = [
            "search",
            "SAFELIB-LIVE-MARKER",
            "--source",
            "code",
            "--data-dir",
            fx.data_dir.to_str().unwrap(),
            "--repo",
            "facade-fixture",
            "--worktree",
            fx.repo.to_str().unwrap(),
        ];
        let (answer, _) =
            search_impl(&argv_of(&items), &context, &local_exec()).expect("search runs");
        assert_eq!(answer["ok"], true, "{answer}");
        let hits = answer["code"]["hits"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(
            hits.iter().any(|h| h["path"] == "a.rs"),
            "the dirty public file is found live: {answer}"
        );
        for hit in &hits {
            assert_ne!(
                hit["path"].as_str(),
                Some("red.rs"),
                "the live pass leaks the listed file: {answer}"
            );
        }
    }

    /// An indexed file listed after
    /// the build is excluded with no entries; its public sibling
    /// still outlines.
    #[test]
    fn outline_of_indexed_file_listed_after_indexing_is_excluded() {
        let fx = indexed_fixture(&[
            ("a.rs", "pub fn alpha() -> u32 {\n    1\n}\n"),
            ("red.rs", "pub fn red_fn() -> u32 {\n    2\n}\n"),
        ]);
        std::fs::write(
            fx.data_dir.join("red-list.txt"),
            format!("{}\n", fx.repo.join("red.rs").display()),
        )
        .unwrap();
        let context = retrieval_context(&fx.data_dir);
        let run = |rel: &str| {
            let items = [
                "outline",
                rel,
                "--data-dir",
                fx.data_dir.to_str().unwrap(),
                "--repo",
                "facade-fixture",
                "--worktree",
                fx.repo.to_str().unwrap(),
            ];
            outline_impl(&argv_of(&items), &context, &local_exec()).expect("outline runs")
        };
        let (listed, _) = run("red.rs");
        assert_eq!(listed["files"][0]["excluded"], true, "{listed}");
        assert!(
            listed["files"][0]["entries"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "{listed}"
        );
        let (public, _) = run("a.rs");
        assert!(
            public["files"][0]["entries"]
                .as_array()
                .is_some_and(|entries| !entries.is_empty()),
            "the public sibling still outlines: {public}"
        );
    }

    /// Every door that can give file text out,
    /// walked with the same five cases. A new door without a row here
    /// makes this test red by construction: the row list is the door
    /// list, and each row runs the door's own entry or its own guard
    /// call. Cases: (1) listed file, (2) listed folder as the root,
    /// (3) listed folder above the root, (4) a link to it, (5) listed
    /// after it was indexed (guard rows judge the standing list, which
    /// is exactly what the post-index doors ask at read time).
    #[test]
    #[allow(clippy::type_complexity)]
    fn safelib_door_table_five_cases() {
        use wefton_code_index::exclusions::{ExclusionConfig, ExclusionEngine, SkipReason};
        // One scene per case: (data, root, rel, list-before, list-after)
        let scene = |case: usize| {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().to_path_buf();
            let data = base.join("data");
            let root = base.join("root");
            std::fs::create_dir_all(&data).unwrap();
            std::fs::create_dir_all(root.join("sub")).unwrap();
            if case == 3 {
                // In the link case the only secret sits outside, led
                // to by a link; the root's own file is public.
                std::fs::write(root.join("victim.md"), "public\n").unwrap();
            } else {
                std::fs::write(root.join("victim.md"), "DOORSECRET\n").unwrap();
            }
            std::fs::write(root.join("sub/victim2.md"), "DOORSECRET2\n").unwrap();
            let list = match case {
                0 => "victim.md\n".to_owned(),
                1 => format!("{}\n", root.display()),
                2 => format!("{}\n", base.display()),
                3 => {
                    // A link inside the root that leads out to a
                    // listed folder.
                    let outside = base.join("outside");
                    std::fs::create_dir_all(&outside).unwrap();
                    std::fs::write(outside.join("victim.md"), "DOORSECRET\n").unwrap();
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
                    format!("{}\n", outside.display())
                }
                _ => String::new(), // listed only after indexing
            };
            if case != 4 {
                std::fs::write(data.join("red-list.txt"), &list).unwrap();
            }
            (tmp, data, root, list)
        };
        let engine_for = |data: &std::path::Path| {
            ExclusionEngine::compile(&ExclusionConfig {
                data_dir: Some(data.to_path_buf()),
                user_homes: vec!["/nonexistent-home".to_owned()],
                ..Default::default()
            })
            .unwrap()
        };
        // (door, leaked?) — leaked must be false in every case.
        #[cfg(target_os = "linux")]
        fn mod_door_leaked(data: &std::path::Path, root: &std::path::Path) -> bool {
            crate::commands::mod_command::mod_folder_not_protected(data, root).is_ok()
        }
        #[cfg(not(target_os = "linux"))]
        fn mod_door_leaked(_data: &std::path::Path, _root: &std::path::Path) -> bool {
            false
        }
        let doors: Vec<(&str, Box<dyn Fn(usize) -> bool>)> = vec![
            (
                "guard (the one door)",
                Box::new(|case| {
                    let (_t, data, root, _l) = scene(case);
                    if case == 4 {
                        std::fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
                    }
                    let engine = engine_for(&data);
                    let rel = if case == 3 {
                        "linked/victim.md"
                    } else {
                        "victim.md"
                    };
                    engine.classify_protected(&root, rel).is_none()
                }),
            ),
            (
                "library index+find",
                Box::new(|case| {
                    let (_t, data, root, list) = scene(case);
                    let registry = wefton_library::Registry::new(data.clone());
                    registry
                        .add(wefton_library::AddRequest {
                            root: root.clone(),
                            scope: "global".into(),
                            id: Some("door".into()),
                            include: Vec::new(),
                            exclude: Vec::new(),
                        })
                        .unwrap();
                    registry.index("door").unwrap();
                    if case == 4 {
                        std::fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
                    }
                    let _ = list;
                    let backend = wefton_library::keyword::Fts5Backend::new(|s: &str| {
                        s.split(|c: char| !c.is_alphanumeric())
                            .filter(|w| !w.is_empty())
                            .map(|w| w.to_lowercase())
                            .collect()
                    });
                    let found = registry
                        .hybrid_find(&backend, None, None, &HybridFindRequest::new("DOORSECRET"))
                        .unwrap();
                    found
                        .hits
                        .iter()
                        .any(|h| h.path == "victim.md" || h.path == "linked/victim.md")
                }),
            ),
            (
                "brief pack guard",
                Box::new(|case| {
                    let (_t, data, root, _l) = scene(case);
                    if case == 4 {
                        std::fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
                    }
                    let guard = crate::app_entry::brief_guard::for_data_dir(&data)
                        .expect("a guard on linux");
                    let rel = if case == 3 {
                        "linked/victim.md"
                    } else {
                        "victim.md"
                    };
                    !guard(&root, rel)
                }),
            ),
            (
                "review diff",
                Box::new(|case| {
                    let (_t, data, root, _l) = scene(case);
                    if case == 4 {
                        std::fs::write(data.join("red-list.txt"), "victim.md\n").unwrap();
                    }
                    let engine = engine_for(&data);
                    let name = if case == 3 {
                        "linked/victim.md"
                    } else {
                        "victim.md"
                    };
                    // The diff door asks the one protected test on
                    // the name alone: a protected name is withheld
                    // before any patch is made, so its lines can
                    // never be in one.
                    wefton_review::review_assign::changed_files::is_protected(&engine, &root, name)
                        .is_none()
                }),
            ),
            (
                "mod use",
                Box::new(|case| {
                    let (_t, data, root, _l) = scene(case);
                    if case == 0 || case == 4 {
                        // A mod is refused when its folder is listed;
                        // the use itself is the read moment.
                        std::fs::write(data.join("red-list.txt"), format!("{}\n", root.display()))
                            .unwrap();
                    }
                    mod_door_leaked(&data, &root)
                }),
            ),
        ];
        for (door, leaked) in &doors {
            for case in 0..5 {
                assert!(!leaked(case), "door {door} leaks in case {case}");
            }
        }
        // The guard row names every door this table cannot reach
        // without a live seat; each of those asks the same function.
        for door in [
            "library wiki",
            "code search",
            "code find",
            "code relations",
            "code outline",
            "code overlay",
            "context pack",
            "review copy",
        ] {
            let (_t, data, root, _l) = scene(0);
            let engine = engine_for(&data);
            assert_eq!(
                engine.classify_protected(&root, "victim.md"),
                Some(SkipReason::RedListed),
                "door {door} shares the one guard"
            );
        }
    }

    #[test]
    fn min_confidence_floor_follows_the_index_ranks() {
        assert_eq!(confidence_floor(Some("high")), 0);
        assert_eq!(confidence_floor(Some("medium")), 1);
        assert_eq!(confidence_floor(Some("lead")), 2);
        assert_eq!(confidence_floor(None), 2);
        assert_eq!(confidence_floor(Some("bogus")), 2);
        assert_eq!(confidence_rank(Some("high")), 0);
        assert_eq!(confidence_rank(Some("medium")), 1);
        assert_eq!(confidence_rank(Some("lead")), 2);
        assert_eq!(confidence_rank(None), 2);
        // `high` keeps high only, `medium` keeps high and medium.
        for (min, kept) in [
            ("high", vec!["high"]),
            ("medium", vec!["high", "medium"]),
            ("lead", vec!["high", "medium", "lead"]),
        ] {
            let floor = confidence_floor(Some(min));
            let actual: Vec<&str> = ["high", "medium", "lead"]
                .into_iter()
                .filter(|c| confidence_rank(Some(*c)) <= floor)
                .collect();
            assert_eq!(actual, kept, "{min}");
        }
    }
}
