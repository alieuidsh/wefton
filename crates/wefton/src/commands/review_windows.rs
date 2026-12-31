//! `review` refusal route for non-Windows non-Linux builds (moved verbatim from `win_check`).
use crate::win_check::is_review_form;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub fn review_route(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if !is_review_form(argv) {
        return crate::n01_commands::linux_only(argv, context, out);
    }
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: wefton_cli::ui_text::pick(
            "review commands are not available on this Windows build",
            "此 Windows 版本無法使用審查命令",
        )
        .into(),
        details: [(
            "reason".into(),
            JsonValue::String("windows_review_not_available".into()),
        )]
        .into(),
    })
}
