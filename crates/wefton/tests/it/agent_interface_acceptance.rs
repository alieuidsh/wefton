//! Acceptance: typed agent interface (3+1 tools, role-filtered,
//! MCP first with CLI fallback). Each test drives the production MCP
//! entry (`run_loop`) or the production CLI dispatch against a real
//! built code index and a real library; every test fails on the
//! starting code (no typed tools, no facade verbs) and passes after.
#![cfg(target_os = "linux")]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use wefton_cli::agent_tools::AgentProfile;
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};
use wefton_state_ports::store::StorePort as _;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.test")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.test")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

fn write(repo: &Path, rel: &str, content: &str) {
    let path = repo.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// Fixture: git repo with an ambiguous symbol, a caller chain, and a
/// red-listed file; a built base index; one global docs library and one
/// other-project library.
pub(crate) struct Fixture {
    _temp: tempfile::TempDir,
    #[allow(dead_code)]
    pub(crate) root: PathBuf,
    pub(crate) data: PathBuf,
    pub(crate) repo: PathBuf,
}

pub(crate) fn fixture() -> Fixture {
    fixture_for("proj-a")
}

pub(crate) fn fixture_for(repo_id: &str) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    write(
        &repo,
        "src/alpha.rs",
        "pub fn shared_target(x: u32) -> u32 { x + 1 }\npub fn alpha_entry(x: u32) -> u32 { shared_target(x) }\n",
    );
    write(
        &repo,
        "src/beta.rs",
        "pub fn shared_target(x: u32) -> u32 { x + 2 }\npub fn beta_entry(x: u32) -> u32 { shared_target(x) }\n",
    );
    write(&repo, "src/id_rsa", "REDACTED_TOKEN_XYZ\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);

    let report = wefton_code_index::builder::build_base_index(
        &wefton_code_index::builder::BaseBuildRequest {
            data_dir: data.clone(),
            repo_id: repo_id.into(),
            repo_root: repo.clone(),
            rev: "HEAD".into(),
            exclusions: wefton_code_index::exclusions::ExclusionConfig::default(),
            published_at_ms: Some(50_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("base index builds");
    assert_eq!(report.pointer.repo_id, repo_id);

    // Global docs library with a distinctive phrase.
    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(
        docs.join("guide.md"),
        "# Guide\nThe cobalt lantern protocol retries with lantern backoff.\n",
    )
    .unwrap();
    let registry = wefton_library::Registry::new(data.clone());
    // The library scope check needs the owning projects to exist in the
    // host store; register through the file store the same way the CLI
    // does by creating project records first is unnecessary for global.
    registry
        .add(wefton_library::AddRequest {
            root: docs.clone(),
            scope: "global".into(),
            id: Some("docs".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .expect("global library registers");
    registry
        .index_with_backends(
            "docs",
            Some(&wefton::library_command::keyword_backend()),
            None,
            true,
        )
        .expect("library indexes");

    Fixture {
        _temp: temp,
        root,
        data,
        repo,
    }
}

fn context_for(data: &Path, project: Option<&str>) -> GlobalContext {
    GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "flag".into(),
        actor: Some("agent:test".into()),
        project: project.map(str::to_owned),
        json_output: true,
        platform: "linux".into(),
    }
}

fn registry_for(context: &GlobalContext) -> wefton_cli::command_registry::RegisteredCommands {
    let unused: wefton_cli::command_registry::OutputHandler = |_, _, _| unreachable!();
    let handlers = wefton::installed_command_handlers(unused, unused);
    wefton_cli::compose::installed_command_registry(context.clone(), unused, &handlers)
        .expect("installed registry")
}

fn mcp_session(
    registry: &dyn CommandRegistry,
    context: &GlobalContext,
    profile: AgentProfile,
    lines: &[String],
) -> Vec<serde_json::Value> {
    // The facade guard reads the declared role from the environment,
    // the same declaration the launcher sets for a sandbox process;
    // the MCP session profile and the declaration must agree. Any
    // declaration the caller already set is restored afterwards.
    let previous = std::env::var("WEFTON_AGENT_PROFILE").ok();
    unsafe { std::env::set_var("WEFTON_AGENT_PROFILE", profile.as_str()) };
    let input = lines.join("\n") + "\n";
    let mut output = Vec::new();
    let mut reader = std::io::BufReader::new(input.as_bytes());
    let ctx = context.clone();
    let result = wefton_cli::mcp_stdio::run_loop(
        &mut reader,
        &mut output,
        registry,
        &|_| Ok(ctx.clone()),
        &wefton_cli::mcp_stdio::McpSessionConfig::typed(profile),
    );
    unsafe {
        match &previous {
            Some(value) => std::env::set_var("WEFTON_AGENT_PROFILE", value),
            None => std::env::remove_var("WEFTON_AGENT_PROFILE"),
        }
    }
    result.expect("mcp loop");
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("json frame"))
        .collect()
}

fn call(name: &str, args: serde_json::Value) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{args}}}}}"
    )
}

fn list_call() -> String {
    "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}".to_owned()
}

fn tool_names(frames: &[serde_json::Value]) -> Vec<String> {
    frames[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

fn structured(frame: &serde_json::Value) -> serde_json::Value {
    frame["result"]["structuredContent"].clone()
}

#[test]
fn role_surfaces_are_exact_and_the_filter_refuses() {
    let _guard = ENV_LOCK.lock().unwrap();
    let fx = fixture();
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);

    let worker = mcp_session(&registry, &context, AgentProfile::Worker, &[list_call()]);
    assert_eq!(
        tool_names(&worker),
        vec!["wefton_search", "wefton_relations", "wefton_outline"]
    );
    // Strict schemas: no string-args dump.
    let schema = &worker[0]["result"]["tools"][0]["inputSchema"];
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["query"]["type"], "string");

    let researcher = mcp_session(
        &registry,
        &context,
        AgentProfile::Researcher,
        &[list_call()],
    );
    assert_eq!(
        tool_names(&researcher),
        vec![
            "wefton_search",
            "wefton_relations",
            "wefton_outline",
            "wefton_status"
        ]
    );

    let dispatcher = mcp_session(
        &registry,
        &context,
        AgentProfile::Dispatcher,
        &[list_call()],
    );
    assert!(tool_names(&dispatcher).is_empty());

    // Asking for another role's tool is refused by the filter.
    let refused = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call("wefton_status", serde_json::json!({}))],
    );
    assert_eq!(refused[0]["result"]["isError"], true);
    let text = refused[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("tool_not_allowed_for_role"), "{text}");
    // Permission refusals name no way around the refusal.
    let env: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(env["next_step"], "");

    // Old overlapping names are gone from the offered list.
    for frames in [&worker, &researcher] {
        let names = tool_names(frames);
        assert!(!names.iter().any(|n| n == "wefton_find"), "{names:?}");
        assert!(
            !names.iter().any(|n| n == "wefton_library_status"),
            "{names:?}"
        );
    }
}

#[test]
fn search_fuses_code_and_docs_with_source_isolation() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);

    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "shared_target", "source": "auto"}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    assert_eq!(frames[0]["result"]["isError"], false, "{frames:?}");
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true);
    assert!(
        !body["code"]["hits"].as_array().unwrap().is_empty(),
        "{body}"
    );
    let text = frames[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("## code"), "{text}");
    assert!(text.contains("## docs"), "{text}");
    assert!(text.starts_with("index_commit="), "{text}");

    // A docs-only search never returns code hits.
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "cobalt lantern", "source": "docs"}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    assert!(
        body["code"]["hits"].as_array().unwrap().is_empty(),
        "{body}"
    );
    assert!(
        !body["docs"]["hits"].as_array().unwrap().is_empty(),
        "{body}"
    );

    let notice = body["docs"]["notice"]
        .as_str()
        .expect("keyword-only notice");
    let text = frames[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(notice), "{text}");

    // Wildcards between a directory and extension filter code paths.
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "shared_target", "source": "code", "path_glob": "src/a*.rs"}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    let body = structured(&frames[0]);
    let hits = body["code"]["hits"].as_array().unwrap();
    assert!(!hits.is_empty(), "{body}");
    assert!(
        hits.iter().all(|hit| hit["path"] == "src/alpha.rs"),
        "{body}"
    );

    // An empty result is a success with a hint, not an error.
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "zzznomatchqqq", "source": "auto"}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    assert_eq!(frames[0]["result"]["isError"], false, "{frames:?}");
    assert_eq!(structured(&frames[0])["ok"], true);
    assert!(structured(&frames[0])["hint"].is_string());
}

#[test]
fn relations_disambiguates_then_answers_for_one_definition() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);

    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_relations",
            serde_json::json!({"symbol": "shared_target", "kind": "callers"}),
        )],
    );
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["ambiguous"], true, "{body}");
    assert_eq!(body["candidates"].as_array().unwrap().len(), 2, "{body}");
    assert!(
        body["next_step"].as_str().unwrap().contains("path"),
        "{body}"
    );

    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_relations",
            serde_json::json!({"symbol": "shared_target", "kind": "callers", "path": "src/alpha.rs"}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["ambiguous"], false, "{body}");
    let hits = body["hits"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|h| h["name"].as_str().unwrap_or("").contains("alpha_entry")),
        "{body}"
    );
    assert!(
        !hits
            .iter()
            .any(|h| h["name"].as_str().unwrap_or("").contains("beta_entry")),
        "one definition only: {body}"
    );
}

#[test]
fn outline_returns_ranges_and_signatures_that_match_the_file() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_outline",
            serde_json::json!({"paths": ["src/alpha.rs", "src/beta.rs"]}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    let files = body["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let entries = files[0]["entries"].as_array().unwrap();
    assert!(!entries.is_empty(), "{body}");
    let file_text = std::fs::read_to_string(fx.repo.join("src/alpha.rs")).unwrap();
    for entry in entries {
        let line = entry["line"].as_u64().unwrap() as usize;
        let end = entry["end_line"].as_u64().unwrap();
        assert!(end >= entry["line"].as_u64().unwrap(), "{entry}");
        assert_eq!(entry["range"], format!("{line}-{end}"));
        let expected = file_text.lines().nth(line - 1).unwrap().trim();
        assert_eq!(entry["signature"].as_str().unwrap(), expected, "{entry}");
    }
}

#[test]
fn status_merges_index_and_library_in_one_read() {
    let _guard = ENV_LOCK.lock().unwrap();
    let fx = fixture();
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Researcher,
        &[call("wefton_status", serde_json::json!({}))],
    );
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    assert!(body["index"]["index_commit"].is_string(), "{body}");
    assert!(body["index"]["skip_counts"].is_object(), "{body}");
    let libs = body["libraries"]["libraries"].as_array().unwrap();
    assert!(libs.iter().any(|l| l["id"] == "docs"), "{body}");
}

#[test]
fn cli_verbs_agree_with_the_channel() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);

    // CLI verb through production dispatch, under the worker role the
    // launcher would declare for the process.
    unsafe { std::env::set_var("WEFTON_AGENT_PROFILE", "worker") };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let argv: Vec<String> = ["search", "shared_target", "--source", "code", "--json"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let exit =
        wefton_cli::cli_dispatch::dispatch(&argv, &registry, &context, &mut stdout, &mut stderr)
            .expect("cli dispatch");
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::Success,
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    let cli_body: serde_json::Value =
        serde_json::from_str(String::from_utf8(stdout).unwrap().trim()).unwrap();

    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "shared_target", "source": "code"}),
        )],
    );
    unsafe {
        std::env::remove_var("WEFTON_WORKTREE");
        std::env::remove_var("WEFTON_AGENT_PROFILE");
    }
    let mcp_body = structured(&frames[0]);
    let cli_paths: Vec<String> = cli_body["code"]["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| format!("{}:{}", h["path"].as_str().unwrap(), h["line"]))
        .collect();
    let mcp_paths: Vec<String> = mcp_body["code"]["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| format!("{}:{}", h["path"].as_str().unwrap(), h["line"]))
        .collect();
    assert_eq!(cli_paths, mcp_paths);
    assert!(!cli_paths.is_empty());
}

#[test]
fn fixable_errors_are_actionable_and_scope_tricks_are_refused() {
    let _guard = ENV_LOCK.lock().unwrap();
    let fx = fixture();
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);

    // Bad argument: valid values plus the closest match and a next step.
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "x", "sourc": "code"}),
        )],
    );
    assert_eq!(frames[0]["result"]["isError"], true);
    let env: serde_json::Value =
        serde_json::from_str(frames[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(env["code"], "InvalidArgument");
    assert_eq!(env["details"]["closest_match"], "source");
    assert!(env["next_step"].as_str().unwrap().contains("retry"));

    // All-projects scope asked for directly: refused, no way around it.
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "x", "scope": "all"}),
        )],
    );
    assert_eq!(frames[0]["result"]["isError"], true);
    let env: serde_json::Value =
        serde_json::from_str(frames[0]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(env["reason"], "library_scope_all_forbidden");
    assert_eq!(env["next_step"], "");
}

#[test]
fn launched_profile_default_code_kind_is_not_a_scope_ask() {
    // Regression: with the launcher env set (as the spawn plan sets it),
    // the default `--code-kind all` must not trip the all-scope guard.
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe {
        std::env::set_var("WEFTON_WORKTREE", &fx.repo);
        std::env::set_var("WEFTON_AGENT_PROFILE", "worker");
    }
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);

    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "shared_target", "source": "code"}),
        )],
    );
    assert_ne!(frames[0]["result"]["isError"], true, "{frames:?}");
    assert!(
        !structured(&frames[0])["code"]["hits"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // The same env over the CLI verb: `--scope all` is still refused.
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let argv: Vec<String> = ["search", "shared_target", "--scope", "all", "--json"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    wefton_cli::cli_dispatch::dispatch(&argv, &registry, &context, &mut stdout, &mut stderr)
        .expect("cli dispatch");
    let body: serde_json::Value =
        serde_json::from_str(String::from_utf8(stdout).unwrap().trim()).unwrap();
    unsafe {
        std::env::remove_var("WEFTON_WORKTREE");
        std::env::remove_var("WEFTON_AGENT_PROFILE");
    }
    assert_eq!(body["reason"], "library_scope_all_forbidden");
    assert_eq!(body["next_step"], "");
}

#[test]
fn self_check_red_listed_path_is_never_searchable() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "REDACTED_TOKEN_XYZ", "source": "code"}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    assert!(
        body["code"]["hits"].as_array().unwrap().is_empty(),
        "red-listed content must not be searchable: {body}"
    );
    // And the build itself recorded the refusal.
    let paths = wefton_code_index::generations::RepoIndexPaths::new(&fx.data, "proj-a").unwrap();
    let status = wefton_code_index::builder::read_index_status(&paths);
    assert!(status.skip_counts.red_listed >= 1, "{status:?}");
}

#[test]
fn self_check_stale_cursor_cannot_replay_a_newer_index() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    let first = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "shared_target", "source": "code", "byte_budget": 512}),
        )],
    );
    let cursor = structured(&first[0])["next_cursor"].clone();
    // Rebuild at a new commit, then replay the old cursor.
    write(
        &fx.repo,
        "src/gamma.rs",
        "pub fn gamma_new() -> u32 { 7 }\n",
    );
    git(&fx.repo, &["add", "-A"]);
    git(&fx.repo, &["commit", "-q", "-m", "second"]);
    wefton_code_index::builder::build_base_index(
        &wefton_code_index::builder::BaseBuildRequest {
            data_dir: fx.data.clone(),
            repo_id: "proj-a".into(),
            repo_root: fx.repo.clone(),
            rev: "HEAD".into(),
            exclusions: wefton_code_index::exclusions::ExclusionConfig::default(),
            published_at_ms: Some(60_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("rebuild");
    let replay = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "shared_target", "source": "code", "cursor": cursor}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    // Either the cursor still resumes its own index honestly, or it is
    // refused as stale; it must never present new-index results as the
    // old continuation. A fresh cursor (null) means page one was whole.
    if cursor.is_string() {
        assert_eq!(replay[0]["result"]["isError"], true, "{replay:?}");
        let env: serde_json::Value =
            serde_json::from_str(replay[0]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(env["reason"], "stale_cursor", "{env}");
        assert!(
            env["next_step"]
                .as_str()
                .unwrap()
                .contains("without a cursor")
        );
    }
}

#[test]
fn self_check_cross_project_library_is_refused() {
    let _guard = ENV_LOCK.lock().unwrap();
    let fx = fixture();
    // Register a second project and its private library.
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: fx.data.clone(),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        });
    for id in ["proj-a", "proj-b"] {
        let _ = store.insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: id.into(),
                fields: [(
                    "repo".into(),
                    wefton_foundation::core_error::JsonValue::String(
                        fx.repo.to_string_lossy().into_owned(),
                    ),
                )]
                .into(),
            },
        );
    }
    let other = fx.root.join("other-docs");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("secret.md"),
        "# Secret\nother project lantern secret\n",
    )
    .unwrap();
    let registry = wefton_library::Registry::new(fx.data.clone());
    registry
        .add(wefton_library::AddRequest {
            root: other.clone(),
            scope: "project:proj-b".into(),
            id: Some("other-docs".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .expect("other-project library registers");
    registry
        .index_with_backends(
            "other-docs",
            Some(&wefton::library_command::keyword_backend()),
            None,
            true,
        )
        .expect("other-project library indexes");

    let context = context_for(&fx.data, Some("proj-a"));
    let registry2 = registry_for(&context);
    // Naming the other project's library directly must be refused, and
    // the refusal must not leak its hits.
    let frames = mcp_session(
        &registry2,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "other project lantern secret", "source": "docs", "libraries": ["other-docs"]}),
        )],
    );
    assert_eq!(frames[0]["result"]["isError"], true, "{frames:?}");
    let text = frames[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("library_scope_forbidden"), "{text}");
    assert!(!text.contains("secret.md"), "{text}");

    // An unfiltered docs search for the same phrase returns nothing from
    // the other project either (Default scope is own project + global).
    let frames = mcp_session(
        &registry2,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "other project lantern secret", "source": "docs"}),
        )],
    );
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    assert!(
        body["docs"]["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["library"] != "other-docs"),
        "{body}"
    );
}

#[test]
fn self_check_dispatcher_and_fallback_cli_cannot_bypass_the_filter() {
    let fx = fixture();
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    // Dispatcher through the CLI verbs (the filter the channel enforces
    // is enforced here too, not forgotten).
    let _guard = ENV_LOCK.lock().unwrap();
    unsafe { std::env::set_var("WEFTON_AGENT_PROFILE", "dispatcher") };
    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let argv: Vec<String> = ["search", "shared_target", "--json"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let exit =
        wefton_cli::cli_dispatch::dispatch(&argv, &registry, &context, &mut stdout, &mut stderr)
            .expect("cli dispatch");
    unsafe { std::env::remove_var("WEFTON_AGENT_PROFILE") };
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    assert_ne!(exit, wefton_cli::cli_output::ExitCode::Success);
    let body: serde_json::Value =
        serde_json::from_str(String::from_utf8(stdout).unwrap().trim()).unwrap_or_default();
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(body["reason"], "tool_not_allowed_for_role", "{body}");

    // Worker through the CLI cannot reach the researcher's status verb.
    unsafe { std::env::set_var("WEFTON_AGENT_PROFILE", "worker") };
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let argv: Vec<String> = ["index-status", "--json"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let exit =
        wefton_cli::cli_dispatch::dispatch(&argv, &registry, &context, &mut stdout, &mut stderr)
            .expect("cli dispatch");
    unsafe { std::env::remove_var("WEFTON_AGENT_PROFILE") };
    assert_ne!(exit, wefton_cli::cli_output::ExitCode::Success);
    let body: serde_json::Value =
        serde_json::from_str(String::from_utf8(stdout).unwrap().trim()).unwrap_or_default();
    assert_eq!(body["reason"], "tool_not_allowed_for_role", "{body}");
    let _ = writeln!(std::io::stderr(), "agent interface facade guard ok");
}

#[test]
fn unverified_and_invalid_roles_are_refused_for_cli_verbs() {
    // Regression for the caller-controlled role: a CLI verb with no
    // declared role, or an invalid one, must refuse instead of serving
    // the host surface.
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    for declared in [None, Some("bogus")] {
        unsafe {
            match declared {
                Some(value) => std::env::set_var("WEFTON_AGENT_PROFILE", value),
                None => std::env::remove_var("WEFTON_AGENT_PROFILE"),
            }
        }
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let argv: Vec<String> = ["index-status", "--json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let exit = wefton_cli::cli_dispatch::dispatch(
            &argv,
            &registry,
            &context,
            &mut stdout,
            &mut stderr,
        )
        .expect("cli dispatch");
        assert_ne!(
            exit,
            wefton_cli::cli_output::ExitCode::Success,
            "declared={declared:?}"
        );
        let body: serde_json::Value =
            serde_json::from_str(String::from_utf8(stdout).unwrap().trim()).unwrap_or_default();
        assert_eq!(body["reason"], "agent_role_required", "{body}");
        assert_eq!(body["next_step"], "wefton guide index", "{body}");
    }
    unsafe { std::env::remove_var("WEFTON_AGENT_PROFILE") };
}

/// Deterministic token-bucket embedder: texts sharing tokens get
/// similar vectors, so the vector leg can be exercised offline.
struct TokenEmbedder {
    recipe: String,
}

impl wefton_library::embed::Embedder for TokenEmbedder {
    fn recipe(&self) -> &str {
        &self.recipe
    }

    fn embed(
        &self,
        texts: &[&str],
        _kind: wefton_library::embed::EmbedKind,
    ) -> Result<Vec<Vec<f32>>, wefton_foundation::core_error::WeftonError> {
        let dim = wefton_library::embed::EMBED_DIM;
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            let mut vector = vec![0.0f32; dim];
            for token in text.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
                if token.is_empty() {
                    continue;
                }
                let mut hash: usize = 0;
                for byte in token.bytes() {
                    hash = hash.wrapping_mul(31).wrapping_add(usize::from(byte));
                }
                vector[hash % dim] += 1.0;
            }
            let _ = wefton_library::embed::l2_normalize(&mut vector);
            out.push(vector);
        }
        Ok(out)
    }
}

#[test]
fn docs_vector_search_returns_vector_hits() {
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    let embedder = std::sync::Arc::new(TokenEmbedder {
        recipe: "token-bucket-test".to_owned(),
    });
    wefton_library::embed::set_default_embedder_for_test(
        &fx.data,
        embedder.clone() as std::sync::Arc<dyn wefton_library::embed::Embedder>,
    );
    let vec_docs = fx.root.join("vec-docs");
    std::fs::create_dir_all(&vec_docs).unwrap();
    std::fs::write(
        vec_docs.join("lantern.md"),
        "# Lantern\nThe cobalt lantern protocol retries with lantern backoff.\n",
    )
    .unwrap();
    let registry_lib = wefton_library::Registry::new(fx.data.clone());
    registry_lib
        .add(wefton_library::AddRequest {
            root: vec_docs,
            scope: "global".into(),
            id: Some("vecdocs".into()),
            include: Vec::new(),
            exclude: Vec::new(),
        })
        .expect("vector library registers");
    registry_lib
        .index_with_backends(
            "vecdocs",
            Some(&wefton::library_command::keyword_backend()),
            Some(embedder.as_ref() as &dyn wefton_library::embed::Embedder),
            false,
        )
        .expect("vector library indexes with embeddings");

    unsafe { std::env::set_var("WEFTON_WORKTREE", &fx.repo) };
    let context = context_for(&fx.data, Some("proj-a"));
    let registry = registry_for(&context);
    let frames = mcp_session(
        &registry,
        &context,
        AgentProfile::Worker,
        &[call(
            "wefton_search",
            serde_json::json!({"query": "cobalt lantern", "source": "docs", "docs_mode": "vector", "libraries": ["vecdocs"]}),
        )],
    );
    unsafe { std::env::remove_var("WEFTON_WORKTREE") };
    wefton_library::embed::clear_default_embedder_for_test(Some(&fx.data));
    let body = structured(&frames[0]);
    assert_eq!(body["ok"], true, "{body}");
    let hits = body["docs"]["hits"].as_array().unwrap();
    assert!(
        hits.iter().any(|h| h["library"] == "vecdocs"),
        "vector leg must return the embedded library: {body}"
    );
    let scores = body["leg_scores"]["docs"].as_array().unwrap();
    assert!(
        scores
            .iter()
            .any(|s| s["vector_score"].as_f64().is_some_and(|v| v > 0.0)),
        "hits must carry vector scores: {body}"
    );
}

fn run_binary(
    args: &[&str],
    envs: &[(&str, Option<&str>)],
    stdin_text: &str,
) -> std::process::Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, value) in envs {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let mut child = command.spawn().expect("spawn wefton binary");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin_text.as_bytes())
        .unwrap();
    child.wait_with_output().expect("wait for wefton binary")
}

#[test]
fn binary_mcp_profile_flag_shapes_the_offered_list() {
    // Through the production binary on the host: the flag is the
    // declaration (it shapes the offered list), whether or not the
    // environment hints another role. Widening is meaningless on the
    // host (the caller is the principal); inside a sandbox the hint
    // shapes the list while the host still decides every call (see
    // the role boundary suite).
    let fx = fixture();
    let data = fx.data.to_str().unwrap().to_owned();
    let widened = run_binary(
        &["mcp", "--profile", "researcher", "--data-dir", &data],
        &[("WEFTON_AGENT_PROFILE", Some("dispatcher"))],
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
    );
    let widened_out = String::from_utf8_lossy(&widened.stdout).into_owned();
    assert!(
        widened.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&widened.stderr)
    );
    assert!(
        widened_out.contains("wefton_status"),
        "the flag shapes the offered list: {widened_out}"
    );

    let served = run_binary(
        &["mcp", "--profile", "researcher", "--data-dir", &data],
        &[("WEFTON_AGENT_PROFILE", None)],
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
    );
    assert!(
        served.status.success(),
        "{}",
        String::from_utf8_lossy(&served.stderr)
    );
    let stdout = String::from_utf8_lossy(&served.stdout).into_owned();
    assert!(stdout.contains("wefton_status"), "{stdout}");
}

#[test]
fn binary_mcp_invalid_profile_and_legacy_surface_are_refused() {
    // An invalid declared role is refused (never the host/legacy
    // surface), and the legacy surface cannot widen a launched role.
    let fx = fixture();
    let data = fx.data.to_str().unwrap().to_owned();
    let list = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n";
    for (args, envs) in [
        (
            vec!["mcp", "--data-dir", &data],
            vec![("WEFTON_AGENT_PROFILE", Some("bogus"))],
        ),
        (
            vec!["mcp", "--profile", "researcher", "--data-dir", &data],
            vec![("WEFTON_AGENT_PROFILE", Some("bogus"))],
        ),
        (
            vec![
                "mcp",
                "--profile",
                "dispatcher",
                "--mcp-surface",
                "legacy",
                "--data-dir",
                &data,
            ],
            vec![("WEFTON_AGENT_PROFILE", Some("dispatcher"))],
        ),
    ] {
        let out = run_binary(&args, &envs, list);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={args:?} stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("wefton_search"),
            "args={args:?}"
        );
    }
    // The same dispatcher on the typed surface is served (empty list).
    let served = run_binary(
        &["mcp", "--profile", "dispatcher", "--data-dir", &data],
        &[("WEFTON_AGENT_PROFILE", Some("dispatcher"))],
        list,
    );
    assert!(served.status.success());
    assert!(!String::from_utf8_lossy(&served.stdout).contains("wefton_search"));
}

fn host_channel_call(data: &Path, role: Option<&str>, payload: &str) -> (bool, String) {
    let scope = wefton::worker_serve::WorkerScope {
        root: data.to_str().unwrap().to_owned(),
        project: "proj-a".to_owned(),
        agent: "agent1".to_owned(),
        role: role.unwrap_or_default().to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = serde_json::from_str(payload).unwrap();
    let (ran, bytes) = wefton::worker_serve::serve_admitted_request(&scope, &args);
    (ran, String::from_utf8_lossy(&bytes).into_owned())
}

#[test]
fn host_channel_commands_check_the_bound_role() {
    // Every library command on the host channel checks the role the
    // host pinned for the session before doing anything.
    let fx = fixture();

    let (ran, out) = host_channel_call(&fx.data, Some("worker"), "[\"library-status\"]");
    assert!(!ran, "worker must not read library status: {out}");
    let (ran, out) = host_channel_call(&fx.data, Some("researcher"), "[\"library-status\"]");
    assert!(ran, "{out}");
    assert!(out.contains("\"libraries\""), "{out}");
    for role in [Some("dispatcher"), None] {
        let (ran, out) = host_channel_call(&fx.data, role, "[\"library-status\"]");
        assert!(!ran, "role={role:?}: {out}");
        let (ran, out) = host_channel_call(
            &fx.data,
            role,
            "[\"docs-query\",\"cobalt\",\"--mode\",\"keyword\"]",
        );
        assert!(!ran, "role={role:?}: {out}");
    }
    let (ran, out) = host_channel_call(
        &fx.data,
        Some("worker"),
        "[\"docs-query\",\"cobalt lantern\",\"--mode\",\"keyword\"]",
    );
    assert!(ran, "{out}");
    assert!(out.contains("guide.md"), "{out}");
    // The role query answers only with the pinned role itself; a role
    // that holds no channel is refused.
    let (ran, out) = host_channel_call(&fx.data, Some("reviewer"), "[\"agent-role\"]");
    assert!(ran, "{out}");
    assert_eq!(out.trim(), "{\"role\":\"reviewer\"}");
    let (ran, out) = host_channel_call(&fx.data, Some("dispatcher"), "[\"agent-role\"]");
    assert!(!ran, "{out}");
    let (ran, out) = host_channel_call(&fx.data, None, "[\"agent-role\"]");
    assert!(!ran, "{out}");
}

#[test]
fn binary_cli_verbs_refuse_an_unverified_role() {
    // The reviewer's shape, through the production binary: the same
    // command succeeds for a declared role and refuses without one.
    let fx = fixture();
    let _guard = ENV_LOCK.lock().unwrap();
    let data = fx.data.to_str().unwrap().to_owned();
    let refused = run_binary(
        &["index-status", "--json", "--data-dir", &data],
        &[("WEFTON_AGENT_PROFILE", None)],
        "",
    );
    assert!(
        !refused.status.success(),
        "stdout={}",
        String::from_utf8_lossy(&refused.stdout)
    );
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("agent_role_required"),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );

    let served = run_binary(
        &["index-status", "--json", "--data-dir", &data],
        &[("WEFTON_AGENT_PROFILE", Some("researcher"))],
        "",
    );
    assert!(
        served.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&served.stdout),
        String::from_utf8_lossy(&served.stderr)
    );
    assert!(String::from_utf8_lossy(&served.stdout).contains("\"ok\":true"));
}

fn installed_worker_query(fx: &Fixture, args: &[&str]) -> serde_json::Value {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .current_dir(&fx.repo)
        // The pin leaves path-bearing `WEFTON_*` ambient on purpose, but
        // another test in this process may export its own worktree while
        // this query runs (the agent facade resolves the worktree from
        // it before the current directory): name this fixture's repo so
        // the query reads the live files it indexed, under any runner.
        .env("WEFTON_WORKTREE", &fx.repo)
        .env("WEFTON_AGENT_PROFILE", "worker")
        .args(args)
        .args(["--repo", "proj-a", "--json", "--data-dir"])
        .arg(&fx.data);
    let out =
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(30))
            .expect("worker query timed out");
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn index_worker_changes(fx: &Fixture) {
    git(&fx.repo, &["add", "-A"]);
    git(&fx.repo, &["commit", "-q", "-m", "worker query"]);
    wefton_code_index::builder::build_base_index(
        &wefton_code_index::builder::BaseBuildRequest {
            data_dir: fx.data.clone(),
            repo_id: "proj-a".into(),
            repo_root: fx.repo.clone(),
            rev: "HEAD".into(),
            exclusions: Default::default(),
            published_at_ms: Some(60_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
}

#[test]
fn real_iso_worker_default_search_pages_every_line_once_with_and_without_symbols() {
    let fx = fixture();
    for n in 0..32 {
        write(
            &fx.repo,
            &format!("b{n:02}.py"),
            "def cobalt(): return \"FedoraIbis\"\n# cobalt\n",
        );
    }
    index_worker_changes(&fx);
    // An unindexed file comes after the base pages and is searched live.
    write(
        &fx.repo,
        "b32.py",
        "def cobalt(): return \"FedoraIbis\"\n# cobalt\n",
    );
    for (query, lines) in [("FedoraIbis", 1), ("cobalt", 2)] {
        let mut cursor = None::<String>;
        let mut seen = Vec::new();
        let mut docs = Vec::new();
        let mut finished = false;
        for _ in 0..68 {
            let mut args = vec!["search", query, "--byte-budget", "1024"];
            if let Some(value) = cursor.as_deref() {
                args.extend(["--cursor", value]);
            }
            let page = installed_worker_query(&fx, &args);
            let text = page["text"].as_str().unwrap();
            assert!(text.len() <= 1024, "{text}");
            if page["code"]["envelope"]["partial"] == true {
                assert!(text.contains("INCOMPLETE"), "{text}");
            }
            let hits = page["code"]["hits"].as_array().unwrap();
            assert_eq!(text.matches("- b").count(), hits.len(), "{text}");
            for hit in hits {
                seen.push(format!("{}:{}", hit["path"].as_str().unwrap(), hit["line"]));
            }
            for hit in page["docs"]["hits"].as_array().unwrap() {
                docs.push(hit["path"].as_str().unwrap().to_owned());
            }
            let Some(next) = page["next_cursor"].as_str() else {
                assert!(text.contains("next_cursor=none"));
                finished = true;
                break;
            };
            assert!(text.contains(&format!("next_cursor={next}\n")));
            assert_ne!(Some(next), cursor.as_deref());
            cursor = Some(next.to_owned());
        }
        assert!(finished, "pagination never ended for {query}");
        let expected: Vec<_> = (0..33)
            .flat_map(|n| (1..=lines).map(move |line| format!("b{n:02}.py:{line}")))
            .collect();
        assert_eq!(seen, expected);
        assert_eq!(
            docs,
            if query == "cobalt" {
                vec!["guide.md"]
            } else {
                vec![]
            }
        );
    }
}

#[test]
fn worker_scoped_relations_bind_each_direction_and_impact_depth() {
    let fx = fixture();
    write(
        &fx.repo,
        "tree.py",
        "def leaf():\n    return 7\n\ndef middle():\n    return leaf()\n\ndef canopy():\n    return middle()\n",
    );
    index_worker_changes(&fx);

    // The overlay starts its own symbol IDs at one. A call chain here must
    // never appear among the callers of the unrelated base definition.
    let mut overlay = String::from("def other0(): return 0\n");
    for i in 1..12 {
        overlay.push_str(&format!("def other{i}(): return other{}()\n", i - 1));
    }
    write(&fx.repo, "overlay.py", &overlay);
    git(&fx.repo, &["add", "overlay.py"]);
    git(&fx.repo, &["commit", "-q", "-m", "worker overlay"]);
    let built = wefton_code_index::incremental::build_space_overlay(
        &wefton_code_index::incremental::OverlayBuildRequest {
            data_dir: fx.data.clone(),
            repo_id: "proj-a".into(),
            space_id: "worker-a".into(),
            repo_root: fx.repo.clone(),
            space_rev: "HEAD".into(),
            exclusions: Default::default(),
            bounds: Default::default(),
            published_at_ms: Some(70_000),
        },
        &wefton_code_index::text_layer::Fts5TrigramBackend::default(),
        wefton_code_index::ts_extractor::TreeSitterExtractor::global(),
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert!(built.symbol_count >= 12);
    for (kind, symbol, depth, expected) in [
        ("impact", "leaf", "1", vec!["tree::middle"]),
        ("impact", "leaf", "2", vec!["tree::canopy", "tree::middle"]),
        ("callers", "middle", "2", vec!["tree::canopy"]),
        ("callees", "middle", "2", vec!["tree::leaf"]),
        ("refs", "middle", "2", vec!["middle"]),
    ] {
        let page = installed_worker_query(
            &fx,
            &[
                "relations",
                symbol,
                "--kind",
                kind,
                "--depth",
                depth,
                "--path",
                "tree.py",
                "--space",
                "worker-a",
            ],
        );
        let mut names: Vec<_> = page["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(names, expected, "{page}");
    }
}

#[test]
fn real_iso_terminal_retrieval_needs_no_profile() {
    let fx = fixture();
    for args in [
        &["search", "alpha_entry", "--source", "code"][..],
        &["relations", "alpha_entry"],
        &["outline", "src/alpha.rs"],
    ] {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .current_dir(&fx.repo)
            // Another test in this process may export its own worktree
            // while this query runs (the agent facade resolves the
            // worktree from it before the current directory): name this
            // fixture's repo so the query reads its own live files, as
            // `installed_worker_query` does above.
            .env("WEFTON_WORKTREE", &fx.repo)
            .env_remove("WEFTON_AGENT_PROFILE")
            .args(args)
            .args(["--repo", "proj-a", "--json", "--data-dir"])
            .arg(&fx.data);
        let out = crate::harness::ext::run_command_timeout(
            &mut command,
            std::time::Duration::from_secs(30),
        )
        .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(body["ok"], true, "{body}");
        assert!(body.to_string().contains("alpha_entry"), "{body}");
    }
}

#[test]
fn real_iso_short_search_keeps_keyword_warning() {
    let fx = fixture();
    let page = installed_worker_query(
        &fx,
        &[
            "search",
            "cobalt lantern",
            "--source",
            "docs",
            "--byte-budget",
            "512",
        ],
    );
    let text = page["text"].as_str().unwrap();
    assert!(text.len() <= 512 && text.contains("keyword-only"), "{text}");
    assert!(!page["docs"]["hits"].as_array().unwrap().is_empty());
}

#[test]
fn real_iso_relations_warns_when_no_graph_is_indexed() {
    let fx = fixture();
    let missing = fx.root.join("absent-index");
    let page = installed_worker_query(
        &fx,
        &[
            "relations",
            "alpha_entry",
            "--index-dir",
            missing.to_str().unwrap(),
        ],
    );
    assert!(
        page["text"].as_str().unwrap().contains("INCOMPLETE"),
        "{page}"
    );
    assert!(
        page["notice"].as_str().unwrap().contains("no index"),
        "{page}"
    );
}
