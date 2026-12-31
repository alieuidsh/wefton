//! Resolve a session's project MCP tools when `session run` starts.
//!
//! The project catalog (`project-mcp-runtimes.json`, option A) may carry a
//! per-role section (`roles: {"<role>": {"allow": [...], "env": [...]}}`).
//! When a run targets a project whose directory holds that file and the
//! agent's role is known, the run resolves the role's tool list through
//! `resolve_session_mcp` and reports it in the session outcome. A
//! present-but-invalid config refuses the run (fail fast), as does any
//! agent or project lookup failure; an absent config or an identity with
//! no role or no repo dir skips silently so existing sessions behave
//! exactly as before.

use wefton_feature_ports::agents::AgentService as _;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
#[cfg(all(windows, target_arch = "x86_64"))]
use wefton_feature_ports::intake::IntakeService as _;
use wefton_feature_ports::projects::{ProjectRecord, ProjectService as _};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::session_command::{ParsedSessionCommand, SessionRunOptions};

/// Resolve the role's MCP tools for this `session run`, or `None` when
/// resolution is skipped. The command arrives already parsed by the
/// shared session parser — the same struct dispatch runs — so every
/// selector form the parser accepts (repeated flags with last-wins,
/// `--flag value` or `--flag=value`, name or id) validates exactly the
/// agent and project the turn runs as. Identity and project then resolve
/// exactly the way the session host does (`resolve_using` in
/// `crates/sessions/src/session_command/host_resolution.rs`: project by
/// id or name, agent by id or name within the selected project, else the
/// agent record's own project), and every lookup failure is returned so
/// the start refuses before the turn. Only a non-run command, an agent
/// record without a role, a project without a repo dir, or an absent
/// config file skips: each leaves no config that could apply. An empty
/// or unresolvable selection refuses with a reason code instead.
pub(crate) fn session_mcp_tools(
    command: &ParsedSessionCommand,
    context: &GlobalContext,
    handles: &ServiceHandles,
) -> Result<Option<Vec<String>>, WeftonError> {
    let ParsedSessionCommand::Run(options) = command else {
        return Ok(None);
    };
    let agent_ref = &options.agent;
    let projects = handles.projects()?;
    let selected = select_mcp_project(&projects, effective_project(options, context))?;
    let agent_id = handles.resolve_agent_id(agent_ref, selected)?;
    let record = handles.get_agent(&agent_id)?;
    let project_id = mcp_agent_project(&record, &agent_id, &projects, selected)?;
    let Some(repo) = project_repo_of(&projects, &project_id) else {
        return Ok(None);
    };
    let Some(role) = agent_role_of(&record) else {
        return Ok(None);
    };
    // Fail closed: only an absent config skips resolution. Anything else —
    // a directory, fifo, socket, symlink, or unreadable metadata — goes
    // through the bounded loader below, which refuses it with the MCP reason
    // before the turn. Treating those as absent would continue into collect
    // and fail with a misleading non-MCP error instead.
    let config = std::path::Path::new(&repo).join("project-mcp-runtimes.json");
    if wefton_foundation::fs_probe::path_is_absent(&config) {
        return Ok(None);
    }
    let tools = wefton_service::mcp_catalog::resolve_session_mcp(
        std::path::Path::new(&repo),
        &role,
        &ambient_child_env(),
    )?;
    Ok(Some(tools))
}

/// Why a turn on Windows gets no tool servers: the sandboxes are Linux.
pub(crate) const WINDOWS_TOOL_SERVER_REASON: &str = "tool servers are not available on Windows: they run in Linux sandboxes / 工具伺服器在 Windows 上無法使用：它們在 Linux 沙盒中執行";

/// Why an approved address (http/sse) server is not offered to a turn.
pub(crate) const ADDRESS_TOOL_SERVER_REASON: &str =
    "address servers are not offered to a turn / 位址伺服器不會提供給回合";

/// The approved servers of an intake list, split into the stdio names a
/// turn is offered and the (name, transport) pairs it is not. Rows the
/// service does not offer (not durable, revoked, …) stay out of both.
pub(crate) fn split_offered(rows: &JsonValue) -> (Vec<String>, Vec<(String, String)>) {
    let JsonValue::Array(rows) = rows else {
        return (Vec::new(), Vec::new());
    };
    let mut offered = Vec::new();
    let mut unoffered = Vec::new();
    for row in rows.iter().filter_map(|row| match row {
        JsonValue::Object(row) => Some(row),
        _ => None,
    }) {
        if row.get("offered") != Some(&JsonValue::Bool(true)) {
            continue;
        }
        let name = match row.get("name") {
            Some(JsonValue::String(name)) => name.clone(),
            _ => continue,
        };
        match row.get("transport") {
            Some(JsonValue::String(transport)) if transport == "stdio" => offered.push(name),
            Some(JsonValue::String(transport)) => unoffered.push((name, transport.clone())),
            _ => {}
        }
    }
    (offered, unoffered)
}

/// Why this turn gets no tool servers, if any: the coding tool, the role,
/// or (on Windows) the platform.
pub(crate) fn tool_server_unavailable_reason(
    runtime: &str,
    role: &str,
    windows: bool,
) -> Option<&'static str> {
    if windows {
        return Some(WINDOWS_TOOL_SERVER_REASON);
    }
    if runtime != "openai.codex" {
        return Some(
            "this coding tool has no tool server support here / 這個程式代理工具在這裡沒有工具伺服器支援",
        );
    }
    // Asked for the role alone: no agent and no words yet.
    if crate::channel_permission::permit(&role.to_lowercase(), "tool-server call", "", &[])
        .is_none()
    {
        return Some("this role gets no tool servers / 這個角色不使用工具伺服器");
    }
    None
}

/// The `toolServers` session note: the stdio names the turn is offered,
/// whether it can use them, and the approved servers it cannot, each with
/// its reason. `None` when the project has no approved server at all, so
/// other turns read as before.
pub(crate) fn tool_server_note_value(
    offered: Vec<String>,
    unoffered: Vec<(String, String)>,
    reason: Option<&str>,
) -> Option<serde_json::Value> {
    if offered.is_empty() && unoffered.is_empty() {
        return None;
    }
    let available = reason.is_none() && !offered.is_empty();
    let mut note = serde_json::json!({"approved": offered, "available": available});
    if let Some(reason) = reason {
        note["reason"] = reason.into();
    }
    if !unoffered.is_empty() {
        note["unavailable"] = unoffered
            .iter()
            .map(|(name, transport)| {
                serde_json::json!({"name": name, "transport": transport, "reason": ADDRESS_TOOL_SERVER_REASON})
            })
            .collect();
    }
    Some(note)
}

/// What a turn of this run can do with the project's approved tool servers.
/// `None` when the project has none, so other turns read as before.
#[cfg(target_os = "linux")]
pub(crate) fn tool_server_note(
    command: &ParsedSessionCommand,
    context: &GlobalContext,
    handles: &ServiceHandles,
) -> Option<serde_json::Value> {
    let ParsedSessionCommand::Run(options) = command else {
        return None;
    };
    let projects = handles.projects().ok()?;
    let selected = select_mcp_project(&projects, effective_project(options, context)).ok()?;
    let agent_id = handles.resolve_agent_id(&options.agent, selected).ok()?;
    let record = handles.get_agent(&agent_id).ok()?;
    let project = mcp_agent_project(&record, &agent_id, &projects, selected).ok()?;
    let offered: Vec<String> = crate::app_entry::tool_servers::offered(&context.data_dir, &project)
        .into_iter()
        .map(|server| server.name)
        .collect();
    let unoffered = crate::app_entry::tool_servers::unoffered(&context.data_dir, &project);
    let runtime = match &record {
        JsonValue::Object(fields) => match fields.get("runtimePluginId") {
            Some(JsonValue::String(runtime)) => runtime.as_str(),
            _ => "",
        },
        _ => "",
    };
    let role = agent_role_of(&record).unwrap_or_default();
    let reason = tool_server_unavailable_reason(runtime, &role, false);
    tool_server_note_value(offered, unoffered, reason)
}

/// The same note on Windows, where no sandbox runs: the turn is told its
/// approved servers are not available there, with the reason. The list
/// comes from the service layer; nothing is started.
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn tool_server_note(
    command: &ParsedSessionCommand,
    context: &GlobalContext,
    handles: &ServiceHandles,
) -> Option<serde_json::Value> {
    let ParsedSessionCommand::Run(options) = command else {
        return None;
    };
    let projects = handles.projects().ok()?;
    let selected = select_mcp_project(&projects, effective_project(options, context)).ok()?;
    let agent_id = handles.resolve_agent_id(&options.agent, selected).ok()?;
    let record = handles.get_agent(&agent_id).ok()?;
    let project = mcp_agent_project(&record, &agent_id, &projects, selected).ok()?;
    let listed = handles
        .list(
            wefton_feature_ports::intake::IntakeKind::McpServer,
            &project,
        )
        .ok()?;
    let (offered, unoffered) = split_offered(&listed);
    let runtime = match &record {
        JsonValue::Object(fields) => match fields.get("runtimePluginId") {
            Some(JsonValue::String(runtime)) => runtime.as_str(),
            _ => "",
        },
        _ => "",
    };
    let role = agent_role_of(&record).unwrap_or_default();
    let reason = tool_server_unavailable_reason(runtime, &role, true);
    tool_server_note_value(offered, unoffered, reason)
}

pub(crate) fn with_tool_server_note(outcome: String, note: Option<serde_json::Value>) -> String {
    let Some(note) = note else {
        return outcome;
    };
    match serde_json::from_str::<serde_json::Value>(&outcome) {
        Ok(serde_json::Value::Object(mut fields)) => {
            fields.insert("toolServers".into(), note);
            serde_json::Value::Object(fields).to_string()
        }
        _ => outcome,
    }
}

/// Merge an already-resolved tool list into the session outcome JSON.
/// The field is additive and only present when the run resolved a
/// non-empty list. Resolution happens before the turn (fail fast);
/// this merge runs after, on the collected outcome.
pub(crate) fn with_resolved_mcp_tools(outcome: String, tools: Option<Vec<String>>) -> String {
    match tools {
        Some(tools) if !tools.is_empty() => inject_mcp_tools(&outcome, &tools),
        _ => outcome,
    }
}

/// The project dispatch runs the command with: the run flag wins, and
/// the scoped context project fills a missing flag, exactly like
/// `session_dispatch::dispatch` (and the claim path's `dispatch_claim`).
fn effective_project<'a>(
    options: &'a SessionRunOptions,
    context: &'a GlobalContext,
) -> Option<&'a str> {
    options.project.as_deref().or(context.project.as_deref())
}

/// Read the agent role from an agent record (`{"role": "<role>"}`), mirroring
/// the session launch's case-insensitive role handling.
pub(crate) fn agent_role_of(agent: &JsonValue) -> Option<String> {
    match agent {
        JsonValue::Object(fields) => match fields.get("role") {
            Some(JsonValue::String(role)) if !role.trim().is_empty() => Some(role.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Select the session project exactly the way the host does: a
/// reference matches by id or name (no match refuses NotFound, two
/// matches refuse Conflict); no reference leaves the project to the
/// agent record. Failures use the host's byte-identical error shape
/// (pinned by `crates/wefton/tests/it/golden/session/run.json`), so a
/// refusal here is indistinguishable from the host's own.
pub(crate) fn select_mcp_project<'a>(
    projects: &'a [ProjectRecord],
    project: Option<&str>,
) -> Result<Option<&'a str>, WeftonError> {
    let Some(reference) = project else {
        return Ok(None);
    };
    let mut matching = projects
        .iter()
        .filter(|record| record.id == reference || record.name == reference);
    let first = matching
        .next()
        .ok_or_else(|| mcp_identity_failure(ErrorCode::NotFound, "project_not_found"))?;
    if matching.next().is_some() {
        return Err(mcp_identity_failure(
            ErrorCode::Conflict,
            "project_ambiguous",
        ));
    }
    Ok(Some(first.id.as_str()))
}

/// Read the agent record's canonical project exactly the way the host
/// does: the record must carry the resolved agent id, and its project
/// must be the selected one and exist.
pub(crate) fn mcp_agent_project(
    record: &JsonValue,
    agent_id: &str,
    projects: &[ProjectRecord],
    selected: Option<&str>,
) -> Result<String, WeftonError> {
    let JsonValue::Object(fields) = record else {
        return Err(mcp_identity_failure(
            ErrorCode::IntegrityFailure,
            "agent_record_invalid",
        ));
    };
    let string = |name: &str| match fields.get(name) {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value.as_str()),
        _ => Err(mcp_identity_failure(
            ErrorCode::IntegrityFailure,
            "agent_record_invalid",
        )),
    };
    if string("id")? != agent_id {
        return Err(mcp_identity_failure(
            ErrorCode::IntegrityFailure,
            "agent_identity_mismatch",
        ));
    }
    let project_id = string("projectId")?;
    if selected.is_some_and(|value| value != project_id)
        || !projects.iter().any(|record| record.id == project_id)
    {
        return Err(mcp_identity_failure(
            ErrorCode::NotFound,
            "agent_project_mismatch",
        ));
    }
    Ok(project_id.to_string())
}

/// The host's identity failure, byte for byte (`failure` in
/// `crates/sessions/src/session_command/host_resolution.rs`).
fn mcp_identity_failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "session run identity cannot be resolved".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

/// Find the resolved project's repo directory; empty repos do not count
/// (a project with no repo dir holds no `project-mcp-runtimes.json`).
pub(crate) fn project_repo_of(projects: &[ProjectRecord], project_id: &str) -> Option<String> {
    projects
        .iter()
        .find(|record| record.id == project_id)
        .and_then(|record| record.repo.clone())
        .filter(|repo| !repo.is_empty())
}

/// Collect the ambient process environment, skipping entries that are not
/// valid Unicode. Values are only ever used for allowlisted variable names.
pub(crate) fn ambient_child_env() -> wefton_contracts::child_env::ChildEnvironment {
    child_env_of(std::env::vars_os())
}

pub(crate) fn child_env_of<I>(vars: I) -> wefton_contracts::child_env::ChildEnvironment
where
    I: Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    let mut env = wefton_contracts::child_env::ChildEnvironment::new();
    for (name, value) in vars {
        if let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) {
            env.insert(name, value);
        }
    }
    env
}

/// Insert the resolved `<server>__<tool>` list into the session outcome.
/// Anything that is not a JSON object passes through unchanged.
pub(crate) fn inject_mcp_tools(outcome: &str, tools: &[String]) -> String {
    let mut value: serde_json::Value = match serde_json::from_str(outcome) {
        Ok(value) => value,
        Err(_) => return outcome.to_string(),
    };
    let serde_json::Value::Object(ref mut fields) = value else {
        return outcome.to_string();
    };
    fields.insert(
        "mcpTools".to_string(),
        serde_json::Value::Array(
            tools
                .iter()
                .map(|tool| serde_json::Value::String(tool.clone()))
                .collect(),
        ),
    );
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(role: &str) -> JsonValue {
        JsonValue::Object(
            [("role".into(), JsonValue::String(role.into()))]
                .into_iter()
                .collect(),
        )
    }

    fn record(id: &str, repo: Option<&str>) -> ProjectRecord {
        ProjectRecord {
            id: id.into(),
            name: id.into(),
            repo: repo.map(str::to_string),
            policy: JsonValue::Null,
            created_at: std::time::UNIX_EPOCH,
        }
    }

    #[test]
    fn agent_role_of_reads_role_field() {
        assert_eq!(agent_role_of(&agent("worker")), Some("worker".to_string()));
        assert_eq!(agent_role_of(&JsonValue::Null), None);
        assert_eq!(
            agent_role_of(&JsonValue::Object(
                [("role".into(), JsonValue::String("  ".into()))]
                    .into_iter()
                    .collect()
            )),
            None
        );
    }

    #[test]
    fn project_repo_of_matches_id_and_skips_empty() {
        let projects = vec![record("p1", Some("/repo/one")), record("p2", None)];
        assert_eq!(
            project_repo_of(&projects, "p1"),
            Some("/repo/one".to_string())
        );
        assert_eq!(project_repo_of(&projects, "p2"), None);
        assert_eq!(project_repo_of(&projects, "nope"), None);
        assert_eq!(project_repo_of(&projects, ""), None);
    }

    #[test]
    fn select_mcp_project_matches_id_or_name() {
        let named = ProjectRecord {
            id: "p3".into(),
            name: "alpha-project".into(),
            repo: None,
            policy: JsonValue::Null,
            created_at: std::time::UNIX_EPOCH,
        };
        let projects = vec![record("p1", Some("/repo/one")), record("p2", None), named];
        assert_eq!(
            select_mcp_project(&projects, Some("p1")).unwrap(),
            Some("p1")
        );
        assert_eq!(
            select_mcp_project(&projects, Some("alpha-project")).unwrap(),
            Some("p3")
        );
        assert_eq!(select_mcp_project(&projects, None).unwrap(), None);
        let error = select_mcp_project(&projects, Some("nope")).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("project_not_found".into()))
        );
        assert_eq!(error.message, "session run identity cannot be resolved");
        let error =
            select_mcp_project(&[record("p1", None), record("p1", None)], Some("p1")).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("project_ambiguous".into()))
        );
    }

    #[test]
    fn mcp_agent_project_checks_record_and_selection() {
        use std::collections::BTreeMap;
        let projects = vec![record("p1", Some("/repo/one"))];
        let fields = |id: &str, project: &str| {
            JsonValue::Object(BTreeMap::from([
                ("id".into(), JsonValue::String(id.into())),
                ("projectId".into(), JsonValue::String(project.into())),
            ]))
        };
        assert_eq!(
            mcp_agent_project(&fields("a1", "p1"), "a1", &projects, Some("p1")).unwrap(),
            "p1"
        );
        assert_eq!(
            mcp_agent_project(&fields("a1", "p1"), "a1", &projects, None).unwrap(),
            "p1"
        );
        for (record, agent, selected, code, reason) in [
            (
                fields("other", "p1"),
                "a1",
                Some("p1"),
                ErrorCode::IntegrityFailure,
                "agent_identity_mismatch",
            ),
            (
                fields("a1", "p2"),
                "a1",
                Some("p1"),
                ErrorCode::NotFound,
                "agent_project_mismatch",
            ),
            (
                fields("a1", "p2"),
                "a1",
                None,
                ErrorCode::NotFound,
                "agent_project_mismatch",
            ),
            (
                JsonValue::Null,
                "a1",
                None,
                ErrorCode::IntegrityFailure,
                "agent_record_invalid",
            ),
        ] {
            let error = mcp_agent_project(&record, agent, &projects, selected).unwrap_err();
            assert_eq!(error.code, code, "{reason}");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into())),
                "{reason}"
            );
        }
    }

    #[cfg(unix)]
    fn bad_value() -> std::ffi::OsString {
        use std::os::unix::ffi::OsStringExt as _;
        std::ffi::OsString::from_vec(vec![0xff, 0xfe])
    }

    #[cfg(windows)]
    fn bad_value() -> std::ffi::OsString {
        use std::os::windows::ffi::OsStringExt as _;
        std::ffi::OsString::from_wide(&[0xD800])
    }

    #[test]
    fn child_env_of_skips_non_unicode() {
        let mut vars = vec![(
            std::ffi::OsString::from("GOOD_NAME"),
            std::ffi::OsString::from("good-value"),
        )];
        #[cfg(any(unix, windows))]
        vars.push((std::ffi::OsString::from("BAD"), bad_value()));
        let env = child_env_of(vars.into_iter());
        assert_eq!(env.get("GOOD_NAME"), Some(&"good-value".to_string()));
        #[cfg(any(unix, windows))]
        assert_eq!(env.get("BAD"), None);
    }

    /// What a turn is told and what its program gets are one thing, for every
    /// runtime there is a launch profile of: a turn told that it has the
    /// servers finds each of them in the arguments of its program, and any
    /// other program starts with its own arguments alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_turn_gets_the_tool_servers_it_is_told_of() {
        let records: serde_json::Value = serde_json::from_str(include_str!(
            "../../../assets/runtimes/runtime_records.json"
        ))
        .unwrap();
        let servers = ["tickets".to_owned(), "wiki".to_owned()];
        let mut told = Vec::new();
        for profile in records["profiles"].as_array().unwrap() {
            let runtime = profile["runtime_id"].as_str().unwrap();
            let words = profile["argv_template"].as_array().unwrap();
            let own: Vec<String> = std::iter::once("/opt/program")
                .chain(words.iter().map(|word| word.as_str().unwrap()))
                .map(str::to_owned)
                .collect();
            let started = wefton_isolation_backends::linux_exec::program_args(
                own.clone(),
                runtime,
                Some(&servers),
            );
            if tool_server_unavailable_reason(runtime, "worker", false).is_some() {
                assert_eq!(started, own, "{runtime}");
                continue;
            }
            told.push(runtime);
            for server in &servers {
                let named = format!("mcp_servers.{server}.command=");
                assert!(
                    started.iter().any(|word| word.starts_with(&named)),
                    "{runtime} is told of {server} and does not get it: {started:?}"
                );
            }
        }
        assert_eq!(told, ["openai.codex"]);
    }

    #[test]
    fn tool_server_reasons_say_why_in_both_languages() {
        assert!(
            WINDOWS_TOOL_SERVER_REASON.contains("not available on Windows")
                && WINDOWS_TOOL_SERVER_REASON.contains("Windows 上無法使用"),
            "{WINDOWS_TOOL_SERVER_REASON}"
        );
        assert!(
            ADDRESS_TOOL_SERVER_REASON.contains("not offered to a turn")
                && ADDRESS_TOOL_SERVER_REASON.contains("不會提供給回合"),
            "{ADDRESS_TOOL_SERVER_REASON}"
        );
        assert_eq!(
            tool_server_unavailable_reason("openai.codex", "worker", true),
            Some(WINDOWS_TOOL_SERVER_REASON)
        );
        assert!(
            tool_server_unavailable_reason("other.tool", "worker", false)
                .unwrap()
                .contains("no tool server support")
        );
        // The runtimes that open through ACP
        // session/new get the same rule — the tool server relay is a
        // Codex-turn relay only — so each new class is pinned here.
        for runtime in ["github.copilot", "xai.grok", "community.acp"] {
            assert!(
                tool_server_unavailable_reason(runtime, "worker", false)
                    .unwrap()
                    .contains("no tool server support"),
                "{runtime}"
            );
        }
        assert!(
            tool_server_unavailable_reason("openai.codex", "reviewer", false)
                .unwrap()
                .contains("role gets no tool servers")
        );
        assert_eq!(
            tool_server_unavailable_reason("openai.codex", "worker", false),
            None
        );
        assert_eq!(
            tool_server_unavailable_reason("openai.codex", "Worker", false),
            None
        );
    }

    #[test]
    fn tool_server_note_value_names_offered_and_unavailable_servers() {
        assert_eq!(tool_server_note_value(Vec::new(), Vec::new(), None), None);
        let note = tool_server_note_value(
            vec!["closed".to_string()],
            vec![("hook".to_string(), "http".to_string())],
            None,
        )
        .expect("a note");
        assert_eq!(note["approved"], serde_json::json!(["closed"]));
        assert_eq!(note["available"], serde_json::json!(true));
        assert!(note.get("reason").is_none(), "{note}");
        assert_eq!(
            note["unavailable"],
            serde_json::json!([{
                "name": "hook",
                "transport": "http",
                "reason": ADDRESS_TOOL_SERVER_REASON,
            }]),
            "{note}"
        );
        let note = tool_server_note_value(
            vec!["closed".to_string()],
            Vec::new(),
            Some(WINDOWS_TOOL_SERVER_REASON),
        )
        .expect("a note");
        assert_eq!(note["available"], serde_json::json!(false));
        assert_eq!(
            note["reason"],
            serde_json::json!(WINDOWS_TOOL_SERVER_REASON)
        );
        assert!(note.get("unavailable").is_none(), "{note}");
        let note = tool_server_note_value(
            Vec::new(),
            vec![("hook".to_string(), "sse".to_string())],
            None,
        )
        .expect("a note");
        assert_eq!(note["approved"], serde_json::json!([]));
        assert_eq!(note["available"], serde_json::json!(false));
        assert_eq!(
            note["unavailable"][0]["transport"],
            serde_json::json!("sse")
        );
    }

    #[test]
    fn with_tool_server_note_merges_into_the_outcome_object() {
        let note = tool_server_note_value(vec!["closed".to_string()], Vec::new(), None).unwrap();
        let outcome =
            with_tool_server_note(r#"{"command":"session","ok":true}"#.into(), Some(note));
        let parsed: serde_json::Value = serde_json::from_str(&outcome).expect("valid JSON");
        assert_eq!(parsed["command"], "session");
        assert_eq!(
            parsed["toolServers"]["approved"],
            serde_json::json!(["closed"])
        );
        assert_eq!(
            with_tool_server_note(r#"{"ok":true}"#.into(), None),
            r#"{"ok":true}"#
        );
        let note = tool_server_note_value(vec!["closed".to_string()], Vec::new(), None).unwrap();
        assert_eq!(
            with_tool_server_note("not json".into(), Some(note)),
            "not json"
        );
    }

    #[test]
    fn split_offered_separates_stdio_from_address_servers() {
        use wefton_foundation::core_error::JsonValue as J;
        let row = |name: &str, transport: &str, offered: bool| {
            J::Object(
                [
                    ("name".into(), J::String(name.into())),
                    ("transport".into(), J::String(transport.into())),
                    ("offered".into(), J::Bool(offered)),
                ]
                .into_iter()
                .collect(),
            )
        };
        let (offered, unoffered) = split_offered(&J::Array(vec![
            row("closed", "stdio", true),
            row("hook", "http", true),
            row("events", "sse", true),
            row("draft", "stdio", false),
            J::Null,
        ]));
        assert_eq!(offered, ["closed".to_string()]);
        assert_eq!(
            unoffered,
            [
                ("hook".to_string(), "http".to_string()),
                ("events".to_string(), "sse".to_string()),
            ]
        );
        assert_eq!(split_offered(&J::Null), (Vec::new(), Vec::new()));
    }

    #[test]
    fn inject_mcp_tools_adds_field_and_leaves_other_shapes() {
        let outcome = inject_mcp_tools(
            r#"{"command":"session","ok":true}"#,
            &["alpha__read".to_string()],
        );
        let parsed: serde_json::Value = serde_json::from_str(&outcome).expect("valid JSON");
        assert_eq!(parsed["command"], "session");
        assert_eq!(parsed["mcpTools"], serde_json::json!(["alpha__read"]));
        assert_eq!(
            inject_mcp_tools("not json", &["alpha__read".to_string()]),
            "not json"
        );
        assert_eq!(
            inject_mcp_tools("[1,2]", &["alpha__read".to_string()]),
            "[1,2]"
        );
    }

    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    fn seed_session_mcp_case(
        state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        project: &str,
        agent: &str,
        repo: &str,
        worktree: &std::path::Path,
    ) -> Result<(), WeftonError> {
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::InsertRecord;
        let text = |value: &str| JsonValue::String(value.into());
        state.store().insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: BTreeMap::from([
                    ("name".into(), text(project)),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                    ("repo".into(), text(repo)),
                ]),
            },
        )?;
        state.project_store(project)?.insert(
            "agents",
            &InsertRecord {
                id: agent.into(),
                fields: BTreeMap::from([
                    ("projectId".into(), text(project)),
                    ("role".into(), text("worker")),
                    ("name".into(), text("worker")),
                    ("status".into(), text("IDLE")),
                    ("runtimePluginId".into(), text("openai.codex")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ])),
                    ),
                    ("worktree".into(), text(&worktree.to_string_lossy())),
                ]),
            },
        )?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn seed_note_project(
        state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        project: &str,
        agents: &[(&str, &str, &str)],
        worktree: &std::path::Path,
    ) -> Result<(), WeftonError> {
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::InsertRecord;
        let text = |value: &str| JsonValue::String(value.into());
        state.store().insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: BTreeMap::from([
                    ("name".into(), text(project)),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                ]),
            },
        )?;
        for (agent, role, runtime) in agents {
            state.project_store(project)?.insert(
                "agents",
                &InsertRecord {
                    id: (*agent).into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(project)),
                        ("role".into(), text(role)),
                        ("name".into(), text(role)),
                        ("status".into(), text("IDLE")),
                        ("runtimePluginId".into(), text(runtime)),
                        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                        (
                            "modelSelection".into(),
                            JsonValue::Object(BTreeMap::from([
                                ("model".into(), text("explicit")),
                                ("effort".into(), text("explicit")),
                            ])),
                        ),
                        ("worktree".into(), text(&worktree.to_string_lossy())),
                    ]),
                },
            )?;
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn seed_note_server(
        state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        id: &str,
        project: &str,
        name: &str,
        transport: &str,
    ) -> Result<(), WeftonError> {
        use std::collections::BTreeMap;
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::store::InsertRecord;
        let text = |value: &str| JsonValue::String(value.into());
        let mut fields = BTreeMap::from([
            ("projectId".into(), text(project)),
            ("name".into(), text(name)),
            ("purpose".into(), text("read tickets")),
            ("transport".into(), text(transport)),
            ("args".into(), JsonValue::Array(Vec::new())),
            ("envNames".into(), JsonValue::Array(Vec::new())),
            (
                "tools".into(),
                JsonValue::Array(vec![JsonValue::String("read".into())]),
            ),
            ("network".into(), text("none")),
            ("projectAccess".into(), text("none")),
            ("decision".into(), text("APPROVED")),
            ("proposedBy".into(), text("human:owner")),
            ("decidedBy".into(), text("human:owner")),
            ("decidedAt".into(), text("2025-06-01T00:00:00.000Z")),
            ("rationale".into(), JsonValue::Null),
            ("decisionEventId".into(), text("evt_note1")),
            ("decisionAction".into(), text("mcp.decide")),
            ("decisionAudit".into(), text("durable")),
            ("expiresAt".into(), text("2026-01-01T00:00:00.000Z")),
            ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
            ("updatedAt".into(), text("2025-06-01T00:00:00.000Z")),
        ]);
        if transport == "stdio" {
            fields.insert("command".into(), text("/srv/tool"));
            fields.insert("resolvedCommand".into(), text("/srv/tool"));
            fields.insert("commandDigest".into(), text(&"ab".repeat(32)));
        } else {
            fields.insert("url".into(), text("https://example.test/mcp"));
        }
        state.store().insert(
            "mcp-servers",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )?;
        Ok(())
    }

    /// The `toolServers` session note through the installed services: the
    /// approved stdio names, the available flag with both turn-wide reasons,
    /// and the approved address servers as unavailable with their reason.
    #[cfg(target_os = "linux")]
    #[test]
    fn tool_server_note_lists_offered_available_and_unavailable() {
        use wefton_feature_ports::commands::GlobalContext;

        const PROJECT: &str = "project_0123456789abcdef0123456789abcde0";
        const PROJECT_HTTP: &str = "project_0123456789abcdef0123456789abcde1";
        const PROJECT_BARE: &str = "project_0123456789abcdef0123456789abcde2";
        const WORKER: &str = "agent_0123456789abcdef0123456789abcde0";
        const OTHER_TOOL: &str = "agent_0123456789abcdef0123456789abcde1";
        const REVIEWER: &str = "agent_0123456789abcdef0123456789abcde2";
        const HTTP_WORKER: &str = "agent_0123456789abcdef0123456789abcde3";
        const BARE_WORKER: &str = "agent_0123456789abcdef0123456789abcde4";

        let data = tempfile::tempdir().expect("data dir");
        std::fs::write(
            data.path().join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .expect("sandbox record");
        let worktree = data.path().join("worker");
        std::fs::create_dir_all(worktree.join(".git")).expect("agent worktree");
        let context = GlobalContext {
            data_dir: data.path().to_path_buf(),
            data_source: "test".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        crate::n01_session_command::with_services(&context, Some(PROJECT), |set, _| {
            let (state, _) = crate::n01_session_command::inputs_of(set)?;
            seed_note_project(
                &state.state,
                PROJECT,
                &[
                    (WORKER, "worker", "openai.codex"),
                    (OTHER_TOOL, "worker", "other.tool"),
                    (REVIEWER, "reviewer", "openai.codex"),
                ],
                &worktree,
            )?;
            seed_note_project(
                &state.state,
                PROJECT_HTTP,
                &[(HTTP_WORKER, "worker", "openai.codex")],
                &worktree,
            )?;
            seed_note_project(
                &state.state,
                PROJECT_BARE,
                &[(BARE_WORKER, "worker", "openai.codex")],
                &worktree,
            )?;
            seed_note_server(&state.state, "mcp_note1", PROJECT, "closed", "stdio")?;
            seed_note_server(&state.state, "mcp_note2", PROJECT, "hook", "http")?;
            seed_note_server(&state.state, "mcp_note3", PROJECT_HTTP, "events", "sse")?;
            Ok(())
        })
        .expect("seed projects, agents and servers");

        let run = |agent: &str, project: &str| {
            ParsedSessionCommand::Run(SessionRunOptions {
                agent: agent.into(),
                project: Some(project.into()),
                write: false,
                actor: None,
                model: None,
                effort: None,
                poll_ms: None,
                max_hops: None,
                idle_exit_ms: None,
                instructions: None,
                no_instructions: false,
                once: false,
                fresh: false,
                context: None,
                ignore_quota: false,
                run_id: None,
                data_dir: None,
            })
        };
        let (worker, other, reviewer, http_only, bare) =
            crate::n01_session_command::with_services(&context, Some(PROJECT), |_, handles| {
                let handles = handles.as_ref();
                Ok((
                    tool_server_note(&run(WORKER, PROJECT), &context, handles),
                    tool_server_note(&run(OTHER_TOOL, PROJECT), &context, handles),
                    tool_server_note(&run(REVIEWER, PROJECT), &context, handles),
                    tool_server_note(&run(HTTP_WORKER, PROJECT_HTTP), &context, handles),
                    tool_server_note(&run(BARE_WORKER, PROJECT_BARE), &context, handles),
                ))
            })
            .expect("notes");

        let worker = worker.expect("the worker gets a note");
        assert_eq!(
            worker["approved"],
            serde_json::json!(["closed"]),
            "{worker}"
        );
        assert_eq!(worker["available"], serde_json::json!(true), "{worker}");
        assert!(worker.get("reason").is_none(), "{worker}");
        assert_eq!(
            worker["unavailable"],
            serde_json::json!([{
                "name": "hook",
                "transport": "http",
                "reason": ADDRESS_TOOL_SERVER_REASON,
            }]),
            "{worker}"
        );
        let other = other.expect("the other tool gets a note");
        assert_eq!(other["available"], serde_json::json!(false), "{other}");
        assert!(
            other["reason"]
                .as_str()
                .unwrap()
                .contains("no tool server support"),
            "{other}"
        );
        let reviewer = reviewer.expect("the reviewer gets a note");
        assert_eq!(
            reviewer["available"],
            serde_json::json!(false),
            "{reviewer}"
        );
        assert!(
            reviewer["reason"]
                .as_str()
                .unwrap()
                .contains("role gets no tool servers"),
            "{reviewer}"
        );
        let http_only = http_only.expect("an address-only project gets a note");
        assert_eq!(http_only["approved"], serde_json::json!([]), "{http_only}");
        assert_eq!(
            http_only["available"],
            serde_json::json!(false),
            "{http_only}"
        );
        assert_eq!(
            http_only["unavailable"][0]["name"],
            serde_json::json!("events")
        );
        assert!(bare.is_none(), "a project without servers gets no note");
    }

    /// The installed session command
    /// (`n01_session_command::session` / `windows_once`) resolves the
    /// role's MCP tools before the turn, so a present-but-invalid config
    /// fails the command with the MCP reason. Reverting only
    /// `n01_session_command.rs` removes that resolution: the command then
    /// proceeds to the turn and fails with a non-MCP error instead.
    #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
    #[test]
    fn session_entry_refuses_invalid_mcp_config() {
        use wefton_feature_ports::commands::GlobalContext;
        use wefton_foundation::core_error::ErrorCode;

        const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
        const AGENT: &str = "agent_0123456789abcdef0123456789abcdef";
        // A literal env value (not a ${NAME} placeholder) is refused at
        // load, before any environment lookup, so this needs no ambient env.
        const BAD_CONFIG: &str = r#"{"mcpServers": {
  "alpha": {"command": "node", "args": ["server.js"], "env": {"TOKEN": "literal-value"}, "tools": ["read"]}
}, "roles": {
  "worker": {"allow": ["alpha__read"], "env": ["TEST_CREDENTIAL"]}
}}"#;

        let data = tempfile::tempdir().expect("data dir");
        #[cfg(target_os = "linux")]
        std::fs::write(
            data.path().join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
        )
        .expect("sandbox record");
        let fixture = tempfile::tempdir().expect("fixture project dir");
        std::fs::write(fixture.path().join("project-mcp-runtimes.json"), BAD_CONFIG)
            .expect("fixture config");
        let worktree = data.path().join("worker");
        std::fs::create_dir_all(worktree.join(".git")).expect("agent worktree");

        let context = GlobalContext {
            data_dir: data.path().to_path_buf(),
            data_source: "test".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: false,
            platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
        };
        let repo = fixture.path().to_string_lossy().into_owned();
        #[cfg(target_os = "linux")]
        crate::n01_session_command::with_services(&context, Some(PROJECT), |set, _| {
            let (state, _) = crate::n01_session_command::inputs_of(set)?;
            seed_session_mcp_case(&state.state, PROJECT, AGENT, &repo, &worktree)
        })
        .expect("seed project and agent");
        #[cfg(all(windows, target_arch = "x86_64"))]
        crate::win_check::win_with_services(&context, Some(PROJECT), |set, _| {
            let (state, _) = crate::win_check::win_inputs_of(set)?;
            seed_session_mcp_case(&state.state, PROJECT, AGENT, &repo, &worktree)
        })
        .expect("seed project and agent");

        let argv = [
            "session",
            "run",
            "--agent",
            AGENT,
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--once",
        ]
        .map(str::to_owned);
        let mut out = Vec::new();
        #[cfg(target_os = "linux")]
        let result = crate::n01_session_command::session(&argv, &context, &mut out);
        #[cfg(all(windows, target_arch = "x86_64"))]
        let result = crate::n01_session_command::windows_once(&argv, &context, &mut out);
        let error = result.expect_err("invalid MCP config fails the installed session command");
        assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("server_mcp_env_must_be_name".into())),
            "{error:?}"
        );
        assert!(
            error.message.contains("variable names, not values")
                && error.message.contains("變數名稱"),
            "bilingual refusal: {error:?}"
        );
        assert!(out.is_empty(), "no outcome is written on refusal");
    }
}
