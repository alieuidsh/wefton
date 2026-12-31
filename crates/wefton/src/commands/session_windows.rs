//! `session` on Windows (moved verbatim from `win_check`).
#[cfg(all(windows, target_arch = "x86_64"))]
use crate::win_check::SESSION_GROUP;
use crate::win_check::{is_session_run, turns_unavailable};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;
#[cfg(all(windows, target_arch = "x86_64"))]
use wefton_foundation::core_error::{ErrorCode, JsonValue};

#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) fn windows_session_options(
    argv: &[String],
) -> Result<wefton_sessions::session_command::SessionRunOptions, WeftonError> {
    use wefton_sessions::session_command::{
        ParsedSessionCommand, fresh_worktree::wants_reset, parse_session_command,
    };
    let refuse = |reason: &str| WeftonError {
        code: ErrorCode::Unsupported,
        message: wefton_cli::ui_text::pick(
            "Windows sessions support only a standalone one-turn run",
            "Windows 工作階段僅支援獨立執行一個回合",
        )
        .into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    };
    if argv.first().map(String::as_str) != Some(SESSION_GROUP) || !is_session_run(argv) {
        return Err(refuse("linux_only"));
    }
    let ParsedSessionCommand::Run(run) = parse_session_command(&argv[1..])? else {
        return Err(refuse("linux_only"));
    };
    if !run.once {
        return Err(refuse("windows_session_once_required"));
    }
    if run.poll_ms.is_some() || run.max_hops.is_some() {
        return Err(refuse("windows_session_polling_unsupported"));
    }
    if wants_reset(run.fresh, run.context.as_ref()) {
        return Err(refuse("windows_session_fresh_worktree_unsupported"));
    }
    Ok(run)
}

pub fn session_run_check(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    #[cfg(any(target_os = "linux", windows))]
    if super::is_recovery(argv) {
        return super::recovery::run(argv, context, out);
    }
    if !is_session_run(argv) {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if context.data_dir.is_dir() {
            return crate::n01_session_command::windows_once(argv, context, out);
        }
        return crate::n01_commands::linux_only(argv, context, out);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if context.data_dir.is_dir() {
        return crate::n01_session_command::windows_once(argv, context, out);
    }
    Err(turns_unavailable(wefton_cli::ui_text::pick(
        "session turns require an initialized Windows data directory",
        "執行工作階段回合需要已初始化的 Windows 資料目錄",
    )))
}
