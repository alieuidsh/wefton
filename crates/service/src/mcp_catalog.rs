use crate::mcp_catalog_support::*;
#[derive(Clone)]
pub struct McpCatalog {
    _intake: crate::intake_mcp::IntakeMcp,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _tokens: std::sync::Arc<dyn wefton_state_ports::credentials::AgentTokenIssuer>,
}

pub fn mcp_catalog(
    _intake: crate::intake_mcp::IntakeMcp,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _tokens: std::sync::Arc<dyn wefton_state_ports::credentials::AgentTokenIssuer>,
) -> crate::mcp_catalog::McpCatalog {
    McpCatalog {
        _intake,
        _agents,
        _tokens,
    }
}

impl wefton_feature_ports::intake::IntakeService for McpCatalog {
    fn intake_decision(
        &self,
        _candidate_id: &str,
    ) -> Result<
        wefton_feature_ports::intake::IntakeDecision,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(deferred_refusal("server_mcp_not_in_first_release"))
    }
    fn server_catalog(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::intake::ServerCatalogEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(deferred_refusal("server_mcp_not_in_first_release"))
    }
    fn open_authorized_service(
        &self,
        _decision: &wefton_feature_ports::intake::IntakeDecision,
    ) -> Result<
        wefton_feature_ports::intake::AuthorizedService,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(deferred_refusal("server_mcp_not_in_first_release"))
    }
    fn propose(
        &self,
        _project_id: &str,
        _actor: &str,
        _proposal: &wefton_feature_ports::intake::IntakeProposal,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_feature_ports::intake::IntakeProposal as P;
        let proposal = match _proposal {
            P::McpServer(proposal) => crate::intake_mcp::McpProposal {
                name: proposal.name.clone(),
                purpose: proposal.purpose.clone(),
                transport: proposal.transport.clone(),
                command: proposal.command.clone(),
                args: proposal.args.clone(),
                url: proposal.url.clone(),
                env_names: proposal.env_names.clone(),
                tools: proposal.tools.clone(),
                network: proposal.network,
                project: proposal.project,
                egress: None,
            },
            P::Skill(_) => {
                return Err(invalid_input(
                    crate::intake_mcp::intake_held(&self._intake),
                    "not an MCP-server proposal",
                ));
            }
        };
        // Only a person or the project's leader proposes, as for skills.
        crate::intake_core::require_decider(
            crate::intake_mcp::core_of(&self._intake),
            _project_id,
            _actor,
            "mcp.propose",
        )?;
        let record =
            crate::intake_mcp::propose_mcp_server(&self._intake, _project_id, _actor, &proposal)?;
        record_json(
            crate::intake_mcp::intake_held(&self._intake),
            &record.0,
            &record.1,
        )
    }
    fn decide(
        &self,
        _kind: wefton_feature_ports::intake::IntakeKind,
        _id: &str,
        _principal: &str,
        _decision: wefton_feature_ports::intake::IntakeState,
        _rationale: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        check_mcp_kind(&self._intake, &_kind)?;
        let record = crate::intake_mcp::decide_mcp_server(
            &self._intake,
            _id,
            _principal,
            _decision,
            _rationale,
        )?;
        record_json(
            crate::intake_mcp::intake_held(&self._intake),
            &record.0,
            &record.1,
        )
    }
    fn revoke(
        &self,
        _kind: wefton_feature_ports::intake::IntakeKind,
        _id: &str,
        _principal: &str,
        _rationale: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        check_mcp_kind(&self._intake, &_kind)?;
        let record =
            crate::intake_mcp::revoke_mcp_server(&self._intake, _id, _principal, _rationale)?;
        record_json(
            crate::intake_mcp::intake_held(&self._intake),
            &record.0,
            &record.1,
        )
    }
    fn replay(
        &self,
        _kind: wefton_feature_ports::intake::IntakeKind,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::JsonValue as J;
        check_mcp_kind(&self._intake, &_kind)?;
        let replayed = crate::intake_mcp::replay_mcp_decisions(&self._intake, _project_id, _actor)?;
        let mut fields = std::collections::BTreeMap::new();
        fields.insert(
            "projectId".to_string(),
            J::String(replayed.project_id.clone()),
        );
        fields.insert(
            "replayed".to_string(),
            J::Array(replayed.replayed.iter().cloned().map(J::String).collect()),
        );
        Ok(J::Object(fields))
    }
    fn list(
        &self,
        _kind: wefton_feature_ports::intake::IntakeKind,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::JsonValue as J;
        check_mcp_kind(&self._intake, &_kind)?;
        let records = crate::intake_mcp::list_mcp_servers(&self._intake, _project_id)?;
        let mut items = Vec::with_capacity(records.len());
        for record in &records {
            let mut item = record_json(
                crate::intake_mcp::intake_held(&self._intake),
                &record.0,
                &record.1,
            )?;
            if let J::Object(fields) = &mut item
                && let Some((path, digest)) =
                    crate::intake_mcp::resolved_program(&self._intake, &record.0.id)?
            {
                fields.insert("resolvedCommand".into(), J::String(path));
                fields.insert("commandDigest".into(), J::String(digest));
            }
            if let J::Object(fields) = &mut item {
                let offered = crate::intake_core::is_effective(&record.0)
                    && (record.1.transport != wefton_feature_ports::intake::ServerTransport::Stdio
                        || fields.contains_key("commandDigest"));
                fields.insert("offered".into(), J::Bool(offered));
            }
            items.push(item);
        }
        Ok(J::Array(items))
    }
    fn issue_agent_token(
        &self,
        _project_id: &str,
        _agent_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(deferred_refusal("server_mcp_not_in_first_release"))
    }
}

pub fn server_catalog(
    _catalog: &crate::mcp_catalog::McpCatalog,
    _project_id: &str,
) -> Result<
    Vec<wefton_feature_ports::intake::ServerCatalogEntry>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(deferred_refusal("server_mcp_not_in_first_release"))
}

pub fn catalog_list_line(
    _entry: &wefton_feature_ports::intake::ServerCatalogEntry,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Err(deferred_refusal("server_mcp_not_in_first_release"))
}

pub fn resolve_mcp_env(
    _catalog: &crate::mcp_catalog::McpCatalog,
    _server_id: &str,
    _actor: &str,
    _env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<
    std::collections::BTreeMap<String, Option<String>>,
    wefton_foundation::core_error::WeftonError,
> {
    Err(deferred_refusal("server_mcp_not_in_first_release"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectMcpSupport {
    SessionFile,
    GlobalJson,
    GlobalToml,
    Extension,
    Acp,
    EnvMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpRuntimeEntry {
    pub support: crate::mcp_catalog::ProjectMcpSupport,
    pub env: Option<String>,
    pub target: Option<String>,
}

pub fn project_mcp_support(
    runtime_id: &str,
    manifest: Option<&wefton_foundation::core_error::JsonValue>,
) -> Result<Option<crate::mcp_catalog::ProjectMcpSupport>, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::JsonValue as J;
    if runtime_id.is_empty() {
        return Err(mcp_invalid(
            "server_mcp_name_invalid",
            "project MCP runtime id must be a non-empty string",
            "專案 MCP 執行階段識別碼必須是非空白字串",
            &[],
        ));
    }
    if let Some(entry) = project_mcp_runtimes_table().get(runtime_id) {
        let kind = match entry {
            J::String(kind) => kind.clone(),
            J::Object(fields) => match fields.get("type") {
                Some(J::String(kind)) => kind.clone(),
                _ => {
                    return Err(mcp_invalid(
                        "server_mcp_support_unknown",
                        "project MCP runtime support is unknown",
                        "未知的專案 MCP 執行階段支援類型",
                        &[("runtime", J::String(scrubbed_name(runtime_id)))],
                    ));
                }
            },
            _ => {
                return Err(mcp_invalid(
                    "server_mcp_support_unknown",
                    "project MCP runtime support is unknown",
                    "未知的專案 MCP 執行階段支援類型",
                    &[("runtime", J::String(scrubbed_name(runtime_id)))],
                ));
            }
        };
        return match support_kind(&kind) {
            Some(support) => Ok(Some(support)),
            None => Err(mcp_invalid(
                "server_mcp_support_unknown",
                "project MCP runtime support is unknown",
                "未知的專案 MCP 執行階段支援類型",
                &[("runtime", J::String(scrubbed_name(runtime_id)))],
            )),
        };
    }
    let acp = manifest
        .and_then(|manifest| match manifest {
            J::Object(fields) => fields.get("spec"),
            _ => None,
        })
        .and_then(|spec| match spec {
            J::Object(fields) => fields.get("transport"),
            _ => None,
        })
        .and_then(|transport| match transport {
            J::Object(fields) => fields.get("driver"),
            _ => None,
        })
        .is_some_and(|driver| driver == &J::String("acp".to_string()));
    if acp {
        return Ok(Some(crate::mcp_catalog::ProjectMcpSupport::Acp));
    }
    Ok(None)
}

pub fn project_mcp_environment_name(
    runtime_id: &str,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    Ok(project_mcp_runtimes_table()
        .get(runtime_id)
        .and_then(|entry| match entry {
            wefton_foundation::core_error::JsonValue::Object(fields) => {
                fields.get("env").and_then(|env| match env {
                    wefton_foundation::core_error::JsonValue::String(name) => Some(name.clone()),
                    _ => None,
                })
            }
            _ => None,
        }))
}

pub fn project_mcp_target(
    runtime_id: &str,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    Ok(project_mcp_runtimes_table()
        .get(runtime_id)
        .and_then(|entry| match entry {
            wefton_foundation::core_error::JsonValue::Object(fields) => {
                fields.get("target").and_then(|target| match target {
                    wefton_foundation::core_error::JsonValue::String(name) => Some(name.clone()),
                    _ => None,
                })
            }
            _ => None,
        }))
}

pub fn max_project_mcp_bytes() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(1_048_576)
}

#[derive(Clone, PartialEq, Eq)]
pub struct McpPair {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for McpPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpPair")
            .field("name", &self.name)
            .field("value", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ProjectMcpServer {
    Local {
        name: String,
        command: String,
        args: Vec<String>,
        env: Vec<crate::mcp_catalog::McpPair>,
        tools: Vec<String>,
    },
    Http {
        name: String,
        url: String,
        headers: Vec<crate::mcp_catalog::McpPair>,
        tools: Vec<String>,
    },
}

impl std::fmt::Debug for ProjectMcpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectMcpServer::Local {
                name,
                command,
                args,
                env: _,
                tools,
            } => f
                .debug_struct("Local")
                .field("name", name)
                .field("command", command)
                .field("args", args)
                .field("env", &format_args!("<redacted>"))
                .field("tools", tools)
                .finish(),
            ProjectMcpServer::Http {
                name,
                url: _,
                headers: _,
                tools,
            } => f
                .debug_struct("Http")
                .field("name", name)
                .field("url", &format_args!("<redacted>"))
                .field("headers", &format_args!("<redacted>"))
                .field("tools", tools)
                .finish(),
        }
    }
}

fn deferred_refusal(reason: &str) -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.to_string()),
    );
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "not supported in this release",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn check_mcp_kind(
    _intake: &crate::intake_mcp::IntakeMcp,
    _kind: &wefton_feature_ports::intake::IntakeKind,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if *_kind != wefton_feature_ports::intake::IntakeKind::McpServer {
        return Err(invalid_input(
            crate::intake_mcp::intake_held(_intake),
            "not an MCP-server record",
        ));
    }
    Ok(())
}

fn invalid_input(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _message: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue as J, wefton_error};
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        J::String("proposal_kind_invalid".to_string()),
    );
    wefton_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        _message,
        &details,
        _held,
    )
}

fn record_json(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _record: &crate::intake_core::IntakeRecord,
    _proposal: &crate::intake_mcp::McpProposal,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("id".to_string(), J::String(_record.id.clone()));
    fields.insert(
        "projectId".to_string(),
        J::String(_record.project_id.clone()),
    );
    fields.insert("name".to_string(), J::String(_proposal.name.clone()));
    fields.insert("purpose".to_string(), J::String(_proposal.purpose.clone()));
    fields.insert(
        "transport".to_string(),
        J::String(
            match _proposal.transport {
                wefton_feature_ports::intake::ServerTransport::Stdio => "stdio",
                wefton_feature_ports::intake::ServerTransport::Http => "http",
                wefton_feature_ports::intake::ServerTransport::Sse => "sse",
            }
            .to_string(),
        ),
    );
    fields.insert(
        "command".to_string(),
        _proposal.command.clone().map_or(J::Null, J::String),
    );
    fields.insert(
        "args".to_string(),
        J::Array(_proposal.args.iter().cloned().map(J::String).collect()),
    );
    fields.insert(
        "url".to_string(),
        _proposal.url.clone().map_or(J::Null, J::String),
    );
    fields.insert(
        "envNames".to_string(),
        J::Array(_proposal.env_names.iter().cloned().map(J::String).collect()),
    );
    fields.insert(
        "tools".to_string(),
        J::Array(_proposal.tools.iter().cloned().map(J::String).collect()),
    );
    fields.insert(
        "network".to_string(),
        J::String(if _proposal.network { "full" } else { "none" }.to_string()),
    );
    fields.insert(
        "projectAccess".to_string(),
        J::String(_proposal.project.as_str().to_string()),
    );
    // What the decision grants, in plain words.
    use wefton_feature_ports::intake::ProjectAccess;
    let (project, project_zh) = match _proposal.project {
        ProjectAccess::None => ("cannot see the project", "看不到專案"),
        ProjectAccess::Read => (
            "can read the project's files as the agent it serves has them, never your own folder",
            "可以讀取它所服務的代理手上的專案檔案，看不到你自己的資料夾",
        ),
        ProjectAccess::Write => (
            "can read and change the project's files in the worktree of the agent it serves, never your own folder",
            "可以讀取並修改它所服務的代理工作樹中的專案檔案，看不到你自己的資料夾",
        ),
    };
    let reach = format!(
        "{}; {} / {}；{}",
        if _proposal.network {
            "shares this machine's network: internet and local services"
        } else {
            "no network"
        },
        project,
        if _proposal.network {
            "共用這台機器的網路：網際網路和本地服務"
        } else {
            "沒有網路"
        },
        project_zh,
    );
    fields.insert("reach".to_string(), J::String(reach));
    let state_text = |state: &wefton_feature_ports::intake::IntakeState| match state {
        wefton_feature_ports::intake::IntakeState::Pending => "PENDING",
        wefton_feature_ports::intake::IntakeState::Approved => "APPROVED",
        wefton_feature_ports::intake::IntakeState::Denied => "DENIED",
        wefton_feature_ports::intake::IntakeState::Expired => "EXPIRED",
        wefton_feature_ports::intake::IntakeState::Revoked => "REVOKED",
    };
    fields.insert(
        "decision".to_string(),
        J::String(state_text(&_record.decision).to_string()),
    );
    fields.insert(
        "proposedBy".to_string(),
        J::String(_record.proposed_by.clone()),
    );
    fields.insert(
        "decidedBy".to_string(),
        _record.decided_by.clone().map_or(J::Null, J::String),
    );
    fields.insert(
        "decidedAt".to_string(),
        match _record.decided_at {
            Some(when) => J::String(crate::intake_core::format_intake_time(_held, when)?),
            None => J::Null,
        },
    );
    let stamp = |when: &std::time::SystemTime| crate::intake_core::format_intake_time(_held, *when);
    fields.insert(
        "expiresAt".to_string(),
        J::String(stamp(&_record.expires_at)?),
    );
    fields.insert(
        "createdAt".to_string(),
        J::String(stamp(&_record.created_at)?),
    );
    fields.insert(
        "updatedAt".to_string(),
        J::String(stamp(&_record.updated_at)?),
    );
    fields.insert(
        "rationale".to_string(),
        _record.rationale.clone().map_or(J::Null, J::String),
    );
    fields.insert(
        "decisionEventId".to_string(),
        _record.decision_event_id.clone().map_or(J::Null, J::String),
    );
    fields.insert(
        "decisionAction".to_string(),
        _record.decision_action.clone().map_or(J::Null, J::String),
    );
    fields.insert(
        "decisionAudit".to_string(),
        match _record.decision_audit {
            Some(crate::intake_core::DecisionAudit::Pending) => J::String("pending".to_string()),
            Some(crate::intake_core::DecisionAudit::Durable) => J::String("durable".to_string()),
            None => J::Null,
        },
    );
    Ok(J::Object(fields))
}

pub fn project_mcp_servers(
    path: &std::path::Path,
    env_names: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<Vec<crate::mcp_catalog::ProjectMcpServer>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let file = mcp_config_file(path);
    let text = read_mcp_config_text(&file)?;
    let parsed = parse_mcp_json(&text).map_err(|_| {
        mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP configuration is invalid",
            "專案 MCP 設定無效",
            &[("path", J::String(scrubbed_path(&file)))],
        )
    })?;
    mcp_servers_from_parsed(&parsed, &file, env_names, env)
}

/// Resolve a role's session MCP tools from the project config: load the
/// servers with the role's env allowlist, enforce the role's tool allowlist,
/// and return the deterministic `<server>__<tool>` list for the session.
/// Returns `Ok(Vec::new())` when the config carries no section for the role
/// (the role simply has no MCP configured). This is the production session
/// entry the installed session path calls; the per-role `allow`/`env` lists
/// come from the config's `roles` section until MCPHOOK-02 moves the
/// allowlist into intake approvals.
pub fn resolve_session_mcp(
    project_dir: &std::path::Path,
    role: &str,
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    let file = mcp_config_file(project_dir);
    let text = read_mcp_config_text(&file)?;
    let parsed = parse_mcp_json(&text).map_err(|_| {
        use wefton_foundation::core_error::JsonValue as J;
        mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP configuration is invalid",
            "專案 MCP 設定無效",
            &[("path", J::String(scrubbed_path(&file)))],
        )
    })?;
    let Some((allowed, env_names)) = mcp_role_config(&parsed, role)? else {
        return Ok(Vec::new());
    };
    let servers = mcp_servers_from_parsed(&parsed, &file, &env_names, env)?;
    // The session projection enforces the role allowlist, so reading the
    // tool list back out of the rendered projection can only yield tools the
    // role may use, in deterministic server order.
    let session = project_mcp_session_file(&servers, &allowed)?;
    let mut tools = Vec::new();
    use wefton_foundation::core_error::JsonValue as J;
    if let J::Object(root) = &session
        && let Some(J::Object(table)) = root.get("mcpServers")
    {
        for entry in table.values() {
            if let J::Object(fields) = entry
                && let Some(J::Array(rendered)) = fields.get("tools")
            {
                for item in rendered {
                    if let J::String(tool) = item {
                        tools.push(tool.clone());
                    }
                }
            }
        }
    }
    Ok(tools)
}

pub fn project_mcp_session_file(
    servers: &[crate::mcp_catalog::ProjectMcpServer],
    allowed: &[String],
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    enforce_role_allowlist(servers, allowed)?;
    let mut table = std::collections::BTreeMap::new();
    for server in mcp_sorted(servers) {
        let (name, entry) = match server {
            crate::mcp_catalog::ProjectMcpServer::Local {
                name,
                command,
                args,
                env,
                tools,
            } => {
                let mut fields = std::collections::BTreeMap::new();
                fields.insert("type".to_string(), J::String("local".to_string()));
                fields.insert("command".to_string(), J::String(command.clone()));
                fields.insert(
                    "args".to_string(),
                    J::Array(args.iter().cloned().map(J::String).collect()),
                );
                fields.insert(
                    "env".to_string(),
                    J::Object(
                        env.iter()
                            .map(|pair| {
                                (pair.name.clone(), J::String(format!("${{{}}}", pair.value)))
                            })
                            .collect(),
                    ),
                );
                fields.insert(
                    "tools".to_string(),
                    J::Array(
                        mcp_prefixed_tools(name, tools)
                            .into_iter()
                            .map(J::String)
                            .collect(),
                    ),
                );
                (name.clone(), J::Object(fields))
            }
            crate::mcp_catalog::ProjectMcpServer::Http {
                name,
                url,
                headers,
                tools,
            } => {
                let mut fields = std::collections::BTreeMap::new();
                fields.insert("type".to_string(), J::String("http".to_string()));
                fields.insert("url".to_string(), J::String(redacted_mcp_url(url)));
                fields.insert(
                    "headers".to_string(),
                    J::Object(
                        headers
                            .iter()
                            .map(|pair| {
                                (pair.name.clone(), J::String(format!("${{{}}}", pair.value)))
                            })
                            .collect(),
                    ),
                );
                fields.insert(
                    "tools".to_string(),
                    J::Array(
                        mcp_prefixed_tools(name, tools)
                            .into_iter()
                            .map(J::String)
                            .collect(),
                    ),
                );
                (name.clone(), J::Object(fields))
            }
        };
        table.insert(name, entry);
    }
    let mut root = std::collections::BTreeMap::new();
    root.insert("mcpServers".to_string(), J::Object(table));
    let value = J::Object(root);
    mcp_bound_projection(&value)?;
    Ok(value)
}

pub fn project_mcp_environment_map(
    servers: &[crate::mcp_catalog::ProjectMcpServer],
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let mut table = std::collections::BTreeMap::new();
    for server in mcp_sorted(servers) {
        let (name, entry) = match server {
            crate::mcp_catalog::ProjectMcpServer::Local {
                name,
                command,
                args,
                env,
                tools: _,
            } => {
                let mut fields = std::collections::BTreeMap::new();
                fields.insert("type".to_string(), J::String("local".to_string()));
                let mut argv = Vec::with_capacity(args.len() + 1);
                argv.push(command.clone());
                argv.extend(args.iter().cloned());
                fields.insert(
                    "command".to_string(),
                    J::Array(argv.into_iter().map(J::String).collect()),
                );
                fields.insert(
                    "environment".to_string(),
                    J::Object(
                        env.iter()
                            .map(|pair| (pair.name.clone(), J::String(pair.value.clone())))
                            .collect(),
                    ),
                );
                fields.insert("enabled".to_string(), J::Bool(true));
                (name.clone(), J::Object(fields))
            }
            crate::mcp_catalog::ProjectMcpServer::Http {
                name,
                url,
                headers,
                tools: _,
            } => {
                let mut fields = std::collections::BTreeMap::new();
                fields.insert("type".to_string(), J::String("remote".to_string()));
                fields.insert("url".to_string(), J::String(redacted_mcp_url(url)));
                fields.insert(
                    "headers".to_string(),
                    J::Object(
                        headers
                            .iter()
                            .map(|pair| (pair.name.clone(), J::String(pair.value.clone())))
                            .collect(),
                    ),
                );
                fields.insert("enabled".to_string(), J::Bool(true));
                (name.clone(), J::Object(fields))
            }
        };
        table.insert(name, entry);
    }
    let value = J::Object(table);
    mcp_bound_projection(&value)?;
    Ok(value)
}

pub fn project_mcp_global_file(
    servers: &[crate::mcp_catalog::ProjectMcpServer],
    allowed: &[String],
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    enforce_role_allowlist(servers, allowed)?;
    let mut table = std::collections::BTreeMap::new();
    for server in mcp_sorted(servers) {
        let (name, entry) = match server {
            crate::mcp_catalog::ProjectMcpServer::Local {
                name,
                command,
                args,
                env,
                tools,
            } => {
                let mut fields = std::collections::BTreeMap::new();
                fields.insert("command".to_string(), J::String(command.clone()));
                fields.insert(
                    "args".to_string(),
                    J::Array(args.iter().cloned().map(J::String).collect()),
                );
                fields.insert(
                    "env".to_string(),
                    J::Object(
                        env.iter()
                            .map(|pair| {
                                (
                                    pair.name.clone(),
                                    J::String(format!("${{env:{}}}", pair.value)),
                                )
                            })
                            .collect(),
                    ),
                );
                fields.insert(
                    "tools".to_string(),
                    J::Array(
                        mcp_prefixed_tools(name, tools)
                            .into_iter()
                            .map(J::String)
                            .collect(),
                    ),
                );
                (name.clone(), J::Object(fields))
            }
            crate::mcp_catalog::ProjectMcpServer::Http {
                name,
                url,
                headers,
                tools,
            } => {
                let mut fields = std::collections::BTreeMap::new();
                fields.insert("url".to_string(), J::String(redacted_mcp_url(url)));
                fields.insert(
                    "headers".to_string(),
                    J::Object(
                        headers
                            .iter()
                            .map(|pair| {
                                (
                                    pair.name.clone(),
                                    J::String(format!("${{env:{}}}", pair.value)),
                                )
                            })
                            .collect(),
                    ),
                );
                fields.insert(
                    "tools".to_string(),
                    J::Array(
                        mcp_prefixed_tools(name, tools)
                            .into_iter()
                            .map(J::String)
                            .collect(),
                    ),
                );
                (name.clone(), J::Object(fields))
            }
        };
        table.insert(name, entry);
    }
    let mut root = std::collections::BTreeMap::new();
    root.insert("mcpServers".to_string(), J::Object(table));
    let value = J::Object(root);
    mcp_bound_projection(&value)?;
    Ok(value)
}

#[derive(Clone, PartialEq, Eq)]
pub struct TomlProjection {
    pub block: String,
    pub env: wefton_contracts::child_env::ChildEnvironment,
}

impl std::fmt::Debug for TomlProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TomlProjection")
            .field("block", &self.block)
            .field("env", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn project_mcp_toml_block(
    servers: &[crate::mcp_catalog::ProjectMcpServer],
    allowed: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<crate::mcp_catalog::TomlProjection, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let mut block = String::new();
    let mut out_env = wefton_contracts::child_env::ChildEnvironment::new();
    enforce_role_allowlist(servers, allowed)?;
    for server in mcp_sorted(servers) {
        match server {
            crate::mcp_catalog::ProjectMcpServer::Local {
                name,
                command,
                args,
                env: pairs,
                tools: _,
            } => {
                block.push_str(&format!("\n[mcp_servers.{}]\n", mcp_toml_key(name)));
                block.push_str(&format!("command = {}\n", mcp_toml_string(command)));
                block.push_str(&format!("args = {}\n", mcp_toml_string_array(args)));
                if !pairs.is_empty() {
                    let mut entries = Vec::with_capacity(pairs.len());
                    for pair in pairs {
                        let value = env.get(&pair.value).ok_or_else(|| {
                            mcp_invalid(
                                "server_mcp_env_missing",
                                "project MCP environment variable is unavailable",
                                "無法取得專案 MCP 環境變數",
                                &[("variable", J::String(pair.value.clone()))],
                            )
                        })?;
                        let synthetic = mcp_synthetic_env(name, &pair.name);
                        out_env.insert(synthetic.clone(), value.clone());
                        entries.push(format!(
                            "{} = {}",
                            mcp_toml_string(&pair.name),
                            mcp_toml_string(&synthetic)
                        ));
                    }
                    entries.sort();
                    block.push_str(&format!("env = {{{}}}\n", entries.join(", ")));
                }
            }
            crate::mcp_catalog::ProjectMcpServer::Http {
                name,
                url,
                headers,
                tools: _,
            } => {
                block.push_str(&format!("\n[mcp_servers.{}]\n", mcp_toml_key(name)));
                block.push_str(&format!(
                    "url = {}\n",
                    mcp_toml_string(&redacted_mcp_url(url))
                ));
                if !headers.is_empty() {
                    let mut entries = Vec::with_capacity(headers.len());
                    for pair in headers {
                        let value = env.get(&pair.value).ok_or_else(|| {
                            mcp_invalid(
                                "server_mcp_env_missing",
                                "project MCP environment variable is unavailable",
                                "無法取得專案 MCP 環境變數",
                                &[("variable", J::String(pair.value.clone()))],
                            )
                        })?;
                        let synthetic = mcp_synthetic_env(name, &pair.name);
                        out_env.insert(synthetic.clone(), value.clone());
                        entries.push(format!(
                            "{} = {}",
                            mcp_toml_string(&pair.name),
                            mcp_toml_string(&synthetic)
                        ));
                    }
                    entries.sort();
                    block.push_str(&format!("env_http_headers = {{{}}}\n", entries.join(", ")));
                }
            }
        }
    }
    if block.len() > mcp_max_bytes() {
        return Err(mcp_limited(
            "server_mcp_projection_too_large",
            "project MCP projection is too large",
            "專案 MCP 投影過大",
            &[],
        ));
    }
    Ok(crate::mcp_catalog::TomlProjection {
        block,
        env: out_env,
    })
}

pub fn merge_managed_toml(
    previous: &str,
    block: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if block.contains('\r') {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP TOML block is invalid",
            "專案 MCP TOML 區塊無效",
            &[],
        ));
    }
    let max = mcp_max_bytes();
    if previous.len() > max {
        return Err(mcp_limited(
            "server_mcp_file_too_large",
            "project MCP configuration is too large",
            "專案 MCP 設定過大",
            &[],
        ));
    }
    let sections = mcp_find_managed_sections(previous)?;
    let mut base = String::with_capacity(previous.len());
    let mut cursor = 0;
    for section in &sections {
        base.push_str(&previous[cursor..section.start]);
        cursor = section.end;
    }
    base.push_str(&previous[cursor..]);
    if base.contains("# wefton-project-mcp begin") || base.contains("# wefton-project-mcp end") {
        return Err(mcp_invalid(
            "server_mcp_managed_invalid",
            "invalid project MCP managed config",
            "專案 MCP 受管設定無效",
            &[],
        ));
    }
    let updated = if block.is_empty() {
        base
    } else {
        let digest = wefton_foundation::sha256_hex(block.as_bytes());
        format!("{base}\n# wefton-project-mcp begin {digest}\n{block}# wefton-project-mcp end\n")
    };
    if updated.len() > max {
        return Err(mcp_limited(
            "server_mcp_projection_too_large",
            "project MCP projection is too large",
            "專案 MCP 投影過大",
            &[],
        ));
    }
    Ok(updated)
}
