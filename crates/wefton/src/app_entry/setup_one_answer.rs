//! Compatibility for scripts that used to choose a setup variant. Never
//! translate that flag into an answer, or start a new setup just to change it.
use std::io::Write;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

fn invalid(message: &str, reason: &str) -> WeftonError {
    let details = [("reason".to_owned(), JsonValue::String(reason.to_owned()))].into();
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

/// Return the remaining setup arguments, or None for a completed no-op.
pub(crate) fn without_variant(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<Option<Vec<String>>, WeftonError> {
    use wefton_feature_ports::commands::flags::{SETUP, find};
    let mut args = Vec::with_capacity(argv.len());
    let mut seen = false;
    let mut standalone = true;
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        let (flag, inline) = word
            .split_once('=')
            .map_or((word.as_str(), None), |(k, v)| (k, Some(v)));
        if flag == "--variant" {
            if seen {
                return Err(invalid(
                    "--variant takes one value / --variant 只接受一個值",
                    "setup_flag_repeated",
                ));
            }
            seen = true;
            if !matches!(
                inline.or_else(|| words.next().map(String::as_str)),
                Some("plain" | "browser" | "desktop")
            ) {
                return Err(invalid(
                    "--variant needs plain, browser or desktop / --variant 需要 plain、browser 或 desktop",
                    "setup_flag_value_invalid",
                ));
            }
            continue;
        }
        args.push(word.clone());
        let valued = flag
            .strip_prefix("--")
            .and_then(|name| find(SETUP, name))
            .is_some_and(|f| f.value.is_some());
        if valued
            && inline.is_none()
            && let Some(value) = words.next()
        {
            args.push(value.clone());
        }
        standalone &= matches!(flag, "--data-dir" | "--lang")
            || (inline.is_none() && matches!(flag, "--confirm" | "--machine" | "--json"));
    }
    if !seen || !standalone || !context.data_dir.join("context.json").is_file() {
        return Ok(Some(args));
    }
    // Preserve the host-person boundary of confirmed calls, including MCP.
    if args.iter().any(|word| word == "--confirm") {
        let claim = context.actor.clone().or_else(|| {
            wefton_cli::cli_context::outside_sandbox()
                .then(crate::app_entry::setup_flow::human_actor)
        });
        if wefton_cli::person::admit_person(claim.as_deref(), context.data_source == "worker-cli")
            .is_err()
        {
            return Err(wefton_error(
                ErrorCode::Forbidden,
                "only a person on the host can change a setup answer / 只有主機上的人員可以變更設定答案",
                &[(
                    "reason".to_owned(),
                    JsonValue::String("setup_person_only".to_owned()),
                )]
                .into(),
                &wefton_foundation::redact::held_value_registry(),
            ));
        }
    }
    let line = serde_json::json!({
        "command": "setup", "exit": 0, "applied": false, "changed": {},
        "messageEn": "Nothing changed. The browser and private desktop (beta) are available automatically when supported.",
        "messageZh": "未變更設定。支援的系統會自動提供瀏覽器和私人桌面（測試版）。"
    });
    writeln!(out, "{line}").map_err(|error| {
        wefton_error(
            ErrorCode::IoError,
            &error.to_string(),
            &Default::default(),
            &wefton_foundation::redact::held_value_registry(),
        )
    })?;
    Ok(None)
}
