//! One isolated catalog probe for both community and reviewed ACP.
use super::{runtime_isolated::BubblewrapRuntimeLaunch, runtime_launch};
use std::{path::Path, sync::Arc};
use wefton_feature_ports::models::SpawnCatalogEntry;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::StatePorts;
use wefton_transports::acp_manifest::{self, AcpManifest};

/// Hold the probed install's shared lock across an ACP catalog probe.
fn probe_guard(
    data_dir: &Path,
    runtime: &str,
    install: &str,
) -> Result<
    wefton_isolation_backends::run_lease_sync::StartGuard,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_isolation_backends::run_lease_sync::{InstalledStart, start_installed};
    start_installed(&InstalledStart {
        data_dir: data_dir.to_path_buf(),
        runtime: runtime.to_owned(),
        install: install.to_owned(),
    })
    .map_err(|_| WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message:
            "the probed install is in use; try again when it is free / 探測的安裝使用中，請稍後再試"
                .into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("install_busy".into()),
        )]
        .into_iter()
        .collect(),
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn probe(
    isolation: &BubblewrapRuntimeLaunch,
    data_dir: &Path,
    install: &str,
    scratch: &Path,
    snapshot: &Path,
    manifest: &AcpManifest,
    discovered: &[String],
    process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
) -> Result<wefton_transports::acp_driver::ProbeCatalog, WeftonError> {
    super::acp_plan::check_login(manifest)?;
    let _guard = probe_guard(data_dir, &manifest.id, install)?;
    // Initialize probe through the shared ACP transport, with the
    // bwrap binary as the transport command and the pinned binary as
    // its argument (literal env from the manifest travels with it).
    let request = wefton_execution_ports::transport::RuntimeOpenRequest {
        retained_backend: None,
        prepared_windows_muse: None,
        scope: wefton_execution_ports::transport::LaunchScope {
            project_id: "acp-probe".to_owned(),
            agent_id: "acp-probe".to_owned(),
            session_id: "acp-probe".to_owned(),
            mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
        },
        runtime_id: manifest.id.clone(),
        account_login_ref: None,
        mode: "acp".to_owned(),
        plugin_version: String::new(),
        model: wefton_contracts::wire_model::WireModelId::resolve(
            &manifest.id,
            &[],
            discovered
                .first()
                .or_else(|| manifest.models.ids.first())
                .map(String::as_str),
        ),
        effort: (manifest.effort.apply.kind == "restart_arg")
            .then(|| acp_manifest::offered_efforts(manifest).first().cloned())
            .flatten(),
        write_access: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
        cwd: scratch.to_path_buf(),
        deadline: wefton_transports::acp_driver::catalog_probe_deadline(false),
        cancellation_ref: "acp-catalog-probe".to_owned(),
        session_id: None,
        compact: false,
    };
    // The seal outlives the isolate closure: the lent filter must stay
    // registered until the probe's spawn finished inside the transport.
    let mut held = None;
    wefton_transports::acp_driver::open_catalog_probe(process, &request, manifest, |env, args| {
        let sealed = isolation.community_command(
            snapshot,
            &manifest.launch.pinned_files,
            env,
            args,
            &_guard,
        )?;
        let controls = sealed.catalog_controls();
        let scoped = sealed.as_scoped_command();
        let parts = (
            scoped.get_program().to_string_lossy().into_owned(),
            wefton_process::bounded::command_args(scoped),
            wefton_process::bounded::command_env(scoped),
            controls,
        );
        held = Some(sealed);
        Ok(parts)
    })
}

pub(super) fn reviewed(state: &dyn StatePorts, id: &str) -> Vec<SpawnCatalogEntry> {
    checked(state, id).unwrap_or_default()
}

/// The live session/new lists for a runtime: models and effort
/// levels, asked with the sign-in in place and the prepared payload.
/// Maintenance sync stores them with their age; the spawn catalog
/// serves them until the next probe.
/// Agent name, models, effort levels, levels per model, binary sha256,
/// current model.
pub(crate) type ProbedLists = (
    String,
    Vec<String>,
    Vec<String>,
    Vec<(String, Vec<String>)>,
    String,
    Option<String>,
);

pub(crate) fn session_probe_lists(
    state: &dyn StatePorts,
    id: &str,
) -> Result<ProbedLists, (String, String)> {
    checked_lists(state, id, None)
}

fn checked(state: &dyn StatePorts, id: &str) -> Option<Vec<SpawnCatalogEntry>> {
    // The agent's own name proves nothing (it is missing for Grok and
    // says "Copilot" for Copilot): the binary is known by hash and
    // signature above, the name is only recorded for display, and the
    // spawn catalog carries no name slot, so it ends here.
    let (_agent_name, models, efforts, per_model, _binary_hash, _current) =
        checked_lists(state, id, None).ok()?;
    let manifest = acp_manifest::manifest_for(id)?;
    // The live answer rules; the profile numbers are only used before
    // the first answer (or when the answer carries no levels, as
    // Grok's session/new carries no effort option).
    let default_efforts = if efforts.is_empty() {
        acp_manifest::offered_efforts(&manifest).to_vec()
    } else {
        efforts
    };
    Some(
        acp_manifest::discovered_models(&manifest, &models)
            .into_iter()
            .map(|model| {
                let efforts = per_model
                    .iter()
                    .find(|(name, _)| *name == model)
                    .map(|(_, levels)| levels.clone())
                    .unwrap_or_else(|| default_efforts.clone());
                SpawnCatalogEntry {
                    runtime: id.into(),
                    cli_id: Some(model.clone()),
                    model,
                    efforts,
                    tier: None,
                }
            })
            .collect(),
    )
}

fn checked_lists(
    state: &dyn StatePorts,
    id: &str,
    home_override: Option<&Path>,
) -> Result<ProbedLists, (String, String)> {
    use std::os::unix::fs::PermissionsExt;
    fn err(reason: &str, detail: impl Into<String>) -> (String, String) {
        (reason.to_owned(), detail.into())
    }
    let root = state
        .filesystem()
        .bound_data_root()
        .map_err(|e| err("data_root_unavailable", e.message))?;
    let root_str = root
        .to_str()
        .ok_or_else(|| err("data_root_invalid", "data dir path is not UTF-8"))?;
    let now = std::time::SystemTime::now();
    let identity = runtime_launch::signed_acp(state, root_str, id, now).ok_or_else(|| {
        err(
            "runtime_not_admitted",
            format!(
                "no verified signed identity for this runtime: {}",
                runtime_launch::unsigned_reason(state, root_str, id, now)
            ),
        )
    })?;
    let manifest = acp_manifest::manifest_for(id)
        .ok_or_else(|| err("manifest_missing", "no embedded ACP manifest for runtime"))?;
    let entries = wefton_plugins::registry::n01_registry_file::inventory(state.filesystem())
        .map_err(|e| err("registry_unavailable", e.message))?;
    let mut rows = entries.iter().filter(|r| r.id == id);
    let row = rows
        .next()
        .ok_or_else(|| err("runtime_not_registered", "runtime missing from registry"))?;
    if rows.next().is_some() {
        return Err(err(
            "runtime_duplicate_entry",
            "duplicate registry entries for runtime",
        ));
    }
    if row.digest != identity.binary_hash {
        return Err(err(
            "runtime_digest_mismatch",
            "registered binary digest does not match admitted identity",
        ));
    }
    if row.plugin_version != identity.runtime_version {
        return Err(err(
            "runtime_version_mismatch",
            "registered runtime version does not match admitted identity",
        ));
    }
    if !manifest.launch.pinned_files.is_empty() || !manifest.launch.secret_env.is_empty() {
        return Err(err(
            "runtime_probe_unsupported",
            "manifest requires pinned files or secret env",
        ));
    }
    let path_str = row
        .path
        .as_deref()
        .ok_or_else(|| err("runtime_binary_missing", "registry row has no binary path"))?;
    let path = Path::new(path_str);
    if !runtime_launch::executable(path) || path.canonicalize().ok().as_deref() != Some(path) {
        return Err(err(
            "runtime_binary_missing",
            "registered binary is missing, not executable, or not canonical",
        ));
    }
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(path, 512 * 1024 * 1024)
        .map_err(|e| err("runtime_binary_unreadable", format!("read binary: {e:?}")))?;
    if wefton_foundation::sha256_hex(&bytes) != identity.binary_hash {
        return Err(err(
            "runtime_digest_mismatch",
            "binary on disk does not match admitted sha256",
        ));
    }
    let scratch = tempfile::tempdir()
        .map_err(|e| err("probe_scratch_unavailable", format!("tempdir: {e}")))?;
    let snapshot = scratch.path().join("candidate");
    std::fs::write(&snapshot, bytes)
        .map_err(|e| err("probe_scratch_unavailable", format!("write snapshot: {e}")))?;
    std::fs::set_permissions(&snapshot, std::fs::Permissions::from_mode(0o500))
        .map_err(|e| err("probe_scratch_unavailable", format!("chmod snapshot: {e}")))?;
    // The probe runs under the same recorded wrapper as a session.
    let bwrap = super::n01_process::recorded_bubblewrap(&root)
        .unwrap_or_else(|_| std::path::PathBuf::from("/usr/bin/bwrap"));
    let isolation = BubblewrapRuntimeLaunch::new(bwrap.clone(), scratch.path().into());
    let install = wefton_host_state::run_locks::install_for_digest(&identity.binary_hash)
        .ok_or_else(|| {
            err(
                "runtime_digest_invalid",
                "the admitted digest names no install",
            )
        })?;
    // The probe's guard, before the preparation it needs: `ensure_prepared`
    // runs under the guard of this probe, like a turn's preparation runs
    // under the turn's.
    let _probe_guard =
        probe_guard(&root, id, &install).map_err(|e| err("install_busy", e.message))?;
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    // Grok and Copilot answer session/new only with their sign-in in
    // place, and they self-unpack hundreds of megabytes per question
    // without the prepared payload. The other runtimes keep the
    // legacy offline probe, unchanged.
    let (name, load, protocol, models, efforts, per_model, current) =
        if matches!(id, "xai.grok" | "github.copilot") {
            // The prepared payload: the probe asks with what the turn
            // will run, not with a fresh 300 MB unpack per question.
            let payload = match wefton_isolation_backends::runtime_prepared::ensure_prepared(
                &root,
                id,
                &identity.runtime_version,
                &identity.binary_hash,
                &snapshot,
                &bwrap,
            ) {
                Ok(wefton_isolation_backends::runtime_prepared::PrepareOutcome::Ready(
                    prepared,
                )) => Some(prepared),
                Ok(_) => None,
                Err(error) => {
                    super::early_exit_log::record(
                        &root,
                        id,
                        Some("initialize"),
                        None,
                        None,
                        Some(&error.detail),
                    );
                    return Err(err(error.reason, error.detail));
                }
            };
            let login = wefton_execution_ports::person_login::wefton_login_primary_file(id, &root)
                .filter(|path| path.is_file())
                .map(|file| {
                    let guest = match id {
                        "xai.grok" => ".grok/auth.json",
                        "github.copilot" => ".copilot/config.json",
                        _ => "auth.json",
                    };
                    (file, guest)
                });
            let _ = home_override;
            match reviewed_probe(
                &isolation,
                &root,
                &install,
                scratch.path(),
                &snapshot,
                &manifest,
                login
                    .as_ref()
                    .map(|(file, guest)| (file.as_path(), Path::new(*guest))),
                payload
                    .as_ref()
                    .map(|prepared| (prepared.source.as_path(), prepared.guest_suffix.as_path())),
                process,
            ) {
                Ok(answer) => {
                    super::early_exit_log::clear(&root, id);
                    answer
                }
                Err(error) => {
                    super::early_exit_log::record_error(&root, id, &error);
                    let reason = match error.details.get("reason") {
                        Some(wefton_foundation::core_error::JsonValue::String(reason)) => {
                            reason.clone()
                        }
                        _ => "acp_probe_failed".to_owned(),
                    };
                    if reason == "acp_effort_levels_unknown" {
                        wefton_foundation::eprintln_clean!(
                            "{}; the old list is kept / 保留舊清單",
                            error.message
                        );
                    }
                    return Err((reason, error.message));
                }
            }
        } else {
            probe(
                &isolation,
                &root,
                &install,
                scratch.path(),
                &snapshot,
                &manifest,
                &[],
                process,
            )
            .map_err(|error| {
                super::early_exit_log::record_error(&root, id, &error);
                let reason = match error.details.get("reason") {
                    Some(wefton_foundation::core_error::JsonValue::String(reason)) => {
                        reason.clone()
                    }
                    _ => "acp_probe_failed".to_owned(),
                };
                (reason, error.message)
            })?
        };
    if !probe_admission_ok(&manifest, load, protocol) {
        return Err(err(
            "acp_probe_incompatible",
            format!("protocol={protocol}, loadSession={load}"),
        ));
    }
    Ok((
        name,
        models,
        efforts,
        per_model,
        identity.binary_hash,
        current,
    ))
}

/// Whether a probed answer is admitted to the catalog. The agent name
/// is not a parameter on purpose: the binary is already known by hash
/// and signature when this runs, so the name (missing for Grok, saying
/// "Copilot" for Copilot) decides nothing. Only the protocol version
/// and the resume capability gate.
fn probe_admission_ok(manifest: &AcpManifest, load: bool, protocol: u32) -> bool {
    manifest.launch.acp_protocol_versions.contains(&protocol)
        && (!manifest.capabilities.resume || load)
}

/// One isolated session/new probe with the sign-in file and the
/// prepared payload in place. Returns the agent name, load support,
/// protocol version, models and effort levels.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reviewed_probe(
    isolation: &BubblewrapRuntimeLaunch,
    data_dir: &Path,
    install: &str,
    scratch: &Path,
    snapshot: &Path,
    manifest: &AcpManifest,
    login: Option<(&Path, &Path)>,
    payload: Option<(&Path, &Path)>,
    process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
) -> Result<wefton_transports::acp_driver::ProbeCatalog, WeftonError> {
    super::acp_plan::check_login(manifest)?;
    let _guard = probe_guard(data_dir, &manifest.id, install)?;
    let request = wefton_execution_ports::transport::RuntimeOpenRequest {
        retained_backend: None,
        prepared_windows_muse: None,
        scope: wefton_execution_ports::transport::LaunchScope {
            project_id: "acp-probe".to_owned(),
            agent_id: "acp-probe".to_owned(),
            session_id: "acp-probe".to_owned(),
            mode: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
        },
        runtime_id: manifest.id.clone(),
        account_login_ref: None,
        mode: "acp".to_owned(),
        plugin_version: String::new(),
        model: wefton_contracts::wire_model::WireModelId::resolve(
            &manifest.id,
            &[],
            manifest.models.ids.first().map(String::as_str),
        ),
        effort: (manifest.effort.apply.kind == "restart_arg")
            .then(|| acp_manifest::offered_efforts(manifest).first().cloned())
            .flatten(),
        write_access: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
        cwd: scratch.to_path_buf(),
        // Real first answers measured 2-10 s; without a prepared
        // payload this is a first start and gets the long bound.
        deadline: wefton_transports::acp_driver::catalog_probe_deadline(payload.is_none()),
        cancellation_ref: "acp-reviewed-probe".to_owned(),
        session_id: None,
        compact: false,
    };
    // The probe's own throwaway home gets a copy of the sign-in file,
    // the way a session does; nothing comes back.
    let unavailable = |reason: &str| WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: "the probe home cannot be prepared / 無法準備探測用的家目錄".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]
        .into_iter()
        .collect(),
    };
    // All built-in vendors seed from `<data_dir>/logins/<vendor>/`
    // through the one `login_holder` implementation. Keep exclusive-loan
    // probe dirs under `<data_dir>/tmp/acp-probe-*` so a failed write-back
    // preserves the seat file instead of deleting it with `scratch`.
    let has_own_login =
        wefton_execution_ports::person_login::wefton_login_primary_file(&manifest.id, data_dir)
            .is_some_and(|path| path.is_file());
    let use_seed = (login.is_some() || has_own_login)
        && wefton_isolation_backends::login_holder::uses_seat_copies(&manifest.id);
    let durable_probe_dir = if use_seed {
        Some(acp_probe_seat_dir(data_dir).ok_or_else(|| WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "no durable probe folder is free (all probe slots are in use); probe did not run / 沒有可用的持久探測資料夾（探測槽位皆在使用中）；未執行探測".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("acp_probe_slots_full".into()),
            )]
            .into_iter()
            .collect(),
        })?)
    } else {
        None
    };
    let home = if let Some(dir) = &durable_probe_dir {
        dir.clone()
    } else {
        let dir = scratch.join("probe-home");
        // One level only: the probe's scratch folder exists.
        std::fs::create_dir(&dir).map_err(|_| unavailable("acp_probe_home"))?;
        dir
    };
    let seeded = if let Some(dir) = &durable_probe_dir {
        match wefton_isolation_backends::login_holder::seed_file_as(
            dir,
            Path::new(""),
            data_dir,
            &manifest.id,
            "model-discovery",
        ) {
            Ok(seeded) => Some(seeded),
            Err(reason) => {
                let _ = std::fs::remove_dir_all(dir);
                return Err(unavailable(&reason));
            }
        }
    } else {
        None
    };
    // The inherited descriptor stays open across the transport's
    // spawn: the scoped start, which holds it and the lent filter,
    // outlives this call, and the close runs on drop.
    let mut guard = None;
    let probed = wefton_transports::acp_driver::open_catalog_probe(
        process,
        &request,
        manifest,
        |env, args| {
            let sealed =
                isolation.reviewed_probe_command(snapshot, env, args, &home, payload, &_guard)?;
            let scoped = sealed.as_scoped_command();
            let parts = (
                scoped.get_program().to_string_lossy().into_owned(),
                wefton_process::bounded::command_args(scoped),
                wefton_process::bounded::command_env(scoped),
                sealed.catalog_controls(),
            );
            guard = Some(sealed);
            Ok(parts)
        },
    );
    drop(guard);
    // An uncollected probe keeps its seat folder: the seat file and
    // the host-side record stay for the next seed's crash recovery.
    let keep_dir = if let Some(Some(seeded)) = seeded {
        match seeded.collect() {
            Ok(
                wefton_isolation_backends::login_holder::TakeBack::Unchanged
                | wefton_isolation_backends::login_holder::TakeBack::Taken,
            ) => false,
            Ok(
                wefton_isolation_backends::login_holder::TakeBack::KeptBeside { .. }
                | wefton_isolation_backends::login_holder::TakeBack::Uncollected,
            )
            | Err(_) => true,
        }
    } else {
        false
    };
    if !keep_dir && let Some(dir) = durable_probe_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    probed
}

fn acp_probe_seat_dir(data_dir: &Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = data_dir.join("tmp");
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir).ok()?;
    pin.create_below(&tmp).ok()?;
    let (protected, any_unreadable) =
        wefton_isolation_backends::login_holder::pending_seat_roots(data_dir);
    if !any_unreadable && let Ok(read) = std::fs::read_dir(&tmp) {
        for entry in read.take(64).flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("acp-probe-") {
                continue;
            }
            let path = entry.path();
            if protected.iter().any(|p| p == &path) {
                continue;
            }
            let old = path
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|mtime| {
                    std::time::SystemTime::now()
                        .duration_since(mtime)
                        .is_ok_and(|age| age > std::time::Duration::from_secs(24 * 3600))
                });
            if old {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    for slot in 0..64u32 {
        let dir = tmp.join(format!("acp-probe-{}-{slot}", std::process::id()));
        if std::fs::create_dir(&dir).is_ok() {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            return Some(dir);
        }
    }
    None
}

/// Ask a probe whose answer belongs to one sign-in: the stamp is
/// taken before the probe and compared after it. A change in between
/// means the list may belong to the wrong account, so it is thrown
/// away and asked again, once. A second change means the account is
/// being switched under us, and no list beats a wrong one. A probe
/// failure is not a change: it answers None at once, and the sync
/// falls through to manifest discovery.
fn ask_with_stable_sign_in(
    sign_in_of: &dyn Fn() -> Option<String>,
    ask: &mut dyn FnMut() -> Option<ProbedLists>,
) -> Option<(ProbedLists, Option<String>)> {
    for _ in 0..2 {
        let before = sign_in_of();
        let probed = ask()?;
        if sign_in_of() == before {
            return Some((probed, before));
        }
    }
    None
}

/// Maintenance sync's session/new probe: Grok and Copilot lists for
/// the model catalog, stored with their age by the sync. Every other
/// runtime answers None and keeps its existing discovery path.
#[derive(Clone)]
pub(crate) struct SessionListProbe {
    state: Arc<dyn StatePorts>,
}

impl SessionListProbe {
    pub(crate) fn new(state: Arc<dyn StatePorts>) -> Self {
        Self { state }
    }
}

impl wefton_models::models_sync_exec::AcpSessionProbe for SessionListProbe {
    fn probe(&self, runtime_id: &str) -> wefton_models::models_sync_exec::AcpProbeResult {
        use wefton_models::models_sync_exec::AcpProbeResult;
        if !acp_manifest::session_probed_runtime(runtime_id) {
            return AcpProbeResult::NotHandled;
        }
        let Some(manifest) = acp_manifest::manifest_for(runtime_id) else {
            return AcpProbeResult::Failed {
                reason: "manifest_missing".into(),
                detail: format!("no embedded ACP manifest for {runtime_id}"),
            };
        };
        // The rows belong to the copy of the sign-in that answered:
        // the stamp is taken before the probe and compared after it,
        // so a list read under one account is never stamped another's.
        let sign_in_of = || {
            probe_login_file(runtime_id, None)
                .and_then(|(file, _)| wefton_foundation::signin_home::file_id(&file))
        };
        let mut failed = None;
        let asked = ask_with_stable_sign_in(&sign_in_of, &mut || {
            session_probe_lists(self.state.as_ref(), runtime_id)
                .map_err(|why| failed = Some(why))
                .ok()
        });
        let Some(((agent_name, models, efforts, per_model, binary_hash, current), sign_in)) = asked
        else {
            let (reason, detail) = failed.unwrap_or_else(|| {
                (
                    "sign_in_changed".into(),
                    format!("the sign-in of {runtime_id} changed while its models were asked for"),
                )
            });
            return AcpProbeResult::Failed { reason, detail };
        };
        match session_entries(
            runtime_id,
            &manifest,
            &agent_name,
            &models,
            &efforts,
            &per_model,
            &binary_hash,
            sign_in,
            current.as_deref(),
        ) {
            Some(mut rows) => {
                for entry in &mut rows {
                    if let Some((_, levels)) =
                        per_model.iter().find(|(model, _)| *model == entry.cli_id)
                    {
                        entry.efforts.clone_from(levels);
                    }
                }
                AcpProbeResult::Probed(rows)
            }
            None => AcpProbeResult::Failed {
                reason: "empty_model_list".into(),
                detail: format!("{runtime_id} session/new returned no models"),
            },
        }
    }

    fn current_binary_hash(&self, runtime_id: &str) -> Option<String> {
        if !acp_manifest::session_probed_runtime(runtime_id) {
            return None;
        }
        let root = self.state.filesystem().bound_data_root().ok()?;
        runtime_launch::signed_acp(
            self.state.as_ref(),
            root.to_str()?,
            runtime_id,
            std::time::SystemTime::now(),
        )
        .map(|identity| identity.binary_hash)
    }

    fn current_sign_in(&self, runtime_id: &str) -> Option<String> {
        if !matches!(runtime_id, "xai.grok" | "github.copilot") {
            return None;
        }
        wefton_foundation::signin_home::login_file_for_runtime(runtime_id)
            .and_then(|file| wefton_foundation::signin_home::file_id(&file))
    }
}

/// Catalog rows for one probed runtime: the live models with the live
/// effort levels (or the profile's while the answer carries none),
/// each carrying the agent's self-reported name as a raw observation
/// for display, compared with nothing. Each row also carries where
/// its levels were told: its own per-model answer, the shared answer
/// told for the session's current model, or a copied list told for no
/// row but the current one.
#[allow(clippy::too_many_arguments)]
fn session_entries(
    runtime_id: &str,
    manifest: &AcpManifest,
    agent_name: &str,
    models: &[String],
    efforts: &[String],
    per_model: &[(String, Vec<String>)],
    binary_hash: &str,
    sign_in: Option<String>,
    current: Option<&str>,
) -> Option<Vec<wefton_models::models_catalog::DiscoveredEntry>> {
    use wefton_models::models_catalog::{
        LEVELS_SESSION_CURRENT, LEVELS_SESSION_MODEL_SETTING, LEVELS_SESSION_NOT_TOLD,
        LEVELS_SHIPPED_DEFAULT,
    };
    // The session told no levels: fall back to our own shipped
    // default, but never mark it as told by the session.
    let shipped_default = efforts.is_empty();
    let efforts = if shipped_default {
        acp_manifest::offered_efforts(manifest).to_vec()
    } else {
        efforts.to_vec()
    };
    let rows = acp_manifest::discovered_models(manifest, models);
    if rows.is_empty() {
        return None;
    }
    let cli = runtime_id
        .rsplit('.')
        .next()
        .unwrap_or(runtime_id)
        .to_owned();
    Some(
        rows.into_iter()
            .map(|model| {
                // Where the level is a model setting, each model has
                // its own list; otherwise the one list was told for
                // the current model only.
                let (efforts, levels_source) = match per_model
                    .iter()
                    .find(|(name, _)| *name == model)
                {
                    Some((_, levels)) => (levels.clone(), LEVELS_SESSION_MODEL_SETTING.to_owned()),
                    None if current.is_some_and(|told| told == model) => {
                        if shipped_default {
                            (efforts.clone(), LEVELS_SHIPPED_DEFAULT.to_owned())
                        } else {
                            (efforts.clone(), LEVELS_SESSION_CURRENT.to_owned())
                        }
                    }
                    None => (efforts.clone(), LEVELS_SESSION_NOT_TOLD.to_owned()),
                };
                wefton_models::models_catalog::DiscoveredEntry {
                    cli: cli.clone(),
                    model: model.clone(),
                    efforts,
                    cli_id: model,
                    free: None,
                    raw_observations: vec![("agent".to_owned(), None, agent_name.to_owned())],
                    probed_binary_hash: Some(binary_hash.to_owned()),
                    probed_sign_in: sign_in.clone(),
                    levels_source: Some(levels_source),
                }
            })
            .collect(),
    )
}

/// The host sign-in file for a reviewed probe, by name, with its
/// guest path below the session home. Presence only; contents are
/// never read. `home_override` replaces the whole environment
/// resolution in tests; production passes None.
pub(crate) fn probe_login_file(
    runtime: &str,
    home_override: Option<&Path>,
) -> Option<(std::path::PathBuf, &'static str)> {
    let guest = match runtime {
        "xai.grok" => ".grok/auth.json",
        "github.copilot" => ".copilot/config.json",
        _ => return None,
    };
    // One function for the host path, shared with the readers that
    // bind a stored row to its sign-in; only the guest path stays here.
    let file = match home_override {
        Some(home) => wefton_foundation::signin_home::login_file_below_home(runtime, home),
        None => wefton_foundation::signin_home::login_file_for_runtime(runtime),
    }?;
    Some((file, guest))
}

#[cfg(test)]
mod acp_discovery_tests {
    use super::*;

    #[test]
    fn login_files_resolve_from_a_home() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".copilot");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), "{\"token\":\"t\"}").unwrap();
        let (file, guest) = probe_login_file("github.copilot", Some(home.path())).unwrap();
        assert_eq!(file, dir.join("config.json"));
        assert_eq!(guest, ".copilot/config.json");
        let id =
            wefton_foundation::signin_home::login_file_below_home("github.copilot", home.path())
                .and_then(|file| wefton_foundation::signin_home::file_id(&file))
                .unwrap();
        assert_eq!(id.len(), 64);
        assert_eq!(probe_login_file("pi.pi", Some(home.path())), None);
    }

    #[test]
    fn probe_admission_ignores_the_agent_name() {
        // The binary is known by hash and signature before the
        // probe; the name ("Copilot", missing, anything) decides
        // nothing. Only the protocol version and the resume capability
        // gate.
        let manifest = acp_manifest::manifest_for("github.copilot").unwrap();
        assert!(!manifest.agent_names.contains(&"Copilot".to_owned()));
        assert!(!manifest.agent_names.contains(&String::new()));
        assert!(probe_admission_ok(&manifest, true, 1));
        assert!(!probe_admission_ok(&manifest, false, 1));
        assert!(!probe_admission_ok(&manifest, true, 99));
        let manifest = acp_manifest::manifest_for("xai.grok").unwrap();
        assert!(probe_admission_ok(&manifest, true, 1));
        assert!(!probe_admission_ok(&manifest, false, 1));
    }

    #[test]
    fn session_entries_record_the_agent_name_for_display() {
        let manifest = acp_manifest::manifest_for("github.copilot").unwrap();
        let entries = session_entries(
            "github.copilot",
            &manifest,
            "Copilot",
            &["claude-sonnet-5.5".to_owned(), "auto".to_owned()],
            &["low".to_owned(), "high".to_owned()],
            &[],
            "hash-1",
            Some("login-a".to_owned()),
            Some("claude-sonnet-5.5"),
        )
        .unwrap();
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            assert_eq!(
                entry.raw_observations,
                vec![("agent".to_owned(), None, "Copilot".to_owned())]
            );
            assert_eq!(entry.efforts, ["low", "high"]);
        }
        // No live levels: the profile's names count.
        let entries = session_entries(
            "xai.grok",
            &acp_manifest::manifest_for("xai.grok").unwrap(),
            "",
            &["grok-4.7".to_owned()],
            &[],
            &[],
            "hash-1",
            None,
            Some("grok-4.7"),
        )
        .unwrap();
        assert_eq!(
            entries[0].efforts,
            acp_manifest::offered_efforts(&acp_manifest::manifest_for("xai.grok").unwrap())
        );
        assert_eq!(
            entries[0].raw_observations,
            vec![("agent".to_owned(), None, String::new())]
        );
        // Our own default is never attributed to the session.
        assert_eq!(
            entries[0].levels_source.as_deref(),
            Some(wefton_models::models_catalog::LEVELS_SHIPPED_DEFAULT)
        );
    }

    #[test]
    fn session_entries_mark_where_each_rows_levels_were_told() {
        use wefton_models::models_catalog::{
            LEVELS_SESSION_CURRENT, LEVELS_SESSION_MODEL_SETTING, LEVELS_SESSION_NOT_TOLD,
        };
        // The shared list was told for the current model only: its row
        // is known, the other row is a copy told for no row but it.
        let manifest = acp_manifest::manifest_for("github.copilot").unwrap();
        let entries = session_entries(
            "github.copilot",
            &manifest,
            "Copilot",
            &["claude-sonnet-5.5".to_owned(), "auto".to_owned()],
            &["low".to_owned(), "high".to_owned()],
            &[],
            "hash-1",
            None,
            Some("claude-sonnet-5.5"),
        )
        .unwrap();
        assert_eq!(
            entries[0].levels_source.as_deref(),
            Some(LEVELS_SESSION_CURRENT)
        );
        assert_eq!(
            entries[1].levels_source.as_deref(),
            Some(LEVELS_SESSION_NOT_TOLD)
        );
        // Where the level is a model setting, each model has its own list.
        let manifest = acp_manifest::manifest_for("xai.grok").unwrap();
        let entries = session_entries(
            "xai.grok",
            &manifest,
            "",
            &["grok-4.7".to_owned(), "grok-4.6".to_owned()],
            &["medium".to_owned()],
            &[("grok-4.7".to_owned(), vec!["low".to_owned()])],
            "hash-1",
            None,
            Some("grok-4.7"),
        )
        .unwrap();
        assert_eq!(entries[0].efforts, ["low"]);
        assert_eq!(
            entries[0].levels_source.as_deref(),
            Some(LEVELS_SESSION_MODEL_SETTING)
        );
        assert_eq!(entries[1].efforts, ["medium"]);
        assert_eq!(
            entries[1].levels_source.as_deref(),
            Some(LEVELS_SESSION_NOT_TOLD)
        );
    }

    #[test]
    fn probe_login_file_resolves_by_name_from_a_home() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            probe_login_file("xai.grok", Some(home.path())),
            None,
            "no file, no login"
        );
        assert_eq!(probe_login_file("pi.pi", Some(home.path())), None);
        std::fs::create_dir_all(home.path().join(".grok")).unwrap();
        std::fs::write(home.path().join(".grok/auth.json"), "{}").unwrap();
        assert_eq!(
            probe_login_file("xai.grok", Some(home.path())),
            Some((home.path().join(".grok/auth.json"), ".grok/auth.json"))
        );
        std::fs::create_dir_all(home.path().join(".copilot")).unwrap();
        std::fs::write(home.path().join(".copilot/config.json"), "{}").unwrap();
        assert_eq!(
            probe_login_file("github.copilot", Some(home.path())),
            Some((
                home.path().join(".copilot/config.json"),
                ".copilot/config.json"
            ))
        );
    }

    /// A stand-in that answers with the RECORDED bytes of the real
    /// Copilot (fixtures, pinned by the test below): the raw
    /// initialize answer with agentInfo "Copilot", the rebuilt
    /// session/new list (18 models with `auto` twice, 5-level
    /// reasoning_effort), and the raw -32000 refusal without the
    /// sign-in. Only the request id is substituted. Success itself
    /// proves the sign-in and payload binds: the list is served only
    /// when both are in place, a -32001 marker (never sent by the real
    /// program) when the payload alone is missing.
    const PROBE_STAND_IN: &str = r#"#!/usr/bin/env python3
import ctypes, sys
libc = ctypes.CDLL(None, use_errno=True)
def refused(number, *args):
    ctypes.set_errno(0)
    return libc.syscall(number, *args) < 0 and ctypes.get_errno() == 1
# add_key, request_key and keyctl on x86_64: EPERM inside every sandbox.
if not (refused(250, 0, -3, 0) and refused(248, b"user", 0, 0, 0, -3)
        and refused(249, b"user", b"wefton-probe-absent", 0, 0)):
    sys.exit(3)
import json, os, sys

# Recorded bytes of the real copilot (round-3 fixtures): initialize is
# raw, session/new success is rebuilt from the signed-in facts (no raw
# bytes exist without a login), the refusal is raw. Only the request id
# is substituted (the {"jsonrpc":"2.0","id":N prefix); everything else
# goes out byte for byte. A Rust test below pins these templates to the
# fixture files.
INIT = b'{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"auth":{"logout":{}},"loadSession":true,"mcpCapabilities":{"http":true,"sse":true},"promptCapabilities":{"image":true,"audio":false,"embeddedContext":true},"sessionCapabilities":{"close":{},"list":{}}},"agentInfo":{"name":"Copilot","title":"Copilot","version":"1.0.127"},"authMethods":[{"id":"copilot-login","name":"Log in with Copilot CLI","description":"Run `copilot login` in the terminal","_meta":{"terminal-auth":{"command":"/opt/tool","args":["login"],"label":"Copilot Login"}}}],"_meta":{"steering":{"supported":true},"github.com/copilot":{"approveReadOnlyShellCommands":false}}}}'
NEW = b'{"jsonrpc":"2.0","id":2,"result":{"sessionId":"rec-session-copilot-1","models":{"availableModels":[{"modelId":"auto"},{"modelId":"auto"},{"modelId":"claude-sonnet-5.5"},{"modelId":"claude-sonnet-5"},{"modelId":"claude-haiku-5.5"},{"modelId":"claude-haiku-4.5"},{"modelId":"gpt-6.1-terra"},{"modelId":"gpt-6-luna"},{"modelId":"gpt-5.6-luna"},{"modelId":"gpt-5.3-codex"},{"modelId":"mai-code-2"},{"modelId":"mai-code-2-flash"},{"modelId":"gemini-4-hydrogen"},{"modelId":"grok-4.7"},{"modelId":"claude-sonnet-5.6"},{"modelId":"gemini-helium"},{"modelId":"kimi-k3.1-pro"},{"modelId":"mai-code-2.1"}],"currentModelId":"claude-sonnet-5.5"},"modes":["https://agentclientprotocol.com/protocol/session-modes#agent","https://agentclientprotocol.com/protocol/session-modes#plan","https://agentclientprotocol.com/protocol/session-modes#autopilot"],"configOptions":[{"id":"mode","currentValue":"https://agentclientprotocol.com/protocol/session-modes#agent","options":[{"value":"https://agentclientprotocol.com/protocol/session-modes#agent"},{"value":"https://agentclientprotocol.com/protocol/session-modes#plan"},{"value":"https://agentclientprotocol.com/protocol/session-modes#autopilot"}]},{"id":"model","currentValue":"claude-sonnet-5.5","values":[{"value":"auto"},{"value":"auto"},{"value":"claude-sonnet-5.5"},{"value":"claude-sonnet-5"},{"value":"claude-haiku-5.5"},{"value":"claude-haiku-4.5"},{"value":"gpt-6.1-terra"},{"value":"gpt-6-luna"},{"value":"gpt-5.6-luna"},{"value":"gpt-5.3-codex"},{"value":"mai-code-2"},{"value":"mai-code-2-flash"},{"value":"gemini-4-hydrogen"},{"value":"grok-4.7"},{"value":"claude-sonnet-5.6"},{"value":"gemini-helium"},{"value":"kimi-k3.1-pro"},{"value":"mai-code-2.1"}]},{"id":"reasoning_effort","currentValue":"medium","enum":["minimal","low","medium","high","xhigh"]},{"id":"allow_all","currentValue":"off"}]}}'
REFUSED = b'{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'

def send(template, rid):
    # substitute the recorded id (digits up to the next byte)
    pre, post = template.split(b'"id":', 1)
    digits = b''
    rest = post
    while rest[:1].isdigit():
        digits += rest[:1]
        rest = rest[1:]
    sys.stdout.buffer.write(pre + b'"id":' + str(rid).encode() + rest + b'\n')
    sys.stdout.buffer.flush()

def main():
    data = sys.stdin.buffer
    while True:
        line = data.readline()
        if not line:
            return
        try:
            msg = json.loads(line.decode())
        except Exception:
            continue
        method = msg.get("method", "")
        rid = msg.get("id", 1)
        if method == "initialize":
            send(INIT, rid)
        elif method == "session/new":
            home = os.environ.get("HOME", "")
            login = os.path.exists(os.path.join(home, ".copilot", "config.json"))
            payload = os.path.exists(os.path.join(home, ".cache", "copilot", "pkg", "blob.bin"))
            if not login:
                send(REFUSED, rid)
            elif not payload:
                # Test-only bind check: the real program never sends this.
                err = {"jsonrpc": "2.0", "id": rid, "error": {"code": -32001, "message": "probe needs the payload"}}
                sys.stdout.write(json.dumps(err) + "\n")
                sys.stdout.flush()
            else:
                send(NEW, rid)
        else:
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {}}) + "\n")
            sys.stdout.flush()

main()
"#;

    #[test]
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    fn real_iso_reviewed_probe_asks_with_sign_in_and_payload() {
        use std::os::unix::fs::PermissionsExt;
        // No scoping here: this unit binary owns no re-entry dispatch,
        // so it pins the pre-scoping guest behavior (the border test
        // pins the scoped shape with the real helper). SAFETY: nextest
        // isolates tests in separate processes.
        unsafe {
            std::env::set_var("WEFTON_TEST_FORCE_NO_LANDLOCK", "1");
        }
        // The forced-off seam only exists in a test seam build: without
        // it, on a scoping kernel (as in plain `cargo test --workspace`),
        // the probe would wrap its guest with this test binary as the
        // helper, which answers no re-entry flag. The pinned shape does
        // not apply then, so the test skips instead of failing.
        if wefton_isolation_backends::desktop_launch::landlock_scoping_available() {
            eprintln!(
                "SKIP: landlock scoping is on and the forced-off seam is not in this build; \
                 the scoped shape is pinned by the isolation-backends border tests"
            );
            unsafe {
                std::env::remove_var("WEFTON_TEST_FORCE_NO_LANDLOCK");
            }
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let stand_in = scratch.path().join("stand-in");
        std::fs::write(&stand_in, PROBE_STAND_IN).unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        let logins = scratch.path().join("logins");
        let copilot = logins.join("github.copilot");
        std::fs::create_dir_all(&copilot).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&copilot, std::fs::Permissions::from_mode(0o700)).unwrap();
        let holder = copilot.join("config.json");
        std::fs::write(&holder, "{}").unwrap();
        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o600)).unwrap();
        let store = scratch.path().join("store");
        std::fs::create_dir_all(store.join("payload")).unwrap();
        std::fs::write(store.join("payload/blob.bin"), "payload").unwrap();
        let manifest = acp_manifest::manifest_for("github.copilot").unwrap();
        let isolation =
            BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), scratch.path().into());
        let install = format!("host-{}", "c".repeat(64));
        let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        ));
        let (name, load, protocol, models, efforts, _, current) = reviewed_probe(
            &isolation,
            scratch.path(),
            &install,
            scratch.path(),
            &stand_in,
            &manifest,
            Some((holder.as_path(), Path::new(".copilot/config.json"))),
            Some((
                store.join("payload").as_path(),
                Path::new(".cache/copilot/pkg"),
            )),
            process.clone(),
        )
        .expect("probe with sign-in and payload answers");
        // Recorded bytes, parsed by the one list parser: agentInfo
        // "Copilot" is display only, the current model first, `auto`
        // de-duplicated, the 5 recorded effort levels.
        assert_eq!(name, "Copilot");
        assert!(load);
        assert_eq!(protocol, 1);
        assert_eq!(models.len(), 17, "{models:?}");
        assert_eq!(models[0], "claude-sonnet-5.5");
        assert_eq!(models.iter().filter(|m| m.as_str() == "auto").count(), 1);
        assert!(models.contains(&"kimi-k3.1-pro".to_owned()), "{models:?}");
        assert_eq!(efforts, ["minimal", "low", "medium", "high", "xhigh"]);
        // The effort levels were told for the current model: only its
        // row may show them.
        assert_eq!(current.as_deref(), Some("claude-sonnet-5.5"));
        // Without the sign-in the question fails, as against the real
        // program: no silent unsigned list.
        let unsigned_data = tempfile::tempdir().unwrap();
        assert!(
            reviewed_probe(
                &isolation,
                unsigned_data.path(),
                &install,
                scratch.path(),
                &stand_in,
                &manifest,
                None,
                None,
                process.clone(),
            )
            .is_err()
        );
        // With the sign-in but without the payload the probe also
        // fails: it asks with what the turn will run.
        assert!(
            reviewed_probe(
                &isolation,
                scratch.path(),
                &install,
                scratch.path(),
                &stand_in,
                &manifest,
                Some((holder.as_path(), Path::new(".copilot/config.json"))),
                None,
                process,
            )
            .is_err()
        );
        unsafe {
            std::env::remove_var("WEFTON_TEST_FORCE_NO_LANDLOCK");
        }
    }

    #[test]
    fn sign_in_change_between_probe_and_stamp_throws_the_list_away() {
        use std::cell::Cell;
        let lists = |tag: &str| {
            (
                tag.to_owned(),
                vec!["m".to_owned()],
                vec!["high".to_owned()],
                Vec::new(),
                "binary".to_owned(),
                None,
            )
        };
        // Stable: asked once, stamped with the sign-in that answered.
        let mut asks = 0;
        let (probed, stamp) = ask_with_stable_sign_in(&|| Some("login-a".to_owned()), &mut || {
            asks += 1;
            Some(lists("first"))
        })
        .unwrap();
        assert_eq!(asks, 1);
        assert_eq!(probed.0, "first");
        assert_eq!(stamp.as_deref(), Some("login-a"));
        // Changed in between: the first list is thrown away and asked
        // again; the stamp belongs to the copy that answered second.
        let reads = Cell::new(0);
        let mut asks = 0;
        let (probed, stamp) = ask_with_stable_sign_in(
            &|| {
                reads.set(reads.get() + 1);
                Some(
                    if reads.get() == 1 {
                        "login-a"
                    } else {
                        "login-b"
                    }
                    .to_owned(),
                )
            },
            &mut || {
                asks += 1;
                Some(lists(if asks == 1 { "first" } else { "second" }))
            },
        )
        .unwrap();
        assert_eq!(asks, 2);
        assert_eq!(probed.0, "second");
        assert_eq!(stamp.as_deref(), Some("login-b"));
        // Changed twice: the account is being switched under us, and
        // no list beats a wrong one.
        let reads = Cell::new(0);
        let mut asks = 0;
        assert_eq!(
            ask_with_stable_sign_in(
                &|| {
                    reads.set(reads.get() + 1);
                    Some(format!("login-{}", reads.get()))
                },
                &mut || {
                    asks += 1;
                    Some(lists("x"))
                },
            ),
            None
        );
        assert_eq!(asks, 2);
        // A probe failure is not a change: no retry, None at once.
        let mut asks = 0;
        assert_eq!(
            ask_with_stable_sign_in(&|| Some("login-a".to_owned()), &mut || {
                asks += 1;
                None
            }),
            None
        );
        assert_eq!(asks, 1);
    }

    #[test]
    fn probe_stand_in_templates_match_the_recorded_fixtures() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../transports/tests/it/fixtures/realacp"
        );
        for (var, file) in [
            ("INIT", "copilot-initialize.json"),
            ("NEW", "copilot-session-new.json"),
            ("REFUSED", "copilot-session-new-refused.json"),
        ] {
            let path = format!("{dir}/{file}");
            let recorded = std::fs::read_to_string(&path)
                .unwrap_or_else(|_| panic!("fixture readable: {path}"));
            let template = format!("{var} = b'{}'", recorded.trim());
            assert!(
                PROBE_STAND_IN.contains(&template),
                "{var} serves {file} byte for byte"
            );
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn r4_step3_acp_probe_refuses_without_running_when_all_slots_full() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let data_dir = data.path();
        let logins = data_dir.join("logins");
        let copilot = logins.join("github.copilot");
        std::fs::create_dir_all(&copilot).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&copilot, std::fs::Permissions::from_mode(0o700)).unwrap();
        let holder = copilot.join("config.json");
        std::fs::write(&holder, br#"{"token":"rt-1"}"#).unwrap();
        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o600)).unwrap();
        let tmp = data_dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pid = std::process::id();
        for slot in 0..64u32 {
            let slot_dir = tmp.join(format!("acp-probe-{pid}-{slot}"));
            std::fs::create_dir(&slot_dir).unwrap();
            std::fs::set_permissions(&slot_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let marker = scratch.path().join("ran.marker");
        let stand_in = scratch.path().join("stand-in");
        std::fs::write(
            &stand_in,
            format!("#!/bin/sh\necho ran > {}\nexit 1\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        let manifest = acp_manifest::manifest_for("github.copilot").unwrap();
        let isolation =
            BubblewrapRuntimeLaunch::new("/usr/bin/bwrap".into(), scratch.path().into());
        let install = format!("host-{}", "d".repeat(64));
        let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
            false,
        ));
        let err = reviewed_probe(
            &isolation,
            data_dir,
            &install,
            scratch.path(),
            &stand_in,
            &manifest,
            Some((holder.as_path(), Path::new(".copilot/config.json"))),
            None,
            process,
        )
        .unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "acp_probe_slots_full".into()
            )),
            "expected acp_probe_slots_full, got {err:?}"
        );
        assert!(
            err.message.contains("no durable probe folder"),
            "unexpected message: {}",
            err.message
        );
        assert!(!marker.exists(), "stand-in must never execute");
        assert!(
            !scratch.path().join("probe-home").exists(),
            "must never fall back to scratch probe-home"
        );
        assert!(
            !copilot.join("config.json.wefton-pending").exists(),
            "must never create pending loan when slots are full"
        );
    }
}
