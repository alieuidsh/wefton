//! `wefton scorecard`: exactly one JSON object for a project and window,
//! read from the same host run turn records `usage status` reads.
//! The Linux and Windows handlers share this runner; only the service
//! bootstrap differs per target.

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{io_failure, with_services};
#[cfg(windows)]
use crate::win_check::win_with_services as with_services;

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
}

impl Flags {
    fn parse(args: &[String]) -> Result<Self, WeftonError> {
        let mut flags = Flags {
            words: Vec::new(),
            pairs: Vec::new(),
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
            if name == "json" {
                continue;
            }
            if name == "data-dir" {
                items.next();
                continue;
            }
            // An option given twice is refused, as on every command; no
            // scorecard option repeats.
            if seen.iter().any(|seen| seen == name) {
                return Err(invalid_input(format!(
                    "--{name} takes one value / --{name} 只接受一個值"
                )));
            }
            seen.push(name.to_owned());
            if ["project", "actor", "since", "runtime"].contains(&name) {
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
    // Input problems share the stable `usage_error` code, so the dispatch
    // renders them as a usage failure on stderr like every other command.
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: [("reason".into(), JsonValue::String("usage_error".into()))].into(),
    }
}

#[cfg(target_os = "linux")]
fn slot_mismatch() -> WeftonError {
    crate::n01_commands::imp::failure(
        ErrorCode::IntegrityFailure,
        "the agents slot holds another service",
        "slot_mismatch",
    )
}

#[cfg(windows)]
fn slot_mismatch() -> WeftonError {
    crate::win_check::win_failure(
        ErrorCode::IntegrityFailure,
        "the agents slot holds another service",
        "slot_mismatch",
    )
}

fn agents_of(
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>, WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    match bound_service(handles, ServiceSlot::Agents)? {
        BoundService::Agents(agents) => Ok(agents),
        _ => Err(slot_mismatch()),
    }
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    const USAGE: &str = "usage: wefton scorecard --project <id> --actor <actor> [--since 90m|24h|7d] [--runtime <id>] / 用法：wefton scorecard --project <id> --actor <actor> [--since 90m|24h|7d] [--runtime <id>]";
    if argv.first().map(String::as_str) != Some("scorecard") {
        return Err(invalid_input(USAGE.into()));
    }
    let flags = Flags::parse(&argv[1..])?;
    if !flags.words.is_empty() {
        return Err(invalid_input(USAGE.into()));
    }
    let project = flags
        .value("project")
        .map(str::to_owned)
        .or_else(|| context.project.clone())
        // Bilingual literal like `usage status`: the pick()-based helper
        // would drop the zh-TW half under an English locale.
        .ok_or_else(|| {
            invalid_input(
                "missing input: project (--project) / 缺少輸入：project（--project）".into(),
            )
        })?;
    let actor = flags
        .value("actor")
        .map(str::to_owned)
        .or_else(|| context.actor.clone())
        .ok_or_else(|| {
            invalid_input(
                "missing input: actor (--actor human:<your name>) / 缺少輸入：actor（--actor human:<你的名字>）"
                    .into(),
            )
        })?;
    let since_raw = flags.value("since").map(str::to_owned);
    let runtime = flags.value("runtime").map(str::to_owned);
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (&project, &actor, &since_raw, &runtime);
        super::linux_only(argv, context, out)
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        let rendered = with_services(context, Some(&project), |set, handles| {
            #[cfg(target_os = "linux")]
            let (state, execution) = crate::n01_commands::imp::inputs_of(set)?;
            #[cfg(windows)]
            let (state, execution) = crate::win_check::win_inputs_of(set)?;
            let now = execution.clock.now();
            let since = since_raw
                .as_deref()
                .map(|raw| wefton_usage::scorecard::parse_since(raw, now))
                .transpose()?;
            let agents = agents_of(handles)?;
            let request = wefton_usage::scorecard::ScorecardRequest {
                project_id: project.clone(),
                since,
                runtime: runtime.clone(),
            };
            let value = wefton_usage::scorecard::scorecard(
                &state.state,
                agents.as_ref(),
                &request,
                &actor,
                now,
            )?;
            Ok(format!(
                "{}\n",
                wefton_usage_rules::present::json_text(&value)
            ))
        })?;
        out.write_all(rendered.as_bytes()).map_err(io_failure)?;
        Ok(ExitCode::Success)
    }
}
