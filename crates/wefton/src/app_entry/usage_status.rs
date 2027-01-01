use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{inputs_of, io_failure, with_services};
use crate::n01_commands::review_support::{agents_of, canonical_actor};
#[cfg(windows)]
use crate::win_check::{win_inputs_of as inputs_of, win_with_services as with_services};

#[cfg(not(target_os = "linux"))]
fn io_failure(error: std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: [("reason".into(), JsonValue::String("io_error".into()))].into(),
    }
}

struct Flags {
    words: Vec<String>,
    pairs: Vec<(String, String)>,
    switches: Vec<String>,
}

impl Flags {
    fn parse(args: &[String]) -> Result<Self, WeftonError> {
        let mut flags = Flags {
            words: Vec::new(),
            pairs: Vec::new(),
            switches: Vec::new(),
        };
        let mut items = args.iter();
        let mut seen: Vec<String> = Vec::new();
        while let Some(arg) = items.next() {
            let Some(name) = arg.strip_prefix("--") else {
                flags.words.push(arg.clone());
                continue;
            };
            if name.starts_with("data-dir=") {
                continue;
            }
            if name == "data-dir" {
                items.next();
                continue;
            }
            // An option given twice is refused unless the catalog marks
            // it repeatable, as on every command.
            let repeatable = wefton_feature_ports::commands::flags::find(
                wefton_feature_ports::commands::flags::USAGE_STATUS,
                name,
            )
            .is_some_and(|flag| flag.repeatable);
            if !repeatable && seen.iter().any(|seen| seen == name) {
                return Err(invalid_input(format!(
                    "--{name} takes one value / --{name} 只接受一個值"
                )));
            }
            seen.push(name.to_owned());
            let kind = wefton_feature_ports::commands::flags::find(
                wefton_feature_ports::commands::flags::USAGE_STATUS,
                name,
            )
            .map(|flag| flag.value.is_some());
            if kind == Some(false) {
                flags.switches.push(name.to_owned());
            } else if kind == Some(true) {
                match items.next() {
                    Some(value) if !value.starts_with("--") && !value.is_empty() => {
                        flags.pairs.push((name.to_owned(), value.clone()));
                    }
                    _ => {
                        return Err(invalid_input(format!(
                            "flag needs a value: --{name} / 旗標需要值：--{name}"
                        )));
                    }
                }
            } else {
                return Err(invalid_input(format!(
                    "unknown flag: --{name} / 未知旗標：--{name}"
                )));
            }
        }
        Ok(flags)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(seen, _)| seen == name)
            .map(|(_, value)| value.as_str())
    }
}

fn invalid_input(message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: [("reason".into(), JsonValue::String("usage_error".into()))].into(),
    }
}

use wefton_usage_rules::present::{
    DisplayZone, ZoneSource, format_usage_instant, resolve_display_zone,
};

fn saved_zone(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
) -> Result<DisplayZone, WeftonError> {
    let row = state.store().get("projects", project)?;
    let policy = row
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    let limits = wefton_policy_rules::policy_limits::project_limits_value(policy);
    let key = wefton_usage_rules::present::display_zone_setting_key()?;
    let value = match limits {
        JsonValue::Object(limits) => match limits.get("usage") {
            Some(JsonValue::Object(usage)) => usage.get(&key),
            _ => None,
        },
        _ => None,
    };
    let setting = match value {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        Some(JsonValue::Null) | None => None,
        _ => {
            return Err(invalid_input(
                "usage.display_zone must be UTC or a fixed offset / usage.display_zone 須為 UTC 或固定偏移".into(),
            ));
        }
    };
    resolve_display_zone(None, setting, None)
}

fn status_time(
    instant: std::time::SystemTime,
    zone: &DisplayZone,
    host: wefton_foundation::local_time::OffsetAt,
) -> String {
    if zone.source != ZoneSource::UtcFallback {
        return format_usage_instant(instant, zone);
    }
    let offset = instant
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|at| i64::try_from(at.as_secs()).ok())
        .and_then(host)
        .filter(|seconds| seconds % 60 == 0 && seconds.unsigned_abs() < 86_400);
    let Some(offset) = offset else {
        return format!(
            "{} time_zone_unresolved_using_utc",
            format_usage_instant(instant, zone)
        );
    };
    let minutes = offset.unsigned_abs() / 60;
    let sign = if offset < 0 { '-' } else { '+' };
    let host_zone = DisplayZone {
        name: format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60),
        source: ZoneSource::Host,
        offset_minutes: Some((offset / 60) as i32),
    };
    format_usage_instant(instant, &host_zone)
}

/// A runtime nobody is signed in to says so, with the command; it is not a
/// failed reading.
#[cfg(target_os = "linux")]
fn say_signed_out(
    mut status: JsonValue,
    signed_in: &dyn Fn(&str) -> bool,
    data: Option<&std::path::Path>,
) -> JsonValue {
    let JsonValue::Object(map) = &mut status else {
        return status;
    };
    let Some(JsonValue::Array(rows)) = map.get_mut("rows") else {
        return status;
    };
    for row in rows {
        let JsonValue::Object(row) = row else {
            continue;
        };
        let Some(JsonValue::String(runtime)) = row.get("runtime") else {
            continue;
        };
        if !wefton_usage_rules::read_parse::probe_beside_turns(runtime).0 || signed_in(runtime) {
            continue;
        }
        use crate::app_entry::paid_models::{RENAME_DATA_DIR, RENAME_DATA_DIR_ZH, untypeable};
        let hint = if data.is_some_and(untypeable) {
            format!(
                "{runtime}: not signed in. {RENAME_DATA_DIR} / {runtime}：尚未登入。{RENAME_DATA_DIR_ZH}"
            )
        } else {
            let login = crate::app_entry::readiness::decide(
                crate::app_entry::readiness::Need::Login(runtime.clone()),
                None,
            )
            .with_dir(data)
            .command;
            format!(
                "{runtime}: not signed in; run `{login}` / {runtime}：尚未登入；請執行 `{login}`"
            )
        };
        row.insert("hint".into(), JsonValue::String(hint));
    }
    status
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    const USAGE: &str = "usage: wefton usage status [--project <id>] [--actor <actor>] [--zone UTC|+HH:MM] [--json] / 用法：wefton usage status [--project <id>] [--actor <actor>] [--zone UTC|+HH:MM] [--json]";
    if argv.len() < 2 || argv[0] != "usage" || argv[1] != "status" {
        return Err(invalid_input(USAGE.into()));
    }
    let flags = Flags::parse(&argv[2..])?;
    if !flags.words.is_empty() {
        return Err(invalid_input(USAGE.into()));
    }
    let project_hint = flags
        .value("project")
        .map(str::to_owned)
        .or_else(|| context.project.clone());
    let actor_hint = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone());
    if let Some(error) = crate::usage_command::missing_actor_without_store(
        project_hint.as_deref(),
        actor_hint.as_deref(),
        context,
    ) {
        return Err(error);
    }
    let explicit = flags
        .value("zone")
        .map(|flag| resolve_display_zone(Some(flag), None, None))
        .transpose()?;
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        super::linux_only(argv, context, out)
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        let json = flags.switches.iter().any(|name| name == "json");
        let rendered = with_services(context, project_hint.as_deref(), |set, handles| {
            use wefton_feature_ports::usage::UsageService;
            let (state, _) = inputs_of(set)?;
            let agents = agents_of(handles)?;
            let project = match crate::usage_command::default_project(project_hint.clone(), state)?
            {
                Some(project) => project,
                None => {
                    return Err(crate::usage_command::missing_project_error(
                        context,
                        &crate::usage_command::project_ids(state)?,
                    ));
                }
            };
            let actor = crate::usage_command::default_actor(
                actor_hint.clone(),
                agents.as_ref(),
                Some(&project),
            );
            // One word for one thing: the guide's `agent:<name>` names the
            // same seat as `agent:<id>` before the leader check sees it.
            let actor = canonical_actor(agents.as_ref(), &actor, Some(&project));
            let status = handles.usage_status(&project, &actor)?;
            #[cfg(target_os = "linux")]
            let login_present = |runtime: &str| {
                crate::app_entry::platform_check::runtime_login_present(&context.data_dir, runtime)
            };
            #[cfg(target_os = "linux")]
            let status = say_signed_out(
                status,
                &login_present,
                crate::app_entry::readiness::command_dir(context),
            );
            let extra = match set.state_inputs() {
                Some(inputs) => {
                    crate::app_entry::runtime_reporting::inventory(inputs.state.as_ref())?
                }
                None => serde_json::Value::Null,
            };
            Ok(if json {
                format!(
                    "{}\n",
                    crate::app_entry::runtime_reporting::annotate(
                        wefton_usage_rules::present::json_text(&status),
                        extra
                    )?
                )
            } else {
                let zone = match &explicit {
                    Some(zone) => zone.clone(),
                    None => saved_zone(state.state.as_ref(), &project)?,
                };
                wefton_usage_rules::present::digest_rows_text_with(&status, &|instant| {
                    status_time(instant, &zone, wefton_host_state::local_clock::utc_offset)
                }) + &crate::app_entry::runtime_reporting::warning(&extra)
            })
        })?;
        out.write_all(rendered.as_bytes()).map_err(io_failure)?;
        Ok(ExitCode::Success)
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_runtime_nobody_is_signed_in_to_says_so_with_the_command() {
    let row = |runtime: &str| {
        JsonValue::Object([("runtime".into(), JsonValue::String(runtime.into()))].into())
    };
    let status = || {
        JsonValue::Object(
            [(
                "rows".into(),
                JsonValue::Array(vec![row("openai.codex"), row("meta.muse")]),
            )]
            .into(),
        )
    };
    let text = |status: &JsonValue| wefton_usage_rules::present::json_text(status).to_string();
    let out = text(&say_signed_out(status(), &|_| false, None));
    assert!(
        out.contains("openai.codex: not signed in; run `wefton login codex`"),
        "{out}"
    );
    let advice = text(&say_signed_out(
        status(),
        &|_| false,
        Some(std::path::Path::new("folder\n")),
    ));
    assert!(advice.contains("Rename the data folder") && advice.contains("請重新命名"));
    assert!(!advice.contains("run ") && !advice.contains("請執行"));
    // A runtime that is read from its turns is not asked, signed in or not.
    assert!(!out.contains("meta.muse: not signed in"), "{out}");
    assert_eq!(
        text(&say_signed_out(status(), &|_| true, None)),
        text(&status())
    );
}

#[test]
fn usage_status_host_offset_is_per_instant_and_utc_fallback_is_visible() {
    let zone = resolve_display_zone(None, None, None).unwrap();
    let before = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_793_511_000);
    let after = before + std::time::Duration::from_secs(3600);
    let host = |at| Some(if at < 1_793_512_800 { -14400 } else { -18000 });
    assert!(status_time(before, &zone, host).ends_with("01:30 -04:00"));
    assert!(status_time(after, &zone, host).ends_with("01:30 -05:00"));
    assert!(status_time(before, &zone, |_| None).ends_with("UTC time_zone_unresolved_using_utc"));
}
