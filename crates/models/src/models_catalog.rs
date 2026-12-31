use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::models::{MissingModelRow, SyncCounts};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_model_rules::model_policy::RoleAssignments;
use wefton_model_rules::model_policy::{CatalogEntry as PolicyEntry, validate_model_policy};
use wefton_model_rules::model_policy::{ModelAssignment, ModelAssignments, ModelPolicy};
use wefton_model_rules::prices::{ModelPrice, PriceVerified};
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use crate::models_discovery::{
    is_effort_head, is_option, parse_agy_lines, parse_bullets, parse_id_label, parse_pi_table,
    parse_provider_json, parse_provider_lines, parse_slug_json, pipe_values, possible_values,
    usage_line,
};
use crate::models_json::{parse_json, quote, str_of};
pub enum DiscoveryParser {
    ModelTable,
    IdLabelLines,
    BulletModelLines,
    SlugJsonModels,
    TabEffortLines,
    ProviderModelLines,
    ProviderJsonDetails,
    AgyModelLines,
}

pub fn discovery_parser(
    name: &str,
) -> Result<crate::models_catalog::DiscoveryParser, wefton_foundation::core_error::WeftonError> {
    Ok(match name {
        "pi-model-table" => DiscoveryParser::ModelTable,
        "id-label-lines" => DiscoveryParser::IdLabelLines,
        "bullet-model-lines" => DiscoveryParser::BulletModelLines,
        "slug-json-models" => DiscoveryParser::SlugJsonModels,
        "tab-effort-lines" => DiscoveryParser::TabEffortLines,
        "provider-model-lines" => DiscoveryParser::ProviderModelLines,
        "provider-json-details" => DiscoveryParser::ProviderJsonDetails,
        "agy-model-lines" => DiscoveryParser::AgyModelLines,
        other => {
            let message =
                format!("no discovery parser named {other} (reason: discovery_parser_unknown)");
            return Err(fail(
                ErrorCode::InvalidInput,
                &message,
                "discovery_parser_unknown",
            ));
        }
    })
}

#[derive(Clone)]
pub struct DiscoveredEntry {
    pub cli: String,
    pub model: String,
    pub efforts: Vec<String>,
    pub cli_id: String,
    pub free: Option<bool>,
    pub raw_observations: Vec<(String, Option<String>, String)>,
    /// sha256 of the binary that answered, when the discoverer knows
    /// it (the ACP session probe does; CLI discovery does not).
    pub probed_binary_hash: Option<String>,
    /// sha256 of the sign-in file's bytes whose login answered, when
    /// the discoverer knows it (the ACP session probe does; the bytes
    /// themselves are never stored).
    pub probed_sign_in: Option<String>,
    /// Where this row's levels were told, when the row comes from the
    /// ACP session probe (one of the `LEVELS_SESSION_*` sources below;
    /// CLI discovery leaves None and its rows show as before).
    pub levels_source: Option<String>,
}

/// Levels told by session/new for the session's current model: the
/// only row of a copied session list that may show them.
pub const LEVELS_SESSION_CURRENT: &str = "session current model";
/// Levels asked per model through a model setting: each row's own.
pub const LEVELS_SESSION_MODEL_SETTING: &str = "session model setting";
/// A session list copied onto a row it was not told for: shown as
/// not told, never as the row's own.
pub const LEVELS_SESSION_NOT_TOLD: &str = "session levels not told";
/// Our own shipped manifest default, shown when the session told no
/// levels at all: never attributed to the session.
pub const LEVELS_SHIPPED_DEFAULT: &str = "shipped default";

pub fn effort_scale() -> Vec<String> {
    EFFORT_SCALE.iter().map(|level| level.to_string()).collect()
}

/// The effort levels a `--help` text lists, as the live sync reads
/// them (unfiltered: vendors advertise tiers beyond the generic
/// routing scale, e.g. ultra).
pub fn listed_efforts(text: &str) -> Option<Vec<String>> {
    let lines = crate::models_discovery::split_lines(text);
    let at = lines.iter().position(|line| is_effort_head(line))?;
    let mut block = vec![lines[at]];
    for line in lines.iter().skip(at + 1).take(8) {
        if is_option(line) || !(line.is_empty() || line.starts_with(char::is_whitespace)) {
            break;
        }
        block.push(*line);
    }
    let joined = block.join(" ");
    let listed = possible_values(&joined).or_else(|| pipe_values(&joined))?;
    Some(
        listed
            .iter()
            .map(|level| level.trim().to_lowercase())
            .collect(),
    )
}

pub fn parse_effort_levels(text: &str) -> Option<Vec<String>> {
    let named = listed_efforts(text)?;
    let levels: Vec<String> = EFFORT_SCALE
        .iter()
        .filter(|level| named.iter().any(|name| name.as_str() == **level))
        .map(|level| level.to_string())
        .collect();
    (!levels.is_empty()).then_some(levels)
}

pub fn parse_discovery(
    parser: crate::models_catalog::DiscoveryParser,
    text: &str,
    cli: &str,
) -> Result<Vec<crate::models_catalog::DiscoveredEntry>, wefton_foundation::core_error::WeftonError>
{
    parse_discovery_levels(parser, text, cli, None)
}

/// Like [`parse_discovery`], with the vendor's own level list. An
/// ending folds into its model only when that list names it for that
/// very model, or when the generic effort scale does (the session
/// list may lag the models list).
pub fn parse_discovery_levels(
    parser: crate::models_catalog::DiscoveryParser,
    text: &str,
    cli: &str,
    levels: Option<&[String]>,
) -> Result<Vec<crate::models_catalog::DiscoveredEntry>, wefton_foundation::core_error::WeftonError>
{
    if cli.trim().is_empty() {
        let message =
            "the discovery cli must be a non-empty string (reason: discovery_cli_invalid)";
        return Err(fail(
            ErrorCode::InvalidInput,
            message,
            "discovery_cli_invalid",
        ));
    }
    if matches!(parser, DiscoveryParser::ModelTable)
        && text
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("No models available. Use /login "))
    {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Pi reports no available models. Ask the operator to check the API route. Sessions need a verified Pi installation from setup. / Pi 回報沒有可用模型。請操作者檢查 API 路由。工作階段需要由設定程式安裝並驗證的 Pi。",
            "pi_no_models",
        ));
    }
    let name = parser_name(&parser);
    let failed = || {
        let message = format!(
            "the model list from parser {name} is not usable (reason: discovery_parse_failed)"
        );
        fail(ErrorCode::InvalidInput, &message, "discovery_parse_failed")
    };
    if !matches!(parser, DiscoveryParser::SlugJsonModels) && usage_line(text) {
        return Err(failed());
    }
    // The tab list teaches its own levels before any line is read.
    let levels_of = matches!(parser, DiscoveryParser::TabEffortLines)
        .then(|| crate::models_discovery::tab_levels_of(text, levels));
    let parsed = match parser {
        DiscoveryParser::ModelTable => parse_pi_table(text),
        DiscoveryParser::IdLabelLines => parse_id_label(text),
        DiscoveryParser::BulletModelLines => parse_bullets(text),
        DiscoveryParser::SlugJsonModels => parse_slug_json(text),
        DiscoveryParser::TabEffortLines => Some(tab_rows(text, levels_of.as_ref().unwrap())),
        DiscoveryParser::ProviderModelLines => Some(parse_provider_lines(text)),
        DiscoveryParser::ProviderJsonDetails => parse_provider_json(text),
        DiscoveryParser::AgyModelLines => parse_agy_lines(text),
    }
    .ok_or_else(failed)?;
    let mut out: Vec<DiscoveredEntry> = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut base_names: BTreeMap<String, String> = BTreeMap::new();
    for row in parsed {
        // Tab rows fold here only when they already folded in
        // `tab_rows` (their label matched): a folded row always
        // carries exactly its one suffix, an unfolded row carries
        // none, so re-running `tab_fold` on an unfolded row would
        // swallow a non-matching label row into its base.
        let folded = if matches!(parser, DiscoveryParser::TabEffortLines) && !row.efforts.is_empty()
        {
            tab_fold(&row.cli_id, levels_of.as_ref().unwrap())
        } else {
            (row.cli_id.as_str(), None)
        };
        let observations = if matches!(parser, DiscoveryParser::TabEffortLines) {
            vec![(
                folded.0.to_string(),
                folded.1.map(str::to_string),
                row.cli_id.clone(),
            )]
        } else if row.efforts.is_empty() {
            vec![(row.cli_id.clone(), None, row.cli_id.clone())]
        } else {
            row.efforts
                .iter()
                .map(|effort| (row.cli_id.clone(), Some(effort.clone()), row.cli_id.clone()))
                .collect()
        };
        let key = if matches!(parser, DiscoveryParser::TabEffortLines) {
            if folded.1.is_some() {
                base_names
                    .entry(folded.0.to_string())
                    .or_insert_with(|| normalize(&row.model))
                    .clone()
            } else {
                // Unfolded rows stay their own models even when they
                // share a label: the id keys them, never the label.
                normalize(&row.cli_id)
            }
        } else {
            normalize(&row.model)
        };
        if let Some(&index) = seen.get(&key) {
            let previous = &mut out[index];
            if previous.free.is_some() && row.free != Some(true) {
                previous.free = Some(false);
            }
            for effort in row.efforts {
                if !previous.efforts.contains(&effort) {
                    previous.efforts.push(effort);
                }
            }
            for observation in observations {
                if !previous.raw_observations.contains(&observation) {
                    previous.raw_observations.push(observation);
                }
            }
            continue;
        }
        seen.insert(key, out.len());
        let cli = cli.to_string();
        out.push(DiscoveredEntry {
            cli,
            model: row.model,
            efforts: row.efforts,
            cli_id: if matches!(parser, DiscoveryParser::TabEffortLines) {
                folded.0.to_string()
            } else {
                row.cli_id
            },
            free: row.free,
            raw_observations: observations,
            probed_binary_hash: None,
            probed_sign_in: None,
            levels_source: None,
        });
    }
    if out.is_empty() {
        return Err(failed());
    }
    Ok(out)
}

fn tab_fold<'a>(
    id: &'a str,
    levels_of: &std::collections::BTreeMap<String, Vec<String>>,
) -> (&'a str, Option<&'a str>) {
    let Some((base, suffix)) = id.rsplit_once('-') else {
        return (id, None);
    };
    if crate::models_discovery::base_has_level(levels_of, base, suffix) {
        (base, Some(suffix))
    } else {
        (id, None)
    }
}

fn tab_rows(
    text: &str,
    levels_of: &std::collections::BTreeMap<String, Vec<String>>,
) -> Vec<crate::models_discovery::Raw> {
    let mut rows = Vec::new();
    for line in crate::models_discovery::split_lines(text) {
        let Some((id, label)) = line.split_once('\t') else {
            continue;
        };
        let (id, label) = (id.trim(), label.trim());
        let (base, effort) = tab_fold(id, levels_of);
        if label.is_empty() || !crate::models_discovery::is_model_id(base) {
            continue;
        }
        // The id ending and the label ending belong together (letter
        // case aside); any other pairing keeps the full name.
        let matching_label = effort.is_some_and(|suffix| {
            crate::models_discovery::tab_paren(label)
                .is_some_and(|paren| paren.eq_ignore_ascii_case(suffix))
        });
        if matching_label {
            let mut row = crate::models_discovery::raw(
                crate::models_discovery::tab_label(label),
                id.to_string(),
            );
            if let Some(effort) = effort {
                row.efforts.push(effort.to_string());
            }
            rows.push(row);
            continue;
        }
        rows.push(crate::models_discovery::raw(
            label.to_lowercase(),
            id.to_string(),
        ));
    }
    rows
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogChangedField {
    CliId,
    Efforts,
    DiscoverySource,
    TierEvidence,
    ProbedBinary,
    ProbedSignIn,
}

pub struct CatalogUpdate {
    pub before: wefton_model_rules::model_policy::CatalogEntry,
    pub after: wefton_model_rules::model_policy::CatalogEntry,
    pub changed: Vec<crate::models_catalog::CatalogChangedField>,
}

#[derive(Default)]
pub struct CatalogDiff {
    pub added: Vec<wefton_model_rules::model_policy::CatalogEntry>,
    pub updated: Vec<crate::models_catalog::CatalogUpdate>,
    pub unchanged: Vec<wefton_model_rules::model_policy::CatalogEntry>,
    pub missing: Vec<wefton_model_rules::model_policy::CatalogEntry>,
    pub tier_updates: Vec<crate::models_catalog::CatalogUpdate>,
}

pub fn diff_catalog(
    catalog: &[wefton_model_rules::model_policy::CatalogEntry],
    discovered: &[crate::models_catalog::DiscoveredEntry],
) -> crate::models_catalog::CatalogDiff {
    let mut existing: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (index, entry) in catalog.iter().enumerate() {
        existing
            .entry(key_of(&entry.cli, &entry.model))
            .or_insert(index);
    }
    let (mut added, mut updated, mut unchanged) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen = BTreeSet::new();
    for found in discovered {
        let key = key_of(&found.cli, &found.model);
        if !seen.insert(key.clone()) {
            continue;
        }
        let source = crate::one_shot::muse_source(found).or(found.levels_source.as_deref());
        let Some(&index) = existing.get(&key) else {
            // A fallback never adds a row next to real
            // CLI-discovered rows of the same program: it stands in
            // only when the program lists nothing at all.
            if source.is_some_and(|source| source.ends_with("-default-fallback"))
                && catalog.iter().any(|entry| {
                    entry.cli == found.cli
                        && entry.discovery_source.as_deref().is_some_and(|known| {
                            known == "muse-exec-list-models" || known == "agy-models-list"
                        })
                })
            {
                continue;
            }
            let cli_id = Some(found.cli_id.clone());
            let mut entry = policy_entry(&found.cli, &found.model, found.efforts.clone(), cli_id);
            entry.discovery_source = source.map(String::from);
            entry.probed_binary_hash = found.probed_binary_hash.clone();
            entry.probed_sign_in = found.probed_sign_in.clone();
            entry.raw_ids = found
                .raw_observations
                .iter()
                .map(|(_, _, id)| id.clone())
                .collect();
            added.push(entry);
            continue;
        };
        let hit = &catalog[index];
        // Never overwrite a real CLI-discovered entry with the shipped fallback.
        if source.is_some_and(|source| source.ends_with("-default-fallback"))
            && hit
                .discovery_source
                .as_deref()
                .is_some_and(|known| known == "muse-exec-list-models" || known == "agy-models-list")
        {
            unchanged.push(hit.clone());
            continue;
        }
        // An unavailable help command can only repeat the single record
        // default. Keep the levels already confirmed for that fallback.
        if source.is_some_and(crate::one_shot::is_default_fallback)
            && hit.discovery_source.as_deref() == source
            && found.levels_source.as_deref() == Some("record")
            && !hit.efforts.is_empty()
        {
            unchanged.push(hit.clone());
            continue;
        }
        let mut changed = Vec::new();
        if hit.cli_id.as_deref().filter(|id| !id.is_empty()) != Some(found.cli_id.as_str()) {
            changed.push(CatalogChangedField::CliId);
        }
        if !same_set(&hit.efforts, &found.efforts) {
            changed.push(CatalogChangedField::Efforts);
        }
        if source.is_some() && hit.discovery_source.as_deref() != source {
            changed.push(CatalogChangedField::DiscoverySource);
        }
        // A replaced binary re-asks even a young list: a changed
        // answer hash marks the row updated (and re-stamps it).
        // Unknown on either side compares equal to nothing known.
        if found.probed_binary_hash.is_some() && hit.probed_binary_hash != found.probed_binary_hash
        {
            changed.push(CatalogChangedField::ProbedBinary);
        }
        // A changed sign-in re-asks the same way.
        if found.probed_sign_in.is_some() && hit.probed_sign_in != found.probed_sign_in {
            changed.push(CatalogChangedField::ProbedSignIn);
        }
        if changed.is_empty() {
            unchanged.push(hit.clone());
        } else {
            let mut after = hit.clone();
            if let Some(source) = source {
                after.discovery_source = Some(source.into());
            }
            after.cli_id = Some(found.cli_id.clone());
            after.efforts = found.efforts.clone();
            if found.probed_binary_hash.is_some() {
                after.probed_binary_hash = found.probed_binary_hash.clone();
            }
            if found.probed_sign_in.is_some() {
                after.probed_sign_in = found.probed_sign_in.clone();
            }
            updated.push(CatalogUpdate {
                before: hit.clone(),
                after,
                changed,
            });
        }
    }
    // An id that moved makes no second row: the list holds what the
    // vendor lists now, exactly once per id, and the move itself is a
    // small record beside the list (written at sync time). A seat with
    // an id resolves live — listed first, then the moves.
    let clis: BTreeSet<&str> = discovered.iter().map(|found| found.cli.as_str()).collect();
    let missing = catalog
        .iter()
        .filter(|entry| clis.contains(entry.cli.as_str()))
        .filter(|entry| !seen.contains(&key_of(&entry.cli, &entry.model)))
        .cloned()
        .collect();
    CatalogDiff {
        added,
        updated,
        unchanged,
        missing,

        tier_updates: Vec::new(),
    }
}

pub fn apply_diff(
    catalog: &[wefton_model_rules::model_policy::CatalogEntry],
    diff: &crate::models_catalog::CatalogDiff,
) -> Vec<wefton_model_rules::model_policy::CatalogEntry> {
    let replaced: BTreeMap<(String, String), &PolicyEntry> = diff
        .updated
        .iter()
        .map(|update| {
            (
                key_of(&update.before.cli, &update.before.model),
                &update.after,
            )
        })
        .collect();
    let mut out: Vec<PolicyEntry> = catalog
        .iter()
        .map(
            |entry| match replaced.get(&key_of(&entry.cli, &entry.model)) {
                Some(after) => (*after).clone(),
                None => entry.clone(),
            },
        )
        .collect();
    out.extend(diff.added.iter().cloned());
    // Vanished models stay in the catalog but marked unavailable, so
    // `models list` says so instead of silently dropping them; entries
    // seen again lose the mark. Entries of CLIs that were not
    // discovered at all keep whatever they had.
    let missing: BTreeSet<(String, String)> = diff
        .missing
        .iter()
        .map(|entry| key_of(&entry.cli, &entry.model))
        .collect();
    let seen: BTreeSet<(String, String)> = diff
        .updated
        .iter()
        .map(|update| key_of(&update.before.cli, &update.before.model))
        .chain(
            diff.unchanged
                .iter()
                .map(|entry| key_of(&entry.cli, &entry.model)),
        )
        .collect();
    for entry in &mut out {
        let key = key_of(&entry.cli, &entry.model);
        if missing.contains(&key) {
            entry.available = Some(false);
        } else if seen.contains(&key) {
            entry.available = None;
        }
    }
    let tiers: BTreeMap<(String, String), &PolicyEntry> = diff
        .tier_updates
        .iter()
        .map(|update| {
            (
                key_of(&update.before.cli, &update.before.model),
                &update.after,
            )
        })
        .collect();
    for entry in &mut out {
        if let Some(after) = tiers.get(&key_of(&entry.cli, &entry.model)) {
            entry.tier_evidence = after.tier_evidence.clone();
        }
    }
    out
}

pub fn discovery_timeout() -> std::time::Duration {
    Duration::from_millis(60_000)
}

pub fn discover_models(
    plugin: &wefton_feature_ports::plugins::ManifestEntry,
    _project_id: &str,
    _state: &dyn wefton_state_ports::store::StatePorts,
    _isolation: &dyn wefton_feature_ports::isolation::IsolationService,
    _backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    timeout: std::time::Duration,
    executor: Option<&crate::models_sync_exec::DiscoveryExecutor>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    crate::models_sync_exec::discover(plugin, timeout, executor)
}

pub enum RuntimeSyncStatus {
    Ok,
    NotSupported,
    Failed,
}

pub struct RuntimeSyncOutcome {
    pub plugin_id: String,
    pub status: crate::models_catalog::RuntimeSyncStatus,
    pub reason: Option<String>,
    pub diff: Option<crate::models_catalog::CatalogDiff>,
    pub skipped: Vec<crate::models_catalog::DiscoveredEntry>,
}

pub struct SyncResult {
    pub counts: wefton_feature_ports::models::SyncCounts,
    pub outcomes: Vec<crate::models_catalog::RuntimeSyncOutcome>,
    pub applied: bool,
    pub refused: Option<String>,
    pub ran_any: bool,
    pub missing: Vec<wefton_feature_ports::models::MissingModelRow>,
    pub runtimes: Vec<wefton_feature_ports::models::RuntimeSyncOutcome>,
}

#[allow(clippy::too_many_arguments)]
pub fn sync_models(
    request: &wefton_feature_ports::models::SyncRequest,
    _state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    isolation: &dyn wefton_feature_ports::isolation::IsolationService,
    _backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    executor: Option<&crate::models_sync_exec::DiscoveryExecutor>,
    _say: &mut dyn FnMut(&str),
    warn: &mut dyn FnMut(&str),
) -> Result<crate::models_catalog::SyncResult, wefton_foundation::core_error::WeftonError> {
    let project = (!request.project_id.trim().is_empty()).then_some(request.project_id.as_str());
    if !crate::models_sync_exec::sync_actor_allowed(_state, project, &request.actor) {
        let message = "models sync needs --actor human:<name> (reason: actor_not_human)";
        return Err(fail(ErrorCode::InvalidInput, message, "actor_not_human"));
    }
    if let Some(executor) = executor {
        let mode = if request.dry_run {
            crate::models_sync_exec::SyncMode::DryRun
        } else {
            crate::models_sync_exec::SyncMode::from_apply(request.apply)
        };
        let summary = if request.per_runtime_discovery {
            crate::models_sync_exec::sync_for_setup(
                project,
                &request.actor,
                _state,
                plugins,
                executor,
                mode,
                discovery_timeout(),
            )?
            .summary
        } else {
            crate::models_sync_exec::sync_for_project(
                project,
                &request.actor,
                _state,
                plugins,
                executor,
                mode,
                discovery_timeout(),
            )?
            .summary
        };
        return Ok(SyncResult {
            counts: summary.counts,
            outcomes: Vec::new(),
            applied: summary.applied,
            ran_any: summary.error.is_none(),
            refused: summary.error,
            missing: summary.missing,
            runtimes: summary.runtimes,
        });
    }
    isolation.launch_context(&request.project_id)?;
    let inventory = plugins.manifest_inventory()?;
    if inventory
        .iter()
        .any(|entry| manifest_discover(entry).is_some())
    {
        return Err(fail(
            ErrorCode::Unsupported,
            "model discovery executor unavailable",
            "executor_unavailable",
        ));
    }
    warn("error: models sync: no READY runtime plugin could be run");
    let counts = SyncCounts {
        added: 0,
        updated: 0,
        unchanged: 0,
        not_supported: 0,
        failed: 0,
    };
    let outcomes = Vec::new();
    let missing = Vec::new();
    if !request.dry_run {
        crate::models_sync_exec::audit_nothing_ran(_state, &request.actor, request.apply)?;
    }
    Ok(SyncResult {
        counts,
        outcomes,
        applied: false,
        refused: None,
        ran_any: false,
        missing,
        runtimes: Vec::new(),
    })
}

pub fn observed_raw_id(
    _state: &dyn wefton_state_ports::store::StatePorts,
    _runtime_key: &str,
    _canonical_model_id: &str,
    _base: &str,
    _effort: Option<&str>,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    Ok(None)
}

pub fn missing_state_file() -> String {
    MISSING_FILE.to_string()
}

pub fn reminder_days() -> u32 {
    7
}

pub struct MissingEntry {
    pub cli: String,
    pub model: String,
    pub first_missing_at: std::time::SystemTime,
    pub last_seen_missing_at: std::time::SystemTime,
    pub last_reminded_at: std::time::SystemTime,
    pub confirmed: bool,
}

pub struct MissingState {
    pub version: u32,
    pub entries: Vec<crate::models_catalog::MissingEntry>,
}

pub fn read_missing_state(
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<crate::models_catalog::MissingState, wefton_foundation::core_error::WeftonError> {
    let boundary = data_boundary(state)?;
    read_state_file(&*boundary)
}

pub fn assignment_uses(
    assignments: &wefton_model_rules::model_policy::ModelAssignments,
    cli: &str,
    model: &str,
) -> Vec<String> {
    let key = normalize(model);
    let matches =
        |cell: &Option<ModelAssignment>| cell.as_ref().is_some_and(|v| normalize(&v.model) == key);
    let mut uses = Vec::new();
    if matches(&assignments.leader) {
        uses.push("main".to_string());
    }
    if let Some(roles) = assignments.runtimes.get(cli) {
        let cells = [
            ("leader", &roles.leader),
            ("worker", &roles.worker),
            ("reviewer", &roles.reviewer),
        ];
        for (role, cell) in cells {
            if matches(cell) {
                uses.push(format!("{cli}.{role}"));
            }
        }
    }
    uses
}

pub fn record_missing(
    state: &dyn wefton_state_ports::store::StatePorts,
    missing: &[wefton_model_rules::model_policy::CatalogEntry],
    checked_clis: &[String],
    catalog: &[wefton_model_rules::model_policy::CatalogEntry],
    assignments: &wefton_model_rules::model_policy::ModelAssignments,
    now: std::time::SystemTime,
    mark_reminded: bool,
) -> Result<
    Vec<wefton_feature_ports::models::MissingModelRow>,
    wefton_foundation::core_error::WeftonError,
> {
    let boundary = data_boundary(state)?;
    let stored = read_state_file(&*boundary)?;
    let at = ms_of(now);
    let (mut rows, mut tracked) = (Vec::new(), Vec::new());
    for item in missing {
        let old = stored
            .entries
            .iter()
            .find(|entry| same_model(&item.cli, &item.model, entry));
        let first = old.map_or(at, |entry| ms_of(entry.first_missing_at));
        let last_reminded = old.map_or(first, |entry| ms_of(entry.last_reminded_at));
        let is_new = old.is_none();
        let due = is_new || at - last_reminded >= i64::from(reminder_days()) * DAY_MS;
        let reminded = if due && mark_reminded {
            at
        } else {
            last_reminded
        };
        let (cli, model) = (item.cli.clone(), item.model.clone());
        let first_missing_at = time_of(first);
        let last_seen_missing_at = time_of(at);
        let last_reminded_at = time_of(reminded);
        tracked.push(MissingEntry {
            cli,
            model,
            first_missing_at,
            last_seen_missing_at,
            last_reminded_at,
            confirmed: true,
        });
        let (cli, model) = (item.cli.clone(), item.model.clone());
        let assigned = assignment_uses(assignments, &item.cli, &item.model);
        rows.push(MissingModelRow {
            cli,
            model,
            first_missing_at,
            is_new,
            due,
            assigned,
        });
    }
    let mut kept: Vec<MissingEntry> = stored
        .entries
        .into_iter()
        .filter(|entry| catalog.iter().any(|c| same_model(&c.cli, &c.model, entry)))
        .filter(|entry| !checked_clis.contains(&entry.cli))
        .map(|entry| MissingEntry {
            confirmed: false,
            ..entry
        })
        .collect();
    kept.extend(tracked);
    write_state_file(&*boundary, &kept)?;
    Ok(rows)
}

#[derive(Clone)]
pub struct PruneCandidate {
    pub cli: String,
    pub model: String,
    pub first_missing_at: std::time::SystemTime,
}

pub struct PruneBlocked {
    pub cli: String,
    pub model: String,
    pub assigned: Vec<String>,
}

pub struct PruneResult {
    pub candidates: Vec<crate::models_catalog::PruneCandidate>,
    pub blocked: Vec<crate::models_catalog::PruneBlocked>,
    pub removed: Vec<crate::models_catalog::PruneCandidate>,
    pub applied: bool,
}

pub fn prune_missing(
    state: &dyn wefton_state_ports::store::StatePorts,
    actor: &str,
    apply: bool,
) -> Result<crate::models_catalog::PruneResult, wefton_foundation::core_error::WeftonError> {
    let (revision, policy) = read_policy(state)?;
    let boundary = data_boundary(state)?;
    let stored = read_state_file(&*boundary)?;
    let listed = |entry: &MissingEntry| {
        policy
            .catalog
            .iter()
            .any(|c| same_model(&c.cli, &c.model, entry))
    };
    let candidates: Vec<PruneCandidate> = stored
        .entries
        .iter()
        .filter(|entry| entry.confirmed && listed(entry))
        .map(|entry| PruneCandidate {
            cli: entry.cli.clone(),
            model: entry.model.clone(),
            first_missing_at: entry.first_missing_at,
        })
        .collect();
    let blocked: Vec<PruneBlocked> = candidates
        .iter()
        .filter_map(|c| {
            let assigned = assignment_uses(&policy.assignments, &c.cli, &c.model);
            (!assigned.is_empty()).then(|| PruneBlocked {
                cli: c.cli.clone(),
                model: c.model.clone(),
                assigned,
            })
        })
        .collect();
    if apply {
        let leader_ok = policy
            .leader_agent_id
            .as_ref()
            .is_some_and(|id| actor == format!("agent:{id}"));
        if !actor.starts_with("human:") && !leader_ok {
            let message =
                "only a human or the leader may prune the catalog (reason: catalog_human_only)";
            return Err(fail(ErrorCode::Forbidden, message, "catalog_human_only"));
        }
    }
    if !(apply && !candidates.is_empty() && blocked.is_empty()) {
        return Ok(PruneResult {
            candidates,
            blocked,
            removed: Vec::new(),
            applied: false,
        });
    }
    let gone = |c: &PolicyEntry| {
        candidates
            .iter()
            .any(|x| x.cli == c.cli && normalize(&x.model) == normalize(&c.model))
    };
    let catalog: Vec<PolicyEntry> = policy
        .catalog
        .iter()
        .filter(|c| !gone(c))
        .cloned()
        .collect();
    let next = ModelPolicy {
        catalog,
        assignments: policy.assignments,
        leader_agent_id: policy.leader_agent_id,
        agent_overrides: policy.agent_overrides,
        task_tier_map: None,
        revision,
        allowed_models: policy.allowed_models,
        denied_models: policy.denied_models,
    };
    validate_model_policy(&next)?;
    let keep = |c: &JsonValue| match c {
        JsonValue::Object(o) => !candidates.iter().any(|x| {
            str_of(o.get("cli")) == Some(x.cli.as_str())
                && str_of(o.get("model")).is_some_and(|m| normalize(m) == normalize(&x.model))
        }),
        _ => true,
    };
    state
        .store()
        .update("model-policy", "policy", Some(revision), &mut |record| {
            if let Some(JsonValue::Array(items)) = record.fields.get("catalog") {
                let kept: Vec<JsonValue> = items.iter().filter(|c| keep(c)).cloned().collect();
                record
                    .fields
                    .insert("catalog".to_string(), JsonValue::Array(kept));
            }
            Ok(None)
        })?;
    let removed = candidates.clone();
    let remaining: Vec<MissingEntry> = stored
        .entries
        .into_iter()
        .filter(|entry| {
            !candidates
                .iter()
                .any(|x| same_model(&x.cli, &x.model, entry))
        })
        .collect();
    write_state_file(&*boundary, &remaining)?;
    Ok(PruneResult {
        candidates: Vec::new(),
        blocked: Vec::new(),
        removed,
        applied: true,
    })
}

#[path = "catalog_service.rs"]
mod catalog_service;
pub(crate) fn spawn_entry(entry: PolicyEntry) -> wefton_feature_ports::models::SpawnCatalogEntry {
    use wefton_feature_ports::model_choice::Tier;
    let tier = entry
        .tier_override
        .as_ref()
        .map(|over| &over.tier)
        .or_else(|| entry.tier_evidence.as_ref().map(|evidence| &evidence.tier));
    wefton_feature_ports::models::SpawnCatalogEntry {
        model: entry.model,
        runtime: entry.cli,
        cli_id: entry.cli_id,
        efforts: entry.efforts,
        tier: tier.map(|tier| {
            match tier {
                Tier::Top => "top",
                Tier::Working => "working",
                Tier::Light => "light",
                Tier::High => "high",
                Tier::Mid => "mid",
                Tier::Low => "low",
            }
            .to_string()
        }),
    }
}

#[derive(Default)]
pub struct CatalogView {
    pub current: Vec<PolicyEntry>,
    pub previous: BTreeSet<String>,
    pub read_versions: BTreeMap<String, String>,
}

/// A runtime receipt describes a successful list, never a shipped
/// default or a manual row. A changed login retires even historical rows.
pub fn catalog_view(
    catalog: Vec<PolicyEntry>,
    inventory: &[wefton_feature_ports::plugins::ManifestEntry],
    store: &dyn wefton_state_ports::store::StorePort,
) -> CatalogView {
    use wefton_contracts::acp_signin::{CurrentProbe, row_is_current};
    use wefton_foundation::signin_home::{file_id, login_file_for_runtime};
    let mut by_cli = BTreeMap::new();
    for row in inventory {
        let short = row.id.rsplit('.').next().unwrap_or(row.id.as_str());
        by_cli.entry(short).or_insert(row);
        by_cli.entry(row.id.as_str()).or_insert(row);
    }
    let mut sign_cache = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut view = CatalogView::default();
    let mut listed = BTreeSet::new();
    for entry in catalog {
        let declared = entry
            .discovery_source
            .as_deref()
            .is_some_and(crate::one_shot::is_default_fallback);
        if declared
            || (entry.probed_at.is_none()
                && entry.probed_binary_hash.is_none()
                && entry.probed_sign_in.is_none()
                && !matches!(
                    entry.discovery_source.as_deref(),
                    Some("muse-exec-list-models" | "agy-models-list")
                ))
        {
            view.current.push(entry);
            continue;
        }
        let runtime = by_cli.get(entry.cli.as_str()).copied();
        let full = runtime.map_or(entry.cli.as_str(), |row| row.id.as_str());
        if let Some(stamped) = &entry.probed_sign_in {
            let sign_in = sign_cache
                .entry(full.to_owned())
                .or_insert_with(|| file_id(&login_file_for_runtime(full)?));
            if sign_in.as_ref().is_some_and(|now| now != stamped) {
                continue;
            }
        }
        let Some(runtime) = runtime else {
            view.current.push(entry);
            continue;
        };
        let source = sources
            .entry(runtime.id.as_str())
            .or_insert_with(|| crate::models_sync_exec::list_source(store, runtime));
        if source.is_some() && runtime.id != entry.cli {
            listed.insert((runtime.id.clone(), entry.cli_id.clone()));
        }
        if let Some((version, false)) = source {
            view.previous.insert(entry.cli.clone());
            view.read_versions
                .insert(entry.cli.clone(), version.clone());
            view.current.push(entry);
        } else if row_is_current(
            entry.probed_binary_hash.as_deref(),
            None,
            &CurrentProbe {
                binary_hash: (!runtime.digest.is_empty()).then(|| runtime.digest.clone()),
                sign_in: None,
            },
        ) {
            if let Some((version, true)) = source
                && !version.is_empty()
                && entry.available != Some(false)
            {
                view.read_versions
                    .entry(entry.cli.clone())
                    .or_insert_with(|| version.clone());
            }
            view.current.push(entry);
        }
    }
    // A real answer can have replaced the fallback in storage. While
    // waiting for a new answer the record still supplies its own default.
    for runtime in inventory {
        if crate::one_shot::ready_path(runtime).is_none() {
            continue;
        }
        let Some(default) = crate::one_shot::profile_default(runtime) else {
            continue;
        };
        let same = |r: &PolicyEntry| r.cli == default.cli && r.model == default.model;
        let offered = |r: &PolicyEntry| same(r) && r.available != Some(false);
        if view.previous.contains(&default.cli) && !view.current.iter().any(offered) {
            view.current.retain(|r| !same(r));
            let mut row = policy_entry(
                &default.cli,
                &default.model,
                default.efforts.clone(),
                Some(default.cli_id.clone()),
            );
            row.discovery_source = crate::one_shot::muse_source(&default).map(String::from);
            view.current.push(row);
        }
    }
    // A full-name copy of a listed ID would shadow the entire short namespace.
    view.current
        .retain(|r| r.cli_id.is_none() || !listed.contains(&(r.cli.clone(), r.cli_id.clone())));
    include_declared_models(&mut view.current);
    view
}

fn include_declared_models(rows: &mut Vec<PolicyEntry>) {
    let agy = |r: &&PolicyEntry| {
        r.discovery_source.as_deref() == Some("agy-default-fallback") && r.available != Some(false)
    };
    if let Some(agy) = rows.iter().find(agy).cloned() {
        let mut offer = |id: String, name: &str| {
            let model = name.to_lowercase();
            if !rows.iter().any(|r| r.cli == agy.cli && r.model == model) {
                let mut row = policy_entry(&agy.cli, &model, agy.efforts.clone(), Some(id));
                row.discovery_source.clone_from(&agy.discovery_source);
                rows.push(row);
            }
        };
        for (base, label, levels) in [
            ("gemini-4-neon", "Gemini Neon", 4),
            ("gemini-4-carbon", "Gemini Carbon", 3),
            ("gemini-helium", "Gemini Helium", 4),
            ("gemini-4-hydrogen", "Gemini Hydrogen", 4),
            ("claude-opus-5-5", "Claude Opus 5.5", 3),
            ("claude-sonnet-5-5", "Claude Sonnet 5.5", 3),
        ] {
            for level in &["Low", "Medium", "High", "XHigh"][..levels] {
                let id = format!("{base}-{}", level.to_lowercase());
                offer(id, &format!("{label} ({level})"));
            }
        }
        offer("gemini-pro-orchestrator-neon".into(), "Orchestrator (Neon)");
        offer("gemini-pro-orchestrator".into(), "Orchestrator (Carbon)");
    }
    let spark = |r: &&PolicyEntry| {
        r.discovery_source.as_deref() == Some("muse-default-fallback")
            && r.available != Some(false)
            && r.model == "muse-spark-1.3"
    };
    if let Some(spark) = rows.iter().find(spark).cloned() {
        for id in crate::one_shot::MUSE_ALTERNATES {
            if !rows.iter().any(|r| r.cli == spark.cli && r.model == id) {
                let mut row = policy_entry(&spark.cli, id, spark.efforts.clone(), Some(id.into()));
                row.discovery_source.clone_from(&spark.discovery_source);
                rows.push(row);
            }
        }
    }
}

#[cfg(test)]
use catalog_service::project_catalog_entry;
pub use catalog_service::{ModelCatalogService, list_is_old, model_catalog_service};

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    _services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let message = "composition binding is pending the service slots (reason: composition_pending)";
    Err(fail(ErrorCode::Unsupported, message, "composition_pending"))
}

const MISSING_FILE: &str = "models-missing.json";
const DAY_MS: i64 = 86_400_000;
pub(crate) const EFFORT_SCALE: [&str; 7] =
    ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn fail(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let details = BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]);
    WeftonError {
        code,
        message: message.to_string(),
        details,
    }
}

fn parser_name(parser: &DiscoveryParser) -> &'static str {
    match parser {
        DiscoveryParser::ModelTable => "pi-model-table",
        DiscoveryParser::IdLabelLines => "id-label-lines",
        DiscoveryParser::BulletModelLines => "bullet-model-lines",
        DiscoveryParser::SlugJsonModels => "slug-json-models",
        DiscoveryParser::TabEffortLines => "tab-effort-lines",
        DiscoveryParser::ProviderModelLines => "provider-model-lines",
        DiscoveryParser::ProviderJsonDetails => "provider-json-details",
        DiscoveryParser::AgyModelLines => "agy-model-lines",
    }
}

fn normalize(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| !(c.is_whitespace() || matches!(c, '.' | '_' | '-')))
        .collect()
}

fn key_of(cli: &str, model: &str) -> (String, String) {
    (cli.to_string(), normalize(model))
}

fn same_model(cli: &str, model: &str, entry: &MissingEntry) -> bool {
    cli == entry.cli && normalize(model) == normalize(&entry.model)
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|value| b.contains(value))
}

fn policy_entry(
    cli: &str,
    model: &str,
    efforts: Vec<String>,
    cli_id: Option<String>,
) -> PolicyEntry {
    PolicyEntry {
        cli: cli.to_string(),
        model: model.to_string(),
        efforts,
        cli_id,
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

fn ms_of(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_millis()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

fn time_of(ms: i64) -> SystemTime {
    if ms >= 0 {
        UNIX_EPOCH + Duration::from_millis(ms.unsigned_abs())
    } else {
        UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs())
    }
}

fn iso_of(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(DAY_MS), ms.rem_euclid(DAY_MS));
    let (year, month, day) = civil_from_days(days);
    let (h, m, s) = (rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60);
    format!(
        "{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{:03}Z",
        rest % 1000
    )
}

fn ms_from_iso(text: &str) -> Option<i64> {
    let (date, time) = text.split_once('T')?;
    let mut parts = date.split('-').map(|part| part.parse::<i64>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let (clock, fraction) = time.strip_suffix('Z')?.split_once('.')?;
    let mut hms = clock.split(':').map(|part| part.parse::<i64>().ok());
    let (hour, minute, second) = (hms.next()??, hms.next()??, hms.next()??);
    let millis: i64 = fraction.parse().ok()?;
    let days = days_from_civil(year, month, day);
    Some(days * DAY_MS + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis)
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn data_boundary(state: &dyn StatePorts) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let filesystem = state.filesystem();
    let root = filesystem.checked_path(Path::new("."), false)?;
    let Some(identity) = root.identity() else {
        let message = "data dir has no identity (reason: data_dir_missing)";
        return Err(fail(ErrorCode::NotFound, message, "data_dir_missing"));
    };
    let request = AcquisitionRequest {
        registered_source: PathBuf::from("."),
        authorized_identity: identity,
    };
    filesystem.acquire(&request)
}

fn read_state_file(boundary: &dyn FilesystemBoundary) -> Result<MissingState, WeftonError> {
    let empty = MissingState {
        version: 1,
        entries: Vec::new(),
    };
    let bytes = match boundary.read(Path::new(MISSING_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(empty),
        Err(error) => return Err(error),
    };
    let Some(JsonValue::Object(root)) = std::str::from_utf8(&bytes).ok().and_then(parse_json)
    else {
        return Ok(empty);
    };
    let Some(JsonValue::Array(items)) = root.get("entries") else {
        return Ok(empty);
    };
    let entries = items.iter().filter_map(entry_of).collect();
    let version = match root.get("version") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => u32::try_from(*n).unwrap_or(1),
        _ => 1,
    };
    Ok(MissingState { version, entries })
}

fn entry_of(item: &JsonValue) -> Option<MissingEntry> {
    let JsonValue::Object(object) = item else {
        return None;
    };
    let time = |key: &str| ms_from_iso(str_of(object.get(key))?).map(time_of);
    Some(MissingEntry {
        cli: str_of(object.get("cli"))?.to_string(),
        model: str_of(object.get("model"))?.to_string(),
        first_missing_at: time("firstMissingAt")?,
        last_seen_missing_at: time("lastSeenMissingAt")?,
        last_reminded_at: time("lastRemindedAt")?,
        confirmed: matches!(object.get("confirmed"), Some(JsonValue::Bool(true))),
    })
}

fn entry_text(entry: &MissingEntry) -> String {
    let fields = [
        ("cli", quote(&entry.cli)),
        ("model", quote(&entry.model)),
        (
            "firstMissingAt",
            quote(&iso_of(ms_of(entry.first_missing_at))),
        ),
        (
            "lastSeenMissingAt",
            quote(&iso_of(ms_of(entry.last_seen_missing_at))),
        ),
        (
            "lastRemindedAt",
            quote(&iso_of(ms_of(entry.last_reminded_at))),
        ),
        ("confirmed", entry.confirmed.to_string()),
    ];
    let lines: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("      \"{key}\": {value}"))
        .collect();
    format!("    {{\n{}\n    }}", lines.join(",\n"))
}

fn state_text(entries: &[MissingEntry]) -> String {
    let rows: Vec<String> = entries.iter().map(entry_text).collect();
    let body = if rows.is_empty() {
        "[]".to_string()
    } else {
        format!("[\n{}\n  ]", rows.join(",\n"))
    };
    format!("{{\n  \"version\": 1,\n  \"entries\": {body}\n}}\n")
}

fn write_state_file(
    boundary: &dyn FilesystemBoundary,
    entries: &[MissingEntry],
) -> Result<(), WeftonError> {
    let text = state_text(entries);
    let relative = Path::new(MISSING_FILE);
    match boundary.stat(relative)? {
        Some(identity) => boundary
            .acquire_owned(relative, &identity, "models-missing")?
            .write(text.as_bytes(), 0o600)?,
        None => boundary
            .create_file(relative, text.as_bytes(), 0o600)
            .map(|_| ())?,
    }
    Ok(())
}

pub(crate) fn read_policy(state: &dyn StatePorts) -> Result<(u64, ModelPolicy), WeftonError> {
    Ok(decode_policy_record(
        state.store().get("model-policy", "policy")?,
    ))
}

fn decode_policy_record(record: Option<StoredRecord>) -> (u64, ModelPolicy) {
    let (revision, fields) = match record {
        Some(record) => (record.version, record.fields),
        None => (0, BTreeMap::new()),
    };
    let catalog = match fields.get("catalog") {
        Some(JsonValue::Array(items)) => items.iter().filter_map(decode_entry).collect(),
        _ => Vec::new(),
    };
    let agent_overrides = match fields.get("agentOverrides") {
        Some(JsonValue::Object(overrides)) => overrides
            .iter()
            .filter_map(|(id, value)| Some((id.clone(), decode_assignment(Some(value))?)))
            .collect(),
        _ => BTreeMap::new(),
    };
    let policy = ModelPolicy {
        catalog,
        assignments: decode_assignments(fields.get("assignments")),
        leader_agent_id: str_of(fields.get("leaderAgentId")).map(str::to_string),
        agent_overrides,
        task_tier_map: None,
        revision,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    };
    (revision, policy)
}

fn decode_entry(value: &JsonValue) -> Option<PolicyEntry> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    let efforts = match object.get("efforts") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| str_of(Some(item)))
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    };
    let cli_id = str_of(object.get("cliId")).map(str::to_string);
    let (cli, model) = (str_of(object.get("cli"))?, str_of(object.get("model"))?);
    let mut entry = policy_entry(cli, model, efforts, cli_id);
    if object.get("available") == Some(&JsonValue::Bool(false)) {
        entry.available = Some(false);
    }
    entry.discovery_source = str_of(object.get("discovery_source")).map(String::from);
    entry.probed_binary_hash = str_of(object.get("binary_hash")).map(String::from);
    entry.probed_sign_in = str_of(object.get("sign_in_hash")).map(String::from);
    if let Some(JsonValue::Number(at)) = object.get("probed_at") {
        entry.probed_at = at.as_u64();
    }
    entry.price = object.get("price").and_then(decode_price);
    entry.tier_override = object
        .get("tier_override")
        .and_then(wefton_model_rules::model_policy::decode_tier_override_json);
    entry.tier_evidence = object
        .get("tier_evidence")
        .and_then(wefton_model_rules::model_policy::decode_tier_evidence_json);
    Some(entry)
}

fn decode_price(value: &JsonValue) -> Option<ModelPrice> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    let amount = |key: &str| match object.get(key) {
        Some(JsonValue::Number(JsonNumber::Signed(n))) => Some(*n as f64),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n as f64),
        Some(JsonValue::Number(JsonNumber::Float(n))) => Some(*n),
        _ => None,
    };
    let verified = match object.get("verified") {
        Some(JsonValue::Bool(true)) => PriceVerified::Yes,
        Some(JsonValue::Bool(false)) => PriceVerified::No,
        Some(JsonValue::String(s)) if s == "free-route" => PriceVerified::FreeRoute,
        _ => return None,
    };
    let cached = match object.get("cached_input_per_mtok") {
        None | Some(JsonValue::Null) => None,
        Some(_) => Some(amount("cached_input_per_mtok")?),
    };
    Some(ModelPrice {
        input_per_mtok: amount("input_per_mtok")?,
        cached_input_per_mtok: cached,
        output_per_mtok: amount("output_per_mtok")?,
        currency: str_of(object.get("currency"))?.to_string(),
        source: str_of(object.get("source"))?.to_string(),
        fetched_at: str_of(object.get("fetched_at"))?.to_string(),
        verified,
    })
}

fn decode_assignment(value: Option<&JsonValue>) -> Option<ModelAssignment> {
    let JsonValue::Object(object) = value? else {
        return None;
    };
    let model = str_of(object.get("model"))?.to_string();
    let effort = str_of(object.get("effort")).map(str::to_string);
    Some(ModelAssignment { model, effort })
}

fn decode_assignments(value: Option<&JsonValue>) -> ModelAssignments {
    let Some(JsonValue::Object(rows)) = value else {
        return ModelAssignments {
            leader: None,
            runtimes: BTreeMap::new(),
        };
    };
    let mut runtimes = BTreeMap::new();
    for (cli, cells) in rows
        .iter()
        .filter(|(name, _)| name.as_str() != "main" && name.as_str() != "leader")
    {
        let JsonValue::Object(cells) = cells else {
            continue;
        };
        let leader = decode_assignment(cells.get("leader"));
        let worker = decode_assignment(cells.get("worker"));
        let reviewer = decode_assignment(cells.get("reviewer"));
        runtimes.insert(
            cli.clone(),
            RoleAssignments {
                leader,
                worker,
                reviewer,
            },
        );
    }
    ModelAssignments {
        leader: decode_assignment(rows.get("leader").or_else(|| rows.get("main"))),
        runtimes,
    }
}

pub(crate) fn manifest_discover(
    entry: &wefton_feature_ports::plugins::ManifestEntry,
) -> Option<(Vec<String>, DiscoveryParser)> {
    use wefton_contracts::proto_vocab::PluginState;
    if entry.state != PluginState::Ready || entry.path.as_deref().is_none_or(str::is_empty) {
        return None;
    }
    let JsonValue::Object(root) = &entry.manifest else {
        return None;
    };
    let JsonValue::Object(spec) = root.get("spec")? else {
        return None;
    };
    let JsonValue::Object(model) = spec.get("model")? else {
        return None;
    };
    let JsonValue::Object(discover) = model.get("discover")? else {
        return None;
    };
    let JsonValue::Array(command) = discover.get("command")? else {
        return None;
    };
    let argv: Vec<String> = command
        .iter()
        .map(|value| match value {
            JsonValue::String(value) if !value.is_empty() => Some(value.clone()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    if argv.is_empty() {
        return None;
    }
    let parser = discovery_parser(str_of(discover.get("parser"))?).ok()?;
    Some((argv, parser))
}

#[cfg(test)]
#[path = "models_catalog_projection_tests.rs"]
mod catalog_projection_tests;
