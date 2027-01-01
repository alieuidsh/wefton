use super::spawn::error;
use super::{AgentLifecycle, SpawnRequest};
use crate::agent_registry::{self, AgentRecord, AgentStatus};
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{AuditObligation, AuditedChange, InsertRecord};
type Result<T> = std::result::Result<T, WeftonError>;

/// One rule for agent names, shared by spawn and dispatch: names in
/// any language; the id stays ASCII (opaque `prefix_hex32`, never
/// derived from the name). A name is 1..=64 characters, never a path
/// (`/`, `\`, `.`, `..`) or control characters, and never shaped like
/// an id, so `--agent id-or-name` stays unambiguous.
pub(super) fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > 64 {
        return false;
    }
    if matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return false;
    }
    // No spaces: names travel through `--agent id-or-name` and
    // dispatch labels, where a space splits the token.
    if !name
        .chars()
        .all(|c| !c.is_control() && (c.is_alphanumeric() || matches!(c, '.' | '_' | '-')))
    {
        return false;
    }
    !looks_like_id(name)
}

fn looks_like_id(name: &str) -> bool {
    name.split_once('_').is_some_and(|(prefix, suffix)| {
        !prefix.is_empty()
            && prefix.bytes().all(|b| b.is_ascii_lowercase())
            && suffix.len() >= 4
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub(super) fn check_name(name: Option<&str>) -> Result<()> {
    if let Some(name) = name {
        if looks_like_id(name) {
            return Err(error(
                ErrorCode::InvalidInput,
                "name_looks_like_id",
                "agent name looks like an id",
            ));
        }
        if !valid_name(name) {
            return Err(error(
                ErrorCode::InvalidInput,
                "name_invalid",
                "invalid agent name",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_refs(
    refs: &[agent_registry::AgentRef],
    agents: &[AgentRecord],
    worktree: Option<&str>,
) -> Result<()> {
    if refs.len() > 8 {
        return Err(error(
            ErrorCode::LimitExceeded,
            "ref_limit_reached",
            "an agent has at most eight references",
        ));
    }
    let mut ids = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    for r in refs {
        let target = agents.iter().find(|a| a.id == r.agent_id).ok_or_else(|| {
            error(
                ErrorCode::NotFound,
                "ref_target_not_found",
                "referenced agent is not in the project",
            )
        })?;
        if target.status == AgentStatus::Retired {
            return Err(error(
                ErrorCode::InvalidInput,
                "ref_target_retired",
                "referenced agent is retired",
            ));
        }
        let path = target
            .worktree
            .as_deref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                error(
                    ErrorCode::InvalidInput,
                    "ref_target_has_no_worktree",
                    "referenced agent has no worktree",
                )
            })?;
        if Some(path) == worktree {
            return Err(error(
                ErrorCode::InvalidInput,
                "ref_self",
                "an agent cannot reference its own worktree",
            ));
        }
        if r.alias.is_empty()
            || r.alias.len() > 32
            || r.alias == "."
            || r.alias == ".."
            || !r
                .alias
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "ref_alias_invalid",
                "invalid reference alias",
            ));
        }
        if !aliases.insert(r.alias.to_lowercase()) {
            return Err(error(
                ErrorCode::Conflict,
                "ref_alias_in_use",
                "reference alias is already used",
            ));
        }
        if !ids.insert(&r.agent_id) {
            return Err(error(
                ErrorCode::InvalidInput,
                "ref_duplicate",
                "agent is referenced twice",
            ));
        }
    }
    Ok(())
}

pub(super) fn check_worktree(
    lifecycle: &AgentLifecycle,
    agents: &[AgentRecord],
    role: &AgentRole,
    path: &str,
) -> Result<()> {
    if !matches!(role, AgentRole::Worker) {
        return Ok(());
    }
    let fs = lifecycle._state.filesystem();
    let key = |path: &str| -> Result<wefton_foundation::core_path_key::PathKey> {
        let resolved = fs.probe_path(std::path::Path::new(path))?.map_or_else(
            || path.to_owned(),
            |(path, _)| path.to_string_lossy().into_owned(),
        );
        let platform = if cfg!(windows) { "win32" } else { "linux" };
        Ok(wefton_foundation::core_path_key::path_key(
            &resolved, platform,
        ))
    };
    let target = key(path)?;
    for agent in agents.iter().filter(|agent| {
        matches!(agent.role, AgentRole::Worker) && agent.status != AgentStatus::Retired
    }) {
        if let Some(other) = agent.worktree.as_deref()
            && key(other)? == target
        {
            return Err(error(
                ErrorCode::Conflict,
                "worktree_in_use",
                "worktree is already used by a writer",
            ));
        }
    }
    Ok(())
}

fn roster_owns(
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    agents: &[AgentRecord],
    candidate: &std::path::Path,
) -> Result<bool> {
    let key = |path: &str| -> Result<wefton_foundation::core_path_key::PathKey> {
        let resolved = fs.probe_path(std::path::Path::new(path))?.map_or_else(
            || path.to_owned(),
            |(path, _)| path.to_string_lossy().into_owned(),
        );
        let platform = if cfg!(windows) { "win32" } else { "linux" };
        Ok(wefton_foundation::core_path_key::path_key(
            &resolved, platform,
        ))
    };
    let target = key(&candidate.to_string_lossy())?;
    for agent in agents {
        if let Some(worktree) = agent.worktree.as_deref()
            && key(worktree)? == target
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn root_worktree(
    lifecycle: &AgentLifecycle,
    project: &str,
    name: &str,
) -> Result<String> {
    let fs = lifecycle._state.filesystem();
    let root = fs.bound_data_root()?;
    let pin = fs.checked_path(&root, false)?;
    let boundary = fs.acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
        registered_source: root.clone(),
        authorized_identity: pin.identity().ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "worktree_parent_missing",
                "data root identity is unavailable",
            )
        })?,
    })?;
    let worktrees = std::path::Path::new(wefton_foundation::core_path_key::WORKTREES_DIR_NAME);
    let project_dir = worktrees.join(project);
    for parent in [worktrees.to_path_buf(), project_dir.clone()] {
        if boundary.stat(&parent)?.is_none() {
            boundary.create_private_directory(&parent)?;
        }
    }
    // The project-open private Git copy occupies
    // worktrees/<project>/<owner> (default leaf "worker") before any agent
    // spawn. An auto worktree for a same-named agent must not claim that
    // occupied leaf: allocation would refuse it as not a git worktree.
    // Fall back deterministically to "<name>-2", unless an existing agent
    // record already owns the leaf (earlier auto spawn / batch retry), in
    // which case allocation revalidates and reuses that worktree.
    let candidate = wefton_foundation::core_path_key::writer_worktree_path(&root, project, name);
    let leaf = if !name.is_empty() && boundary.stat(&project_dir.join(name))?.is_some() {
        let agents = agent_registry::spawn_candidates(&lifecycle._registry, project)?;
        #[cfg(target_os = "linux")]
        let interrupted = boundary
            .stat(
                &project_dir.join(wefton_foundation::core_path_key::worker_copy_journal(
                    std::ffi::OsStr::new(name),
                )),
            )?
            .is_some();
        #[cfg(not(target_os = "linux"))]
        let interrupted = false;
        if interrupted || roster_owns(fs, &agents, &candidate)? {
            name.to_owned()
        } else {
            format!("{name}-2")
        }
    } else {
        name.to_owned()
    };
    wefton_foundation::core_path_key::writer_worktree_path(&root, project, &leaf)
        .into_os_string()
        .into_string()
        .map_err(|_| {
            error(
                ErrorCode::InvalidInput,
                "worktree_path_invalid",
                "worktree path is not Unicode",
            )
        })
}

fn sval(value: impl Into<String>) -> JsonValue {
    JsonValue::String(value.into())
}
fn optional(value: Option<&str>) -> JsonValue {
    value.map_or(JsonValue::Null, sval)
}

pub(crate) fn record_fields(
    request: &SpawnRequest,
    agent: &AgentRecord,
) -> Result<BTreeMap<String, JsonValue>> {
    let iso = crate::runner_svc::iso_from_time(agent.created_at)
        .ok_or_else(|| error(ErrorCode::InvalidInput, "clock_invalid", "invalid clock"))?;
    let selection = JsonValue::Object(
        [
            (
                "model".into(),
                sval(if request.model.is_some() {
                    "explicit"
                } else {
                    "cell"
                }),
            ),
            (
                "effort".into(),
                sval(if request.effort.is_some() {
                    "explicit"
                } else {
                    "cell"
                }),
            ),
        ]
        .into(),
    );
    let refs = agent
        .refs
        .iter()
        .map(|r| {
            JsonValue::Object(
                [
                    ("agentId".into(), sval(&r.agent_id)),
                    ("alias".into(), sval(&r.alias)),
                ]
                .into(),
            )
        })
        .collect();
    let fields: BTreeMap<_, _> = [
        ("projectId".into(), sval(&agent.project_id)),
        ("name".into(), optional(agent.name.as_deref())),
        (
            "role".into(),
            sval(match agent.role {
                AgentRole::Leader => "leader",
                AgentRole::Worker => "worker",
                AgentRole::Reviewer => "reviewer",
                AgentRole::Researcher => "researcher",
                AgentRole::Dispatcher => "dispatcher",
                AgentRole::Integrator => "integrator",
            }),
        ),
        ("runtimePluginId".into(), sval(&agent.runtime_plugin_id)),
        ("modelId".into(), optional(agent.model_id.as_deref())),
        ("modelSelection".into(), selection),
        ("effort".into(), optional(agent.effort.as_deref())),
        (
            "parentAgentId".into(),
            optional(agent.parent_agent_id.as_deref()),
        ),
        (
            "spawnedByAgentId".into(),
            optional(agent.spawned_by_agent_id.as_deref()),
        ),
        ("permissions".into(), JsonValue::Array(vec![])),
        ("worktree".into(), optional(agent.worktree.as_deref())),
        ("worktreeOf".into(), optional(agent.worktree_of.as_deref())),
        ("purpose".into(), optional(agent.purpose.as_deref())),
        (
            "options".into(),
            agent.options.as_ref().map_or(JsonValue::Null, |options| {
                JsonValue::Object(
                    options
                        .iter()
                        .map(|(key, value)| (key.clone(), sval(value)))
                        .collect(),
                )
            }),
        ),
        ("refs".into(), JsonValue::Array(refs)),
        ("status".into(), sval("IDLE")),
        ("createdAt".into(), sval(iso)),
    ]
    .into();
    Ok(fields)
}

/// The spawn-time choice record stored on the agent row: the chosen model,
/// tier and effort, why they were chosen, and a hash of the catalog the
/// choice was made against. Historical explanations read only this record.
fn choice_record(
    lifecycle: &AgentLifecycle,
    request: &SpawnRequest,
    agent: &AgentRecord,
) -> JsonValue {
    let policy = lifecycle._models.spawn_model_policy().unwrap_or(
        wefton_feature_ports::models::SpawnModelPolicy {
            catalog: Vec::new(),
            assignments: BTreeMap::new(),
        },
    );
    // The seat keeps the program's own id; a row is named by it or by its label.
    let named = |entry: &&wefton_feature_ports::models::SpawnCatalogEntry| {
        agent
            .model_id
            .as_deref()
            .is_some_and(|model| entry.model == model || entry.cli_id.as_deref() == Some(model))
    };
    let entry = policy
        .catalog
        .iter()
        .find(|entry| entry.runtime == agent.runtime_plugin_id && named(entry))
        .or_else(|| policy.catalog.iter().find(named));
    let mut canonical = String::new();
    let mut entries: Vec<_> = policy.catalog.iter().collect();
    entries.sort_by(|a, b| (&a.runtime, &a.model).cmp(&(&b.runtime, &b.model)));
    for entry in entries {
        canonical.push_str(&entry.runtime);
        canonical.push('\0');
        canonical.push_str(&entry.model);
        canonical.push('\0');
        canonical.push_str(entry.cli_id.as_deref().unwrap_or(""));
        canonical.push('\0');
        canonical.push_str(&entry.efforts.join(","));
        canonical.push('\0');
        canonical.push_str(entry.tier.as_deref().unwrap_or(""));
        canonical.push('\n');
    }
    let reason = if request.model.is_some() {
        "explicit model requested at spawn"
    } else if entry.is_some() {
        "role assignment cell in the spawn catalog"
    } else {
        "no catalog assignment recorded at spawn"
    };
    JsonValue::Object(
        [
            ("runtime".into(), sval(&agent.runtime_plugin_id)),
            (
                "cliId".into(),
                entry.map_or(JsonValue::Null, |entry| optional(entry.cli_id.as_deref())),
            ),
            ("model".into(), optional(agent.model_id.as_deref())),
            ("effort".into(), optional(agent.effort.as_deref())),
            (
                "tier".into(),
                entry.map_or(JsonValue::Null, |entry| optional(entry.tier.as_deref())),
            ),
            ("reason".into(), sval(reason)),
            (
                "catalogHash".into(),
                sval(wefton_foundation::sha256_hex(canonical.as_bytes())),
            ),
            (
                "recordedAt".into(),
                crate::runner_svc::iso_from_time(agent.created_at).map_or(JsonValue::Null, sval),
            ),
        ]
        .into(),
    )
}

pub(super) fn requested_configuration(request: &SpawnRequest) -> JsonValue {
    JsonValue::Object(
        [
            ("runtime".into(), optional(request.runtime.as_deref())),
            ("model".into(), optional(request.model.as_deref())),
        ]
        .into(),
    )
}

pub(super) fn persist(
    lifecycle: &AgentLifecycle,
    request: &SpawnRequest,
    agent: &AgentRecord,
    request_id: Option<&str>,
    base: Option<&str>,
    branch: Option<&str>,
) -> Result<()> {
    let mut fields = record_fields(request, agent)?;
    if agent.worktree_of.is_some() {
        fields.remove("worktree");
    }
    if let Some(base) = base {
        fields.insert("base".into(), sval(base));
    }
    // Folder and branch are written down with the seat as made; later
    // steps read them from here and never derive one from the other.
    if let Some(branch) = branch {
        fields.insert("branch".into(), sval(branch));
    }
    fields.insert(
        "choiceRecord".into(),
        choice_record(lifecycle, request, agent),
    );
    let key = format!(
        "audit.obligation/{}",
        agent
            .id
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let data = JsonValue::Object(
        [
            ("outboxKey".into(), sval(&key)),
            ("agentId".into(), sval(&agent.id)),
            ("role".into(), fields["role"].clone()),
            ("runtimePluginId".into(), sval(&agent.runtime_plugin_id)),
            ("gate".into(), sval("B8")),
            ("actor".into(), sval(&request.actor)),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "agent.spawn",
        &sval(format!("agent:{}", agent.id)),
        &sval(&agent.project_id),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let change = AuditedChange::Insert {
        collection: "agents".into(),
        record: InsertRecord {
            id: agent.id.clone(),
            fields,
        },
    };
    let mut changes = vec![change];
    if let Some(request_id) = request_id {
        let id = format!(
            "spawn-{}-{}-{request_id}",
            request.project_id.len(),
            request.project_id
        );
        changes.push(AuditedChange::Insert {
            collection: "spawn-claims".into(),
            record: InsertRecord {
                id,
                fields: [
                    ("agentId".into(), sval(&agent.id)),
                    ("projectId".into(), sval(&request.project_id)),
                    ("requestId".into(), sval(request_id)),
                    ("actor".into(), sval(&request.actor)),
                    ("binding".into(), sval("spawn-atomic-v1")),
                    (
                        "requestedConfiguration".into(),
                        requested_configuration(request),
                    ),
                ]
                .into(),
            },
        });
        changes.push(AuditedChange::Insert {
            collection: "spawn-claim-agents".into(),
            record: InsertRecord {
                id: agent.id.clone(),
                fields: [("requestId".into(), sval(request_id))].into(),
            },
        });
    }
    lifecycle
        ._state
        .project_store(&request.project_id)?
        .commit_audited_at_head(
            &changes,
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        )?;
    Ok(())
}

pub(super) fn options(
    lifecycle: &AgentLifecycle,
    runtime: &str,
    manifest: &JsonValue,
    requested: &[String],
) -> Result<Option<BTreeMap<String, String>>> {
    fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
        match value {
            JsonValue::Object(fields) => Some(fields),
            _ => None,
        }
    }
    let transport = object(manifest)
        .and_then(|o| o.get("spec"))
        .and_then(object)
        .and_then(|o| o.get("transport"))
        .and_then(object);
    let flags = transport
        .and_then(|o| o.get("option_flags"))
        .and_then(object);
    let mut values = BTreeMap::new();
    for entry in requested {
        let (name, value) = entry.split_once('=').ok_or_else(|| {
            error(
                ErrorCode::InvalidInput,
                "option_not_supported",
                "option must be name=on or name=off",
            )
        })?;
        if name.is_empty()
            || name.len() > 20
            || !name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
            || !matches!(value, "on" | "off")
            || !flags.is_some_and(|flags| flags.contains_key(name))
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "option_not_supported",
                "runtime does not support the requested option",
            ));
        }
        values.insert(name.to_owned(), value.to_owned());
    }
    let Some(flags) = flags.filter(|flags| !flags.is_empty()) else {
        return Ok(None);
    };
    let fs = lifecycle._state.filesystem();
    let root = fs.bound_data_root()?;
    let pin = fs.checked_path(&root, false)?;
    let boundary = fs.acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
        registered_source: root,
        authorized_identity: pin.identity().ok_or_else(|| {
            error(
                ErrorCode::Unsupported,
                "option_not_supported",
                "runtime options cannot be read",
            )
        })?,
    })?;
    let path = std::path::Path::new("context.json");
    let settings = if boundary.stat(path)?.is_some() {
        let bytes = boundary.read_bounded(path, wefton_contracts::setup_context::MAX_BYTES + 1)?;
        wefton_contracts::setup_context::decode(&bytes)
    } else {
        None
    };
    let saved = settings
        .as_ref()
        .and_then(|o| {
            o.get("answers")
                .and_then(|a| a.get("runtimeOptions"))
                .or_else(|| o.get("runtimeOptions"))
        })
        .and_then(wefton_contracts::setup_context::stored_runtime_options)
        .and_then(|o| o.get(runtime))
        .and_then(serde_json::Value::as_object);
    let defaults = transport
        .and_then(|o| o.get("option_defaults"))
        .and_then(object);
    for name in flags.keys() {
        if values.contains_key(name) {
            continue;
        }
        let saved = saved
            .and_then(|o| o.get(name))
            .and_then(serde_json::Value::as_str)
            .filter(|v| matches!(*v, "on" | "off"));
        let default = defaults.and_then(|o| o.get(name)).and_then(|v| match v {
            JsonValue::String(value) if value == "on" || value == "off" => Some(value.as_str()),
            _ => None,
        });
        values.insert(name.clone(), saved.or(default).unwrap_or("off").to_owned());
    }
    Ok(Some(values))
}

fn catalog_wording(
    rows: &[wefton_feature_ports::models::SpawnCatalogEntry],
    cli: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<()> {
    let mut policy = wefton_model_rules::model_policy::default_model_policy();
    policy.catalog = rows
        .iter()
        .map(|row| wefton_model_rules::model_policy::CatalogEntry {
            cli: row.runtime.clone(),
            model: row.model.clone(),
            efforts: row.efforts.clone(),
            cli_id: row.cli_id.clone(),
            price: None,
            effort_multipliers: None,
            tier_evidence: None,
            tier_override: None,
            available: None,
            discovery_source: None,
            raw_ids: vec![],
            tier_provenance: None,
            price_provenance: None,
            usage_provenance: None,
            probed_at: None,
            probed_binary_hash: None,
            probed_sign_in: None,
            research_state: None,
            alias_for: None,
        })
        .collect();
    super::spawn_model::validate(&policy, cli, model, effort).map(|_| ())
}

/// A community manifest's choice-relevant shape, read like any other
/// data-dir file, relative to the bound root. `None` when unreadable:
/// the launch judges it.
fn community_live_manifest(
    state: &dyn wefton_state_ports::store::StatePorts,
    slug: &str,
) -> Option<wefton_contracts::acp_live_facts::LiveManifest> {
    const MAX_MANIFEST_BYTES: usize = 262_144;
    let fs = state.filesystem();
    let root = fs.bound_data_root().ok()?;
    let pin = fs.checked_path(&root, false).ok()?;
    let boundary = fs
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: root.clone(),
            authorized_identity: pin.identity()?,
        })
        .ok()?;
    let text = boundary
        .read_bounded(
            std::path::Path::new(&format!("runtimes/community/{slug}.json")),
            MAX_MANIFEST_BYTES + 1,
        )
        .ok()
        .filter(|bytes| bytes.len() <= MAX_MANIFEST_BYTES)
        .and_then(|bytes| String::from_utf8(bytes).ok())?;
    let doc: serde_json::Value = serde_json::from_str(&text).ok()?;
    wefton_contracts::acp_live_facts::LiveManifest::from_manifest_json(&doc)
}

pub(super) struct CheckedModel {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub not_checked: Option<String>,
}

pub(super) fn model(
    lifecycle: &AgentLifecycle,
    runtime: &str,
    role: &AgentRole,
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
    repair_agent: Option<&str>,
) -> Result<CheckedModel> {
    model_for_origin(
        lifecycle,
        runtime,
        role,
        requested_model,
        requested_effort,
        repair_agent,
        None,
    )
}

pub(super) fn model_for_origin(
    lifecycle: &AgentLifecycle,
    runtime: &str,
    role: &AgentRole,
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
    repair_agent: Option<&str>,
    // Set-model supplies the origin. Spawn and its preflight have no existing selection.
    origin: Option<wefton_contracts::launch_answer::ModelOrigin>,
) -> Result<CheckedModel> {
    // One type for the choice: a blank half is refused, never stored.
    if let Err(choice) = wefton_contracts::choice::Choice::parse(requested_model, requested_effort)
    {
        return Err(error(
            ErrorCode::InvalidInput,
            choice.reason,
            choice.message,
        ));
    }
    use wefton_contracts::launch_answer::{
        self, CatalogRow, MachineFacts, StartAnswer, StartQuery,
    };
    use wefton_contracts::proto_vocab::PluginState;
    let supplied = lifecycle._models.spawn_model_policy()?;
    let inventory = lifecycle._plugins.manifest_inventory().unwrap_or_default();
    let known: Vec<String> = inventory.iter().map(|entry| entry.id.clone()).collect();
    let full = launch_answer::canon_runtime(runtime, &known);
    let role_name = match role {
        AgentRole::Leader => "leader",
        AgentRole::Worker => "worker",
        AgentRole::Reviewer => "reviewer",
        AgentRole::Researcher => "researcher",
        AgentRole::Dispatcher => "dispatcher",
        AgentRole::Integrator => "integrator",
    };
    // Policy cells stay keyed by the worker mapping (assignments only
    // know leader/worker/reviewer); the start check uses the true role.
    let cell_role = match role {
        AgentRole::Leader => "leader",
        AgentRole::Reviewer => "reviewer",
        AgentRole::Worker
        | AgentRole::Researcher
        | AgentRole::Dispatcher
        | AgentRole::Integrator => "worker",
    };
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(windows) {
        "windows"
    } else {
        "other"
    };
    let catalog: Vec<CatalogRow> = supplied
        .catalog
        .iter()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    let cli = if supplied.catalog.iter().any(|row| row.runtime == full) {
        full.clone()
    } else {
        full.rsplit('.').next().unwrap_or(&full).to_owned()
    };
    let assignment = supplied
        .assignments
        .get(&cli)
        .and_then(|roles| roles.get(cell_role));
    let program_admitted = inventory
        .iter()
        .find(|entry| entry.id == full)
        .map(|entry| entry.state == PluginState::Ready);
    // Whatever spawn accepts can start: the one function answers, so
    // the prediction and the launch cannot differ. Sign-in and network
    // are unknown here; the launch probes them for real. The stored
    // probe levels for the asked model are the offered set, from the one
    // builder; a community seat is judged with its admitted manifest,
    // like at the turn (an unreadable manifest leaves the judgment to
    // the launch, as before).
    let community = full
        .strip_prefix("unverified.")
        .and_then(|slug| community_live_manifest(lifecycle._state.as_ref(), slug));
    let ask = |model: Option<&str>, effort: Option<&str>| {
        let query = StartQuery {
            runtime: &full,
            role: role_name,
            os,
            model,
            effort,
            network: None,
            machine: MachineFacts {
                program_admitted,
                signed_in: None,
                full_network_verified: None,
                admitted_identity: None,
            },
            catalog: &catalog,
            acp: wefton_contracts::acp_live_facts::acp_input_for(
                os,
                &full,
                community.as_ref(),
                &catalog,
                model,
            ),
            agent: repair_agent,
        };
        launch_answer::answer_dated(&query, &|| lifecycle._models.catalog_is_old())
    };
    use wefton_feature_ports::launch_plan::in_order;
    let cell_model = assignment.map(|cell| cell.model.as_str());
    let picked = in_order(requested_model, None, cell_model, None);
    let pi_spawn = full == "pi.pi" && origin.is_none();
    let candidate_model = if pi_spawn {
        let (route, _) = wefton_feature_ports::launch_plan::pi_spawn_choice(&supplied, picked)
            .map_err(|routes| {
                if routes.is_empty() {
                    error(
                        ErrorCode::InvalidInput,
                        "dispatch_no_model",
                        "Pi needs an API route. Run wefton api-route set --provider <id> --actor human:<name> / Pi 需要 API 路由，請先設定路由",
                    )
                } else {
                    let names = routes.join(", ");
                    error(
                        ErrorCode::InvalidInput,
                        "dispatch_model_ambiguous",
                        format!("Choose one Pi route with --model / 請用 --model 選擇一個 Pi 路由：{names}"),
                    )
                }
            })?;
        Some(route)
    } else {
        picked.map(|(model, _)| model)
    };
    let cell_effort = assignment.and_then(|cell| cell.effort.as_deref());
    let effort = in_order(requested_effort, None, cell_effort, None).map(|(effort, _)| effort);
    let verdict = ask(candidate_model, effort);
    // A routed default the launch cannot take is left out; only an
    // asked-for effort is refused.
    let retry_without_cell_effort = requested_effort.is_none()
        && cell_effort.is_some()
        && matches!(&verdict, StartAnswer::Refused(refusal) if refusal.reason.starts_with("effort_"));
    let verdict = if retry_without_cell_effort {
        ask(candidate_model, None)
    } else {
        verdict
    };
    match verdict {
        // The store keeps the program's own id, not the display label:
        // every later turn resolves the same id again. The id is
        // missing only for the `runtime-default` pseudo-model, which
        // the seat keeps as written (it means "no choice").
        StartAnswer::Launch(launch) => Ok(CheckedModel {
            model: (requested_model.is_some() || pi_spawn)
                .then_some(launch.wire_id.or(launch.model))
                .flatten(),
            effort: launch.effort,
            not_checked: launch.not_checked,
        }),
        StartAnswer::Refused(refusal) => {
            // A new effort for a seat whose model is gone answers with
            // the sentence about the gone model, and one command that
            // sets both: spawn's wording prints no command, which
            // strands the leader. Only callers judging the seat's own
            // stored pin print this; a freshly typed `--model` keeps
            // spawn's catalog wording instead of claiming the typo is
            // gone from the list.
            if origin == Some(launch_answer::ModelOrigin::Stored)
                && let (Some(seat), Some(asked)) = (repair_agent, requested_effort)
                && matches!(refusal.reason, "model_unknown" | "model_ambiguous")
            {
                let mut message = refusal.message;
                if let Some(repair) =
                    launch_answer::model_effort_repair_command(&catalog, &full, os, seat, asked)
                {
                    message = format!("{message}. Repair: {repair} / 修正：{repair}");
                }
                return Err(error(ErrorCode::InvalidInput, refusal.reason, message));
            }
            // A row that offers no level takes no choice at all: the
            // core's sentence stands, not spawn's valid-efforts list.
            let effortless = refusal.reason == "effort_not_in_model"
                && candidate_model.is_some_and(|model| {
                    supplied.catalog.iter().any(|row| {
                        row.runtime == cli
                            && (row.model == model || row.cli_id.as_deref() == Some(model))
                            && row.efforts.is_empty()
                    })
                });
            let from_list = !effortless
                && (matches!(refusal.reason, "model_unknown" | "model_ambiguous")
                    || refusal.reason == "effort_not_in_model");
            // A refusal the list gave keeps spawn's wording: the closest
            // catalog id, the valid efforts.
            if from_list {
                catalog_wording(&supplied.catalog, &cli, candidate_model, requested_effort)?;
            }
            let mut message = refusal.message;
            // A repair command names its agent; without one the
            // message hint (use --model/--effort) stands alone.
            if let Some(repair) = refusal.repair {
                message = format!("{message}. Repair: {repair} / 修正：{repair}");
            }
            Err(error(ErrorCode::InvalidInput, refusal.reason, message))
        }
    }
}
