use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use super::{SessionRunOptions, SessionStopOptions, flag_syntax, usage_error};
use wefton_feature_ports::commands::flags::{
    Flag, SESSION_RUN, SESSION_STOP, find, missing_required,
};
use wefton_foundation::core_error::WeftonError;

type Options = (BTreeMap<&'static str, String>, BTreeSet<&'static str>);

fn parse_options(
    mut args: &[String],
    subcommand: &str,
    flags: &[Flag],
) -> Result<Options, WeftonError> {
    let mut values = BTreeMap::new();
    let mut switches = BTreeSet::new();
    while let Some(arg) = args.first() {
        if !arg.starts_with("--") {
            return Err(usage_error(
                &format!("session {subcommand} flags must start with --"),
                "unexpected_positional",
            ));
        }
        let (key, inline) = flag_syntax::split_flag(arg);
        if key == "json" && inline.is_none() {
            args = &args[1..];
            continue;
        }
        match find(flags, key) {
            Some(flag) if flag.value.is_some() => {
                let value = flag_syntax::take_value(key, inline, &mut args)?;
                values.insert(flag.name, value);
            }
            Some(flag) if inline.is_none() => {
                switches.insert(flag.name);
                args = &args[1..];
            }
            _ => {
                return Err(usage_error(
                    &format!("unknown option --{key} / 未知選項 --{key}"),
                    "unknown_flag",
                ));
            }
        }
    }
    Ok((values, switches))
}

pub(super) fn parse_run_flags(args: &[String]) -> Result<SessionRunOptions, WeftonError> {
    let (mut values, switches) = parse_options(args, "run", SESSION_RUN)?;
    let no_instructions = switches.contains("no-instructions");
    if missing_required(SESSION_RUN, |name| {
        values.get(name).is_some_and(|v| !v.is_empty())
    })
    .is_some()
    {
        return Err(usage_error(
            "session run needs --agent <agentId>",
            "missing_agent",
        ));
    }
    let agent = values.remove("agent").expect("required session agent");
    let context = match values.get("context") {
        Some(value) => Some(flag_syntax::parse_context_policy(value)?),
        None => None,
    };
    if values.contains_key("instructions") && no_instructions {
        return Err(usage_error(
            "session run takes --instructions or --no-instructions, not both",
            "instructions_flags_conflict",
        ));
    }
    let actor = values.remove("actor");
    if let Some(ref actor_ref) = actor
        && !flag_syntax::actor_valid(actor_ref)
    {
        return Err(usage_error(
            "--actor must be human:<name> or agent:<id>",
            "actor_invalid",
        ));
    }
    let poll_ms = match values.get("poll-ms") {
        Some(value) => Some(flag_syntax::parse_positive_u64("--poll-ms", value)?),
        None => None,
    };
    let max_hops = match values.get("max-hops") {
        Some(value) => Some(flag_syntax::parse_positive_u64("--max-hops", value)?),
        None => None,
    };

    Ok(SessionRunOptions {
        agent,
        project: values.remove("project"),
        write: switches.contains("write"),
        actor,
        model: values.remove("model"),
        effort: values.remove("effort"),
        poll_ms,
        max_hops,
        idle_exit_ms: None,
        instructions: values.remove("instructions").map(PathBuf::from),
        no_instructions,
        once: switches.contains("once"),
        fresh: switches.contains("fresh"),
        context,
        ignore_quota: switches.contains("ignore-quota"),
        run_id: values.remove("run-id"),
        data_dir: values.remove("data-dir").map(PathBuf::from),
    })
}

pub(super) fn parse_stop_flags(args: &[String]) -> Result<SessionStopOptions, WeftonError> {
    let (mut values, switches) = parse_options(args, "stop", SESSION_STOP)?;
    if let Some(name) = missing_required(SESSION_STOP, |name| {
        values
            .get(name)
            .is_some_and(|value| name != "agent" || !value.is_empty())
    }) {
        let reason = if name == "agent" {
            "missing_agent"
        } else {
            "missing_actor"
        };
        return Err(usage_error(
            "session stop needs --agent and --actor",
            reason,
        ));
    }
    let agent = values.remove("agent").expect("required session agent");
    let actor = values.remove("actor").expect("required session actor");
    if !flag_syntax::actor_valid(&actor) {
        return Err(usage_error(
            "--actor must be human:<name> or agent:<id>",
            "actor_invalid",
        ));
    }
    let grace = match values.get("grace") {
        Some(value) => {
            let secs = flag_syntax::parse_positive_u64("--grace", value)?;
            if secs > super::host_stop::MAX_GRACE_SECS {
                return Err(usage_error(
                    &format!(
                        "--grace exceeds the {} second maximum / --grace 不得超過 {} 秒",
                        super::host_stop::MAX_GRACE_SECS,
                        super::host_stop::MAX_GRACE_SECS
                    ),
                    "grace_too_large",
                ));
            }
            Some(Duration::from_secs(secs))
        }
        None => None,
    };

    Ok(SessionStopOptions {
        agent,
        actor,
        project: values.remove("project"),
        grace,
        force_unconfirmed: switches.contains("force-unconfirmed"),
        data_dir: values.remove("data-dir").map(PathBuf::from),
    })
}
