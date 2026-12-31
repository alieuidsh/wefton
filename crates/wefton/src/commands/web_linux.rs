//! Linux handler for `wefton web fetch <url> [--max-bytes N] [--raw]`.
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// The fixed usage syntax: no value is interpolated into the command.
const SYNTAX: &str = "wefton web fetch <url> [--max-bytes N] [--raw]";
/// The fixed usage syntax: no value is interpolated into the command.
const SYNTAX_ZH: &str = "wefton web fetch <網址> [--max-bytes N] [--raw]";

fn usage(en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: wefton_cli::ui_text::pick(
            &format!("Usage: {SYNTAX} ({en})"),
            &format!("用法：{SYNTAX_ZH}（{zh}）"),
        )
        .to_owned(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("usage_error".into()),
        )]
        .into(),
    }
}

pub fn web(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if argv.get(1).map(String::as_str) != Some("fetch") {
        return Err(usage("a fetch address is required", "需要抓取網址"));
    }
    let mut url: Option<String> = None;
    let mut max_bytes = crate::web_fetch::REPLY_CAP;
    let mut raw = false;
    let mut project = context.project.clone();
    let mut actor = context.actor.clone();
    let mut index = 2;
    while index < argv.len() {
        let word = argv[index].as_str();
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (word, None),
        };
        if matches!(name, "--data-dir" | "--project" | "--actor") {
            let value = match inline {
                Some(value) => value,
                None => {
                    index += 1;
                    argv.get(index).cloned().ok_or_else(|| {
                        usage(&format!("{name} needs a value"), &format!("{name} 需要值"))
                    })?
                }
            };
            if value.trim().is_empty() {
                return Err(usage(
                    &format!("{name} needs a value"),
                    &format!("{name} 需要值"),
                ));
            }
            // The data dir was already resolved from this flag; the
            // project and actor flags decide the policy and the space.
            match name {
                "--project" => project = Some(value),
                "--actor" => actor = Some(value),
                _ => {}
            }
            index += 1;
            continue;
        }
        match argv[index].as_str() {
            "--raw" => raw = true,
            "--json" => {}
            "--max-bytes" => {
                index += 1;
                let Some(value) = argv.get(index) else {
                    return Err(usage("--max-bytes needs a value", "--max-bytes 需要值"));
                };
                max_bytes = value
                    .parse::<usize>()
                    .map_err(|_| usage("--max-bytes needs a number", "--max-bytes 需要數字"))?;
            }
            other if other.starts_with("--max-bytes=") => {
                max_bytes = other["--max-bytes=".len()..]
                    .parse::<usize>()
                    .map_err(|_| usage("--max-bytes needs a number", "--max-bytes 需要數字"))?;
            }
            other if other.starts_with('-') => {
                return Err(usage(
                    &format!("unknown flag: {other}"),
                    &format!("未知選項：{other}"),
                ));
            }
            other => {
                if url.is_some() {
                    return Err(usage("only one address can be fetched", "只能抓取一個網址"));
                }
                url = Some(other.to_owned());
            }
        }
        index += 1;
    }
    let Some(url) = url else {
        return Err(usage("a fetch address is required", "需要抓取網址"));
    };
    if max_bytes == 0 || max_bytes > crate::web_fetch::MAX_CAP {
        max_bytes = max_bytes.clamp(1, crate::web_fetch::MAX_CAP);
    }
    let claimed =
        wefton_cli::cli_context::has_agent_identity(&crate::context_command::captured_env());
    crate::web_fetch::ensure_network_allowed(Some(crate::web_fetch::resolve_network_mode(
        &context.data_dir,
        project.as_deref(),
        actor.as_deref(),
        claimed,
        crate::web_fetch::PolicyUse::Fetch,
    )?))?;
    let page = crate::web_fetch::fetch_page(&url, raw)?;
    let space = crate::web_fetch::space_key(project.as_deref(), actor.as_deref());
    let space_root = crate::web_fetch::space_dir(&context.data_dir, &space);
    let pin = wefton_storage::st_must_exist::pin_data_dir(&context.data_dir)?;
    let full_path = crate::web_fetch::write_full_text(&pin, &space_root, &page.markdown)?;
    let (preview, truncated) = crate::web_fetch::cap_text(&page.markdown, max_bytes);
    let held = wefton_foundation::redact::held_value_registry();
    let title = wefton_foundation::redact::scrub_secrets(&page.title, &held);
    let content = wefton_foundation::redact::scrub_secrets(&preview, &held);
    let mut body = serde_json::json!({
        "ok": true,
        "url": page.url,
        "title": title,
        "content": content,
        "truncated": truncated,
        "full_path": full_path.to_string_lossy(),
        "est_tokens": wefton_foundation::token_estimate::est_tokens(&preview),
    });
    if page.hint_needs_js {
        body["hint"] = serde_json::json!("needs_js");
    }
    writeln!(out, "{body}").map_err(|_| WeftonError {
        code: ErrorCode::IoError,
        message: wefton_cli::ui_text::pick(
            "Could not write the fetch reply.",
            "無法寫入抓取回覆。",
        )
        .to_owned(),
        details: Default::default(),
    })?;
    Ok(ExitCode::Success)
}
