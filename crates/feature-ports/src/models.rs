/// Leader-facing cost tier of a catalog model, derived from its blended
/// USD price per Mtok (see `wefton_model_rules::prices::cost_tier`).
/// This is NOT the capability `Tier` used for routing/effort selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CostTier {
    Free,
    Low,
    Mid,
    High,
    #[default]
    Unknown,
}

impl CostTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            CostTier::Free => "free",
            CostTier::Low => "low",
            CostTier::Mid => "mid",
            CostTier::High => "high",
            CostTier::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub id: String,
    pub runtime: String,
    pub efforts: Vec<String>,
    pub cost_tier: crate::models::CostTier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnCatalogEntry {
    pub model: String,
    pub runtime: String,
    pub cli_id: Option<String>,
    pub efforts: Vec<String>,
    /// Tier name the catalog records for this entry at spawn time, when it
    /// carries tier evidence or an override.
    pub tier: Option<String>,
}

/// One model-list snapshot, with explicit withdrawals retained by sync.
#[derive(Default)]
pub struct SeatModelCatalog {
    /// The policy commit that last read the requested runtime's list.
    pub revision: Option<u64>,
    pub offered: Vec<wefton_contracts::launch_answer::CatalogRow>,
    pub withdrawn: Vec<wefton_contracts::launch_answer::CatalogRow>,
}

impl SpawnCatalogEntry {
    pub fn into_launch_row(self) -> wefton_contracts::launch_answer::CatalogRow {
        wefton_contracts::launch_answer::CatalogRow {
            model: self.model,
            cli_id: self.cli_id,
            efforts: self.efforts,
            namespace: self.runtime,
        }
    }
}

/// Whether recorded catalog rows ever offered `asked` for this runtime.
/// Matching mirrors the catalog matcher (exact label/id, normalized
/// spelling, and embedded effort suffixes like `grok-4.7-medium`).
pub fn spawn_rows_offered(rows: &[SpawnCatalogEntry], runtime: &str, asked: &str) -> bool {
    use wefton_contracts::{
        acp_live_facts, launch_answer::normalize_choice,
        runtime_list::aliases::canonical_runtime_id, runtime_start,
    };
    let canon = canonical_runtime_id(runtime);
    let community = runtime.starts_with("unverified.");
    let preferred = if community || rows.iter().any(|row| row.runtime == runtime) {
        runtime
    } else {
        runtime.rsplit('.').next().unwrap_or(runtime)
    };
    let in_runtime = |r: &&SpawnCatalogEntry| {
        r.runtime == preferred || (!community && canonical_runtime_id(&r.runtime) == canon)
    };
    let matches_row = |r: &SpawnCatalogEntry, name: &str| {
        let key = normalize_choice(name);
        r.model == name
            || r.cli_id.as_deref() == Some(name)
            || (!key.is_empty()
                && (normalize_choice(&r.model) == key
                    || r.cli_id
                        .as_deref()
                        .is_some_and(|id| normalize_choice(id) == key)))
    };
    if rows
        .iter()
        .filter(in_runtime)
        .any(|r| matches_row(r, asked))
    {
        return true;
    }
    let names: Vec<&str> = rows
        .iter()
        .filter(in_runtime)
        .flat_map(|r| std::iter::once(r.model.as_str()).chain(r.cli_id.as_deref()))
        .collect();
    let Some((base, level)) = acp_live_facts::split_model_setting_choice(runtime, asked, &names)
    else {
        return false;
    };
    let known = runtime_start::record(&canon)
        .and_then(|r| r["model_setting_suffixes"].as_array())
        .is_some_and(|s| s.iter().any(|v| v.as_str() == Some(level.as_str())));
    rows.iter()
        .filter(in_runtime)
        .any(|r| matches_row(r, &base) && (known || r.efforts.iter().any(|e| e == &level)))
}

/// A successfully read runtime catalogue. The runtime may list ids
/// (for example hidden models) that should not be suggested for a seat.
pub struct FreshRuntimeCatalog {
    pub ids: std::collections::BTreeSet<String>,
    pub models: Vec<SpawnCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnAssignment {
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnModelPolicy {
    pub catalog: Vec<SpawnCatalogEntry>,
    pub assignments:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, SpawnAssignment>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePolicy;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostPolicy;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCounts {
    pub added: u64,
    pub updated: u64,
    pub unchanged: u64,
    pub not_supported: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingModelRow {
    pub cli: String,
    pub model: String,
    pub first_missing_at: std::time::SystemTime,
    pub is_new: bool,
    pub due: bool,
    pub assigned: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRequest {
    pub project_id: String,
    pub actor: String,
    pub apply: bool,
    pub dry_run: bool,
    pub now: std::time::SystemTime,
    pub mark_reminded: bool,
    pub verbose: bool,
    pub automatic_trigger: Option<String>,
    /// Setup's own contract: one program's discovery
    /// fault (its exit, timeout, oversize or unparsable output)
    /// becomes that program's failed row while the other programs'
    /// rows are still written. Every other caller keeps the shared
    /// all-or-nothing behaviour.
    pub per_runtime_discovery: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSyncOutcome {
    pub runtime: String,
    pub status: String,
    pub models: u64,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSyncSummary {
    pub counts: crate::models::SyncCounts,
    pub applied: bool,
    pub error: Option<String>,
    pub missing: Vec<crate::models::MissingModelRow>,
    pub runtimes: Vec<RuntimeSyncOutcome>,
}

/// Changes against one policy snapshot. A preview reports the base revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSyncReport {
    pub summary: ModelSyncSummary,
    pub revision: u64,
    pub added: Vec<SpawnCatalogEntry>,
    pub updated: Vec<SpawnCatalogEntry>,
}

pub trait ModelService: Send + Sync {
    fn catalog(
        &self,
    ) -> Result<Vec<crate::models::CatalogEntry>, wefton_foundation::core_error::WeftonError>;
    fn seat_model_catalog(
        &self,
        _runtime: &str,
    ) -> Result<SeatModelCatalog, wefton_foundation::core_error::WeftonError> {
        let offered = match self.spawn_model_policy() {
            Ok(policy) => policy
                .catalog
                .into_iter()
                .map(SpawnCatalogEntry::into_launch_row)
                .collect(),
            Err(_) => self
                .catalog()?
                .into_iter()
                .map(|row| wefton_contracts::launch_answer::CatalogRow {
                    model: row.id,
                    cli_id: None,
                    efforts: row.efforts,
                    namespace: row.runtime,
                })
                .collect(),
        };
        Ok(SeatModelCatalog {
            revision: None,
            offered,
            withdrawn: Vec::new(),
        })
    }
    /// Whether the model list is out of date (see the start check).
    fn catalog_is_old(&self) -> bool {
        false
    }
    /// A new read from this runtime, without cached or shipped defaults.
    /// None means the runtime did not return a usable catalogue.
    fn fresh_runtime_catalog(&self, _runtime: &str) -> Option<FreshRuntimeCatalog> {
        None
    }
    /// Model rows already recorded on the host. A roster may ask for these
    /// without running a discovery process or opening a vendor session.
    fn stored_spawn_catalog(
        &self,
    ) -> Result<Vec<crate::models::SpawnCatalogEntry>, wefton_foundation::core_error::WeftonError>
    {
        Ok(Vec::new())
    }
    fn spawn_model_policy(
        &self,
    ) -> Result<crate::models::SpawnModelPolicy, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "spawn model policy unavailable".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("model_not_in_catalog".into()),
            )]
            .into(),
        })
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<crate::models::CatalogEntry, wefton_foundation::core_error::WeftonError>;
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<crate::models::RoutePolicy, wefton_foundation::core_error::WeftonError>;
    fn cost_policy(
        &self,
    ) -> Result<crate::models::CostPolicy, wefton_foundation::core_error::WeftonError>;
    fn sync(
        &self,
        _request: &crate::models::SyncRequest,
    ) -> Result<crate::models::ModelSyncSummary, wefton_foundation::core_error::WeftonError>;
    /// Internal maintenance entry point; ordinary actor-controlled sync uses `sync`.
    fn sync_scheduled(
        &self,
        _project_id: &str,
    ) -> Result<ModelSyncSummary, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "scheduled model sync unavailable".into(),
            details: Default::default(),
        })
    }
    /// Discover only the runtime whose READY identity changed.
    fn sync_updated_runtime(
        &self,
        _runtime: &crate::plugins::ManifestEntry,
    ) -> Result<ModelSyncSummary, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "runtime model sync unavailable".into(),
            details: Default::default(),
        })
    }
    fn preview_sync(
        &self,
        _project_id: Option<&str>,
        _actor: &str,
        _dry_run: bool,
    ) -> Result<crate::models::ModelSyncReport, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "model sync preview unavailable".into(),
            details: Default::default(),
        })
    }
    fn model_policy(
        &self,
        _project_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
}

#[cfg(test)]
mod spawn_rows_offered_tests {
    use super::{SpawnCatalogEntry, spawn_rows_offered};

    fn row(
        runtime: &str,
        model: &str,
        cli_id: Option<&str>,
        efforts: &[&str],
    ) -> SpawnCatalogEntry {
        SpawnCatalogEntry {
            model: model.into(),
            runtime: runtime.into(),
            cli_id: cli_id.map(str::to_owned),
            efforts: efforts.iter().map(|level| (*level).to_owned()).collect(),
            tier: None,
        }
    }

    #[test]
    fn spawn_rows_offered_handles_effort_suffix_other_vendor_and_empty_catalog() {
        let rows = vec![
            row(
                "grok",
                "grok-4.7",
                Some("grok-4.7"),
                &["low", "medium", "high"],
            ),
            row("grok", "grok-probed", Some("grok-probed"), &["turbo"]),
            row("grok", "grok-unprobed", Some("grok-unprobed"), &[]),
            row("xai.grok", "grok-full-ns", Some("grok-full-ns"), &["low"]),
            row("codex", "gpt-6-luna", Some("gpt-6-luna"), &["high"]),
            row("muse", "muse-spark-1.3", Some("muse-spark-1.3"), &["max"]),
        ];
        assert!(spawn_rows_offered(&rows, "xai.grok", "grok-4.7-medium"));
        assert!(spawn_rows_offered(
            &rows,
            "xai.grok",
            "grok-4.7[reasoning_effort=medium]"
        ));
        assert!(spawn_rows_offered(&rows, "xai.grok", "grok-probed-turbo"));
        assert!(spawn_rows_offered(
            &rows,
            "xai.grok",
            "grok-unprobed-medium"
        ));
        assert!(spawn_rows_offered(&rows, "xai.grok", "grok-full-ns-low"));
        assert!(spawn_rows_offered(&rows, "xai.grok", "grok-4.7"));
        assert!(!spawn_rows_offered(&rows, "xai.grok", "grok-4.7-tpyo"));
        assert!(!spawn_rows_offered(&rows, "xai.grok", "grok-unprobed-fast"));
        assert!(!spawn_rows_offered(&rows, "xai.grok", "grok-9.9-medium"));
        assert!(!spawn_rows_offered(
            &rows,
            "openai.codex",
            "grok-4.7-medium"
        ));
        assert!(!spawn_rows_offered(&rows, "openai.codex", "muse-spark-1.3"));
        assert!(!spawn_rows_offered(&rows, "unverified.grok", "grok-4.7"));
        assert!(!spawn_rows_offered(&[], "xai.grok", "grok-4.7-medium"));
    }
}
