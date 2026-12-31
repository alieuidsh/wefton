use std::{collections::BTreeMap, path::Path};
use wefton_contracts::proto_vocab::PluginState;
use wefton_feature_ports::{
    models::{CatalogEntry, CostPolicy, ModelService, ModelSyncSummary, RoutePolicy, SyncRequest},
    plugins::{ManifestEntry, PluginService, ProbeReport},
};
use wefton_foundation::core_error::{JsonValue as V, WeftonError};

pub const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
pub type Res<T> = Result<T, WeftonError>;
pub struct Ready;
impl PluginService for Ready {
    fn manifest_inventory(&self) -> Res<Vec<ManifestEntry>> {
        let normal = ManifestEntry {
            id: "vendor.cli".into(),
            state: PluginState::Ready,
            path: None,
            plugin_version: "1".into(),
            digest: "digest".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: V::Object([("kind".into(), V::String("AgentRuntimePlugin".into()))].into()),
        };
        let mut routed = normal.clone();
        routed.id = "alpha.route".into();
        routed.manifest = V::Object(
            [
                ("kind".into(), V::String("AgentRuntimePlugin".into())),
                (
                    "metadata".into(),
                    V::Object([("api_route".into(), V::Bool(true))].into()),
                ),
            ]
            .into(),
        );
        Ok(vec![routed, normal])
    }
    fn approve(&self, _: &str) -> Res<ManifestEntry> {
        unreachable!()
    }
    fn probe(&self, _: &str) -> Res<ProbeReport> {
        unreachable!()
    }
}
pub struct Catalog;
impl ModelService for Catalog {
    fn catalog(&self) -> Res<Vec<CatalogEntry>> {
        Ok(vec![CatalogEntry {
            id: "model-one".into(),
            runtime: "cli".into(),
            efforts: vec!["high".into()],
            cost_tier: wefton_feature_ports::models::CostTier::Unknown,
        }])
    }
    fn spawn_model_policy(&self) -> Res<wefton_feature_ports::models::SpawnModelPolicy> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: vec![wefton_feature_ports::models::SpawnCatalogEntry {
                model: "model-one".into(),
                runtime: "cli".into(),
                cli_id: Some("model/1".into()),
                efforts: vec!["high".into()],
                tier: None,
            }],
            assignments: BTreeMap::new(),
        })
    }
    fn provider_identity(&self, _: &str) -> Res<CatalogEntry> {
        unreachable!()
    }
    fn route(&self, _: &str) -> Res<RoutePolicy> {
        unreachable!()
    }
    fn cost_policy(&self) -> Res<CostPolicy> {
        unreachable!()
    }
    fn sync(&self, _: &SyncRequest) -> Res<ModelSyncSummary> {
        unreachable!()
    }
    fn model_policy(&self, _: Option<&str>) -> Res<V> {
        unreachable!()
    }
}
pub fn git(repo: &Path, args: &[&str]) {
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let output = wefton_process::worktree_git::run_git_output(
        repo,
        &args.iter().map(|x| (*x).to_string()).collect::<Vec<_>>(),
        &std::env::vars().collect(),
        None,
        &fresh,
    )
    .unwrap();
    assert_eq!(
        output.exit_code,
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
pub fn reason(err: &WeftonError) -> Option<&V> {
    err.details.get("reason")
}
