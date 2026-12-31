use super::*;
type ReviewedDiscovery =
    Box<dyn Fn(&str) -> Vec<wefton_feature_ports::models::SpawnCatalogEntry> + Send + Sync>;
pub struct ModelCatalogService {
    reviewed: Option<ReviewedDiscovery>,
    cache: BTreeMap<String, std::sync::OnceLock<Vec<PolicyEntry>>>,
    discovered: Vec<PolicyEntry>,
    executor: Option<crate::models_sync_exec::DiscoveryExecutor>,
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _isolation: std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    _backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
}

pub fn model_catalog_service(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    isolation: std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
    backend: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
) -> crate::models_catalog::ModelCatalogService {
    ModelCatalogService {
        discovered: vec![],
        reviewed: None,
        cache: Default::default(),
        executor: None,
        _state: state,
        _plugins: plugins,
        _isolation: isolation,
        _backend: backend,
    }
}

impl ModelCatalogService {
    pub fn with_community_models(
        mut self,
        rows: Vec<wefton_feature_ports::models::SpawnCatalogEntry>,
    ) -> Self {
        self.discovered = Self::entries(rows);
        self
    }
    pub fn with_reviewed_discovery(mut self, discover: ReviewedDiscovery) -> Self {
        self.cache = wefton_contracts::acp_manifest_facts::session_discovery_ids()
            .into_iter()
            .map(|id| (id, Default::default()))
            .collect();
        self.reviewed = Some(discover);
        self
    }
    fn entries(rows: Vec<wefton_feature_ports::models::SpawnCatalogEntry>) -> Vec<PolicyEntry> {
        rows.into_iter()
            .map(|row| PolicyEntry {
                cli: row.runtime,
                model: row.model,
                efforts: row.efforts,
                cli_id: row.cli_id,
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
                research_state: None,
                alias_for: None,
                probed_at: None,
                probed_binary_hash: None,
                probed_sign_in: None,
            })
            .collect()
    }
    fn include_community_catalog(&self, mut policy: ModelPolicy) -> ModelPolicy {
        policy
            .catalog
            .retain(|entry| !entry.cli.starts_with("unverified."));
        policy.catalog.extend(self.discovered.iter().cloned());
        policy
    }

    fn effective_policy(&self) -> Result<ModelPolicy, WeftonError> {
        let (_, policy) = read_policy(&*self._state)?;
        let mut policy = self.include_community_catalog(policy);
        // Session-discovered rows keep the levels the live session/new
        // answer advertised; the profile numbers are only used before
        // the first answer, never as a filter.
        if let Some(discover) = &self.reviewed {
            for (id, cached) in &self.cache {
                if !policy
                    .catalog
                    .iter()
                    .any(|r| r.cli == *id || Some(r.cli.as_str()) == id.rsplit('.').next())
                {
                    policy.catalog.extend(
                        cached
                            .get_or_init(|| Self::entries(discover(id)))
                            .iter()
                            .cloned(),
                    );
                }
            }
        }
        Ok(policy)
    }

    fn current_catalog(&self, catalog: Vec<PolicyEntry>) -> Vec<PolicyEntry> {
        let inventory = self._plugins.manifest_inventory().unwrap_or_default();
        crate::models_catalog::catalog_view(catalog, &inventory, self._state.store()).current
    }

    pub fn with_executor(mut self, executor: crate::models_sync_exec::DiscoveryExecutor) -> Self {
        self.executor = Some(executor);
        self
    }
}

pub(super) fn project_catalog_entry(
    entry: &PolicyEntry,
) -> wefton_feature_ports::models::CatalogEntry {
    wefton_feature_ports::models::CatalogEntry {
        id: entry.model.clone(),
        runtime: entry.cli.clone(),
        efforts: entry.efforts.clone(),
        cost_tier: wefton_model_rules::prices::cost_tier(entry.price.as_ref()),
    }
}

impl wefton_feature_ports::models::ModelService for ModelCatalogService {
    fn fresh_runtime_catalog(
        &self,
        runtime: &str,
    ) -> Option<wefton_feature_ports::models::FreshRuntimeCatalog> {
        let executor = self.executor.as_ref()?;
        let inventory = self._plugins.manifest_inventory().ok()?;
        let mut matching = inventory.iter().filter(|entry| entry.id == runtime);
        let entry = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        let root = self._state.filesystem().bound_data_root().ok()?;
        crate::models_sync_exec::fresh_runtime_catalog(&root, entry, executor)
    }
    fn catalog(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::models::CatalogEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        let policy = self.effective_policy()?;
        Ok(self
            .current_catalog(policy.catalog)
            .iter()
            .map(project_catalog_entry)
            .collect())
    }
    fn seat_model_catalog(
        &self,
        runtime: &str,
    ) -> Result<wefton_feature_ports::models::SeatModelCatalog, WeftonError> {
        // Sync publishes the receipt and rows in one transaction. Reading
        // the receipt first cannot pair newer evidence with older rows.
        let revision =
            crate::models_sync_exec::runtime_list_revision(self._state.store(), runtime)?;
        let policy = self.effective_policy()?;
        let mut snapshot = wefton_feature_ports::models::SeatModelCatalog {
            revision,
            ..Default::default()
        };
        for row in self.current_catalog(policy.catalog) {
            let rows = if row.available == Some(false) {
                &mut snapshot.withdrawn
            } else {
                &mut snapshot.offered
            };
            rows.push(spawn_entry(row).into_launch_row());
        }
        Ok(snapshot)
    }
    fn catalog_is_old(&self) -> bool {
        list_is_old(&*self._state)
    }
    fn stored_spawn_catalog(
        &self,
    ) -> Result<Vec<wefton_feature_ports::models::SpawnCatalogEntry>, WeftonError> {
        let record = self
            ._state
            .store()
            .snapshot_record("model-policy", "policy")?;
        let (_, mut policy) = decode_policy_record(record);
        include_declared_models(&mut policy.catalog);
        Ok(self
            .include_community_catalog(policy)
            .catalog
            .into_iter()
            .map(spawn_entry)
            .collect())
    }
    fn spawn_model_policy(
        &self,
    ) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
        use wefton_feature_ports::models::{SpawnAssignment, SpawnModelPolicy};
        let policy = self.effective_policy()?;
        // Keep the last successful list across upgrades until a new read retires rows.
        let catalog = self
            .current_catalog(policy.catalog)
            .into_iter()
            .filter(|row| row.available != Some(false))
            .map(spawn_entry)
            .collect();
        let mut assignments = BTreeMap::new();
        for (runtime, roles) in policy.assignments.runtimes {
            let mut cells = BTreeMap::new();
            for (role, assignment) in [
                ("leader", roles.leader),
                ("worker", roles.worker),
                ("reviewer", roles.reviewer),
            ] {
                if let Some(assignment) = assignment {
                    cells.insert(
                        role.to_owned(),
                        SpawnAssignment {
                            model: assignment.model,
                            effort: assignment.effort,
                        },
                    );
                }
            }
            assignments.insert(runtime, cells);
        }
        Ok(SpawnModelPolicy {
            catalog,
            assignments,
        })
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<
        wefton_feature_ports::models::CatalogEntry,
        wefton_foundation::core_error::WeftonError,
    > {
        let policy = self.effective_policy()?;
        if let Some(entry) = policy.catalog.iter().find(|c| c.cli == _provider_id) {
            return Ok(project_catalog_entry(entry));
        }
        let message = "unknown provider (reason: provider_unknown)";
        Err(fail(ErrorCode::NotFound, message, "provider_unknown"))
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, wefton_foundation::core_error::WeftonError>
    {
        let policy = self.effective_policy()?;
        if policy.catalog.iter().any(|c| c.model == _model_id) {
            return Ok(wefton_feature_ports::models::RoutePolicy);
        }
        let message = "unknown model (reason: model_unknown)";
        Err(fail(ErrorCode::NotFound, message, "model_unknown"))
    }
    fn cost_policy(
        &self,
    ) -> Result<wefton_feature_ports::models::CostPolicy, wefton_foundation::core_error::WeftonError>
    {
        Ok(wefton_feature_ports::models::CostPolicy)
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<
        wefton_feature_ports::models::ModelSyncSummary,
        wefton_foundation::core_error::WeftonError,
    > {
        let (plugins, isolation, backend) = (&*self._plugins, &*self._isolation, &*self._backend);
        let result = sync_models(
            _request,
            &*self._state,
            plugins,
            isolation,
            backend,
            self.executor.as_ref(),
            &mut |_| {},
            &mut |_| {},
        )?;
        let idle = (!result.ran_any).then(|| "no READY runtime plugin could be run".to_string());
        let error = result.refused.or(idle);
        let (counts, applied, missing, runtimes) = (
            result.counts,
            result.applied,
            result.missing,
            result.runtimes,
        );
        Ok(wefton_feature_ports::models::ModelSyncSummary {
            counts,
            applied,
            error,
            missing,
            runtimes,
        })
    }
    fn sync_scheduled(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_feature_ports::models::ModelSyncSummary,
        wefton_foundation::core_error::WeftonError,
    > {
        let executor = self.executor.as_ref().ok_or_else(|| {
            fail(
                ErrorCode::Unsupported,
                "model discovery executor unavailable",
                "executor_unavailable",
            )
        })?;
        Ok(crate::models_sync_exec::sync_for_project_trusted(
            Some(project_id),
            "system:maintenance",
            &*self._state,
            &*self._plugins,
            executor,
            crate::models_sync_exec::SyncMode::Apply,
            discovery_timeout(),
            None,
        )?
        .summary)
    }
    fn sync_updated_runtime(
        &self,
        runtime: &wefton_feature_ports::plugins::ManifestEntry,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        let executor = self.executor.as_ref().ok_or_else(|| {
            fail(
                ErrorCode::Unsupported,
                "model discovery executor unavailable",
                "executor_unavailable",
            )
        })?;
        Ok(crate::models_sync_exec::sync_for_project_trusted(
            None,
            "system:maintenance",
            &*self._state,
            &*self._plugins,
            executor,
            crate::models_sync_exec::SyncMode::Apply,
            discovery_timeout(),
            Some(runtime),
        )?
        .summary)
    }
    fn preview_sync(
        &self,
        project_id: Option<&str>,
        actor: &str,
        dry_run: bool,
    ) -> Result<wefton_feature_ports::models::ModelSyncReport, WeftonError> {
        use crate::models_sync_exec::{SyncMode, sync_for_project};
        let executor = self.executor.as_ref().ok_or_else(|| {
            fail(
                ErrorCode::Unsupported,
                "model discovery executor unavailable",
                "executor_unavailable",
            )
        })?;
        sync_for_project(
            project_id,
            actor,
            &*self._state,
            &*self._plugins,
            executor,
            if dry_run {
                SyncMode::DryRun
            } else {
                SyncMode::NoApply
            },
            discovery_timeout(),
        )
    }
    fn model_policy(
        &self,
        _project_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        unreachable!("model_policy: not used by this unit")
    }
}

impl wefton_feature_ports::model_choice::TierSource for ModelCatalogService {
    fn tiers(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<
        wefton_feature_ports::model_choice::TierProjection,
        wefton_foundation::core_error::WeftonError,
    > {
        let message =
            "tier projection is pending the shipped registry source (reason: tiers_pending)";
        Err(fail(ErrorCode::Unsupported, message, "tiers_pending"))
    }
}

/// A model list read longer ago than this is out of date: a refusal
/// it gives carries the sync repair, so a new probe judges the ask.
/// Age never opens the door.
const LIST_OLD: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// Whether the last read of the model list is out of date. A list with no
/// recorded read is what there is; an unreadable record is not old.
pub fn list_is_old(state: &dyn wefton_state_ports::store::StatePorts) -> bool {
    use wefton_foundation::core_error::JsonValue;
    let Ok(events) = state.audit().read_actions(&["models.sync"], &mut |_| {}) else {
        return false;
    };
    events
        .into_iter()
        .rfind(|event| {
            matches!(
                &event.data,
                JsonValue::Object(data) if matches!(
                    data.get("outcome"),
                    Some(JsonValue::String(outcome)) if outcome == "applied" || outcome == "dry_run"
                )
            )
        })
        .is_some_and(|event| event.ts.elapsed().is_ok_and(|age| age > LIST_OLD))
}
