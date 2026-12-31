//! `skill` on Linux. Windows does not register it: agents there get no
//! skills folder yet.
use crate::n01_commands::shared::{inputs_of, io_failure, not_found_refusal, with_services};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_cli::skill_cli::SkillCommand;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Adding and removing is the leader's or a person's, never an agent's in its
/// sandbox; looking is everybody's.
fn authorized(command: &SkillCommand, context: &GlobalContext) -> Result<String, WeftonError> {
    let (project, actor) = match command {
        SkillCommand::Add(args) => (&args.project, &args.actor),
        SkillCommand::Remove(args) => (&args.project, &args.actor),
        SkillCommand::List(_) | SkillCommand::Route(_) => return Ok(String::new()),
    };
    if let Some(signal) = crate::red_list_command::detect_sandbox_or_worker_mode(context) {
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: format!(
                "refused inside a sandbox ({signal}); write `Proposal: skill <folder>: <why>` in your report and your leader gets the command / 沙盒內拒絕執行（{signal}）；請在報告寫 `Proposal: skill <資料夾>: <理由>`，負責人會收到命令"
            ),
            details: [(
                "reason".into(),
                JsonValue::String("skill_in_sandbox".into()),
            )]
            .into(),
        });
    }
    crate::red_list_command::authorize_leader(
        &context.data_dir,
        actor.clone().or_else(|| context.actor.clone()),
        Some(project),
        context.data_source == "worker-cli",
    )
}

pub(crate) fn skill(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(result) = super::fast_read::try_fast(argv, context, out) {
        return result;
    }
    let command = wefton_cli::skill_cli::parse_skill_command(argv.get(1..).unwrap_or_default())?;
    let actor = authorized(&command, context)?;
    let lines = with_services(context, None, |set, _| {
        let (state, _) = inputs_of(set)?;
        crate::app_entry::skill_command::run(
            state.state.as_ref(),
            &context.data_dir,
            &command,
            &actor,
        )
    })
    .map_err(not_found_refusal)?;
    for line in &lines {
        writeln!(out, "{line}").map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}
