use std::io::Write;

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::WeftonError;

use crate::n01_commands::shared::{
    Flags, canonical_actor_of, io_failure, not_found_refusal, usage, with_services,
};

#[allow(missing_docs)]
pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if args.get(1).is_some_and(|verb| verb == "send") {
        return super::message_send::run(args, context, out);
    }
    if args.get(1).is_some_and(|verb| verb == "resend") {
        return super::message_resend::run(args, context, out);
    }
    if args.get(1).is_some_and(|verb| verb == "show") {
        let flags = Flags::parse_declared(
            args.get(1..).unwrap_or_default(),
            wefton_feature_ports::commands::flags::MESSAGE_SHOW,
        )?;
        let [_verb, id] = flags.words.as_slice() else {
            return Err(usage(
                "usage: wefton message show <message-id> --project <id> --actor <actor>",
            ));
        };
        let actor = flags.actor(context)?;
        let project = flags.project_required(context).map_err(|_| {
            usage("usage: wefton message show <message-id> --project <id> --actor <actor>")
        })?;
        // The same guard as `inbox`, at the read boundary: a person or
        // the leader of record (with the live lease) reads the leader's
        // messages; a seat reads its own; everybody else is refused,
        // and the refusal is written to the audit log.
        let shown = with_services(context, Some(&project), |set, _| {
            let state = set
                .state_inputs()
                .ok_or_else(|| usage("message show is unavailable"))?
                .state
                .clone();
            let store = state.project_store(&project)?;
            let principal = crate::commands::inbox::inbox_command::principal(&actor);
            let reader = crate::commands::inbox::inbox_command::reader(&state, &project, &principal)?;
            let row = store.get("messages", id).map_err(|e| wefton_messages::reader::read_error("messages",e))?;
            let Some(row) = row.filter(|row| reader.may_read(Some(row))) else {
                let held = wefton_foundation::redact::held_value_registry();
                if let Ok(event) = wefton_state_ports::audit::sanitize_audit_event(
                    &actor,
                    "message.show.refused",
                    &wefton_foundation::core_error::JsonValue::String(project.clone()),
                    &wefton_foundation::core_error::JsonValue::String(id.clone()),
                    &wefton_foundation::core_error::JsonValue::Object(
                        [(
                            "reason".to_string(),
                            wefton_foundation::core_error::JsonValue::String(
                                "message_show_forbidden".to_string(),
                            ),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                    &held,
                ) {
                    state.audit().append(&event, &mut |_| {})?;
                }
                return Err(wefton_foundation::core_error::WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::Forbidden,
                    message: "Only a human, the project leader, or a seat named by this message may read it / 僅人員、專案領導者或此訊息所指席位可讀取".into(),
                    details: [(
                        "reason".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            "message_show_forbidden".into(),
                        ),
                    )]
                    .into(),
                });
            };
            use wefton_contracts::outside_text::{Outside, Screen};
            let sender = match row.fields.get("from") {
                Some(wefton_foundation::core_error::JsonValue::String(from)) => from.as_str(),
                _ => "system",
            };
            let advice = crate::leader_queue::Advice::new(&project, &context.data_dir, Some(&actor));
            let body = match advice.notice(&row) {
                Some((text, _)) => Screen::steps(&text, &|cmd| {
                    crate::next_commands::command_at_data_dir(cmd, &context.data_dir, &context.data_source)
                }),
                None => crate::leader_queue::message_body(&row),
            };
            let whole = Screen::words(Outside::read(body), Some(Outside::read(sender)), usize::MAX);
            if flags.has("json") {
                Ok(Screen::json(&serde_json::json!({"id": id, "text": whole}).to_string()))
            } else {
                Ok(whole)
            }
        })
        .map_err(not_found_refusal)?;
        writeln!(out, "{shown}").map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    use wefton_feature_ports::commands::flags::{MESSAGE, MESSAGE_SETTLE};
    let declared = if args.get(1).is_some_and(|verb| verb == "settle") {
        MESSAGE_SETTLE
    } else {
        MESSAGE
    };
    let flags = Flags::parse_declared(args.get(1..).unwrap_or_default(), declared)?;
    let [verb, id] = flags.words.as_slice() else {
        return Err(usage(
            "usage: wefton message <send|show|withdraw|retry|settle|resend> ... --actor <actor>",
        ));
    };
    let actor = flags.actor(context)?;
    let outcome = flags.value("outcome");
    // One word for one thing: the guide's seat name counts as the actor.
    // These verbs name no project; an ambiguous name passes through as before.
    let value = with_services(context, None, |_, messages| {
        let actor = canonical_actor_of(messages, &actor, None);
        match verb.as_str() {
        "withdraw" => messages.withdraw_message(id, &actor, "withdrawn_by_sender"),
        "retry" => messages.retry_message(id, &actor),
        "settle" => match outcome {
            Some(outcome) => messages.settle_uncertain_message(id, &actor, outcome),
            None => Err(usage(
                "usage: wefton message settle <message-id> --outcome <done|dropped> --actor <actor>",
            )),
        },
        _ => Err(usage(
            "usage: wefton message <send|show|withdraw|retry|settle|resend> ... --actor <actor>",
        )),
        }
    })
    .map_err(not_found_refusal)?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&value)
    )
    .map_err(io_failure)?;
    Ok(ExitCode::Success)
}
