use std::io::Write;

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn optional(value: Option<&str>) -> JsonValue {
    value.map_or(JsonValue::Null, text)
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

fn from_serde(value: serde_json::Value) -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
        serde_json::Value::Number(number) => JsonValue::Number(if let Some(n) = number.as_u64() {
            JsonNumber::from_u64(n)
        } else if let Some(n) = number.as_i64() {
            JsonNumber::from_i64(n)
        } else {
            JsonNumber::Float(number.as_f64().unwrap_or(0.0))
        }),
        serde_json::Value::String(text) => JsonValue::String(text),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.into_iter().map(from_serde).collect())
        }
        serde_json::Value::Object(map) => JsonValue::Object(
            map.into_iter()
                .map(|(key, value)| (key, from_serde(value)))
                .collect(),
        ),
    }
}

/// Whether this binary can be its own browser: the published program with
/// the engine linked in is ready; a build without it (every Windows build)
/// says so with the reason, without failing the host checks.
fn browser_report(embedded: bool) -> JsonValue {
    if embedded {
        object(vec![
            ("ready", JsonValue::Bool(true)),
            ("engine", text(crate::browser_embedded::ENGINE_NAME)),
        ])
    } else {
        object(vec![
            ("ready", JsonValue::Bool(false)),
            ("reason", text("browser_not_built_in")),
            (
                "message",
                text(wefton_cli::ui_text::pick(
                    "This wefton was built without its browser.",
                    "這個 wefton 沒有內建瀏覽器。",
                )),
            ),
        ])
    }
}

/// One Windows check row as a shared-shape line, from the row's own
/// embedded cause or message texts.
fn win_check_line(row: &JsonValue, lang: &wefton_cli::cli_output::Language) -> Option<String> {
    use super::cause_line;
    let JsonValue::Object(fields) = row else {
        return None;
    };
    let JsonValue::String(detail) = fields.get("detail")? else {
        return None;
    };
    let cause = match fields.get("cause") {
        Some(JsonValue::Object(texts)) => {
            let JsonValue::String(en) = texts.get("en")? else {
                return None;
            };
            let JsonValue::String(zh) = texts.get("zh-TW")? else {
                return None;
            };
            wefton_cli::ui_text::pick_lang(lang.clone(), en, zh).to_owned()
        }
        _ => {
            let JsonValue::String(en) = fields.get("message")? else {
                return None;
            };
            let JsonValue::String(zh) = fields.get("message_zh_tw")? else {
                return None;
            };
            wefton_cli::ui_text::pick_lang(lang.clone(), en, zh).to_owned()
        }
    };
    Some(cause_line(&cause, detail))
}

/// The rows the summary stored under one key: the terminal branch reads
/// them back because the summary owns the vectors.
fn rows_in<'a>(summary: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    match summary {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::Array(rows)) => rows,
            _ => &[],
        },
        _ => &[],
    }
}

fn runtime_step(check: &crate::win_check::RuntimeCheck) -> Option<JsonValue> {
    let missing = check.missing();
    if missing.is_empty() {
        return None;
    }
    let mut cause_en = Vec::new();
    let mut cause_zh = Vec::new();
    let mut fix_en = Vec::new();
    let mut fix_zh = Vec::new();
    for item in &missing {
        let (en, zh) = check.missing_text(item);
        cause_en.push(en);
        cause_zh.push(zh);
        let (fen, fzh) = check.missing_fix(item);
        fix_en.push(fen);
        fix_zh.push(fzh);
    }
    Some(super::human_step(
        "runtime_not_ready",
        format!("{}: {}", check.id, missing.join(", ")),
        (&cause_en.join(" "), &cause_zh.join(" ")),
        (&fix_en.join(" "), &fix_zh.join(" ")),
    ))
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut fix = false;
    let mut registry_keys = Vec::new();
    let mut items = argv.iter().skip(1);
    while let Some(arg) = items.next() {
        match arg.as_str() {
            "--json" => {}
            "--fix" => fix = true,
            // Named but Linux-only: say so instead of silently doing nothing.
            "--clean" => {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "doctor --clean is Linux-only; on Windows use --fix / doctor --clean 僅限 Linux；Windows 請用 --fix"
                        .to_owned(),
                    details: [("reason".to_owned(), text("usage_error"))].into(),
                });
            }
            // Which HKCU keys the access ledger covers; the default keys when none is named.
            "--registry-key" => match items.next().filter(|key| !key.starts_with("--")) {
                Some(key) => registry_keys.push(key.clone()),
                None => {
                    return Err(WeftonError {
                        code: ErrorCode::InvalidInput,
                        message: "--registry-key needs a value / --registry-key 需要一個值"
                            .to_owned(),
                        details: [("reason".to_owned(), text("usage_error"))].into(),
                    });
                }
            },
            option
                if option.strip_prefix("--").is_some_and(|name| {
                    use wefton_feature_ports::commands::flags::{DOCTOR, find};
                    find(DOCTOR, name).is_some_and(|flag| flag.value.is_none())
                }) => {}
            "--data-dir" => {
                items.next();
            }
            other if other.starts_with("--data-dir=") => {}
            other => {
                return Err(super::unknown_doctor_option(other));
            }
        }
    }
    let (data_ready, data_reason) = super::data_dir_check(&context.data_dir);
    let dns = super::dns_probe_report();
    let (dns_en, dns_zh) = dns.outcome.text();
    let runtimes = crate::win_check::runtime_checks(&context.data_dir);
    let human_steps: Vec<JsonValue> = runtimes.iter().filter_map(runtime_step).collect();
    let mut faults = Vec::new();
    let data_text = data_reason.map(|reason| super::data_dir_fault_text(reason, &context.data_dir));
    if let (Some(reason), Some((en, zh))) = (data_reason, &data_text) {
        faults.push(object(vec![
            ("code", text(reason)),
            ("detail", text(&context.data_dir.display().to_string())),
            ("message", text(en)),
            ("message_zh_tw", text(zh)),
        ]));
    }
    // The sandbox access ledger and the red-list ledger against the disk.
    let sandbox = crate::win_sandbox_command::doctor_report(context, &registry_keys, fix)?;
    let ok = faults.is_empty() && sandbox.ok;
    let (reason_en, reason_zh) = data_text.as_ref().map_or((None, None), |(en, zh)| {
        (Some(en.as_str()), Some(zh.as_str()))
    });
    let mut status = crate::sandbox_probe_command::sandbox_status(&context.data_dir);
    if let (Some(status), serde_json::Value::Object(details)) =
        (status.as_object_mut(), sandbox.sandbox)
    {
        status.extend(details);
    }
    let mut fields = vec![
        ("ok", JsonValue::Bool(ok)),
        (
            "dataDir",
            object(vec![
                ("path", text(&context.data_dir.display().to_string())),
                ("ready", JsonValue::Bool(data_ready)),
                ("reason", optional(data_reason)),
                ("message", optional(reason_en)),
                ("message_zh_tw", optional(reason_zh)),
            ]),
        ),
        (
            "runtimes",
            JsonValue::Array(
                runtimes
                    .iter()
                    .map(crate::win_check::runtime_json)
                    .collect(),
            ),
        ),
        (
            "dns",
            object(vec![
                ("host", text(&dns.host)),
                ("outcome", text(dns.outcome.code())),
                ("message", text(dns_en)),
                ("message_zh_tw", text(dns_zh)),
            ]),
        ),
        ("human_steps", JsonValue::Array(human_steps)),
        ("platform_faults", JsonValue::Array(faults)),
        (
            "browser",
            browser_report(crate::browser_embedded::embedded()),
        ),
        ("aclLedger", from_serde(sandbox.acl_ledger)),
        ("redList", from_serde(sandbox.red_list)),
        ("sandbox", from_serde(status)),
        ("message", text(&sandbox.message)),
    ];
    if let Some(reply_retention) =
        crate::app_entry::status_storage::reply_retention(&context.data_dir)
    {
        fields.push(("replyRetention", reply_retention));
    }
    let mut concurrency = String::new();
    if let Some(notice) = super::ignored_settings(&context.data_dir, &mut concurrency) {
        fields.push(("ignoredSettings", text(&notice)));
    }
    fields.push(("runnerConcurrency", text(&concurrency)));
    let summary = object(fields);
    use crate::app_entry::readiness::{self, Need};
    let rendered = if readiness::terminal(argv.iter().any(|arg| arg == "--json")) {
        // Its checks first, then the one next step.
        let lang = wefton_cli::ui_text::lang();
        let rows: Vec<String> = rows_in(&summary, "platform_faults")
            .iter()
            .chain(rows_in(&summary, "human_steps").iter())
            .filter_map(|row| win_check_line(row, &lang))
            .collect();
        let mut text = vec![super::checks_header(
            rows.len() + usize::from(!sandbox.ok),
            &lang,
        )];
        text.extend(rows);
        text.push(concurrency);
        let problem = (!ok && data_ready).then(|| Need::Platform("sandbox".into()));
        text.push(readiness::assess(context, problem).screen(&lang));
        text.join("\n")
    } else {
        wefton_storage::st_audit_log::canonical_json(&summary)
    };
    writeln!(out, "{rendered}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: Default::default(),
    })?;
    Ok(if ok {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_report_marks_the_embedded_engine_ready() {
        let JsonValue::Object(report) = browser_report(true) else {
            panic!("browser report is not an object");
        };
        assert_eq!(report.get("ready"), Some(&JsonValue::Bool(true)));
        let JsonValue::Object(actual) = browser_report(crate::browser_embedded::embedded()) else {
            panic!("browser report is not an object");
        };
        assert_eq!(actual.get("ready"), Some(&JsonValue::Bool(false)));
        assert_eq!(actual.get("reason"), Some(&text("browser_not_built_in")));
        assert_eq!(
            report.get("engine"),
            Some(&JsonValue::String(
                crate::browser_embedded::ENGINE_NAME.to_string()
            ))
        );
    }
}
