use wefton_feature_ports::{commands::GlobalContext, sessions::SessionService};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_sessions::session_command::{
    ParsedSessionCommand, dispatch_session_command, parse_session_command,
};

pub(crate) fn check_quota_override(
    options: &wefton_sessions::session_command::SessionRunOptions,
    context: &GlobalContext,
) -> Result<(), WeftonError> {
    if options.ignore_quota
        && (!options
            .actor
            .as_deref()
            .or(context.actor.as_deref())
            .is_some_and(wefton_cli::cli_context::is_valid_human_actor)
            || context
                .actor
                .as_deref()
                .is_some_and(|actor| actor.starts_with("agent:"))
            || !wefton_cli::cli_context::outside_sandbox())
    {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "Only a person on the host may use --ignore-quota. Run wefton usage status to check the quota. / 只有主機上的本人可使用 --ignore-quota。請用 wefton usage status 查看配額。".into(),
            details: [("reason".into(), wefton_foundation::core_error::JsonValue::String("quota_override_person_only".into()))].into(),
        });
    }
    Ok(())
}

pub(crate) fn dispatch(
    argv: &[String],
    context: &GlobalContext,
    sessions: &dyn SessionService,
    on_event: &mut dyn FnMut(wefton_foundation::redact::RedactedEvent),
) -> Result<i32, WeftonError> {
    let Some((group, rest)) = argv.split_first() else {
        return Err(invalid_command());
    };
    if group != "session" {
        return Err(invalid_command());
    }
    // Who is calling is decided here, as in the installed registry: a bound
    // agent acts as itself (naming anyone else refuses); a person names
    // --actor, which the flags layer still requires. The service wall below
    // judges the resolved actor; this only names it.
    let owned;
    let argv: &[String] = match wefton_cli::caller::admit(argv, &wefton_cli::caller::binding()) {
        Err(error) => return Err(error),
        Ok(Some(actor))
            if rest
                .iter()
                .all(|word| word != "--actor" && !word.starts_with("--actor=")) =>
        {
            let mut patched = Vec::with_capacity(argv.len() + 2);
            patched.push(group.clone());
            let mut words = rest.iter().cloned();
            if let Some(sub) = words.next() {
                patched.push(sub);
            }
            patched.push("--actor".to_owned());
            patched.push(actor);
            patched.extend(words);
            owned = patched;
            &owned
        }
        Ok(_) => argv,
    };
    let Some((_, rest)) = argv.split_first() else {
        return Err(invalid_command());
    };
    let mut command = parse_session_command(rest)?;
    if let ParsedSessionCommand::Run(options) = &mut command {
        if options
            .data_dir
            .as_ref()
            .is_some_and(|root| root != &context.data_dir)
        {
            return Err(invalid_command());
        }
        if options.project.is_none() {
            options.project.clone_from(&context.project);
        }
        if options.actor.is_none() {
            options.actor.clone_from(&context.actor);
        }
        check_quota_override(options, context)?;
    }
    if let ParsedSessionCommand::Stop(options) = &command
        && options
            .data_dir
            .as_ref()
            .is_some_and(|root| root != &context.data_dir)
    {
        return Err(invalid_command());
    }
    // A person at a terminal counts only outside every sandbox and worker
    // mode: inside, only a bound agent identity (already resolved into
    // --actor above) may stop or run. The refusal names the leader, like
    // the service wall would.
    let (actor, action, project) = match &command {
        ParsedSessionCommand::Stop(options) => (
            Some(options.actor.as_str()),
            "session stop",
            options.project.as_deref(),
        ),
        ParsedSessionCommand::Run(options) => (
            options.actor.as_deref(),
            "session run",
            options.project.as_deref(),
        ),
    };
    if actor.is_some_and(wefton_policy_rules::rbac::is_human_principal)
        && !wefton_cli::cli_context::outside_sandbox()
    {
        return Err(wefton_policy_rules::lead::leader_required(
            action, project, None,
        ));
    }
    let result = dispatch_session_command(&command, sessions, on_event);
    // No release here: `session run` exits next, and the exit guard in
    // `main` takes the run slice when it is empty. A runner that runs
    // keeps its slice until `runner stop`.
    result
}

fn invalid_command() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid session command or data root".into(),
        details: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };
    #[test]
    fn malformed_command_and_conflicting_root_refuse_before_service_dispatch() {
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let sessions = service_handles(&graph);
        let context = GlobalContext {
            data_dir: "/selected".into(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        for args in [
            vec!["other"],
            vec!["session", "run", "--agent", "a", "--data-dir", "/other"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert_eq!(
                dispatch(&args, &context, &sessions, &mut |_| {})
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidInput
            );
        }
    }
}
