//! Retained ACP catalog. Rebuild from the checked identity on every catalog
//! read, including the final revalidation immediately before launch.
use super::{n01_process::unavailable, runtime_launch};
use std::sync::Arc;
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_isolation_backends::{
    runtime_executable::{
        RuntimeExecutableIdentity, RuntimeExecutableRow, row_from_catalog_profile,
    },
    runtime_owner_common::RuntimeCatalog,
};
use wefton_state_ports::store::StatePorts;
use wefton_transports::acp_manifest::{self, AcpManifest};

pub(super) struct Catalog {
    state: Arc<dyn StatePorts>,
    request: BackendSpawnRequest,
    manifest: AcpManifest,
    model: Option<String>,
    effort: Option<String>,
    profile: JsonValue,
    executable: RuntimeExecutableRow,
}
impl Catalog {
    pub(super) fn read(
        state: Arc<dyn StatePorts>,
        r: &BackendSpawnRequest,
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<Self, WeftonError> {
        let id = &r.runtime_id;
        let root = &r.scope.data_dir_identity;
        let now = std::time::SystemTime::now();
        let (identity, manifest, pins) = if id.starts_with("unverified.") {
            let plan = runtime_launch::checked_plan(state.as_ref(), root, id, now)?;
            if r.account_login_ref.is_some() {
                return Err(unavailable());
            }
            if r.version.canonical_executable_identity != plan.launch.binary_path {
                return Err(unavailable());
            }
            (plan.identity(), plan.manifest, plan.record.pinned_files)
        } else {
            let identity = runtime_launch::signed_acp(state.as_ref(), root, id, now)
                .ok_or_else(unavailable)?;
            (
                identity,
                acp_manifest::manifest_for(id).ok_or_else(unavailable)?,
                vec![],
            )
        };
        check_login(&manifest)?;
        if r.version.selected_version != identity.runtime_version {
            return Err(unavailable());
        }
        // The stored probe rules at open: a level the session
        // answered is accepted here, not only the profile's names.
        let split = model.as_deref().and_then(|name| {
            wefton_contracts::acp_live_facts::split_model_setting_choice(id, name, &[])
        });
        if let (Some((_, suffix)), Some(explicit)) = (&split, effort.as_deref())
            && suffix != explicit
        {
            // One of the two levels would be lost, so neither is taken.
            return Err(super::spawn_preflight::reason(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "invalid_effort",
                "Model suffix conflicts with effort / 模型名稱中的強度與 --effort 衝突",
            ));
        }
        let check_model = split
            .as_ref()
            .map(|(base, _)| base.as_str())
            .or(model.as_deref());
        let check_effort = effort
            .as_deref()
            .or_else(|| split.as_ref().map(|(_, eff)| eff.as_str()));
        let live = super::live_efforts::stored_live_efforts(state.as_ref(), id, check_model);
        let (launch, _) = wefton_transports::acp_driver::checked_session_launch_live(
            &manifest,
            check_model,
            check_effort,
            &live,
        )?;
        let mut row = acp_manifest::launch_record_json(&manifest, &launch);
        row["state_home_env"] = "HOME".into();
        row["state_destination"] = acp_manifest::STATE_DIR.into();
        row["guest_path"] = "/usr/bin:/bin".into();
        row["guest_executable_path"] = "/opt/wefton/acp".into();
        row["companions"] = serde_json::Value::Array(
            pins.into_iter()
                .map(|(name, hash)| serde_json::json!({"name":name,"rel":"sibling","hash":hash}))
                .collect(),
        );
        let profile = wefton_storage::st_state_files::parse_json_text(&row.to_string())?;
        let executable = row_from_catalog_profile(
            &profile,
            &RuntimeExecutableIdentity {
                runtime_version: identity.runtime_version,
                binary_hash: identity.binary_hash,
                schema_hash: identity.schema_hash.ok_or_else(unavailable)?,
                nested_gate_helpers: Vec::new(),
            },
        )
        .ok_or_else(unavailable)?;
        Ok(Self {
            state,
            request: r.clone(),
            manifest,
            model,
            effort,
            profile,
            executable,
        })
    }
    pub(super) fn row(&self) -> RuntimeExecutableRow {
        self.executable.clone()
    }
    pub(super) fn manifest(&self) -> AcpManifest {
        self.manifest.clone()
    }
}
impl RuntimeCatalog for Catalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        let current = Self::read(
            self.state.clone(),
            &self.request,
            self.model.clone(),
            self.effort.clone(),
        )?;
        if current.manifest != self.manifest
            || current.executable != self.executable
            || current.profile != self.profile
        {
            return Err(unavailable());
        }
        Ok(vec![current.profile])
    }
}

pub(super) fn check_login(manifest: &AcpManifest) -> Result<(), WeftonError> {
    if let Some(reason) = acp_manifest::acp_launch_refusal(manifest) {
        return Err(super::spawn_preflight::reason(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            reason,
            "ACP login requires host access / ACP 登入需要主機存取權",
        ));
    }
    Ok(())
}
