#[derive(Clone)]
pub struct IntakeMcp {
    _core: crate::intake_core::IntakeCore,
    _now: std::sync::Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>,
}

pub fn intake_mcp(
    _core: crate::intake_core::IntakeCore,
    _now: std::sync::Arc<dyn Fn() -> std::time::SystemTime + Send + Sync>,
) -> crate::intake_mcp::IntakeMcp {
    IntakeMcp { _core, _now }
}

#[derive(Clone, PartialEq, Eq)]
pub struct McpProposal {
    pub name: String,
    pub purpose: String,
    pub transport: wefton_feature_ports::intake::ServerTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env_names: Vec<String>,
    pub tools: Vec<String>,
    pub network: bool,
    pub project: wefton_feature_ports::intake::ProjectAccess,
    pub egress: Option<wefton_feature_ports::intake::ServerEgress>,
}

impl std::fmt::Debug for McpProposal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpProposal")
            .field("name", &self.name)
            .field("purpose", &self.purpose)
            .field("transport", &self.transport)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("url", &format_args!("<redacted>"))
            .field("env_names", &self.env_names)
            .field("tools", &self.tools)
            .field("egress", &self.egress)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerRecord(
    pub crate::intake_core::IntakeRecord,
    pub crate::intake_mcp::McpProposal,
);

/// Limits of a proposal. A value outside them is refused with the field name.
const MAX_NAME_CHARS: usize = 64;
const MAX_PURPOSE_CHARS: usize = 280;
const MAX_COMMAND_CHARS: usize = 256;
const MAX_ARGS: usize = 20;
const MAX_ARG_CHARS: usize = 512;
const MAX_URL_CHARS: usize = 256;
const MAX_ENV_NAMES: usize = 20;
const MAX_ENV_NAME_CHARS: usize = 64;
const MAX_TOOLS: usize = 50;
const MAX_TOOL_CHARS: usize = 128;

pub fn max_env_names() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_ENV_NAMES)
}

pub fn max_command_chars() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_COMMAND_CHARS)
}

pub fn max_args() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_ARGS)
}

pub fn max_arg_chars() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_ARG_CHARS)
}

pub fn max_url_chars() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_URL_CHARS)
}

pub fn max_tools() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_TOOLS)
}

/// Check a proposal without storing it.
pub fn check_mcp_proposal(
    proposal: &crate::intake_mcp::McpProposal,
) -> Result<crate::intake_mcp::McpProposal, wefton_foundation::core_error::WeftonError> {
    check_proposal(&wefton_foundation::redact::held_value_registry(), proposal)
}

const MCP_PENDING_DAYS: u64 = 14;

pub(crate) fn core_of(intake: &IntakeMcp) -> &crate::intake_core::IntakeCore {
    &intake._core
}

pub fn intake_held(
    _intake: &crate::intake_mcp::IntakeMcp,
) -> &std::sync::Arc<wefton_foundation::redact::HeldValueRegistry> {
    &_intake._core._held
}

pub fn propose_mcp_server(
    _intake: &crate::intake_mcp::IntakeMcp,
    _project_id: &str,
    _actor: &str,
    _proposal: &crate::intake_mcp::McpProposal,
) -> Result<crate::intake_mcp::McpServerRecord, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonValue as J, wefton_error};
    let core = &_intake._core;
    if _project_id.is_empty() {
        return Err(invalid(
            core,
            "project_id must be a non-empty string",
            "project_id_invalid",
        ));
    }
    if _actor.is_empty() {
        return Err(invalid(
            core,
            "actor must be a non-empty string",
            "actor_invalid",
        ));
    }
    let checked = check_proposal(&core._held, _proposal)?;
    let now = (_intake._now)();
    let expires_at = now
        .checked_add(std::time::Duration::from_secs(MCP_PENDING_DAYS * 86_400))
        .ok_or_else(|| {
            invalid(
                core,
                "pending window overflows the clock",
                "expires_at_invalid",
            )
        })?;
    let id = wefton_foundation::core_ids::opaque_id_text(
        &wefton_foundation::core_ids::new_id("mcp").map_err(|error| {
            wefton_error(
                error.code,
                error.message.as_str(),
                &error.details,
                &core._held,
            )
        })?,
    )
    .to_string();
    let created = crate::intake_core::format_intake_time(&core._held, now)?;
    let expires = crate::intake_core::format_intake_time(&core._held, expires_at)?;
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("projectId".to_string(), J::String(_project_id.to_string()));
    fields.insert("name".to_string(), J::String(checked.name.clone()));
    fields.insert("purpose".to_string(), J::String(checked.purpose.clone()));
    fields.insert(
        "transport".to_string(),
        J::String(transport_text(&checked.transport).to_string()),
    );
    match checked.transport {
        wefton_feature_ports::intake::ServerTransport::Stdio => {
            fields.insert(
                "command".to_string(),
                checked.command.clone().map_or(J::Null, J::String),
            );
            fields.insert(
                "args".to_string(),
                J::Array(checked.args.iter().cloned().map(J::String).collect()),
            );
        }
        wefton_feature_ports::intake::ServerTransport::Http
        | wefton_feature_ports::intake::ServerTransport::Sse => {
            fields.insert(
                "url".to_string(),
                checked.url.clone().map_or(J::Null, J::String),
            );
        }
    }
    fields.insert(
        "envNames".to_string(),
        J::Array(checked.env_names.iter().cloned().map(J::String).collect()),
    );
    fields.insert(
        "tools".to_string(),
        J::Array(checked.tools.iter().cloned().map(J::String).collect()),
    );
    fields.insert(
        "network".to_string(),
        J::String(if checked.network { "full" } else { "none" }.to_string()),
    );
    fields.insert(
        "projectAccess".to_string(),
        J::String(checked.project.as_str().to_string()),
    );
    if let Some(egress) = checked.egress.as_ref() {
        let mut egress_fields = std::collections::BTreeMap::new();
        egress_fields.insert(
            "allowHosts".to_string(),
            J::Array(egress.allow_hosts.iter().cloned().map(J::String).collect()),
        );
        egress_fields.insert(
            "allowPorts".to_string(),
            J::Array(
                egress
                    .allow_ports
                    .iter()
                    .map(|port| {
                        J::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            u64::from(*port),
                        ))
                    })
                    .collect(),
            ),
        );
        egress_fields.insert(
            "maxBytesPerCall".to_string(),
            J::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                egress.max_bytes_per_call,
            )),
        );
        fields.insert("egress".to_string(), J::Object(egress_fields));
    }
    fields.insert("decision".to_string(), J::String("PENDING".to_string()));
    fields.insert("proposedBy".to_string(), J::String(_actor.to_string()));
    fields.insert("decidedBy".to_string(), J::Null);
    fields.insert("decidedAt".to_string(), J::Null);
    fields.insert("expiresAt".to_string(), J::String(expires));
    fields.insert("createdAt".to_string(), J::String(created.clone()));
    fields.insert("updatedAt".to_string(), J::String(created));
    fields.insert("rationale".to_string(), J::Null);
    fields.insert("decisionEventId".to_string(), J::Null);
    fields.insert("decisionAction".to_string(), J::Null);
    fields.insert("decisionAudit".to_string(), J::Null);
    let header = crate::intake_core::insert_intake_record(
        core,
        &crate::intake_core::IntakeCollection::McpServers,
        &id,
        fields,
    )?;
    Ok(crate::intake_mcp::McpServerRecord(header, checked))
}

pub fn decide_mcp_server(
    _intake: &crate::intake_mcp::IntakeMcp,
    _server_id: &str,
    _principal: &str,
    _decision: wefton_feature_ports::intake::IntakeState,
    _rationale: Option<&str>,
) -> Result<crate::intake_mcp::McpServerRecord, wefton_foundation::core_error::WeftonError> {
    let core = &_intake._core;
    let collection = crate::intake_core::intake_collection_name(
        &crate::intake_core::IntakeCollection::McpServers,
    );
    let mut program = None;
    if let Some(row) = core._state.store().get(collection, _server_id)? {
        let current = crate::intake_core::decode_intake_record(core, &row)?;
        if wefton_policy_rules::rbac::agent_id_of(_principal).is_some()
            && current.proposed_by == _principal
        {
            return Err(wefton_foundation::core_error::wefton_error(
                wefton_foundation::core_error::ErrorCode::Forbidden,
                "an agent cannot decide its own proposal",
                &std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String("own_proposal".to_string()),
                )]),
                &core._held,
            ));
        }
        // Look at the program only when the decision itself would be taken,
        // so that who may decide is answered first.
        if _decision == wefton_feature_ports::intake::IntakeState::Approved
            && current.decision == wefton_feature_ports::intake::IntakeState::Pending
            && !crate::intake_core::is_stale_pending(&current, 0, (_intake._now)())
        {
            crate::intake_core::require_decider(
                core,
                &current.project_id,
                _principal,
                "mcp.decide",
            )?;
            crate::intake_core::check_rationale(core, _rationale)?;
            if same_name_approved(_intake, &current.project_id, &current.id, &current.name)? {
                return Err(invalid_field(
                    &core._held,
                    "a server of this name is approved already; revoke it first",
                    "name_already_approved",
                ));
            }
            let proposal = decode_proposal(core, &row.fields)?;
            // Secrets or the project, never both: the one refusal the
            // propose and the start call too. A record written before the
            // rule with both is denied here, not approved.
            if let Err(reason) = wefton_foundation::program_digest::refuse_secret_with_project(
                !proposal.env_names.is_empty(),
                proposal.project != wefton_feature_ports::intake::ProjectAccess::None,
            ) {
                return Err(invalid_field(
                    &core._held,
                    reason,
                    "secret_with_project_forbidden",
                ));
            }
            if proposal.transport == wefton_feature_ports::intake::ServerTransport::Stdio {
                let command = proposal.command.unwrap_or_default();
                program = Some(resolve_program(&core._held, &command)?);
            }
        }
    }
    let approving = _decision == wefton_feature_ports::intake::IntakeState::Approved;
    let header = crate::intake_core::decide_intake_guarded(
        &_intake._core,
        crate::intake_core::IntakeCollection::McpServers,
        _server_id,
        _principal,
        _decision,
        _rationale,
        (_intake._now)(),
        |current| {
            // The same-name pre-check above ran outside the project lock;
            // re-check here so two concurrent approvers cannot both land.
            if approving
                && same_name_approved(_intake, &current.project_id, &current.id, &current.name)?
            {
                return Err(invalid_field(
                    &_intake._core._held,
                    "a server of this name is approved already; revoke it first",
                    "name_already_approved",
                ));
            }
            Ok(())
        },
    )?;
    if header.decision == wefton_feature_ports::intake::IntakeState::Approved
        && let Some((path, digest)) = program
    {
        let version = core
            ._state
            .store()
            .get(collection, _server_id)?
            .map(|row| row.version);
        core._state
            .store()
            .update(collection, _server_id, version, &mut |row| {
                use wefton_foundation::core_error::JsonValue as J;
                row.fields
                    .insert("resolvedCommand".into(), J::String(path.clone()));
                row.fields
                    .insert("commandDigest".into(), J::String(digest.clone()));
                Ok(None)
            })?;
    }
    let proposal = read_proposal(_intake, _server_id)?;
    Ok(crate::intake_mcp::McpServerRecord(header, proposal))
}

pub fn revoke_mcp_server(
    _intake: &crate::intake_mcp::IntakeMcp,
    _server_id: &str,
    _principal: &str,
    _rationale: Option<&str>,
) -> Result<crate::intake_mcp::McpServerRecord, wefton_foundation::core_error::WeftonError> {
    let header = crate::intake_core::revoke_intake(
        &_intake._core,
        crate::intake_core::IntakeCollection::McpServers,
        _server_id,
        _principal,
        _rationale,
        (_intake._now)(),
    )?;
    let proposal = read_proposal(_intake, _server_id)?;
    Ok(crate::intake_mcp::McpServerRecord(header, proposal))
}

pub fn replay_mcp_decisions(
    _intake: &crate::intake_mcp::IntakeMcp,
    _project_id: &str,
    _actor: &str,
) -> Result<crate::intake_core::ReplayResult, wefton_foundation::core_error::WeftonError> {
    let core = &_intake._core;
    if _project_id.is_empty() {
        return Err(invalid(
            core,
            "project_id must be a non-empty string",
            "project_id_invalid",
        ));
    }
    if _actor.is_empty() {
        return Err(invalid(
            core,
            "actor must be a non-empty string",
            "actor_invalid",
        ));
    }
    crate::intake_core::replay_intake(
        core,
        crate::intake_core::IntakeCollection::McpServers,
        _project_id,
        _actor,
    )
}

pub fn list_mcp_servers(
    _intake: &crate::intake_mcp::IntakeMcp,
    _project_id: &str,
) -> Result<Vec<crate::intake_mcp::McpServerRecord>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let core = &_intake._core;
    let collection = crate::intake_core::intake_collection_name(
        &crate::intake_core::IntakeCollection::McpServers,
    );
    let rows = core._state.store().list(collection, &|record| {
        record.fields.get("projectId") == Some(&J::String(_project_id.to_string()))
    })?;
    let mut out = Vec::with_capacity(rows.len());
    for stored in &rows {
        let header = crate::intake_core::decode_intake_record(core, stored)?;
        let proposal = decode_proposal(core, &stored.fields)?;
        out.push(crate::intake_mcp::McpServerRecord(header, proposal));
    }
    out.sort_by(|a, b| {
        a.0.created_at
            .cmp(&b.0.created_at)
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    Ok(out)
}

fn read_proposal(
    _intake: &crate::intake_mcp::IntakeMcp,
    _server_id: &str,
) -> Result<crate::intake_mcp::McpProposal, wefton_foundation::core_error::WeftonError> {
    let core = &_intake._core;
    let collection = crate::intake_core::intake_collection_name(
        &crate::intake_core::IntakeCollection::McpServers,
    );
    let stored = core._state.store().get(collection, _server_id)?;
    let stored = stored.ok_or_else(|| {
        wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::NotFound,
            "Intake operation failed",
            &Default::default(),
            &core._held,
        )
    })?;
    decode_proposal(core, &stored.fields)
}

fn decode_proposal(
    _core: &crate::intake_core::IntakeCore,
    _fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<crate::intake_mcp::McpProposal, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue as J};
    let invalid = || {
        wefton_foundation::core_error::wefton_error(
            ErrorCode::IntegrityFailure,
            "Intake operation failed",
            &Default::default(),
            &_core._held,
        )
    };
    let required = |key: &str| match _fields.get(key) {
        Some(J::String(value)) => Ok(value.clone()),
        _ => Err(invalid()),
    };
    let optional = |key: &str| match _fields.get(key) {
        Some(J::String(value)) => Ok(Some(value.clone())),
        None | Some(J::Null) => Ok(None),
        _ => Err(invalid()),
    };
    let strings = |key: &str| match _fields.get(key) {
        Some(J::Array(items)) => items
            .iter()
            .map(|item| match item {
                J::String(value) => Ok(value.clone()),
                _ => Err(invalid()),
            })
            .collect::<Result<Vec<String>, _>>(),
        None => Ok(Vec::new()),
        _ => Err(invalid()),
    };
    let transport = match required("transport")?.as_str() {
        "stdio" => wefton_feature_ports::intake::ServerTransport::Stdio,
        "http" => wefton_feature_ports::intake::ServerTransport::Http,
        "sse" => wefton_feature_ports::intake::ServerTransport::Sse,
        _ => return Err(invalid()),
    };
    let egress = match _fields.get("egress") {
        None | Some(J::Null) => None,
        Some(J::Object(map)) => {
            let hosts = match map.get("allowHosts") {
                Some(J::Array(items)) => items
                    .iter()
                    .map(|item| match item {
                        J::String(value) => Ok(value.clone()),
                        _ => Err(invalid()),
                    })
                    .collect::<Result<Vec<String>, _>>()?,
                _ => return Err(invalid()),
            };
            let ports = match map.get("allowPorts") {
                Some(J::Array(items)) => items
                    .iter()
                    .map(|item| match item {
                        J::Number(wefton_foundation::core_error::JsonNumber::Unsigned(port)) => {
                            u16::try_from(*port).map_err(|_| invalid())
                        }
                        _ => Err(invalid()),
                    })
                    .collect::<Result<Vec<u16>, _>>()?,
                _ => return Err(invalid()),
            };
            let max_bytes = match map.get("maxBytesPerCall") {
                Some(J::Number(wefton_foundation::core_error::JsonNumber::Unsigned(max))) => *max,
                _ => return Err(invalid()),
            };
            Some(wefton_feature_ports::intake::ServerEgress {
                allow_hosts: hosts,
                allow_ports: ports,
                max_bytes_per_call: max_bytes,
            })
        }
        _ => return Err(invalid()),
    };
    Ok(crate::intake_mcp::McpProposal {
        name: required("name")?,
        purpose: required("purpose")?,
        transport,
        command: optional("command")?,
        args: strings("args")?,
        url: optional("url")?,
        env_names: strings("envNames")?,
        tools: strings("tools")?,
        network: optional("network")?.as_deref() == Some("full"),
        project: match optional("projectAccess")? {
            None => wefton_feature_ports::intake::ProjectAccess::None,
            Some(text) => {
                wefton_feature_ports::intake::ProjectAccess::parse(&text).ok_or_else(invalid)?
            }
        },
        egress,
    })
}

fn transport_text(_transport: &wefton_feature_ports::intake::ServerTransport) -> &'static str {
    match _transport {
        wefton_feature_ports::intake::ServerTransport::Stdio => "stdio",
        wefton_feature_ports::intake::ServerTransport::Http => "http",
        wefton_feature_ports::intake::ServerTransport::Sse => "sse",
    }
}

fn invalid(
    _core: &crate::intake_core::IntakeCore,
    _message: &str,
    _reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue as J, wefton_error};
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), J::String(_reason.to_string()));
    wefton_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        _message,
        &details,
        &_core._held,
    )
}

fn invalid_field(
    held: &wefton_foundation::redact::HeldValueRegistry,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    let details = std::collections::BTreeMap::from([(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.to_string()),
    )]);
    wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        message,
        &details,
        held,
    )
}

/// A program name or absolute path: never a shell line, never a path that
/// means another file from another folder.
fn check_command(
    held: &wefton_foundation::redact::HeldValueRegistry,
    value: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let command = check_shell_free(held, value, "command", MAX_COMMAND_CHARS)?;
    if command.chars().any(char::is_whitespace) {
        return Err(invalid_field(
            held,
            "command must be one program; give each argument on its own",
            "command_not_one_program",
        ));
    }
    if command.contains('/') && !command.starts_with('/') {
        return Err(invalid_field(
            held,
            "command must be a program name or an absolute path",
            "command_relative",
        ));
    }
    Ok(command)
}

fn check_args(
    held: &wefton_foundation::redact::HeldValueRegistry,
    command: &str,
    args: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let program = command.rsplit('/').next().unwrap_or(command);
    let shell = matches!(
        program,
        "sh" | "bash" | "zsh" | "dash" | "fish" | "cmd" | "cmd.exe" | "powershell" | "pwsh"
    );
    if shell && args.iter().any(|a| a == "-c" || a == "/c") {
        return Err(invalid_field(
            held,
            "command must be the program itself, not a shell line",
            "command_shell",
        ));
    }
    for (index, arg) in args.iter().enumerate() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(f, v)| (f, Some(v)));
        let flag = flag.to_ascii_lowercase();
        let secret = flag.starts_with('-')
            && !flag.ends_with("-env")
            && !flag.ends_with("-file")
            && [
                "token",
                "secret",
                "password",
                "passwd",
                "api-key",
                "apikey",
                "credential",
            ]
            .iter()
            .any(|word| flag.contains(word));
        let given = inline.map_or_else(
            || {
                args.get(index + 1)
                    .is_some_and(|next| !next.starts_with('-'))
            },
            |value| !value.is_empty(),
        );
        if secret && given {
            return Err(invalid_field(
                held,
                "args must not carry a secret; name an environment variable with --env",
                "secret_value_forbidden",
            ));
        }
    }
    Ok(())
}

pub(crate) fn refuse_secret(
    core: &crate::intake_core::IntakeCore,
    value: &str,
    field: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    refuse_held_secret(&core._held, value, field)
}

fn check_proposal(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _proposal: &crate::intake_mcp::McpProposal,
) -> Result<crate::intake_mcp::McpProposal, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::intake::ServerTransport as T;
    let name = check_name(_held, &_proposal.name)?;
    let purpose = check_purpose(_held, &_proposal.purpose)?;
    let checked_transport = _proposal.transport.clone();
    let (command, args, url) = match checked_transport {
        T::Stdio => {
            if _proposal.url.is_some() {
                return Err(invalid_field(
                    _held,
                    "url applies to http/sse servers, not stdio",
                    "url_unexpected",
                ));
            }
            let command = match _proposal.command.as_deref() {
                Some(value) => check_command(_held, value)?,
                None => {
                    return Err(invalid_field(
                        _held,
                        "command must be single-line text of 1 to 256 characters",
                        "command_invalid",
                    ));
                }
            };
            if _proposal.args.len() > MAX_ARGS {
                return Err(invalid_field(
                    _held,
                    "args must be an array of at most 20 strings",
                    "args_invalid",
                ));
            }
            let mut checked_args = Vec::with_capacity(_proposal.args.len());
            for entry in &_proposal.args {
                checked_args.push(check_shell_free(_held, entry, "args", MAX_ARG_CHARS)?);
            }
            check_args(_held, &command, &checked_args)?;
            (Some(command), checked_args, None)
        }
        T::Http | T::Sse => {
            let url = match _proposal.url.as_deref() {
                Some(value) => check_url(_held, value)?,
                None => {
                    return Err(invalid_field(
                        _held,
                        "url must be an https:// address (http://localhost is allowed for local servers)",
                        "url_invalid",
                    ));
                }
            };
            if _proposal.command.is_some() || !_proposal.args.is_empty() {
                return Err(invalid_field(
                    _held,
                    "command/args apply to stdio servers, not http/sse",
                    "command_unexpected",
                ));
            }
            (None, Vec::new(), Some(url))
        }
    };
    let env_names = check_env_names(_held, &_proposal.env_names)?;
    let tools = check_tools(_held, &_proposal.tools)?;
    // Secrets or the project, never both: the one refusal the approve and
    // the start call too, so the three can never disagree.
    if let Err(reason) = wefton_foundation::program_digest::refuse_secret_with_project(
        !env_names.is_empty(),
        _proposal.project != wefton_feature_ports::intake::ProjectAccess::None,
    ) {
        return Err(invalid_field(
            _held,
            reason,
            "secret_with_project_forbidden",
        ));
    }
    Ok(crate::intake_mcp::McpProposal {
        name,
        purpose,
        transport: checked_transport,
        command,
        args,
        url,
        env_names,
        tools,
        network: _proposal.network,
        project: _proposal.project,
        egress: _proposal.egress.clone(),
    })
}

fn check_name(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _name: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let ok = (1..=MAX_NAME_CHARS).contains(&_name.len())
        && _name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && _name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && _name.len() == _name.chars().count();
    if !ok {
        return Err(invalid_field(
            _held,
            "name must be 1 to 64 characters of lowercase letters, digits and dashes",
            "name_invalid",
        ));
    }
    if _name == "wefton" || _name.starts_with("wefton-") {
        return Err(invalid_field(
            _held,
            "name must not be one of this program's own names",
            "name_reserved",
        ));
    }
    refuse_held_secret(_held, _name, "name")?;
    Ok(_name.to_string())
}

fn check_purpose(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _purpose: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if _purpose.trim().is_empty() || _purpose.len() > MAX_PURPOSE_CHARS {
        return Err(invalid_field(
            _held,
            "purpose must be a non-empty one-line summary of at most 280 characters",
            "purpose_invalid",
        ));
    }
    if _purpose.contains(['\r', '\n']) {
        return Err(invalid_field(
            _held,
            "purpose must be a single line",
            "purpose_multiline",
        ));
    }
    if _purpose.chars().any(char::is_control) {
        return Err(invalid_field(
            _held,
            "purpose must not contain control characters",
            "purpose_invalid",
        ));
    }
    refuse_held_secret(_held, _purpose, "purpose")?;
    Ok(_purpose.to_string())
}

fn check_shell_free(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _value: &str,
    _field: &str,
    _max: usize,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if _value.is_empty() || _value.len() > _max || _value.chars().any(char::is_control) {
        return Err(invalid_field(
            _held,
            &format!("{_field} must be single-line text of 1 to {_max} characters"),
            &format!("{_field}_invalid"),
        ));
    }
    if _value.contains([';', '&', '|', '`', '$']) {
        return Err(invalid_field(
            _held,
            &format!("{_field} must not contain shell characters"),
            &format!("{_field}_shell_chars"),
        ));
    }
    refuse_held_secret(_held, _value, _field)?;
    Ok(_value.to_string())
}

fn check_url(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _url: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if _url.starts_with("https://") {
    } else if let Some(rest) = _url.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.split('@').next_back().unwrap_or("");
        let host = match host.strip_prefix('[') {
            Some(_) => "",
            None => host.split(':').next().unwrap_or(""),
        };
        if host != "localhost" {
            return Err(invalid_field(
                _held,
                "url must be an https:// address (http://localhost is allowed for local servers)",
                "url_invalid",
            ));
        }
    } else {
        return Err(invalid_field(
            _held,
            "url must be an https:// address (http://localhost is allowed for local servers)",
            "url_invalid",
        ));
    }
    let authority = _url
        .split_once("://")
        .map_or("", |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.contains('@') {
        return Err(invalid_field(
            _held,
            "url must not carry a user name or password",
            "url_userinfo",
        ));
    }
    if _url.chars().any(|c| c.is_control() || c.is_whitespace()) || _url.len() > MAX_URL_CHARS {
        return Err(invalid_field(
            _held,
            "url must be a single line of at most 256 characters",
            "url_invalid",
        ));
    }
    refuse_held_secret(_held, _url, "url")?;
    Ok(_url.to_string())
}

/// Names the loader or the sandbox owns: approving one would hand the
/// server the lookup itself (program search, library preload) or this
/// program's own variables.
const RESERVED_ENV_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "GCONV_PATH",
    "HOSTALIASES",
    "LOCPATH",
    "NLSPATH",
    "RES_OPTIONS",
    "TZDIR",
];
const RESERVED_ENV_PREFIXES: &[&str] = &["LD_", "DYLD_", "WEFTON_"];

fn reserved_env_name(_name: &str) -> bool {
    RESERVED_ENV_NAMES.contains(&_name)
        || RESERVED_ENV_PREFIXES
            .iter()
            .any(|prefix| _name.starts_with(prefix))
}

fn check_env_names(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _names: &[String],
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    if _names.len() > MAX_ENV_NAMES {
        return Err(invalid_field(
            _held,
            "envNames must be an array of at most 20 environment variable names",
            "env_names_invalid",
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for name in _names {
        let ok = (2..=MAX_ENV_NAME_CHARS).contains(&name.len())
            && name
                .bytes()
                .next()
                .is_some_and(|first| first.is_ascii_uppercase())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
        if !ok {
            return Err(invalid_field(
                _held,
                "envNames must hold names only (A-Z, 0-9, _)",
                "env_name_invalid",
            ));
        }
        if reserved_env_name(name) {
            return Err(invalid_field(
                _held,
                "envNames must not take PATH, HOME, loader (LD_*) or WEFTON_* names",
                "env_name_reserved",
            ));
        }
        if !seen.insert(name.clone()) {
            return Err(invalid_field(
                _held,
                "envNames holds a duplicate name",
                "env_name_duplicate",
            ));
        }
    }
    Ok(seen.into_iter().collect())
}

fn check_tools(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _tools: &[String],
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    if _tools.len() > MAX_TOOLS {
        return Err(invalid_field(
            _held,
            "tools must be an array of at most 50 tool names",
            "tools_invalid",
        ));
    }
    let mut checked = Vec::with_capacity(_tools.len());
    for name in _tools {
        if name.trim().is_empty()
            || name.len() > MAX_TOOL_CHARS
            || name.chars().any(|c| c.is_control() || c.is_whitespace())
            || name.starts_with("wefton")
        {
            return Err(invalid_field(
                _held,
                "tools must hold non-empty single-line tool names",
                "tool_name_invalid",
            ));
        }
        refuse_held_secret(_held, name, "tools")?;
        checked.push(name.clone());
    }
    Ok(checked)
}

fn refuse_held_secret(
    _held: &wefton_foundation::redact::HeldValueRegistry,
    _value: &str,
    _field: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if secret_shaped(_value) || wefton_foundation::redact::scrub_secrets(_value, _held) != _value {
        return Err(invalid_field(
            _held,
            "field must not contain a secret value or credential assignment; refer to it by environment variable name",
            "secret_value_forbidden",
        ));
    }
    let _ = _field;
    Ok(())
}

/// Whether `_value` looks like a credential: a PEM private-key marker or a
/// known token prefix (`sk-`, `AKIA`, `ghp_`/`gho_`/`ghu_`/`ghs_`/`ghr_`,
/// `github_pat_`, `glpat-`, `xoxb/a/p/r/s-`, `npm_`) with a word tail.
/// Shared by intake refusal and MCP catalog URL checks so both slices use
/// one definition of secret-shaped.
pub(crate) fn secret_shaped(_value: &str) -> bool {
    if _value.contains("-----BEGIN ") && _value.contains("PRIVATE KEY-----") {
        return true;
    }
    let bytes = _value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if starts_at(rest, b"sk-") && boundary_before(bytes, index) {
            let mut next = 3;
            for infix in [b"proj-".as_slice(), b"ant-".as_slice()] {
                if rest[next..].starts_with(infix) {
                    next += infix.len();
                    break;
                }
            }
            if word_len(&rest[next..], b"_-") >= 8 {
                return true;
            }
        }
        if starts_at(rest, b"AKIA") && boundary_before(bytes, index) && rest.len() >= 20 {
            let key = &rest[4..20];
            if key
                .iter()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
                && rest
                    .get(20)
                    .is_none_or(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
            {
                return true;
            }
        }
        for prefix in [
            b"ghp_".as_slice(),
            b"gho_".as_slice(),
            b"ghu_".as_slice(),
            b"ghs_".as_slice(),
            b"ghr_".as_slice(),
        ] {
            if starts_at(rest, prefix)
                && boundary_before(bytes, index)
                && word_len(&rest[prefix.len()..], b"") >= 8
            {
                return true;
            }
        }
        if starts_at(rest, b"github_pat_")
            && boundary_before(bytes, index)
            && word_len(&rest[11..], b"_") >= 8
        {
            return true;
        }
        if starts_at(rest, b"glpat-")
            && boundary_before(bytes, index)
            && word_len(&rest[6..], b"-") >= 8
        {
            return true;
        }
        if rest.len() >= 5
            && rest[0] == b'x'
            && rest[1] == b'o'
            && rest[2] == b'x'
            && matches!(rest[3], b'b' | b'a' | b'p' | b'r' | b's')
            && rest[4] == b'-'
            && boundary_before(bytes, index)
            && word_len(&rest[5..], b"-") >= 8
        {
            return true;
        }
        if starts_at(rest, b"npm_")
            && boundary_before(bytes, index)
            && word_len(&rest[4..], b"") >= 8
        {
            return true;
        }
        index += 1;
    }
    false
}

fn boundary_before(_bytes: &[u8], _index: usize) -> bool {
    _index == 0 || !(_bytes[_index - 1].is_ascii_alphanumeric() || _bytes[_index - 1] == b'_')
}

fn word_len(_bytes: &[u8], _extra: &[u8]) -> usize {
    _bytes
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric() || _extra.contains(byte))
        .count()
}

fn starts_at(_haystack: &[u8], _needle: &[u8]) -> bool {
    _haystack.len() >= _needle.len() && _haystack[.._needle.len()] == *_needle
}

/// The servers a session may be offered: approved, with the decision on
/// record, not revoked, not expired. A program server also needs the file
/// recorded at approval.
pub fn approved_servers(
    _intake: &crate::intake_mcp::IntakeMcp,
    _project_id: &str,
) -> Result<Vec<crate::intake_mcp::McpServerRecord>, wefton_foundation::core_error::WeftonError> {
    let mut approved = Vec::new();
    for record in list_mcp_servers(_intake, _project_id)? {
        if crate::intake_core::is_effective(&record.0)
            && (record.1.transport != wefton_feature_ports::intake::ServerTransport::Stdio
                || resolved_program(_intake, &record.0.id)?.is_some())
        {
            approved.push(record);
        }
    }
    Ok(approved)
}

/// Whether another record of the project already carries an approved
/// decision under this name. Both the pre-check and the in-lock re-check
/// ask this, so an approval committed inside the lock blocks a concurrent
/// second approval even before its program digest or durable audit lands.
pub fn same_name_approved(
    _intake: &crate::intake_mcp::IntakeMcp,
    _project_id: &str,
    _id: &str,
    _name: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    Ok(list_mcp_servers(_intake, _project_id)?.iter().any(|other| {
        other.0.id != _id
            && other.1.name == _name
            && other.0.decision == wefton_feature_ports::intake::IntakeState::Approved
    }))
}

pub fn assert_tool_allowed(
    _record: &crate::intake_mcp::McpServerRecord,
    _tool: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if crate::intake_core::is_effective(&_record.0) && _record.1.tools.iter().any(|t| t == _tool) {
        return Ok(());
    }
    let details = std::collections::BTreeMap::from([(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String("tool_not_approved".to_string()),
    )]);
    Err(wefton_foundation::core_error::wefton_error(
        wefton_foundation::core_error::ErrorCode::Forbidden,
        "the tool is not on the approved list",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    ))
}

/// The file a program server was approved for: its full path and digest.
pub fn resolved_program(
    intake: &crate::intake_mcp::IntakeMcp,
    server_id: &str,
) -> Result<Option<(String, String)>, wefton_foundation::core_error::WeftonError> {
    let core = &intake._core;
    let collection = crate::intake_core::intake_collection_name(
        &crate::intake_core::IntakeCollection::McpServers,
    );
    let Some(row) = core._state.store().get(collection, server_id)? else {
        return Ok(None);
    };
    let text = |key: &str| match row.fields.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    Ok(text("resolvedCommand").zip(text("commandDigest")))
}

/// The program the command names now, with its digest.
fn resolve_program(
    held: &wefton_foundation::redact::HeldValueRegistry,
    command: &str,
) -> Result<(String, String), wefton_foundation::core_error::WeftonError> {
    wefton_foundation::program_digest::resolve(
        command,
        wefton_foundation::program_digest::MAX_PROGRAM_BYTES,
    )
    .ok_or_else(|| {
        invalid_field(
            held,
            "command is not an executable file on this machine",
            "command_not_found",
        )
    })
}
