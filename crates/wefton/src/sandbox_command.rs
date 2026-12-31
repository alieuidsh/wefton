//! `wefton sandbox explain` (WIN-RESTRICTED-TOKEN-SPEC 3.5): builds the agent token, runs the OS
//! access check against a path and each ancestor, and prints allowed or denied with the rule that
//! decided. Without `--path` it runs the launch preflight of the agent's work folder and prints the
//! planned working directory, PATH and environment names. It starts no process.
//!
//! The agent and environment SIDs are inputs (`--agent-sid`, `--env-sid`, `--login-sid`) until the
//! SID ledger records them per agent.
//!
//! `wefton sandbox clear-grant <record>` removes one grant record of the data folder that a
//! new space refused on, after checking that the process that owned it has exited.

use std::path::{Path, PathBuf};

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_agent_token::{AgentTokenProbe, base_token_elevated};
use wefton_isolation_backends::win_launch_env::{
    Access, AccessProbe, HomeMode, LaunchEnvInputs, SpaceLayout, ancestor_preflight,
    ancestors_from_root, prepare_launch_env, read_launch_env, reason_text,
};

const USAGE_EN: &str = "use: wefton sandbox explain --agent <id> --agent-sid <sid> --env-sid <sid> [--login-sid <sid>] [--path <path>] [--json]";
const USAGE_ZH: &str = "請使用：wefton sandbox explain --agent <id> --agent-sid <sid> --env-sid <sid> [--login-sid <sid>] [--path <路徑>] [--json]";
const CLEAR_USAGE_EN: &str = "use: wefton sandbox clear-grant <record> [--json]";
const CLEAR_USAGE_ZH: &str = "請使用：wefton sandbox clear-grant <紀錄> [--json]";

struct Request {
    agent: String,
    path: Option<PathBuf>,
    agent_sid: String,
    env_sid: String,
    login_sid: Option<String>,
    json: bool,
}

fn usage(detail: &str) -> WeftonError {
    usage_with(detail, USAGE_EN, USAGE_ZH)
}

fn usage_with(detail: &str, english: &str, chinese: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{detail}; {english} / {chinese}"),
        details: [
            ("reason".into(), JsonValue::String("usage_error".into())),
            ("message_zh_tw".into(), JsonValue::String(chinese.into())),
        ]
        .into(),
    }
}

fn clear_usage(detail: &str) -> WeftonError {
    usage_with(detail, CLEAR_USAGE_EN, CLEAR_USAGE_ZH)
}

/// `wefton sandbox clear-grant <record> [--json]`: the record name and the output form.
fn parse_clear(argv: &[String], context: &GlobalContext) -> Result<(String, bool), WeftonError> {
    let mut record = None;
    let mut json = context.json_output;
    let mut items = argv[2..].iter();
    while let Some(arg) = items.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--data-dir" => {
                items.next();
            }
            flag if flag.starts_with("--data-dir=") => {}
            flag if flag.starts_with("--") => return Err(clear_usage("unknown flag")),
            name => {
                if record.is_some() {
                    return Err(clear_usage("one record at a time"));
                }
                if name.is_empty()
                    || name
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
                {
                    return Err(clear_usage("a record is a file name from the refusal"));
                }
                record = Some(name.to_owned());
            }
        }
    }
    let record = record.ok_or_else(|| clear_usage("the record to clear is required"))?;
    Ok((record, json))
}

fn clear_grant(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let (record, json) = parse_clear(argv, context)?;
    let cleared = wefton_isolation_backends::win_mxc_os::clear_record(&context.data_dir, &record)?;
    let not_reached: Vec<(String, String)> = cleared
        .not_reached
        .iter()
        .map(|(path, reason)| (path.display().to_string(), reason.clone()))
        .collect();
    if json {
        let value = serde_json::json!({
            "record": cleared.record,
            "profile": cleared.profile,
            "removedEntries": cleared.removed_aces,
            "notReached": not_reached
                .iter()
                .map(|(folder, reason)| serde_json::json!({"folder": folder, "reason": reason}))
                .collect::<Vec<_>>(),
            "profileRemoved": cleared.profile_removed,
            "recordDamaged": cleared.record_damaged,
            "resumed": cleared.resumed,
        });
        write(out, &value.to_string())?;
        return Ok(ExitCode::Success);
    }
    write(
        out,
        &format!(
            "cleared grant record {} / 已清除授權紀錄 {}",
            cleared.record, cleared.record
        ),
    )?;
    for (folder, reason) in &not_reached {
        write(
            out,
            &format!(
                "not reached, its grant may remain: {folder} ({reason}) / 無法存取，授權可能仍留在：{folder}（{reason}）"
            ),
        )?;
    }
    if cleared.record_damaged {
        write(
            out,
            "the record was damaged, so any grant and sandbox profile it applied were not removed / 紀錄已損毀，其套用的授權與沙盒設定檔皆未移除",
        )?;
    }
    match cleared.profile_removed {
        Some(false) => write(
            out,
            "its sandbox profile could not be removed / 其沙盒設定檔無法移除",
        )?,
        None if !cleared.record_damaged => write(
            out,
            "its sandbox profile was not removed because the record is not valid / 紀錄無效，因此未移除其沙盒設定檔",
        )?,
        _ => {}
    }
    if cleared.resumed {
        write(
            out,
            "an earlier clear of this record was interrupted; this run finished it / 先前清除此紀錄的作業曾中斷，此次已完成",
        )?;
    }
    Ok(ExitCode::Success)
}

fn parse(argv: &[String], context: &GlobalContext) -> Result<Request, WeftonError> {
    if argv.get(1).map(String::as_str) != Some("explain") {
        return Err(usage("sandbox needs an action"));
    }
    let mut values: Vec<(&str, String)> = Vec::new();
    let mut json = context.json_output;
    let mut items = argv[2..].iter();
    while let Some(arg) = items.next() {
        let Some(name) = arg.strip_prefix("--") else {
            return Err(usage("unexpected argument"));
        };
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (name, None),
        };
        match name {
            "json" if inline.is_none() => json = true,
            "data-dir" => {
                if inline.is_none() {
                    items.next();
                }
            }
            "agent" | "path" | "agent-sid" | "env-sid" | "login-sid" => {
                let value = match inline {
                    Some(value) => value,
                    None => items.next().cloned().unwrap_or_default(),
                };
                if value.is_empty() || value.starts_with("--") {
                    return Err(usage("a flag needs a value"));
                }
                if value.chars().any(char::is_control) {
                    return Err(usage("a value holds a control character"));
                }
                if values.iter().any(|(seen, _)| *seen == name) {
                    return Err(usage("a flag was given twice"));
                }
                values.push((name, value));
            }
            _ => return Err(usage("unknown flag")),
        }
    }
    let take = |key: &str| {
        values
            .iter()
            .find(|(seen, _)| *seen == key)
            .map(|(_, value)| value.clone())
    };
    let need = |key: &str| take(key).ok_or_else(|| usage(&format!("--{key} is required")));
    Ok(Request {
        agent: need("agent")?,
        path: take("path").map(PathBuf::from),
        agent_sid: need("agent-sid")?,
        env_sid: need("env-sid")?,
        login_sid: take("login-sid"),
        json,
    })
}

struct Line {
    path: PathBuf,
    access: Access,
    allowed: bool,
    rule: &'static str,
}

fn line_json(line: &Line) -> serde_json::Value {
    let (en, zh) = reason_text(line.rule);
    serde_json::json!({
        "path": line.path.to_string_lossy(),
        "access": line.access.name(),
        "verdict": if line.allowed { "allowed" } else { "denied" },
        "rule": line.rule,
        "message": en,
        "message_zh_tw": zh,
    })
}

fn line_text(line: &Line) -> String {
    let (en, zh) = reason_text(line.rule);
    let (verdict, verdict_zh) = if line.allowed {
        ("allowed", "允許")
    } else {
        ("denied", "拒絕")
    };
    format!(
        "{verdict} / {verdict_zh}  {}  {}  rule={}  {en} / {zh}",
        line.access.name(),
        line.path.display(),
        line.rule
    )
}

fn check(probe: &dyn AccessProbe, path: &Path, access: Access) -> Result<Line, WeftonError> {
    let decision = probe.check(path, access)?;
    Ok(Line {
        path: path.to_path_buf(),
        access,
        allowed: decision.allowed,
        rule: decision.rule,
    })
}

fn write(out: &mut dyn std::io::Write, text: &str) -> Result<(), WeftonError> {
    writeln!(out, "{text}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: [("reason".into(), JsonValue::String("io_error".into()))].into(),
    })
}

/// `wefton sandbox explain` and `wefton sandbox clear-grant`.
pub fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    if argv.get(1).map(String::as_str) == Some("probe") {
        return crate::sandbox_probe_command::run(argv, context, out);
    }
    if argv.get(1).map(String::as_str) == Some("clear-grant") {
        return clear_grant(argv, context, out);
    }
    let request = parse(argv, context)?;
    let layout = SpaceLayout::derive(&context.data_dir, &request.agent)?;
    let probe = AgentTokenProbe::for_agent(
        &request.agent_sid,
        &request.env_sid,
        request.login_sid.as_deref(),
    )?;
    let elevated = base_token_elevated()?;
    let mut lines = Vec::new();
    match &request.path {
        Some(path) => {
            let mut chain = ancestors_from_root(path);
            let target = chain.pop().unwrap_or_else(|| path.clone());
            for folder in chain {
                lines.push(check(&probe, &folder, Access::ReadAttributes)?);
            }
            lines.push(check(&probe, &target, Access::Read)?);
            lines.push(check(&probe, &target, Access::Write)?);
            explain_path(&request, elevated, &lines, out)?;
            Ok(ExitCode::Success)
        }
        None => {
            for folder in ancestors_from_root(&layout.work) {
                lines.push(check(&probe, &folder, Access::ReadAttributes)?);
            }
            let space = Space {
                data_dir: &context.data_dir,
                layout: &layout,
            };
            explain_launch(&request, &space, &probe, elevated, &lines, out)
        }
    }
}

fn explain_path(
    request: &Request,
    elevated: bool,
    lines: &[Line],
    out: &mut dyn std::io::Write,
) -> Result<(), WeftonError> {
    if request.json {
        let value = serde_json::json!({
            "agent": request.agent,
            "path": request.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "baseTokenElevated": elevated,
            "processStarted": false,
            "checks": lines.iter().map(line_json).collect::<Vec<_>>(),
        });
        return write(out, &value.to_string());
    }
    write(
        out,
        &format!(
            "sandbox explain: agent {} (no process started / 未啟動任何程序)",
            request.agent
        ),
    )?;
    for line in lines {
        write(out, &line_text(line))?;
    }
    Ok(())
}

struct Space<'a> {
    data_dir: &'a Path,
    layout: &'a SpaceLayout,
}

fn explain_launch(
    request: &Request,
    space: &Space<'_>,
    probe: &dyn AccessProbe,
    elevated: bool,
    lines: &[Line],
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let layout = space.layout;
    let preflight = ancestor_preflight(probe, &layout.work);
    let host: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let plan = read_launch_env(space.data_dir).and_then(|record| {
        prepare_launch_env(&LaunchEnvInputs {
            layout,
            launch_env: &record,
            runtime_bin: None,
            host_env: &host,
            policy_allowlist: &[],
            secret_ref_names: &[],
            login: None,
            home: HomeMode::Real,
        })
    });
    let reason = |error: &WeftonError| match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => "unknown".into(),
    };
    let ancestor = |error: &WeftonError| match error.details.get("ancestor") {
        Some(JsonValue::String(path)) => Some(path.clone()),
        _ => None,
    };
    if request.json {
        let preflight_json = match &preflight {
            Ok(()) => serde_json::json!({"ok": true}),
            Err(error) => serde_json::json!({
                "ok": false,
                "reason": reason(error),
                "ancestor": ancestor(error),
                "message": error.message,
            }),
        };
        let plan_json = match &plan {
            Ok(plan) => serde_json::json!({
                "ok": true,
                "cwd": plan.cwd.to_string_lossy(),
                "path": plan.path,
                "envNames": plan.env.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>(),
            }),
            Err(error) => serde_json::json!({
                "ok": false,
                "reason": reason(error),
                "message": error.message,
            }),
        };
        let value = serde_json::json!({
            "agent": request.agent,
            "work": layout.work.to_string_lossy(),
            "baseTokenElevated": elevated,
            "processStarted": false,
            "checks": lines.iter().map(line_json).collect::<Vec<_>>(),
            "preflight": preflight_json,
            "launchEnv": plan_json,
        });
        write(out, &value.to_string())?;
    } else {
        write(
            out,
            &format!(
                "sandbox explain: launch preflight for agent {} (no process started / 未啟動任何程序)",
                request.agent
            ),
        )?;
        for line in lines {
            write(out, &line_text(line))?;
        }
        match &preflight {
            Ok(()) => write(out, "preflight / 預檢: ok / 通過")?,
            Err(error) => write(
                out,
                &format!("preflight / 預檢: {} {}", reason(error), error.message),
            )?,
        }
        match &plan {
            Ok(plan) => {
                write(out, &format!("cwd / 工作目錄: {}", plan.cwd.display()))?;
                write(out, &format!("PATH: {}", plan.path))?;
                let names: Vec<&str> = plan.env.iter().map(|(name, _)| name.as_str()).collect();
                write(out, &format!("env / 環境變數: {}", names.join(" ")))?;
            }
            Err(error) => write(
                out,
                &format!("launch env / 啟動環境: {} {}", reason(error), error.message),
            )?,
        }
    }
    Ok(if preflight.is_ok() && plan.is_ok() {
        ExitCode::Success
    } else {
        ExitCode::RuntimeFailure
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> GlobalContext {
        GlobalContext {
            data_dir: PathBuf::from("data"),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "windows".into(),
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn clear_grant_takes_one_record_name_from_the_refusal() {
        let parsed = parse_clear(
            &args(&[
                "sandbox",
                "clear-grant",
                "6162.json",
                "--data-dir",
                "d",
                "--json",
            ]),
            &context(),
        )
        .expect("record and flags");
        assert_eq!(parsed, ("6162.json".to_owned(), true));
        for bad in [
            &["sandbox", "clear-grant"][..],
            &["sandbox", "clear-grant", "a.json", "b.json"],
            &["sandbox", "clear-grant", "..\\a.json"],
            &["sandbox", "clear-grant", "a.json", "--force"],
        ] {
            let error = parse_clear(&args(bad), &context()).expect_err("usage error");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("usage_error".into())),
                "{bad:?}"
            );
            assert!(
                error
                    .message
                    .contains("wefton sandbox clear-grant <record>")
            );
        }
    }
}
