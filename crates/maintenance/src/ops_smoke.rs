pub fn smoke_prompt() -> String {
    "Reply with exactly one word: OK".to_string()
}

pub fn max_timeout_s() -> u64 {
    300
}

pub fn default_timeout_s() -> u64 {
    120
}

pub fn parse_smoke_timeout(
    _value: Option<&str>,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    match _value {
        None => Ok(default_timeout_s()),
        Some(value) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => value
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=max_timeout_s()).contains(n))
            .ok_or_else(smoke_timeout_error),
        Some(_) => Err(smoke_timeout_error()),
    }
}

pub fn reply_clip_chars() -> usize {
    200
}

pub fn detail_clip_chars() -> usize {
    2000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeAgent {
    pub id: String,
    pub name: Option<String>,
    pub role: String,
    pub status: String,
    pub runtime_plugin_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeAgentPick {
    pub agent: Option<crate::ops_smoke::SmokeAgent>,
    pub problem: Option<String>,
}

pub fn pick_smoke_agent(
    _agents: &[crate::ops_smoke::SmokeAgent],
    _agent_ref: Option<&str>,
    _runtime_id: Option<&str>,
) -> crate::ops_smoke::SmokeAgentPick {
    let agent = _agents
        .iter()
        .find(|agent| {
            matches!(agent.role.as_str(), "worker" | "reviewer")
                && agent.status == "IDLE"
                && _agent_ref
                    .is_none_or(|value| agent.id == value || agent.name.as_deref() == Some(value))
                && _runtime_id.is_none_or(|value| agent.runtime_plugin_id == value)
        })
        .cloned();
    let problem = agent
        .is_none()
        .then(|| "no eligible idle agent".to_string());
    SmokeAgentPick { agent, problem }
}

pub fn live_runtimes_of(_agents: &[crate::ops_smoke::SmokeAgent]) -> Vec<String> {
    let runtimes: std::collections::BTreeSet<_> = _agents
        .iter()
        .filter(|agent| {
            matches!(agent.role.as_str(), "worker" | "reviewer")
                && agent.status != "RETIRED"
                && agent.status != "REMOVED"
        })
        .map(|agent| agent.runtime_plugin_id.clone())
        .collect();
    runtimes.into_iter().collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmokeOutcome {
    Ok,
    Failed,
    PrerequisitesMissing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeRequest {
    pub project_id: String,
    pub actor: String,
    pub agent_ref: Option<String>,
    pub runtime_id: Option<String>,
    pub timeout_s: u64,
    pub ignore_quota: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeResult {
    pub runtime: Option<String>,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub stage: String,
    pub reply: Option<String>,
    pub problem: Option<String>,
    pub detail: Option<String>,
    pub code: crate::ops_smoke::SmokeOutcome,
    pub ok: bool,
    pub duration_ms: u64,
}

pub fn format_smoke(_result: &crate::ops_smoke::SmokeResult) -> Vec<String> {
    let runtime = _result.runtime.as_deref().unwrap_or("unknown");
    let agent = _result
        .agent_name
        .as_deref()
        .or(_result.agent_id.as_deref())
        .unwrap_or("unknown");
    let seconds = _result.duration_ms as f64 / 1000.0;
    match _result.code {
        SmokeOutcome::Ok => {
            let reply: String = _result
                .reply
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(reply_clip_chars())
                .collect();
            vec![format!(
                "smoke OK: {runtime} (agent {agent}) answered \"{reply}\" in {seconds} s; this counted as one ordinary turn of that agent"
            )]
        }
        SmokeOutcome::Failed => {
            let detail = wefton_foundation::redact::scrub_secrets(
                _result.detail.as_deref().unwrap_or(""),
                &wefton_foundation::redact::held_value_registry(),
            );
            let detail: String = detail.chars().take(detail_clip_chars()).collect();
            vec![
                format!(
                    "smoke FAILED: {runtime} (agent {agent}) at stage {} after {seconds} s",
                    _result.stage
                ),
                detail,
                "Inspect with agent runs".to_string(),
            ]
        }
        SmokeOutcome::PrerequisitesMissing => vec![format!(
            "smoke prerequisites missing: {}",
            _result.problem.as_deref().unwrap_or("unknown")
        )],
    }
}

fn smoke_timeout_error() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: "Invalid smoke timeout".to_string(),
        details: Default::default(),
    }
}
