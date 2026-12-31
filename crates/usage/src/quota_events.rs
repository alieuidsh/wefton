//! A signed-in runtime can report account usage on its existing turn stream.
//! Keep only parsed percentages and resets. A later query failure may use
//! this sample, but never manufacture an available or exhausted balance.
use std::sync::Arc;
use wefton_contracts::turn_contract::{TurnEvent, TurnEventKind};
use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_usage_rules::read_parse::{self, ParseOutcome};

pub fn parse(runtime: &str, event: &TurnEvent) -> Option<ParseOutcome> {
    let TurnEventKind::Progress {
        detail: JsonValue::Object(fields),
    } = &event.event
    else {
        return None;
    };
    let payload = fields.get("payload")?;
    let data = match (runtime, payload) {
        ("openai.codex", _) if matches!(fields.get("kind"),Some(JsonValue::String(kind)) if kind=="account/rateLimits/updated") => {
            JsonValue::Object(
                [
                    (
                        "id".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
                    ),
                    ("result".into(), payload.clone()),
                ]
                .into(),
            )
        }
        ("meta.muse", JsonValue::Object(body)) if matches!(body.get("kind"),Some(JsonValue::String(kind)) if kind=="run_usage") => {
            JsonValue::Object([("payload".into(), payload.clone())].into())
        }
        _ => return None,
    };
    let family = read_parse::select_family(&read_parse::source_families().ok()?, runtime)?;
    let parsed =
        read_parse::parse_source_output(&family, &wefton_usage_rules::present::json_text(&data));
    matches!(parsed, ParseOutcome::Windows(_)).then_some(parsed)
}

pub fn save(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: &dyn AgentService,
    project: &str,
    agent: &str,
    runtime: &str,
    parsed: &ParseOutcome,
    at: std::time::SystemTime,
) -> Result<(), WeftonError> {
    use crate::read_state;
    let Some(binding) = agents.bindings(project)?.into_iter().find(|b| {
        b.configured
            && b.project_id == project
            && b.runtime_or_route_id == runtime
            && b.agent_id.as_deref() == Some(agent)
    }) else {
        return Ok(());
    };
    let applicable = match parsed {
        ParseOutcome::Windows(rows) if runtime == "openai.codex" => rows
            .iter()
            .map(|row| row.window.clone())
            .collect::<Vec<_>>(),
        _ => wefton_usage_rules::default_pools::windows(runtime)
            .iter()
            .map(|w| w.to_string())
            .collect(),
    };
    let read = read_parse::normalize_read(&binding, &applicable, parsed);
    read_state::record_turn_sample(&read_state::read_state(state), &binding, &read, at)
}
