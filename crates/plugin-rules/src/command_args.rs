#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginSubcommand {
    Scan,
    List,
    Install,
    Refresh,
    Enable,
    Disable,
    Uninstall,
    ProbeLocal,
    Probe,
    StateDir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorForm {
    Human(String),
    Agent(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCommandArgs {
    pub subcommand: crate::command_args::PluginSubcommand,
    pub plugin_id: Option<String>,
    pub plugin_ids: Vec<String>,
    pub name: Option<String>,
    pub dirs: Vec<String>,
    pub actor: Option<String>,
    pub approve: Option<String>,
    pub flags: Vec<String>,
    pub timeout_ms: Option<u64>,
    pub project: Option<String>,
    pub sandbox: Option<String>,
    pub all: bool,
}

pub fn parse_actor(
    _actor: &str,
) -> Result<crate::command_args::ActorForm, wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if let Some(name) = _actor.strip_prefix("human:")
        && !name.trim().is_empty()
    {
        return Ok(crate::command_args::ActorForm::Human(name.to_owned()));
    }
    if let Some(id) = _actor.strip_prefix("agent:")
        && !id.is_empty()
        && id.chars().all(|c| !c.is_whitespace())
    {
        return Ok(crate::command_args::ActorForm::Agent(id.to_owned()));
    }
    Err(WeftonError {
        code: ErrorCode::InvalidInput,
        message: "unknown actor form (未知的 actor 形式)".to_owned(),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String("unknown_actor_form".to_owned()),
        )]),
    })
}

pub fn is_human_actor(_actor: &str) -> bool {
    _actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.trim().is_empty())
}

pub fn validate_plugin_command_args(
    _args: &crate::command_args::PluginCommandArgs,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let invalid = |reason: &str, message: &str| WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))]),
    };
    let require_id = |label: &str| {
        if _args.plugin_id.as_deref().is_none_or(|id| id.is_empty()) {
            return Err(invalid(
                "missing_plugin_id",
                &format!("plugins {label} needs <id> (plugins {label} 需要 <id>)"),
            ));
        }
        Ok(())
    };
    match _args.subcommand {
        crate::command_args::PluginSubcommand::Scan => {
            if _args.dirs.is_empty() {
                return Err(invalid(
                    "missing_scan_dirs",
                    "plugins scan needs at least one <dir> (plugins scan 需要至少一個 <dir>)",
                ));
            }
            Ok(())
        }
        crate::command_args::PluginSubcommand::List => Ok(()),
        crate::command_args::PluginSubcommand::Install => {
            require_id("install")?;
            if _args
                .approve
                .as_deref()
                .is_none_or(|approve| !is_human_actor(approve))
            {
                return Err(invalid(
                    "missing_human_approval",
                    "plugins install needs --approve human:<name> (plugins install 需要 --approve human:<name>)",
                ));
            }
            Ok(())
        }
        crate::command_args::PluginSubcommand::Refresh => {
            let has_ids = !_args.plugin_ids.is_empty();
            if has_ids == _args.all {
                return Err(invalid(
                    "bad_refresh_target",
                    "plugins refresh needs <id...> or --all (plugins refresh 需要 <id...> 或 --all)",
                ));
            }
            let agent_refresh = _args.actor.as_deref().is_some_and(is_agent_actor)
                && _args.approve.as_deref().is_some_and(is_agent_actor);
            if !agent_refresh
                && _args
                    .actor
                    .as_deref()
                    .is_none_or(|actor| !is_human_actor(actor))
            {
                return Err(invalid(
                    "missing_human_actor",
                    "plugins refresh needs --actor human:<name> (plugins refresh 需要 --actor human:<name>)",
                ));
            }
            Ok(())
        }
        crate::command_args::PluginSubcommand::Enable => require_id("enable"),
        crate::command_args::PluginSubcommand::Disable => require_id("disable"),
        crate::command_args::PluginSubcommand::Uninstall => {
            require_id("uninstall")?;
            if _args
                .actor
                .as_deref()
                .is_none_or(|actor| !is_human_actor(actor))
            {
                return Err(invalid(
                    "missing_human_actor",
                    "plugins uninstall needs --actor human:<name> (plugins uninstall 需要 --actor human:<name>)",
                ));
            }
            Ok(())
        }
        crate::command_args::PluginSubcommand::ProbeLocal => {
            if _args.name.as_deref().is_none_or(|name| name.is_empty()) {
                return Err(invalid(
                    "missing_probe_name",
                    "plugins probe-local needs <name> (plugins probe-local 需要 <name>)",
                ));
            }
            Ok(())
        }
        crate::command_args::PluginSubcommand::Probe => {
            require_id("probe")?;
            validate_probe_args(_args)
        }
        crate::command_args::PluginSubcommand::StateDir => require_id("state-dir"),
    }
}

fn is_agent_actor(_actor: &str) -> bool {
    _actor
        .strip_prefix("agent:")
        .is_some_and(|id| !id.is_empty() && id.chars().all(|c| !c.is_whitespace()))
}

pub fn validate_probe_args(
    _args: &crate::command_args::PluginCommandArgs,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let invalid = |reason: &str, message: &str| WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason.to_owned()))]),
    };
    if _args
        .actor
        .as_deref()
        .is_none_or(|actor| !is_human_actor(actor))
    {
        return Err(invalid(
            "missing_human_actor",
            "probe needs --actor human:<name> (probe 需要 --actor human:<name>)",
        ));
    }
    if _args.project.is_some() && _args.sandbox.is_some() {
        return Err(invalid(
            "project_and_sandbox",
            "probe takes --project or --sandbox, not both (probe 只能使用 --project 或 --sandbox 其中之一)",
        ));
    }
    if _args.timeout_ms.is_some_and(|timeout| timeout == 0) {
        return Err(invalid(
            "bad_timeout",
            "timeoutMs must be a positive integer of milliseconds (timeoutMs 必須是正整數毫秒)",
        ));
    }
    Ok(())
}

pub fn default_probe_timeout_ms() -> u64 {
    10_000
}
