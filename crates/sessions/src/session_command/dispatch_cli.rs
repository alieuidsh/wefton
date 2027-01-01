use super::*;
pub fn dispatch_session_command(
    _command: &crate::session_command::ParsedSessionCommand,
    _sessions: &dyn wefton_feature_ports::sessions::SessionService,
    _on_event: &mut dyn FnMut(wefton_foundation::redact::RedactedEvent),
) -> Result<i32, wefton_foundation::core_error::WeftonError> {
    dispatch_session_command_with_id(_command, _sessions, _on_event, None)
}

pub fn dispatch_session_command_with_id(
    _command: &crate::session_command::ParsedSessionCommand,
    _sessions: &dyn wefton_feature_ports::sessions::SessionService,
    _on_event: &mut dyn FnMut(wefton_foundation::redact::RedactedEvent),
    dispatch_id: Option<&str>,
) -> Result<i32, wefton_foundation::core_error::WeftonError> {
    match _command {
        ParsedSessionCommand::Run(options) => {
            let request = wefton_feature_ports::sessions::SessionHostRequest {
                agent: options.agent.clone(),
                project: options.project.clone(),
                write: options.write,
                actor: options.actor.clone(),
                model: options.model.clone(),
                effort: options.effort.clone(),
                poll_ms: options.poll_ms,
                max_hops: options.max_hops,
                idle_exit_ms: options.idle_exit_ms,
                instructions: options.instructions.clone(),
                no_instructions: options.no_instructions,
                once: options.once,
                fresh: options.fresh,
                context: options.context.clone(),
                ignore_quota: options.ignore_quota,
                operation_budget_ms: None,
                run_id: options.run_id.clone(),
                data_dir: options.data_dir.clone(),
            };
            let outcome = if let Some(dispatch_id) = dispatch_id {
                _sessions.run_host_dispatch(&request, dispatch_id)?
            } else {
                _sessions.run_host(&request)?
            };
            for notice in outcome.notices {
                use wefton_feature_ports::sessions::SessionHostNotice;
                let fields = JsonValue::Object(match notice {
                    SessionHostNotice::WorktreeMoved {
                        moved_to,
                        show_command,
                    } => [
                        ("reason".into(), JsonValue::String("worktree_moved".into())),
                        ("movedTo".into(), JsonValue::String(moved_to)),
                        ("showCommand".into(), JsonValue::String(show_command)),
                    ]
                    .into(),
                    SessionHostNotice::PrefixUnavailable { agent, turn } => [
                        (
                            "reason".into(),
                            JsonValue::String("prompt_prefix_unavailable".into()),
                        ),
                        ("agentId".into(), JsonValue::String(agent)),
                        ("turnId".into(), JsonValue::String(turn)),
                    ]
                    .into(),
                });
                _on_event(wefton_foundation::redact::redact_for_sink(
                    wefton_foundation::redact::RedactionDestination::Ui,
                    &fields,
                    &held_value_registry(),
                ));
            }
            if let Some(signal) = outcome.l1_instruction_file_signal {
                let fields = JsonValue::Object(
                    [
                        ("reason".into(), JsonValue::String(signal.reason.into())),
                        ("runtime_id".into(), JsonValue::String(signal.runtime_id)),
                        (
                            "message_en".into(),
                            JsonValue::String(signal.message_en.into()),
                        ),
                        (
                            "message_zh_tw".into(),
                            JsonValue::String(signal.message_zh_tw.into()),
                        ),
                    ]
                    .into(),
                );
                _on_event(wefton_foundation::redact::redact_for_sink(
                    wefton_foundation::redact::RedactionDestination::Ui,
                    &fields,
                    &held_value_registry(),
                ));
            }
            if let Some(restarted) = outcome.conversation_restarted {
                let fields = JsonValue::Object(
                    [
                        ("reason".into(), JsonValue::String(restarted.reason.into())),
                        ("runtime_id".into(), JsonValue::String(restarted.runtime_id)),
                        ("message_en".into(), JsonValue::String(restarted.message_en)),
                        (
                            "message_zh_tw".into(),
                            JsonValue::String(restarted.message_zh_tw),
                        ),
                    ]
                    .into(),
                );
                _on_event(wefton_foundation::redact::redact_for_sink(
                    wefton_foundation::redact::RedactionDestination::Ui,
                    &fields,
                    &held_value_registry(),
                ));
            }
            Ok(0)
        }
        ParsedSessionCommand::Stop(options) => {
            // Shape only: authority (including --force-unconfirmed) is
            // decided by the service, where the top authority stops any
            // session and anybody else is refused.
            if !flag_syntax::actor_valid(&options.actor) {
                return Err(wefton_error(
                    ErrorCode::Forbidden,
                    "actor authorization cannot be established",
                    &BTreeMap::new(),
                    &held_value_registry(),
                ));
            }
            let _ = options.data_dir.as_ref();
            let value = _sessions.stop_session(
                &options.agent,
                &options.actor,
                options.project.as_deref(),
                options.grace,
                options.force_unconfirmed,
            )?;
            let exit = match &value {
                JsonValue::Object(fields)
                    if matches!(fields.get("stopped"), Some(JsonValue::Bool(true)))
                        || matches!(fields.get("reason"), Some(JsonValue::String(reason)) if reason == "no_running_session") =>
                {
                    0
                }
                _ => 1,
            };
            _on_event(wefton_foundation::redact::redact_for_sink(
                wefton_foundation::redact::RedactionDestination::Ui,
                &value,
                &held_value_registry(),
            ));
            Ok(exit)
        }
    }
}
