use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::transport::{
    LaunchScope, ScopedRuntimeProbeContext, ScopedRuntimeProbeInputPort,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};
use wefton_transports::runtime_identity::RuntimeIdentity;

pub(crate) fn catalog_profile_mode<'a>(
    catalog: &'a wefton_environment_rules::native_catalog::NativeCatalog,
    runtime_id: &str,
) -> Option<&'a str> {
    let mut modes: Vec<&str> = catalog
        .profiles
        .iter()
        .filter_map(|profile| match profile {
            JsonValue::Object(row)
                if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == runtime_id) =>
            {
                match row.get("mode") {
                    Some(JsonValue::String(mode)) => Some(mode.as_str()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    modes.sort();
    modes.dedup();
    match modes.as_slice() {
        [mode] => Some(*mode),
        _ => None,
    }
}

pub(crate) fn unverified(field: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: "selected launch is unverified".into(),
        details: [
            (
                "reason".into(),
                JsonValue::String("selected_launch_unverified".into()),
            ),
            ("field".into(), JsonValue::String(field.into())),
        ]
        .into_iter()
        .collect(),
    }
}
fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}
fn optional(
    row: &StoredRecord,
    key: &str,
    repair: Option<&str>,
) -> Result<Option<String>, WeftonError> {
    match row.fields.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        _ => Err(with_repair(unverified(key), repair)),
    }
}

/// Append the exact command that repairs the agent, when one is
/// known. The leader notice carries this text, so the leader learns
/// what to run. Kept short: the wake keeps 300 characters of it.
fn with_repair(mut error: WeftonError, repair: Option<&str>) -> WeftonError {
    if let Some(repair) = repair {
        error.message = format!(
            "{}. Repair: {repair} / {}。修正：{repair}",
            error.message, "所選啟動未經驗證"
        );
    }
    error
}

fn normalize_model(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn selection_is_route_or_cell(agent: &StoredRecord, key: &str) -> bool {
    matches!(agent.fields.get("modelSelection"), Some(JsonValue::Object(selection))
        if matches!(selection.get(key), Some(JsonValue::String(source)) if matches!(source.as_str(), "route" | "cell")))
}

fn cell_value(
    row: &std::collections::BTreeMap<String, JsonValue>,
) -> Option<(Option<String>, Option<String>)> {
    let text = |key: &str| match row.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    match (text("model"), text("effort")) {
        (None, None) => None,
        (model, effort) => Some((model, effort)),
    }
}

/// Route-assignment fallback for agents whose modelId/effort is cleared
/// (`set-model --route-default`, spawn-by-cell): resolve the current
/// model-policy assignment for the agent's runtime and role, canonical
/// via the catalog (assignment may carry the cliId, the stored agent
/// identity is the catalog model). Returns (model, effort).
fn route_assignment(
    state: &dyn StatePorts,
    agent: &StoredRecord,
    runtime_id: &str,
) -> (Option<String>, Option<String>) {
    let Ok(Some(policy)) = state.store().get("model-policy", "policy") else {
        return (None, None);
    };
    let Some(JsonValue::Object(assignments)) = policy.fields.get("assignments") else {
        return (None, None);
    };
    let role = match text(agent, "role") {
        Some("leader") => "leader",
        Some("reviewer") => "reviewer",
        _ => "worker",
    };
    let segment = runtime_id.rsplit('.').next().unwrap_or(runtime_id);
    let mut cell: Option<(Option<String>, Option<String>)> = None;
    for cli in [runtime_id, segment] {
        if let Some(JsonValue::Object(cells)) = assignments.get(cli)
            && let Some(JsonValue::Object(row)) = cells.get(role)
        {
            cell = cell_value(row);
            if cell.is_some() {
                break;
            }
        }
    }
    if cell.is_none() && role == "leader" {
        for key in ["leader", "main"] {
            if let Some(JsonValue::Object(row)) = assignments.get(key) {
                cell = cell_value(row);
                if cell.is_some() {
                    break;
                }
            }
        }
    }
    let Some((model, effort)) = cell else {
        return (None, None);
    };
    let canonical = model.as_ref().and_then(|assigned| {
        let key = normalize_model(assigned);
        let Some(JsonValue::Array(catalog)) = policy.fields.get("catalog") else {
            return Some(assigned.clone());
        };
        let segment_ok = |cli: &str| cli == runtime_id || cli == segment;
        let rows: Vec<_> = catalog
            .iter()
            .filter_map(|row| match row {
                JsonValue::Object(row) => Some(row),
                _ => None,
            })
            .filter(|row| matches!(row.get("cli"), Some(JsonValue::String(cli)) if segment_ok(cli)))
            .collect();
        // Exact label/cliId first (normalization collapses distinct ids
        // such as gpt-6-luna vs gpt6luna); normalized match is fallback.
        let exact = |row: &&std::collections::BTreeMap<String, JsonValue>| {
            let hit = |key_name: &str| {
                matches!(row.get(key_name), Some(JsonValue::String(value)) if value == assigned)
            };
            hit("model") || hit("cliId")
        };
        let normalized = |row: &&std::collections::BTreeMap<String, JsonValue>| {
            let hit = |key_name: &str| {
                matches!(row.get(key_name), Some(JsonValue::String(value)) if normalize_model(value) == key)
            };
            hit("model") || hit("cliId")
        };
        rows
            .iter()
            .find(|row| exact(row))
            .or_else(|| rows.iter().find(|row| normalized(row)))
            .and_then(|row| match row.get("model") {
                Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
                _ => None,
            })
            .or_else(|| Some(assigned.clone()))
    });
    (canonical, effort)
}

/// Catalog rows (cli, model, efforts) behind the live model policy, in
/// catalog order. The repair suggestion comes from what the installed
/// CLIs reported, never from a guess.
fn catalog_rows(state: &dyn StatePorts) -> Vec<(String, String, Vec<String>)> {
    let Ok(Some(policy)) = state.store().get("model-policy", "policy") else {
        return Vec::new();
    };
    let Some(JsonValue::Array(catalog)) = policy.fields.get("catalog") else {
        return Vec::new();
    };
    catalog
        .iter()
        .filter_map(|row| match row {
            JsonValue::Object(row) => {
                let text = |key: &str| match row.get(key) {
                    Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
                    _ => None,
                };
                let efforts = match row.get("efforts") {
                    Some(JsonValue::Array(efforts)) => efforts
                        .iter()
                        .filter_map(|effort| match effort {
                            JsonValue::String(effort) if !effort.is_empty() => Some(effort.clone()),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Some((text("cli")?, text("model")?, efforts))
            }
            _ => None,
        })
        .collect()
}

fn answer_rows(
    rows: &[(String, String, Vec<String>)],
) -> Vec<wefton_contracts::launch_answer::CatalogRow> {
    use wefton_contracts::launch_answer::CatalogRow;
    rows.iter()
        .map(|(cli, model, efforts)| CatalogRow {
            model: model.clone(),
            cli_id: None,
            efforts: efforts.clone(),
            namespace: cli.clone(),
        })
        .collect()
}

/// Repair command for an unresolvable model: the one start function
/// names the launchable default and its launchable effort, so the
/// repair itself can start.
fn model_repair_command(
    rows: &[(String, String, Vec<String>)],
    runtime_id: &str,
    agent_id: &str,
) -> Option<String> {
    wefton_contracts::launch_answer::default_repair_command(
        &answer_rows(rows),
        runtime_id,
        std::env::consts::OS,
        agent_id,
    )
}

/// Repair command for an unresolvable effort: the one start function
/// names the first effort the launch takes.
fn effort_repair_command(
    rows: &[(String, String, Vec<String>)],
    runtime_id: &str,
    agent_id: &str,
    model: &str,
) -> Option<String> {
    wefton_contracts::launch_answer::effort_repair_command(
        &answer_rows(rows),
        runtime_id,
        std::env::consts::OS,
        agent_id,
        model,
    )
}

fn time(row: &StoredRecord, key: &str) -> Option<SystemTime> {
    let nanos: u128 = text(row, key)?.parse().ok()?;
    let seconds = u64::try_from(nanos / 1_000_000_000).ok()?;
    UNIX_EPOCH.checked_add(Duration::new(seconds, (nanos % 1_000_000_000) as u32))
}

pub struct ScopedReader {
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn ClockPort>,
    registry: Vec<RuntimeIdentity>,
}
impl ScopedReader {
    pub fn new(
        state: Arc<dyn StatePorts>,
        clock: Arc<dyn ClockPort>,
        registry: Vec<RuntimeIdentity>,
    ) -> Self {
        Self {
            state,
            clock,
            registry,
        }
    }
}
impl ScopedRuntimeProbeInputPort for ScopedReader {
    fn context(
        &self,
        scope: &LaunchScope,
        runtime_id: &str,
    ) -> Result<ScopedRuntimeProbeContext, WeftonError> {
        if scope.project_id.is_empty() {
            return Err(unverified("project_id"));
        }
        if scope.agent_id.is_empty() {
            return Err(unverified("agent_id"));
        }
        if scope.session_id.is_empty() {
            return Err(unverified("session_id"));
        }
        let store = self.state.project_store(&scope.project_id)?;
        let agent = store
            .get("agents", &scope.agent_id)?
            .ok_or_else(|| unverified("agent_id"))?;
        if text(&agent, "projectId") != Some(scope.project_id.as_str()) {
            return Err(unverified("project_id"));
        }
        if text(&agent, "runtimePluginId") != Some(runtime_id) || runtime_id.is_empty() {
            return Err(unverified("runtime_id"));
        }
        let mut matching = self.registry.iter().filter(|entry| {
            entry.runtime_id == runtime_id
                && entry.os == std::env::consts::OS
                && entry.arch == std::env::consts::ARCH
        });
        let reviewed = match matching.next() {
            Some(reviewed) => reviewed,
            None if self
                .registry
                .iter()
                .any(|entry| entry.runtime_id == runtime_id) =>
            {
                return Err(WeftonError {
                    code: ErrorCode::PluginNotReady,
                    message: "selected launch is unverified".into(),
                    details: [
                        (
                            "reason".into(),
                            JsonValue::String("runtime_platform_unreviewed".into()),
                        ),
                        ("field".into(), JsonValue::String("platform".into())),
                    ]
                    .into_iter()
                    .collect(),
                });
            }
            None => return Err(unverified("runtime_id")),
        };
        if matching.next().is_some() {
            return Err(unverified("runtime_id"));
        }
        let catalog = wefton_environment_rules::native_catalog::native_catalog()?;
        let mut catalog = catalog;
        if runtime_id.starts_with("unverified.") {
            catalog.profiles.push(JsonValue::Object(
                [
                    ("runtime_id".into(), JsonValue::String(runtime_id.into())),
                    ("mode".into(), JsonValue::String("acp".into())),
                ]
                .into(),
            ));
        }
        let profile_mode =
            catalog_profile_mode(&catalog, runtime_id).ok_or_else(|| unverified("runtime_id"))?;

        let mut profiles = catalog.profiles.iter().filter_map(|profile| match profile {
            JsonValue::Object(row)
                if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == runtime_id)
                    && matches!(row.get("mode"), Some(JsonValue::String(mode)) if mode == profile_mode) => Some(row),
            _ => None,
        });
        if profiles.next().is_none() {
            return Err(unverified("runtime_id"));
        }
        if profiles.next().is_some() {
            return Err(unverified("runtime_id"));
        }
        let (model, effort) = if agent.fields.contains_key("retiredModelId") {
            (
                optional(&agent, "modelId", None)?,
                optional(&agent, "effort", None)?,
            )
        } else {
            let (assigned_model, assigned_effort) =
                route_assignment(self.state.as_ref(), &agent, runtime_id);
            let rows = catalog_rows(self.state.as_ref());
            let model_repair = model_repair_command(&rows, runtime_id, &agent.id);
            // A seat that named no model keeps none: the profile default
            // is not a choice. A route or policy cell still is.
            let model = if let Some(value) = optional(&agent, "modelId", model_repair.as_deref())? {
                Some(value)
            } else if selection_is_route_or_cell(&agent, "model") {
                assigned_model
            } else {
                None
            };
            let effort_repair =
                effort_repair_command(&rows, runtime_id, &agent.id, model.as_deref().unwrap_or(""));
            // A seat that named no level keeps none, whether or not it
            // named a model: the profile default is not a choice, and no
            // runtime refuses the vendor default here.
            let effort = optional(&agent, "effort", effort_repair.as_deref())?.or_else(|| {
                selection_is_route_or_cell(&agent, "effort")
                    .then_some(assigned_effort)
                    .flatten()
            });
            (model, effort)
        };
        let now = self.clock.now();
        let mut rows = store.list("runtime-probes", &|row| {
            text(row, "runtime") == Some(runtime_id)
                && text(row, "runtimeVersion") == Some(reviewed.runtime_version.as_str())
                && text(row, "binaryPath").is_some()
                && text(row, "binaryHash") == Some(reviewed.binary_hash.as_str())
                && text(row, "schemaHash") == reviewed.schema_hash.as_deref()
                && text(row, "os") == Some(std::env::consts::OS)
                // Probe rows are written per agent at first launch; without an
                // agent scope the global latest row of another agent launched
                // in the same second would replace this launch's evidence
                // binding (`version_binding_changed`). Rows without an agent
                // stay shared (legacy/global probes).
                && text(row, "agentId").is_none_or(|agent| agent == scope.agent_id)
                && matches!((time(row, "observedAtNanos"), time(row, "expiresAtNanos")), (Some(observed), Some(expires)) if observed <= now && expires > now && observed.checked_add(Duration::from_secs(86400)) == Some(expires))
        })?;
        rows.sort_by_key(|row| time(row, "observedAtNanos"));
        let evidence = rows.last().ok_or_else(|| unverified("evidence_ref"))?;
        let observed_at =
            time(evidence, "observedAtNanos").ok_or_else(|| unverified("observed_at"))?;
        let expires_at =
            time(evidence, "expiresAtNanos").ok_or_else(|| unverified("expires_at"))?;
        Ok(ScopedRuntimeProbeContext {
            scope: scope.clone(),
            runtime_id: runtime_id.into(),
            version: reviewed.runtime_version.clone(),
            binary_path: text(evidence, "binaryPath")
                .ok_or_else(|| unverified("binary_path"))?
                .into(),
            binary_hash: reviewed.binary_hash.clone(),
            schema_hash: reviewed.schema_hash.clone().unwrap_or_default(),
            os: std::env::consts::OS.into(),
            evidence_ref: evidence.id.clone(),
            observed_at,
            expires_at,
            mode: scope.mode.clone(),
            model,
            effort,
        })
    }
}

impl wefton_execution_ports::transport::RuntimeProbeInputPort for ScopedReader {
    fn context(
        &self,
        _: &str,
    ) -> Result<wefton_contracts::usage_records::RuntimeProbeContextInput, WeftonError> {
        Err(unverified("launch_scope"))
    }
    fn scoped_context(
        &self,
        scope: &LaunchScope,
        runtime_id: &str,
    ) -> Result<ScopedRuntimeProbeContext, WeftonError> {
        ScopedRuntimeProbeInputPort::context(self, scope, runtime_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unnamed_stays_unnamed_and_wrong_types_refuse() {
        // The probe reads the stored value or nothing: no profile
        // default fills a missing half, on any runtime.
        let mut agent = StoredRecord {
            id: "agent".into(),
            version: 1,
            fields: Default::default(),
        };
        assert_eq!(optional(&agent, "effort", None).unwrap(), None);
        agent
            .fields
            .insert("effort".into(), JsonValue::String("high".into()));
        assert_eq!(
            optional(&agent, "effort", None).unwrap(),
            Some("high".to_string())
        );
        agent.fields.insert("effort".into(), JsonValue::Bool(false));
        assert_eq!(
            optional(&agent, "effort", None).unwrap_err().code,
            ErrorCode::PluginNotReady
        );
    }

    /// One start function: repair suggestions come from the catalog
    /// rows, first row first.
    #[test]
    fn repair_commands_come_from_catalog_rows() {
        let rows = vec![
            (
                "muse".to_string(),
                "muse-wonder-1.0".to_string(),
                vec!["low".to_string(), "high".to_string()],
            ),
            (
                "muse".to_string(),
                "muse-spark-1.3".to_string(),
                vec!["low".to_string(), "high".to_string()],
            ),
            (
                "codex".to_string(),
                "gpt 6.1 terra".to_string(),
                vec!["low".to_string(), "high".to_string()],
            ),
        ];
        // One function: the repair names the first catalog row; the
        // launch serves any row, so no effort is forced.
        assert_eq!(
            model_repair_command(&rows, "meta.muse", "agent_m").as_deref(),
            Some(
                "wefton agent set-model agent_m --model muse-wonder-1.0 --actor 'agent:<leader>|human:<name>'"
            )
        );
        assert_eq!(
            model_repair_command(&rows, "openai.codex", "agent_c").as_deref(),
            Some(
                "wefton agent set-model agent_c --model 'gpt 6.1 terra' --effort low --actor 'agent:<leader>|human:<name>'"
            )
        );
        assert_eq!(
            effort_repair_command(&rows, "openai.codex", "agent_c", "gpt 6.1 terra").as_deref(),
            Some(
                "wefton agent set-model agent_c --effort low --actor 'agent:<leader>|human:<name>'"
            )
        );
        // An empty catalog suggests a sync, like the turn check.
        assert_eq!(
            model_repair_command(&[], "openai.codex", "agent_c").as_deref(),
            Some("wefton maintenance --actor 'agent:<leader>|human:<name>'")
        );
        assert_eq!(
            effort_repair_command(&[], "openai.codex", "agent_c", "gpt 6.1 terra"),
            None
        );
    }
}
