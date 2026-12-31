use super::{GroupEntry, WindowsState};

#[cfg(any(target_os = "linux", windows))]
use crate::context_defaults;

#[cfg(all(target_os = "linux", feature = "stall-zero-c"))]
#[path = "../result_command.rs"]
pub(crate) mod result_command;

#[cfg(any(target_os = "linux", windows))]
fn result_dispatch(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    use crate::n01_commands::shared::Flags;
    use wefton_contracts::stall_zero::ResultDisposition;
    let usage = || {
        context_defaults::usage_error(
            "usage: wefton result ack --project P --actor A --result ID --disposition reviewed|deferred --reason TEXT",
        )
    };
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::RESULT_ACK,
    )
    .map_err(|_| usage())?;
    if flags.words != ["ack"] {
        return Err(usage());
    }
    let project = flags.project_required(context).map_err(|_| usage())?;
    let actor = flags.actor(context).map_err(|_| usage())?;
    let id = flags.value("result").ok_or_else(usage)?;
    let disposition = match flags.value("disposition") {
        Some("reviewed") => ResultDisposition::Reviewed,
        Some("deferred") => ResultDisposition::Deferred,
        _ => return Err(usage()),
    };
    let reason = flags
        .value("reason")
        .filter(|reason| !reason.trim().is_empty())
        .ok_or_else(usage)?;
    #[cfg(all(target_os = "linux", feature = "stall-zero-c"))]
    if let Some(ack) = result_command::ACK {
        return ack(context, &project, &actor, id, disposition, reason, out);
    }
    let _ = (project, actor, id, disposition, reason, out);
    Err(wefton_feature_ports::stall_zero::unavailable())
}

pub(super) fn entry() -> GroupEntry {
    #[cfg(target_os = "linux")]
    let linux = Some(result_dispatch as super::OutputHandler);
    #[cfg(not(target_os = "linux"))]
    let linux = None;
    #[cfg(any(target_os = "linux", windows))]
    let windows = Some(result_dispatch as super::OutputHandler);
    #[cfg(not(any(target_os = "linux", windows)))]
    let windows = None;
    GroupEntry {
        group: "result",
        linux,
        windows,
        windows_state: WindowsState::Native,
    }
}
