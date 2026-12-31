//! `agent` on Windows: spawn, ask (with `--run` the turn runs inline through the
//! Windows one-turn session path), retire, set-model and resume, on the same
//! agent services Linux uses.
use crate::win_check::{
    agent_refusal, win_agent_ask, win_agent_resume, win_agent_retire, win_agent_set_model,
    win_agent_spawn, win_usage,
};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub fn agent_route(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let rest = argv.get(2..).unwrap_or_default();
    match argv.get(1).map(String::as_str) {
        #[cfg(any(target_os = "linux", windows))]
        Some("list") => super::agent_list::run(rest, context, out),
        Some("spawn") if rest.iter().any(|word| word == "--run") => {
            Err(win_usage("unknown flag: --run / 未知旗標：--run"))
        }
        Some("spawn") => win_agent_spawn(rest, context, out),
        // Builds without the Windows turn path refuse before any state change.
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        Some("ask") if rest.iter().any(|word| word == "--run") => Err(
            crate::win_check::turns_unavailable(wefton_cli::ui_text::pick(
                "agent turns are not available on this Windows build",
                "此 Windows 版本無法執行代理回合",
            )),
        ),
        Some("ask") => win_agent_ask(rest, context, out).map_err(agent_refusal),
        Some("retire") => win_agent_retire(rest, context, out).map_err(agent_refusal),
        Some("set-model") => win_agent_set_model(rest, context, out).map_err(agent_refusal),
        Some("resume") => win_agent_resume(rest, context, out).map_err(agent_refusal),
        _ => crate::n01_commands::linux_only(argv, context, out),
    }
}
