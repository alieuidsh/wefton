use std::path::Path;
use std::time::Duration;
use wefton_contracts::child_env::{ChildEnvironment, allowlisted_env};
use wefton_execution_ports::process::ProcessPort;
use wefton_feature_ports::models::{ModelSyncReport, ModelSyncSummary, SyncCounts};
use wefton_feature_ports::plugins::ManifestEntry;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort, StoredRecord};

const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;

pub enum DiscoveryCaptureOutcome {
    Exited {
        exit_code: Option<i32>,
        stdout: String,
        stderr_tail: String,
    },
    TimedOut,
    OutputLimit,
    Failed {
        stderr_tail: String,
    },
}

pub struct DiscoveryCaptureRequest<'a> {
    pub process: &'a dyn ProcessPort,
    pub parent_env: &'a ChildEnvironment,
    pub exact_env: &'a ChildEnvironment,
    pub command: &'a str,
    pub argv: &'a [String],
    pub cwd: &'a Path,
    pub timeout_ms: u64,
    pub spawn_timeout_ms: Option<u64>,
    pub max_output_bytes: u64,
}

pub trait DiscoveryCapture: Send + Sync {
    /// Return a launch path bound to the checked executable and keep it held.
    fn hold_runtime(
        &self,
        _root: &Path,
        _entry: &wefton_feature_ports::plugins::ManifestEntry,
    ) -> Option<(String, Box<dyn Send>)> {
        None
    }

    fn capture(
        &self,
        request: &DiscoveryCaptureRequest<'_>,
    ) -> Result<DiscoveryCaptureOutcome, WeftonError>;
}

fn refusal(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: if reason == "actor_not_human" {
            ErrorCode::InvalidInput
        } else {
            ErrorCode::Unsupported
        },
        message,
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub fn execute(
    executor: &DiscoveryExecutor,
    runtime: &str,
    path: &str,
    argv: &[String],
    timeout: Duration,
) -> Result<String, WeftonError> {
    require_stdout(capture_command(
        executor,
        runtime,
        (path, argv),
        timeout,
        &ChildEnvironment::new(),
    )?)
}

pub(crate) fn capture_command(
    executor: &DiscoveryExecutor,
    runtime: &str,
    (path, argv): (&str, &[String]),
    timeout: Duration,
    extra: &ChildEnvironment,
) -> Result<DiscoveryCaptureOutcome, WeftonError> {
    if !Path::new(path).is_absolute() {
        return Err(refusal(
            "exec_failed",
            "model discovery path is not absolute".into(),
        ));
    }
    // A vendor binary or a plugin discover program, outside any sandbox:
    // it gets the base names only, never the person's XDG folders (in
    // particular never the session socket directory) — and a models list
    // without an account runs with an empty throw-away home, never the
    // person's home, through the one host-start function.
    let mut env = allowlisted_env(&executor.environment, extra, &[], &[])?;
    let prepared = wefton_execution_ports::person_login::prepare_vendor_host_env(
        runtime,
        &executor.data_dir,
        wefton_execution_ports::person_login::VendorHomeNeed::Throwaway,
    )
    .map_err(|error| refusal("exec_failed", format!("vendor home unavailable: {error}")))?;
    prepared.apply_to_map(&mut env);
    let outcome = executor.capture.capture(&DiscoveryCaptureRequest {
        process: executor.process.as_ref(),
        parent_env: &executor.environment,
        exact_env: &env,
        command: path,
        argv,
        cwd: &executor.cwd,
        timeout_ms: timeout.as_millis().try_into().unwrap_or(u64::MAX),
        spawn_timeout_ms: None,
        max_output_bytes: MAX_OUTPUT_BYTES,
    })?;
    drop(prepared);
    Ok(outcome)
}

pub(crate) fn require_stdout(outcome: DiscoveryCaptureOutcome) -> Result<String, WeftonError> {
    match outcome {
        DiscoveryCaptureOutcome::Exited {
            exit_code: Some(0),
            stdout,
            ..
        } => Ok(stdout),
        DiscoveryCaptureOutcome::Exited { stderr_tail, .. }
        | DiscoveryCaptureOutcome::Failed { stderr_tail } => Err(refusal(
            "exec_failed",
            format!("model discovery failed: {}", stderr_tail.trim()),
        )),
        DiscoveryCaptureOutcome::TimedOut => {
            let mut error = refusal("exec_timeout", "model discovery timed out".into());
            error
                .details
                .insert("deadline".into(), JsonValue::String("run".into()));
            Err(error)
        }
        DiscoveryCaptureOutcome::OutputLimit => Err(refusal(
            "exec_output_too_large",
            "model discovery output exceeded its limit".into(),
        )),
    }
}

pub(crate) fn discover(
    plugin: &wefton_feature_ports::plugins::ManifestEntry,
    timeout: Duration,
    executor: Option<&DiscoveryExecutor>,
) -> Result<String, WeftonError> {
    if timeout.is_zero() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "timeout must be a positive duration".into(),
            details: [(
                "reason".into(),
                JsonValue::String("argument_invalid".into()),
            )]
            .into(),
        });
    }
    let executor = || {
        executor.ok_or_else(|| {
            refusal(
                "executor_unavailable",
                "model discovery executor unavailable".into(),
            )
        })
    };
    if plugin.id == "meta.muse"
        && let Some(path) = crate::one_shot::ready_path(plugin)
    {
        return require_stdout(crate::one_shot::muse_list(executor()?, path, timeout)?);
    }
    let Some((argv, _)) = crate::models_catalog::manifest_discover(plugin) else {
        return Err(refusal(
            "no_model_list",
            "plugin declares no spec.model.discover".into(),
        ));
    };
    let executor = executor()?;
    execute(
        executor,
        &plugin.id,
        plugin.path.as_deref().unwrap_or_default(),
        &argv[1..],
        timeout,
    )
}

fn default_policy_fields() -> std::collections::BTreeMap<String, JsonValue> {
    use wefton_foundation::core_error::JsonNumber;
    std::collections::BTreeMap::from([
        ("catalog".into(), JsonValue::Array(Vec::new())),
        (
            "assignments".into(),
            JsonValue::Object(std::collections::BTreeMap::from([(
                "leader".into(),
                JsonValue::Null,
            )])),
        ),
        (
            "revision".into(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
    ])
}

pub(crate) fn fresh_runtime_catalog(
    root: &Path,
    entry: &wefton_feature_ports::plugins::ManifestEntry,
    executor: &DiscoveryExecutor,
) -> Option<wefton_feature_ports::models::FreshRuntimeCatalog> {
    use crate::models_catalog::DiscoveryParser;
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_feature_ports::models::{FreshRuntimeCatalog, SpawnCatalogEntry};
    if entry.state != PluginState::Ready {
        return None;
    }
    let timeout = Duration::from_secs(12);
    let mut listed = None;
    let session = executor
        .acp_session
        .as_ref()
        .map(|probe| probe.probe(&entry.id));
    let rows = if let Some(AcpProbeResult::Probed(rows)) = session {
        rows
    } else {
        if matches!(session, Some(AcpProbeResult::Failed { .. })) {
            return None;
        }
        let (path, _held) = executor.capture.hold_runtime(root, entry)?;
        let mut entry = entry.clone();
        entry.path = Some(path);
        if let Some(rows) = crate::one_shot::fresh_models(&entry, executor, timeout).ok()? {
            rows
        } else {
            let (_, parser) = crate::models_catalog::manifest_discover(&entry)?;
            let stdout = discover(&entry, timeout, Some(executor)).ok()?;
            let cli = entry.id.rsplit('.').next()?;
            if matches!(parser, DiscoveryParser::SlugJsonModels) {
                listed = Some(listed_slug_ids(&stdout)?);
            }
            match crate::models_catalog::parse_discovery_levels(parser, &stdout, cli, Some(&[])) {
                Ok(rows) => rows,
                // A well-formed list may have zero selectable models.
                Err(_) if listed.is_some() => Vec::new(),
                Err(_) => return None,
            }
        }
    };
    if rows.len() > 512 || (rows.is_empty() && listed.is_none()) {
        return None;
    }
    let mut ids = listed.unwrap_or_default();
    for row in &rows {
        ids.extend([row.model.clone(), row.cli_id.clone()]);
        ids.extend(
            row.raw_observations
                .iter()
                .flat_map(|(base, _, id)| [base.clone(), id.clone()]),
        );
    }
    (ids.len() <= 2048).then(|| FreshRuntimeCatalog {
        ids,
        models: rows
            .into_iter()
            .map(|row| SpawnCatalogEntry {
                model: row.model,
                runtime: entry.id.clone(),
                cli_id: Some(row.cli_id),
                efforts: row.efforts,
                tier: None,
            })
            .collect(),
    })
}

fn listed_slug_ids(stdout: &str) -> Option<std::collections::BTreeSet<String>> {
    let root = crate::models_json::parse_json(stdout)?;
    let JsonValue::Object(root) = root else {
        return None;
    };
    let JsonValue::Array(rows) = root.get("models")? else {
        return None;
    };
    if rows.len() > 512 {
        return None;
    }
    rows.iter()
        .map(|row| {
            let JsonValue::Object(row) = row else {
                return None;
            };
            let id = crate::models_json::str_of(row.get("slug"))?;
            crate::models_discovery::is_model_id(id).then(|| id.to_owned())
        })
        .collect()
}

#[cfg(test)]
#[test]
fn fresh_catalogue_counts_hidden_ids_and_refuses_partial_json() {
    let ids =
        listed_slug_ids(r#"{"models":[{"slug":"shown"},{"slug":"pinned","visibility":"hide"}]}"#)
            .unwrap();
    assert!(ids.contains("pinned"));
    assert!(listed_slug_ids(r#"{"models":[{"slug":"shown"},{"message":"no access"}]}"#).is_none());
    assert_eq!(listed_slug_ids(r#"{"models":[]}"#).unwrap().len(), 0);
}

/// A session-probed list older than this is asked again at the
/// next background sync (a replaced binary re-asks sooner).
pub const REVIEWED_LIST_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Stamp a catalog row with when its list was read, which binary
/// answered, and which sign-in it answered under. A row whose
/// discoverer knows no stamp keeps whatever it had (CLI discovery
/// never wipes a probe stamp).
fn stamp_row(
    row: &mut std::collections::BTreeMap<String, JsonValue>,
    now_unix: u64,
    binary_hash: Option<&str>,
    sign_in: Option<&str>,
) {
    use wefton_foundation::core_error::JsonNumber;
    row.insert(
        "probed_at".into(),
        JsonValue::Number(JsonNumber::Unsigned(now_unix)),
    );
    if let Some(hash) = binary_hash {
        row.insert("binary_hash".into(), JsonValue::String(hash.to_owned()));
    }
    if let Some(id) = sign_in {
        row.insert("sign_in_hash".into(), JsonValue::String(id.to_owned()));
    }
}

const RUNTIME_MODEL_LISTS: &str = "runtime-model-lists";

fn real_list_row(row: &crate::models_catalog::DiscoveredEntry) -> bool {
    !crate::one_shot::muse_source(row).is_some_and(crate::one_shot::is_default_fallback)
}

pub(crate) fn runtime_list_revision(
    store: &dyn StorePort,
    runtime: &str,
) -> Result<Option<u64>, WeftonError> {
    Ok(store
        .get(RUNTIME_MODEL_LISTS, runtime)?
        .map(|row| row.version))
}

fn sync_catalog(
    state: &dyn wefton_state_ports::store::StatePorts,
    discovered: &[crate::models_catalog::DiscoveredEntry],
    apply: bool,
    now_unix: u64,
    probed_clis: &std::collections::BTreeSet<String>,
    read_runtimes: &std::collections::BTreeMap<&str, &ManifestEntry>,
) -> Result<ModelSyncReport, WeftonError> {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::JsonNumber;
    use wefton_model_rules::model_policy::{decode_model_policy, validate_model_policy};

    for attempt in 0..2 {
        let store = state.store();
        let current = store.get("model-policy", "policy")?;
        let version = current.as_ref().map_or(0, |row| row.version);
        let mut fields = current
            .as_ref()
            .map_or_else(default_policy_fields, |row| row.fields.clone());
        let policy = decode_model_policy(&JsonValue::Object(fields.clone()))?;
        let diff = crate::models_catalog::diff_catalog(&policy.catalog, discovered);
        let catalog = crate::models_catalog::apply_diff(&policy.catalog, &diff);
        let mut next = policy;
        next.catalog = catalog;
        next.revision = version + 1;
        validate_model_policy(&next)?;
        let Some(JsonValue::Array(rows)) = fields.get_mut("catalog") else {
            unreachable!()
        };
        for update in &diff.updated {
            for row in rows.iter_mut() {
                let JsonValue::Object(row) = row else {
                    continue;
                };
                if row.get("cli") == Some(&JsonValue::String(update.before.cli.clone()))
                    && row.get("model") == Some(&JsonValue::String(update.before.model.clone()))
                {
                    if let Some(source) = &update.after.discovery_source {
                        row.insert("discovery_source".into(), JsonValue::String(source.clone()));
                    }
                    row.insert(
                        "cliId".into(),
                        JsonValue::String(update.after.cli_id.clone().unwrap_or_default()),
                    );
                    row.insert(
                        "efforts".into(),
                        JsonValue::Array(
                            update
                                .after
                                .efforts
                                .iter()
                                .cloned()
                                .map(JsonValue::String)
                                .collect(),
                        ),
                    );
                    if probed_clis.contains(update.after.cli.as_str()) {
                        stamp_row(
                            row,
                            now_unix,
                            update.after.probed_binary_hash.as_deref(),
                            update.after.probed_sign_in.as_deref(),
                        );
                    }
                }
            }
        }
        // Re-probed but identical: the probe ran, so the stamp is
        // new even though nothing else changed. Without this a
        // quiet list would re-probe at every sync.
        for kept in &diff.unchanged {
            if !probed_clis.contains(kept.cli.as_str()) {
                continue;
            }
            for row in rows.iter_mut() {
                let JsonValue::Object(row) = row else {
                    continue;
                };
                if row.get("cli") == Some(&JsonValue::String(kept.cli.clone()))
                    && row.get("model") == Some(&JsonValue::String(kept.model.clone()))
                {
                    let found = discovered
                        .iter()
                        .find(|entry| entry.cli == kept.cli && entry.model == kept.model);
                    stamp_row(
                        row,
                        now_unix,
                        found.and_then(|entry| entry.probed_binary_hash.as_deref()),
                        found.and_then(|entry| entry.probed_sign_in.as_deref()),
                    );
                }
            }
        }
        // A successful discovery records what it dropped and what it
        // saw again. Seat selection uses these marks to distinguish a
        // withdrawn follower from one the list has never mentioned.
        let readable_clis: std::collections::BTreeSet<_> = discovered
            .iter()
            .filter(|row| real_list_row(row))
            .map(|row| row.cli.as_str())
            .collect();
        let missing: std::collections::BTreeSet<(String, String)> = diff
            .missing
            .iter()
            .map(|entry| (entry.cli.clone(), entry.model.clone()))
            .collect();
        let seen: std::collections::BTreeSet<(String, String)> = diff
            .updated
            .iter()
            .map(|update| (update.before.cli.clone(), update.before.model.clone()))
            .chain(
                diff.unchanged
                    .iter()
                    .map(|entry| (entry.cli.clone(), entry.model.clone())),
            )
            .collect();
        for row in rows.iter_mut() {
            let JsonValue::Object(row) = row else {
                continue;
            };
            let key = match (row.get("cli"), row.get("model")) {
                (Some(JsonValue::String(cli)), Some(JsonValue::String(model))) => {
                    (cli.clone(), model.clone())
                }
                _ => continue,
            };
            if !readable_clis.contains(key.0.as_str()) {
                continue;
            }
            if missing.contains(&key) {
                row.insert("available".into(), JsonValue::Bool(false));
            } else if seen.contains(&key) {
                row.remove("available");
            }
        }
        for entry in &diff.added {
            let mut row = BTreeMap::from([
                ("cli".into(), JsonValue::String(entry.cli.clone())),
                ("model".into(), JsonValue::String(entry.model.clone())),
                (
                    "cliId".into(),
                    JsonValue::String(entry.cli_id.clone().unwrap_or_default()),
                ),
                (
                    "efforts".into(),
                    JsonValue::Array(
                        entry
                            .efforts
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "raw_ids".into(),
                    JsonValue::Array(
                        entry
                            .raw_ids
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
            ]);
            if let Some(source) = &entry.discovery_source {
                row.insert("discovery_source".into(), JsonValue::String(source.clone()));
            }
            if let Some(target) = &entry.alias_for {
                row.insert("aliasFor".into(), JsonValue::String(target.clone()));
            }
            if probed_clis.contains(entry.cli.as_str()) {
                stamp_row(
                    &mut row,
                    now_unix,
                    entry.probed_binary_hash.as_deref(),
                    entry.probed_sign_in.as_deref(),
                );
            }
            rows.push(JsonValue::Object(row));
        }
        fields.insert(
            "revision".into(),
            JsonValue::Number(JsonNumber::Unsigned(version + 1)),
        );
        let decoded = decode_model_policy(&JsonValue::Object(fields.clone()))?;
        validate_model_policy(&decoded)?;
        // Preview the same validated diff without opening a write transaction.
        if !apply {
            return Ok(catalog_report(version, diff, false));
        }
        let mut changes = vec![replace_or_insert("model-policy", "policy", current, fields)];
        // Both scheduled and targeted discovery publish the source with the
        // catalog. A login may change the models without changing the binary.
        for (&runtime, entry) in read_runtimes {
            changes.push(replace_or_insert(
                RUNTIME_MODEL_SOURCES,
                runtime,
                store.get(RUNTIME_MODEL_SOURCES, runtime)?,
                BTreeMap::from([("install_id".into(), runtime_model_source(entry))]),
            ));
            changes.push(replace_or_insert(
                RUNTIME_MODEL_LISTS,
                runtime,
                store.get(RUNTIME_MODEL_LISTS, runtime)?,
                BTreeMap::new(),
            ));
        }
        match store.commit_batch(&changes) {
            Ok(_) => return Ok(catalog_report(version + 1, diff, true)),
            Err(error) if error.code == ErrorCode::Conflict && attempt == 0 => continue,
            Err(error) if error.code == ErrorCode::Conflict => {
                return Err(refusal(
                    "catalog_conflict",
                    "model policy changed during sync".into(),
                ));
            }
            Err(error) => return Err(error),
        }
    }
    Err(refusal(
        "catalog_conflict",
        "model policy changed during sync".into(),
    ))
}

const RUNTIME_MODEL_SOURCES: &str = "runtime-model-sources";

fn runtime_model_source(runtime: &ManifestEntry) -> JsonValue {
    JsonValue::String(format!("{}:{}", runtime.plugin_version, runtime.digest))
}

fn replace_or_insert(
    collection: &str,
    id: &str,
    prior: Option<StoredRecord>,
    fields: std::collections::BTreeMap<String, JsonValue>,
) -> AuditedChange {
    match prior {
        Some(record) => AuditedChange::Replace {
            collection: collection.into(),
            record: StoredRecord { fields, ..record },
        },
        None => AuditedChange::Insert {
            collection: collection.into(),
            record: InsertRecord {
                id: id.into(),
                fields,
            },
        },
    }
}

/// The source receipt is also used to schedule a first read. Only rows
/// with actual discovery evidence may claim its version.
pub(crate) fn list_source(
    store: &dyn StorePort,
    runtime: &ManifestEntry,
) -> Option<(String, bool)> {
    let record = store.get(RUNTIME_MODEL_SOURCES, &runtime.id).ok()??;
    let JsonValue::String(id) = record.fields.get("install_id")? else {
        return None;
    };
    let (version, _) = id.split_once(':')?;
    Some((
        version.to_owned(),
        JsonValue::String(id.clone()) == runtime_model_source(runtime),
    ))
}

/// None means no source was recorded yet. This query never marks a list read.
pub fn runtime_models_current(
    store: &dyn StorePort,
    runtime: &ManifestEntry,
) -> Result<Option<bool>, WeftonError> {
    Ok(store
        .get(RUNTIME_MODEL_SOURCES, &runtime.id)?
        .map(|record| record.fields.get("install_id") == Some(&runtime_model_source(runtime))))
}

/// Record the initial READY identity before a scheduled update can publish.
/// The catalog and its subsequent source identity commit together.
pub fn runtime_models_due(
    store: &dyn StorePort,
    runtime: &ManifestEntry,
) -> Result<bool, WeftonError> {
    let identity = runtime_model_source(runtime);
    if let Some(prior) = store.get(RUNTIME_MODEL_SOURCES, &runtime.id)? {
        return Ok(prior.fields.get("install_id") != Some(&identity));
    }
    let change = replace_or_insert(
        RUNTIME_MODEL_SOURCES,
        &runtime.id,
        None,
        std::collections::BTreeMap::from([("install_id".into(), identity.clone())]),
    );
    match store.commit_batch(&[change]) {
        Ok(_) => Ok(false),
        Err(error) if error.code == ErrorCode::Conflict => {
            let prior = store
                .get(RUNTIME_MODEL_SOURCES, &runtime.id)?
                .ok_or(error)?;
            Ok(prior.fields.get("install_id") != Some(&identity))
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn catalog_report(
    revision: u64,
    diff: crate::models_catalog::CatalogDiff,
    applied: bool,
) -> ModelSyncReport {
    use crate::models_catalog::spawn_entry;
    ModelSyncReport {
        summary: ModelSyncSummary {
            counts: SyncCounts {
                added: diff.added.len() as u64,
                updated: diff.updated.len() as u64,
                unchanged: diff.unchanged.len() as u64,
                not_supported: 0,
                failed: 0,
            },
            applied,
            error: None,
            missing: Vec::new(),
            runtimes: Vec::new(),
        },
        revision,
        added: diff.added.into_iter().map(spawn_entry).collect(),
        updated: diff
            .updated
            .into_iter()
            .map(|row| spawn_entry(row.after))
            .collect(),
    }
}

/// Outcome of an ACP session/new list probe for a single runtime.
pub enum AcpProbeResult {
    NotHandled,
    Probed(Vec<crate::models_catalog::DiscoveredEntry>),
    Failed { reason: String, detail: String },
}

/// A session/new list probe for ACP runtimes whose lists no CLI
/// command can produce (Grok, Copilot). Returns the discovered rows,
/// `Failed` with a reason and detail when the probe could not read a
/// list, or `NotHandled` when the runtime is not session-probed. The
/// probe bounds itself (prepare, then one 30 s question); the sync
/// timeout does not apply to it. Implemented by the app layer, which
/// owns isolation.
pub trait AcpSessionProbe: Send + Sync {
    fn probe(&self, runtime_id: &str) -> AcpProbeResult;
    /// sha256 of the binary that would answer the probe, for the
    /// freshness gate. None (the default) means unknown: sync probes
    /// every time, as before.
    fn current_binary_hash(&self, _runtime_id: &str) -> Option<String> {
        None
    }
    /// sha256 of the sign-in file that would answer the probe, for
    /// the freshness gate. None (the default) means unknown: the
    /// sign-in stamp decides nothing.
    fn current_sign_in(&self, _runtime_id: &str) -> Option<String> {
        None
    }
}

/// Whether the stored session-probed lists for a runtime are young
/// enough and answered by the binary that is still there, so sync
/// skips the probe and keeps the rows with their stamps. Anything
/// unknown answers false: sync probes.
fn reviewed_lists_are_fresh(
    state: &dyn wefton_state_ports::store::StatePorts,
    runtime_id: &str,
    wall_now: &dyn Fn() -> u64,
    probe: &dyn AcpSessionProbe,
) -> bool {
    use wefton_model_rules::model_policy::decode_model_policy;
    let Some(current) = probe.current_binary_hash(runtime_id) else {
        return false;
    };
    let current_sign_in = probe.current_sign_in(runtime_id);
    let cli = runtime_id.rsplit('.').next().unwrap_or(runtime_id);
    let Ok(Some(row)) = state.store().get("model-policy", "policy") else {
        return false;
    };
    let Ok(policy) = decode_model_policy(&JsonValue::Object(row.fields)) else {
        return false;
    };
    let now_unix = wall_now();
    let mut any = false;
    for entry in policy.catalog.iter().filter(|entry| entry.cli == cli) {
        any = true;
        let young = entry
            .probed_at
            .is_some_and(|at| at <= now_unix && now_unix - at <= REVIEWED_LIST_MAX_AGE.as_secs());
        if !young || entry.probed_binary_hash.as_deref() != Some(current.as_str()) {
            return false;
        }
        // A changed sign-in re-asks too; unknown on either side is
        // no opinion.
        if let (Some(stamped), Some(now)) =
            (entry.probed_sign_in.as_deref(), current_sign_in.as_deref())
            && stamped != now
        {
            return false;
        }
    }
    any
}

pub struct DiscoveryExecutor {
    pub clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub process: std::sync::Arc<dyn ProcessPort>,
    pub capture: std::sync::Arc<dyn DiscoveryCapture>,
    pub environment: ChildEnvironment,
    pub cwd: std::path::PathBuf,
    /// Wefton's data dir: host-side vendor starts get their throw-away
    /// home under it, never the person's home.
    pub data_dir: std::path::PathBuf,
    pub acp_session: Option<std::sync::Arc<dyn AcpSessionProbe>>,
}

pub fn sync(
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
    sync_with_options(
        actor,
        state,
        plugins,
        executor,
        true,
        crate::models_catalog::discovery_timeout(),
    )
}

pub(crate) fn sync_actor_allowed(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: Option<&str>,
    actor: &str,
) -> bool {
    let named = |prefix: &str| {
        actor
            .strip_prefix(prefix)
            .filter(|name| !name.trim().is_empty())
    };
    if named("human:").is_some() {
        return true;
    }
    let Some(agent_id) = named("agent:") else {
        return false;
    };
    let text = |row: &wefton_state_ports::store::StoredRecord, key: &str| match row.fields.get(key)
    {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    if let Ok(Some(policy)) = state.store().get("model-policy", "policy")
        && text(&policy, "leaderAgentId").as_deref() == Some(agent_id)
    {
        return true;
    }
    let Ok(projects) = state
        .store()
        .list("projects", &|p| project_id.is_none_or(|id| p.id == id))
    else {
        return false;
    };
    projects.iter().any(|project| {
        state
            .project_store(&project.id)
            .and_then(|store| store.get("agents", agent_id))
            .ok()
            .flatten()
            .is_some_and(|agent| {
                text(&agent, "role").as_deref() == Some("leader")
                    && text(&agent, "status").as_deref() != Some("RETIRED")
            })
    })
}

pub(crate) fn audit_sync(
    state: &dyn wefton_state_ports::store::StatePorts,
    actor: &str,
    mut data: std::collections::BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    data.insert("gate".into(), JsonValue::String("B14".into()));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "models.sync",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

pub(crate) fn audit_nothing_ran(
    state: &dyn wefton_state_ports::store::StatePorts,
    actor: &str,
    apply: bool,
) -> Result<(), WeftonError> {
    let revision = catalog_revision(state);
    audit_sync(
        state,
        actor,
        std::collections::BTreeMap::from([
            ("catalogRevisionBefore".into(), revision.clone()),
            ("catalogRevisionAfter".into(), revision),
            ("apply".into(), JsonValue::Bool(apply)),
            ("outcome".into(), JsonValue::String("nothing_ran".into())),
        ]),
    )
}

fn catalog_revision(state: &dyn wefton_state_ports::store::StatePorts) -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    match state.store().get("model-policy", "policy") {
        Ok(Some(row)) => JsonValue::Number(JsonNumber::Unsigned(row.version)),
        _ => JsonValue::Null,
    }
}

pub fn sync_with_options(
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    apply: bool,
    timeout: Duration,
) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
    Ok(sync_for_project(
        None,
        actor,
        state,
        plugins,
        executor,
        SyncMode::from_apply(apply),
        timeout,
    )?
    .summary)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncMode {
    Apply,
    NoApply,
    DryRun,
}

impl SyncMode {
    pub(crate) fn from_apply(apply: bool) -> Self {
        if apply { Self::Apply } else { Self::NoApply }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_for_project(
    project_id: Option<&str>,
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    mode: SyncMode,
    timeout: Duration,
) -> Result<ModelSyncReport, WeftonError> {
    if !sync_actor_allowed(state, project_id, actor) {
        return Err(refusal(
            "actor_not_human",
            "models sync needs --actor human:<name>".into(),
        ));
    }
    sync_for_project_trusted(
        project_id, actor, state, plugins, executor, mode, timeout, None,
    )
}

/// Setup's own contract: one program's discovery
/// fault becomes that program's failed row while the other
/// programs' rows are still written. Global faults (no space, an
/// unwritable folder, no signed list) and security refusals keep
/// refusing the whole sync, exactly like the shared entry below.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_for_setup(
    project_id: Option<&str>,
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    mode: SyncMode,
    timeout: Duration,
) -> Result<ModelSyncReport, WeftonError> {
    if !sync_actor_allowed(state, project_id, actor) {
        return Err(refusal(
            "actor_not_human",
            "models sync needs --actor human:<name>".into(),
        ));
    }
    sync_trusted_inner(actor, state, plugins, executor, mode, timeout, None, true)
}

/// The `sync_with_options` shape of the setup contract, for callers
/// (and tests) that choose apply and timeout directly.
pub fn sync_setup_with_options(
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    apply: bool,
    timeout: Duration,
) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
    Ok(sync_for_setup(
        None,
        actor,
        state,
        plugins,
        executor,
        SyncMode::from_apply(apply),
        timeout,
    )?
    .summary)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_for_project_trusted(
    _project_id: Option<&str>,
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    mode: SyncMode,
    timeout: Duration,
    updated_runtime: Option<&ManifestEntry>,
) -> Result<ModelSyncReport, WeftonError> {
    sync_trusted_inner(
        actor,
        state,
        plugins,
        executor,
        mode,
        timeout,
        updated_runtime,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn sync_trusted_inner(
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    mode: SyncMode,
    timeout: Duration,
    updated_runtime: Option<&ManifestEntry>,
    per_runtime_discovery: bool,
) -> Result<ModelSyncReport, WeftonError> {
    if mode == SyncMode::DryRun {
        return sync_gated(
            state,
            plugins,
            executor,
            false,
            timeout,
            None,
            per_runtime_discovery,
        );
    }
    let apply = mode == SyncMode::Apply;
    let before = catalog_revision(state);
    let result = sync_gated(
        state,
        plugins,
        executor,
        apply,
        timeout,
        updated_runtime,
        per_runtime_discovery,
    );
    if state.is_read_only() && !apply {
        return result;
    }
    let mut data = std::collections::BTreeMap::from([
        ("catalogRevisionBefore".to_string(), before),
        ("catalogRevisionAfter".to_string(), catalog_revision(state)),
        ("apply".to_string(), JsonValue::Bool(apply)),
    ]);
    match result {
        Ok(report) => {
            let outcome = match (&report.summary.error, report.summary.applied) {
                (Some(_), _) => "not_run",
                (None, true) => "applied",
                (None, false) => "dry_run",
            };
            data.insert("outcome".into(), JsonValue::String(outcome.into()));
            audit_sync(state, actor, data)?;
            Ok(report)
        }
        Err(mut error) => {
            data.insert("outcome".into(), JsonValue::String("failed".into()));
            data.insert(
                "reason".into(),
                error
                    .details
                    .get("reason")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
            );
            if let Err(audit) = audit_sync(state, actor, data) {
                error
                    .details
                    .insert("auditError".into(), JsonValue::String(audit.message));
            }
            Err(error)
        }
    }
}

/// A discovery fault that belongs to one program only, so setup
/// answers it per program: the program's own exit, timeout,
/// oversize output or unparsable list. Anything else (a refused
/// spawn, a security verdict, a supervision fault) keeps the
/// shared all-or-nothing behaviour: this list is allow-only.
fn tolerable_discovery_fault(error: &WeftonError) -> bool {
    matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason))
            if matches!(
                reason.as_str(),
                "exec_failed" | "exec_timeout" | "exec_output_too_large"
            )
    )
}

/// One program's failed discovery row, in the same shape as the
/// session probe's failures: the failed count, the joined note and
/// the row move together.
fn record_runtime_failure(
    runtimes: &mut Vec<wefton_feature_ports::models::RuntimeSyncOutcome>,
    failed_notes: &mut Vec<String>,
    failed_count: &mut u64,
    runtime: &str,
    reason: &str,
    detail: &str,
) {
    *failed_count += 1;
    failed_notes.push(format!("{runtime}: {reason} ({detail})"));
    runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
        runtime: runtime.into(),
        status: "failed".into(),
        models: 0,
        reason: Some(reason.into()),
        detail: Some(detail.into()),
    });
}

fn failure_reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => "discovery_failed".to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_gated(
    state: &dyn wefton_state_ports::store::StatePorts,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    executor: &DiscoveryExecutor,
    apply: bool,
    timeout: Duration,
    updated_runtime: Option<&ManifestEntry>,
    per_runtime_discovery: bool,
) -> Result<ModelSyncReport, WeftonError> {
    use wefton_contracts::proto_vocab::PluginState;
    if timeout.is_zero() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "timeout must be a positive duration".into(),
            details: [(
                "reason".into(),
                JsonValue::String("argument_invalid".into()),
            )]
            .into(),
        });
    }
    let inventory = plugins.manifest_inventory()?;
    if let Some(runtime) = updated_runtime
        && !inventory.contains(runtime)
    {
        return Err(refusal(
            "runtime_inventory_changed",
            "runtime inventory changed before model discovery".into(),
        ));
    }
    if !inventory.iter().any(|entry| {
        entry.state == PluginState::Ready
            && entry.path.as_deref().is_some_and(|path| !path.is_empty())
    }) {
        return Err(refusal(
            "runtime_not_ready",
            "no READY runtime is available".into(),
        ));
    }
    let mut discovered = Vec::new();
    let mut probed_clis = std::collections::BTreeSet::new();
    let mut read_runtimes = std::collections::BTreeMap::new();
    let mut runtimes = Vec::<wefton_feature_ports::models::RuntimeSyncOutcome>::new();
    let mut failed_notes = Vec::<String>::new();
    // LIVE-GROK 12-25 G-6: READY runtimes skipped only because their
    // lists are young still ran (nothing to ask); an empty discovery
    // is the no-READY error only when nothing was fresh either.
    let mut fresh_skipped = 0u32;
    let mut failed_count = 0u64;
    // Only stamp rows returned by this discovery.
    let wall_now = || {
        executor
            .clock
            .now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|age| age.as_secs())
            .unwrap_or(0)
    };
    let mut now_unix = 0;
    for entry in inventory
        .iter()
        .filter(|entry| updated_runtime.is_none_or(|runtime| *entry == runtime))
    {
        let is_ready = entry.state == PluginState::Ready
            && entry.path.as_deref().is_some_and(|path| !path.is_empty());
        let one_shot = match crate::one_shot::models(entry, executor, timeout) {
            Ok(rows) => rows,
            Err(error) if per_runtime_discovery && tolerable_discovery_fault(&error) => {
                let reason = failure_reason(&error);
                record_runtime_failure(
                    &mut runtimes,
                    &mut failed_notes,
                    &mut failed_count,
                    &entry.id,
                    &reason,
                    &error.message,
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        if let Some(mut rows) = one_shot {
            if rows.iter().any(real_list_row) {
                if is_ready && wefton_contracts::runtime_list::is_sha256_hex(&entry.digest) {
                    now_unix = wall_now();
                    for row in &mut rows {
                        row.probed_binary_hash = Some(entry.digest.clone());
                        probed_clis.insert(row.cli.clone());
                    }
                }
                read_runtimes.insert(entry.id.as_str(), entry);
            }
            let count = rows.len() as u64;
            discovered.extend(rows);
            if is_ready {
                runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
                    runtime: entry.id.clone(),
                    status: "probed".into(),
                    models: count,
                    reason: None,
                    detail: None,
                });
            }
            continue;
        }
        if is_ready && let Some(probe) = executor.acp_session.as_ref() {
            // A young list from the binary that is still there is
            // asked again another day: the stored rows stay with
            // their stamps, no 30 s question, no 300 MB unpack.
            if updated_runtime.is_none()
                && reviewed_lists_are_fresh(state, &entry.id, &wall_now, probe.as_ref())
            {
                fresh_skipped += 1;
                runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
                    runtime: entry.id.clone(),
                    status: "fresh".into(),
                    models: 0,
                    reason: Some("fresh_list_kept".into()),
                    detail: Some("stored list is fresh for the current binary".into()),
                });
                continue;
            }
            match probe.probe(&entry.id) {
                AcpProbeResult::Probed(rows) => {
                    if rows.iter().any(real_list_row) {
                        read_runtimes.insert(entry.id.as_str(), entry);
                    }
                    if let Some(cli) = entry.id.rsplit('.').next() {
                        probed_clis.insert(cli.to_owned());
                    }
                    now_unix = wall_now();
                    let count = rows.len() as u64;
                    discovered.extend(rows);
                    runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
                        runtime: entry.id.clone(),
                        status: "probed".into(),
                        models: count,
                        reason: None,
                        detail: None,
                    });
                    continue;
                }
                AcpProbeResult::Failed { reason, detail } => {
                    failed_count += 1;
                    failed_notes.push(format!("{}: {reason} ({detail})", entry.id));
                    runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
                        runtime: entry.id.clone(),
                        status: "failed".into(),
                        models: 0,
                        reason: Some(reason),
                        detail: Some(detail),
                    });
                    continue;
                }
                AcpProbeResult::NotHandled => {}
            }
        }
        let Some((argv, parser)) = crate::models_catalog::manifest_discover(entry) else {
            if is_ready {
                runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
                    runtime: entry.id.clone(),
                    status: "skipped".into(),
                    models: 0,
                    reason: Some("no_discovery_command".into()),
                    detail: Some("runtime declares no CLI model discovery command".into()),
                });
            }
            continue;
        };
        let path = entry.path.as_deref().unwrap_or_default();
        let stdout = match execute(executor, &entry.id, path, &argv[1..], timeout) {
            Ok(stdout) => stdout,
            Err(error) if per_runtime_discovery && tolerable_discovery_fault(&error) => {
                let reason = failure_reason(&error);
                record_runtime_failure(
                    &mut runtimes,
                    &mut failed_notes,
                    &mut failed_count,
                    &entry.id,
                    &reason,
                    &error.message,
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        let cli = entry.id.rsplit('.').next().unwrap_or(&entry.id);
        let parsed = crate::models_catalog::parse_discovery_levels(parser, &stdout, cli, Some(&[]));
        let mut rows = match parsed {
            Ok(rows) if !rows.is_empty() => rows,
            Ok(_) => {
                if !per_runtime_discovery {
                    return Err(refusal(
                        "parse_failed",
                        "model discovery returned no usable entries".into(),
                    ));
                }
                record_runtime_failure(
                    &mut runtimes,
                    &mut failed_notes,
                    &mut failed_count,
                    &entry.id,
                    "parse_failed",
                    "model discovery returned no usable entries",
                );
                continue;
            }
            Err(error) => {
                let (reason, detail) = if failure_reason(&error) == "pi_no_models" {
                    ("pi_no_models", error.message)
                } else {
                    (
                        "parse_failed",
                        format!("model discovery parse failed: {}", error.message),
                    )
                };
                if !per_runtime_discovery {
                    return Err(refusal(reason, detail));
                }
                record_runtime_failure(
                    &mut runtimes,
                    &mut failed_notes,
                    &mut failed_count,
                    &entry.id,
                    reason,
                    &detail,
                );
                continue;
            }
        };
        if is_ready && wefton_contracts::runtime_list::is_sha256_hex(&entry.digest) {
            now_unix = wall_now();
            probed_clis.insert(cli.to_owned());
            for row in &mut rows {
                row.probed_binary_hash = Some(entry.digest.clone());
            }
        }
        read_runtimes.insert(entry.id.as_str(), entry);
        let count = rows.len() as u64;
        discovered.append(&mut rows);
        if is_ready {
            runtimes.push(wefton_feature_ports::models::RuntimeSyncOutcome {
                runtime: entry.id.clone(),
                status: "probed".into(),
                models: count,
                reason: None,
                detail: None,
            });
        }
    }
    let failed_error = (!failed_notes.is_empty()).then(|| failed_notes.join("; "));
    if discovered.is_empty() {
        let revision = state
            .store()
            .get("model-policy", "policy")?
            .map_or(0, |row| row.version);
        if fresh_skipped > 0 && failed_count == 0 {
            let mut report = catalog_report(revision, Default::default(), apply);
            report.summary.runtimes = runtimes;
            return Ok(report);
        }
        let mut report = catalog_report(revision, Default::default(), false);
        report.summary.counts.failed = failed_count;
        report.summary.runtimes = runtimes;
        report.summary.error =
            failed_error.or_else(|| Some("no READY runtime plugin could be run".into()));
        return Ok(report);
    }
    if plugins.manifest_inventory()? != inventory {
        return Err(refusal(
            "runtime_inventory_changed",
            "runtime inventory changed during model discovery".into(),
        ));
    }
    let mut report = sync_catalog(
        state,
        &discovered,
        apply,
        now_unix,
        &probed_clis,
        &read_runtimes,
    )?;
    report.summary.counts.failed = report.summary.counts.failed.saturating_add(failed_count);
    report.summary.runtimes = runtimes;
    if report.summary.error.is_none() {
        report.summary.error = failed_error;
    }
    Ok(report)
}
