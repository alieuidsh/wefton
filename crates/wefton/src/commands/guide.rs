//! `guide`: print the first run or one situation.
use super::{GroupEntry, WindowsState};
use crate::n01_commands::shared::io_failure;
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::{
    GlobalContext,
    guide::{FIRST_RUN_ZH, page},
};
use wefton_foundation::core_error::WeftonError;

fn guide(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = crate::n01_commands::shared::Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::GUIDE,
    )?;
    let traditional = wefton_cli::ui_text::lang() == wefton_cli::cli_output::Language::ZhTw
        && wefton_cli::sandbox_role::answer().evidence.is_none();
    let unknown = || {
        crate::n01_commands::shared::usage(
            "Unknown guide topic. Run wefton guide to list topics. / 未知的指南主題。請執行 wefton guide 查看主題。",
        )
    };
    let text = match flags.words.as_slice() {
        [] if traditional => FIRST_RUN_ZH,
        [] => wefton_cli::help_detail::leader_guide_text(),
        [name] => {
            let topic = page(name).ok_or_else(unknown)?;
            if traditional {
                topic.traditional
            } else {
                topic.english
            }
        }
        _ => return Err(unknown()),
    };
    if (flags.words.is_empty() || flags.words == ["review"] || flags.words == ["ledger"])
        && let Some(project) = crate::context_defaults::optional_project(None, context)
        && let Some(command) =
            crate::leader_queue::Advice::new(&project, &context.data_dir, context.actor.as_deref())
                .guide_command()
    {
        let command = crate::next_commands::command_at_data_dir(
            command,
            &context.data_dir,
            &context.data_source,
        );
        let label = if traditional {
            "審查的下一步"
        } else {
            "Next review step"
        };
        writeln!(out, "{label}: `{command}`\n").map_err(io_failure)?;
        for line in text.lines() {
            if (line.contains("wefton review promote --task")
                || line.contains("wefton review integrate")
                || line.contains("wefton review bisect"))
                && (command.contains("review integrate")
                    || command.contains("--batch")
                    || command.contains("integration:"))
            {
                continue;
            }
            if line.contains("wefton review assign") {
                if let Some((_, rest)) = line.split_once(". Never ask") {
                    writeln!(out, "- Never ask{rest}").map_err(io_failure)?;
                }
            } else {
                writeln!(out, "{line}").map_err(io_failure)?;
            }
        }
    } else {
        write!(out, "{text}").map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "guide",
        linux: Some(guide),
        windows: Some(guide),
        windows_state: WindowsState::Native,
    }
}

#[cfg(test)]
mod guide_map;
