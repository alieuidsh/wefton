use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use wefton_contracts::{
    platform_policy_records::{LeaseResult, LeaseStatus, NetworkMode, PolicyDecisionStatus},
    platform_records::BackendSpawnRequest,
    retained_launch::RetainedLaunchOwner,
};
#[cfg(target_os = "linux")]
use wefton_execution_ports::{
    isolation_backend::{RetainedBackend, RetainedBackendFactory},
    linux_launch_inputs::{
        LinuxAdmission, LinuxAdmissionBinding, LinuxControlAdmissions, LinuxLaunchInputs,
        LinuxNativeControl, LinuxNetworkControl, LinuxResourceControl,
    },
    process::ProcessPort,
};
#[cfg(target_os = "linux")]
use wefton_feature_ports::{compose::ServiceHandles, isolation::IsolationService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[cfg(target_os = "linux")]
use wefton_isolation_backends::linux_bubblewrap::{
    HostMask, HostMaskPlanner, RunUseLeaseRelease, with_launch_inputs,
};
#[cfg(target_os = "linux")]
use wefton_isolation_backends::runtime_executable::RuntimeExecutableRow;
#[cfg(target_os = "linux")]
use wefton_state_ports::store::StatePorts;
#[cfg(target_os = "linux")]
use wefton_transports::session_rpc::ReviewedCodexIdentity;

use super::native_runtime_router::refused;
#[cfg(target_os = "linux")]
use super::retained_plan::{ARGV_REF, PROFILE_REF};
#[cfg(all(test, target_os = "linux"))]
use super::runtime_factories::runtime_model_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackendKind {
    Bubblewrap,

    WindowsMxc,
}

pub(crate) fn select_backend(platform: &str, data_dir: &Path) -> Result<BackendKind, WeftonError> {
    let _ = data_dir;
    if matches!(platform, "win32" | "windows") {
        if cfg!(target_os = "windows") {
            return Ok(BackendKind::WindowsMxc);
        }
        return Err(unsupported_runtime(platform));
    }
    if platform != "linux" || !cfg!(target_os = "linux") {
        return Err(unsupported_runtime(platform));
    }
    Ok(BackendKind::Bubblewrap)
}

pub(crate) fn unsupported_runtime(platform: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "container runtime unsupported: this release supports bubblewrap on Linux and the Windows process container on Windows".into(),
        details: [
            (
                "reason".into(),
                JsonValue::String("runtime_unsupported".into()),
            ),
            (
                "platform".into(),
                JsonValue::String(platform.into()),
            ),
            (
                "supported_backends".into(),
                JsonValue::Array(
                    ["bubblewrap", "process-container"]
                        .into_iter()
                        .map(|name| JsonValue::String(name.into()))
                        .collect(),
                ),
            ),
        ]
        .into_iter()
        .collect(),
    }
}

#[path = "bubblewrap_config.rs"]
mod bubblewrap_config;
#[cfg(target_os = "linux")]
pub(crate) use bubblewrap_config::recorded_bubblewrap;
pub(crate) use bubblewrap_config::recorded_bubblewrap_at;

#[cfg(target_os = "linux")]
pub(super) fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "retained bubblewrap inputs unavailable".into(),
        details: Default::default(),
    }
}

#[cfg(target_os = "linux")]
fn bubblewrap_engine(path: &Path) -> Result<PathBuf, WeftonError> {
    let refusal = |why: &str| WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "retained bubblewrap bind executable {}: {why}",
            path.display()
        ),
        details: [(
            "reason".into(),
            JsonValue::String("retained_bind_executable".into()),
        )]
        .into(),
    };
    if !path.is_absolute() {
        return Err(refusal("absolute path required"));
    }
    let canonical = path
        .canonicalize()
        .map_err(|error| refusal(&error.to_string()))?;
    if canonical != path {
        return Err(refusal("recorded executable path is not canonical"));
    }
    let info = canonical
        .metadata()
        .map_err(|error| refusal(&error.to_string()))?;
    if !info.is_file() {
        return Err(refusal("not a regular file"));
    }
    Ok(canonical)
}

#[cfg(target_os = "linux")]
fn granted(r: &BackendSpawnRequest) -> LeaseResult {
    LeaseResult {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: r.scope.clone(),
        reason_code: r.reason_code.clone(),
        status: LeaseStatus::Granted,
        lease: Some(r.lease.clone()),
        owner_ref: None,
        operation_ref: None,
    }
}

#[cfg(target_os = "linux")]
fn admissions(r: &BackendSpawnRequest) -> Result<LinuxControlAdmissions, WeftonError> {
    use wefton_isolation_backends::network_allowlist as allowlist;
    let network = match r.policy.network.mode {
        NetworkMode::Full => LinuxNetworkControl::Full,
        NetworkMode::None => LinuxNetworkControl::Isolated,
        NetworkMode::Allowlist => {
            return Err(refused(
                ErrorCode::Unsupported,
                wefton_cli::ui_text::pick(
                    allowlist::ALLOWLIST_MESSAGE_EN,
                    allowlist::ALLOWLIST_MESSAGE_ZH,
                ),
                allowlist::NETWORK_ALLOWLIST_UNSUPPORTED,
            ));
        }
    };
    let binding = || LinuxAdmissionBinding {
        scope: r.scope.clone(),
        request_id: r.request_id.clone(),
        attempt_id: r.work.attempt_id.clone(),
        policy_revision: r.policy.policy_revision,
        runtime_id: r.runtime_id.clone(),
        mode: r.mode.clone(),
        install_id: r.version.install_id.clone(),
    };
    Ok(LinuxControlAdmissions {
        mount: Some(LinuxAdmission {
            binding: binding(),
            admitted: true,
            control: Vec::new(),
        }),
        network: Some(LinuxAdmission {
            binding: binding(),
            admitted: true,
            control: network,
        }),
        resource: Some(LinuxAdmission {
            binding: binding(),
            admitted: true,
            control: LinuxResourceControl {
                cgroup: PathBuf::new(),
            },
        }),
        native_control: Some(LinuxAdmission {
            binding: binding(),
            admitted: true,
            control: LinuxNativeControl {
                inherited_fds: Vec::new(),
            },
        }),
    })
}

#[cfg(target_os = "linux")]
pub(super) fn external_login_dir(request: &BackendSpawnRequest) -> Option<String> {
    wefton_isolation_rules::mount_plan::external_login_dir(
        &request.policy.sign_in_store_access_ref,
        &request.policy.state_identity,
    )
}

#[cfg(target_os = "linux")]
fn host_mask_planner(
    state: Arc<dyn StatePorts>,
    covers: super::tool_servers::TurnCovers,
) -> Arc<HostMaskPlanner> {
    Arc::new(move |r: &BackendSpawnRequest| {
        let inventory =
            wefton_isolation_backends::host_inventory::HostInventoryOwner::system().snapshot()?;
        let mut login_dirs = inventory.login_dirs.clone();
        use wefton_transports::acp_manifest::{embedded_manifests, expanded_manifest_login_dirs};
        let embedded = expanded_manifest_login_dirs(&embedded_manifests(), &inventory.user_homes);
        let community =
            super::runtime_launch::admitted_community_manifests(&r.scope.data_dir_identity)?;
        let legacy = expanded_manifest_login_dirs(&community, &inventory.user_homes);
        for dir in embedded.into_iter().chain(legacy.into_iter().filter(|dir| {
            // Hide real legacy folders from every worker. Never ask Bubblewrap
            // to mount a mask through an alias of a guest-only declaration.
            use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
            !matches!(
                openat2(
                    CWD,
                    dir.as_str(),
                    OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                    ResolveFlags::NO_SYMLINKS
                ),
                Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR)
            )
        })) {
            if !login_dirs.contains(&dir) {
                login_dirs.push(dir);
            }
        }
        let data = Path::new(&r.scope.data_dir_identity);
        let agent = r.work.agent_id.as_str();
        let opened = wefton_isolation_backends::home_openings::for_launch(
            data,
            r.scope.project_id.as_deref(),
            &|task| holds_task(state.as_ref(), r.scope.project_id.as_deref(), task, agent),
        )?;
        let started = std::time::Instant::now();
        let mut masks = plan_host_masks(
            &r.policy,
            &wefton_isolation_rules::mount_plan::HostMaskInputs {
                user_homes: &inventory.user_homes,
                data_dir: &r.scope.data_dir_identity,
                login_dirs: &login_dirs,
                host_login_dir: external_login_dir(r).as_deref(),
            },
            &opened,
        )?;
        wefton_isolation_backends::launch_record::step(data, agent, "view", started.elapsed());
        record_left_out(
            &r.policy,
            &inventory.user_homes,
            data,
            agent,
            &opened,
            &masks,
            external_login_dir(r).as_deref(),
        );
        for mask in inventory.bwrap_login_masks() {
            if !masks.iter().any(|existing| existing.path == mask.path) {
                masks.push(mask);
            }
        }
        if matches!(r.policy.role.as_str(), "worker" | "engineer") {
            masks.push(HostMask {
                path: PathBuf::from(&r.scope.data_dir_identity),
                directory: true,
                from: None,
            });
        }
        covers.set(&masks);
        Ok(masks)
    })
}

#[cfg(target_os = "linux")]
fn holds_task(state: &dyn StatePorts, project: Option<&str>, task: &str, agent: &str) -> bool {
    let Some(project) = project else {
        return false;
    };
    state
        .project_store(project)
        .ok()
        .and_then(|store| store.get("tasks", task).ok().flatten())
        .is_some_and(
            |row| matches!(row.fields.get("assignee"), Some(JsonValue::String(id)) if id == agent),
        )
}

#[cfg(target_os = "linux")]
pub(crate) fn plan_host_masks(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    host: &wefton_isolation_rules::mount_plan::HostMaskInputs<'_>,
    opened: &[PathBuf],
) -> Result<Vec<HostMask>, WeftonError> {
    let roots = planner_roots(policy);
    let mut granted = policy.review_roots.clone();
    granted.push(policy.state_identity.clone());
    host_view_masks(host, &roots, &granted, opened)
}

#[cfg(target_os = "linux")]
pub(super) fn host_view_masks(
    host: &wefton_isolation_rules::mount_plan::HostMaskInputs<'_>,
    other_roots: &[String],
    granted: &[String],
    opened: &[PathBuf],
) -> Result<Vec<HostMask>, WeftonError> {
    use wefton_contracts::isolation_plan::MountAccess;
    let masks = wefton_isolation_rules::mount_plan::host_masks(host)?
        .into_iter()
        .filter_map(|mount| {
            let directory = match mount.access {
                MountAccess::MaskDirectory => true,
                MountAccess::MaskFile => false,
                MountAccess::ReadOnly | MountAccess::ReadWrite => return None,
            };
            mount.target.strip_prefix("/host").map(|path| HostMask {
                path: PathBuf::from(path),
                directory,
                from: None,
            })
        })
        .collect::<Vec<_>>();
    wefton_isolation_backends::host_inventory::view_without_homes(
        host.user_homes,
        Path::new(host.data_dir),
        other_roots,
        granted,
        opened,
        masks,
    )
}

/// Every role but the dispatcher sees the project and what was opened under `/host`; the
/// dispatcher sees only its pack folder.
#[cfg(target_os = "linux")]
pub(crate) fn host_masks_apply(role: &str) -> bool {
    role != "dispatcher"
}

/// What this launch wanted to put back and could not: covered by the red list,
/// or too large to check.
#[cfg(target_os = "linux")]
fn record_left_out(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    user_homes: &[String],
    data: &Path,
    agent: &str,
    opened: &[PathBuf],
    masks: &[HostMask],
    login_dir: Option<&str>,
) {
    use wefton_isolation_backends::home_view::{hidden_homes, put_back};
    let projects = planner_roots(policy);
    let brought = |path: &PathBuf| {
        let mut shown = masks.iter().filter_map(|mask| mask.from.as_deref());
        shown.any(|from| path.starts_with(from))
    };
    // An opening that the judge keeps out now is named too.
    let mut left: Vec<PathBuf> = put_back(&hidden_homes(user_homes), &projects, &[], data)
        .into_iter()
        .chain(opened.iter().cloned())
        .filter(|path| !brought(path))
        .collect();
    // Project roots the judge keeps out of the view are named, not dropped.
    left.extend(
        wefton_isolation_backends::home_view::refused_project_roots(
            &hidden_homes(user_homes),
            &projects,
            data,
        )
        .into_iter()
        .map(|refused| refused.path),
    );
    // Installed tool rows the launch refuses or cannot check are named to the
    // leader the same way. The dispatcher gets no tools, so it names none.
    if policy.role != "dispatcher"
        && let Some(home) = std::env::home_dir().and_then(|home| home.canonicalize().ok())
    {
        let projects: Vec<PathBuf> = projects
            .iter()
            .filter_map(|root| Path::new(root).canonicalize().ok())
            .collect();
        left.extend(
            wefton_isolation_backends::home_view::plan(
                &home,
                &projects,
                &[],
                opened,
                wefton_isolation_backends::home_view::PlanMode::Turn,
                data,
            )
            .skipped,
        );
    }
    wefton_isolation_backends::launch_record::set_left_out(data, agent, &left);
    // The home is closed to an agent, names included: it is told only of its
    // runtime's login folder, its project and what the leader opened to it.
    // The leader reads the whole list above.
    let own: Vec<PathBuf> = policy
        .approved_root_identities
        .iter()
        .chain(&policy.git_metadata_roots)
        .map(PathBuf::from)
        // A project that is a home, or holds one, names no folder of its own.
        .filter(|root| {
            !user_homes
                .iter()
                .any(|home| Path::new(home).starts_with(root))
        })
        .chain(login_dir.map(PathBuf::from))
        .chain(opened.iter().cloned())
        .collect();
    wefton_isolation_backends::launch_record::set_notice(data, agent, &left, &own);
}

/// Every folder of the launch that the home view is planned from.
#[cfg(target_os = "linux")]
fn planner_roots(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
) -> Vec<String> {
    policy
        .approved_root_identities
        .iter()
        .chain(&policy.reference_roots)
        .chain(&policy.data_mounts)
        .chain(&policy.git_metadata_roots)
        .cloned()
        .collect()
}

#[cfg(target_os = "linux")]
pub(crate) struct BubblewrapFactory {
    state: Arc<dyn StatePorts>,
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    services: Arc<ServiceHandles>,
    release: Option<Arc<RunUseLeaseRelease>>,
    probe_executable: Option<PathBuf>,
}
#[cfg(target_os = "linux")]
impl BubblewrapFactory {
    pub(crate) fn new(
        state: Arc<dyn StatePorts>,
        filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
        services: Arc<ServiceHandles>,
    ) -> Self {
        Self {
            state,
            filesystem,
            services,
            release: None,
            probe_executable: None,
        }
    }
    pub(crate) fn with_probe_executable(mut self, executable: PathBuf) -> Self {
        self.probe_executable = Some(executable);
        self
    }

    #[cfg(test)]
    pub(crate) fn release_bound(&self) -> bool {
        self.release.is_some()
    }
    pub(crate) fn with_lease_release(mut self, release: Arc<RunUseLeaseRelease>) -> Self {
        self.release = Some(release);
        self
    }
}
#[cfg(target_os = "linux")]
pub(crate) fn executable_row_for_launch(
    profiles: &[JsonValue],
    identity: &ReviewedCodexIdentity,
) -> Option<RuntimeExecutableRow> {
    wefton_isolation_backends::runtime_executable::admitted_row_from_catalog_profile(
        super::retained_plan::find_codex_profile(profiles)?,
        identity,
    )
}
#[cfg(target_os = "linux")]
fn signed_print_row(
    state: &dyn StatePorts,
    request: &BackendSpawnRequest,
    profiles: &[JsonValue],
) -> Option<RuntimeExecutableRow> {
    use wefton_isolation_backends::runtime_executable::{
        RuntimeExecutableIdentity, row_from_catalog_profile,
    };
    let signed = super::runtime_launch::signed_print_identity(
        state,
        &request.scope.data_dir_identity,
        &request.runtime_id,
        std::time::SystemTime::now(),
    )?;
    let profile = profiles.iter().find(|value| {
        matches!(value, JsonValue::Object(row)
        if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == &signed.runtime_id))
    })?;
    row_from_catalog_profile(
        profile,
        &RuntimeExecutableIdentity {
            runtime_version: signed.runtime_version,
            binary_hash: signed.binary_hash,
            schema_hash: signed.schema_hash?,
            nested_gate_helpers: Vec::new(),
        },
    )
}

/// The person's folder variables for a turn: a chosen failover account
/// resolves its login from its own folder only, so nothing of the
/// person's ambient environment is mixed in; otherwise the launching
/// process's own variables, as the person's own commands see them.
#[cfg(target_os = "linux")]
fn login_vars_for_failover(
    failover: &Option<std::path::PathBuf>,
) -> wefton_execution_ports::person_login::PersonVars {
    if failover.is_some() {
        wefton_execution_ports::person_login::PersonVars::none()
    } else {
        wefton_host_state::core_locations::person_vars_from_process()
    }
}

#[cfg(target_os = "linux")]
impl RetainedBackendFactory for BubblewrapFactory {
    fn bind(
        &self,
        r: &BackendSpawnRequest,
        owner: Arc<dyn RetainedLaunchOwner>,
        process: Arc<dyn ProcessPort>,
    ) -> Result<Arc<dyn RetainedBackend>, WeftonError> {
        self.bind_with_resource(None, r, owner, process, None)
    }

    // gitrepo-reviewed: bind_with_resource
    fn bind_with_resource(
        &self,
        open: Option<&wefton_execution_ports::transport::RuntimeOpenRequest>,
        r: &BackendSpawnRequest,
        owner: Arc<dyn RetainedLaunchOwner>,
        process: Arc<dyn ProcessPort>,
        resource: Option<&wefton_execution_ports::resource_grant::ResourceLaunchBinding>,
    ) -> Result<Arc<dyn RetainedBackend>, WeftonError> {
        let one_shot = matches!(r.runtime_id.as_str(), "meta.muse" | "google.agy" | "pi.pi")
            && r.mode == "one-shot";
        let refs_match = if r.mode == "acp" {
            r.profile_ref == format!("native-catalog:{}:acp", r.runtime_id)
                && r.argv_template_ref == format!("{}:argv", r.profile_ref)
        } else if one_shot {
            r.profile_ref == format!("native-catalog:{}:one-shot", r.runtime_id)
                && r.argv_template_ref == format!("{}:argv", r.profile_ref)
        } else {
            r.runtime_id == "openai.codex"
                && r.mode == "app-server"
                && r.profile_ref == PROFILE_REF
                && r.argv_template_ref == ARGV_REF
        };
        if !refs_match || owner.work() != &r.work || owner.lease_id() != r.lease.lease_id {
            return Err(unavailable());
        }
        match process.cancellation_requested(&r.cancel_ref) {
            Ok(false) => {}
            Ok(true) => {
                return Err(refused(
                    ErrorCode::Conflict,
                    "retained bubblewrap bind cancelled",
                    "retained_bind_cancelled",
                ));
            }
            Err(mut error) => {
                error.message = format!("retained bubblewrap bind cancellation: {}", error.message);
                return Err(error);
            }
        }
        if owner.work_ref().is_none_or(str::is_empty) {
            return Err(unavailable());
        }
        let mode = match r.policy.work_access.as_str() {
            "rw" => wefton_contracts::launch_scope::RuntimeWriteAccess::Write,
            "ro" => wefton_contracts::launch_scope::RuntimeWriteAccess::Read,
            _ => return Err(unavailable()),
        };
        let launch = wefton_contracts::launch_scope::LaunchScope {
            project_id: r.work.project_id.clone(),
            agent_id: r.work.agent_id.clone(),
            session_id: r.work.session_id.clone(),
            mode,
        };
        owner.verify(&r.scope, &launch, &r.lease)?;
        let project = self
            .state
            .store()
            .get("projects", &r.work.project_id)?
            .ok_or_else(unavailable)?;
        let Some(JsonValue::Object(policy)) = project.fields.get("policy") else {
            return Err(unavailable());
        };
        let sandbox = policy.get("sandbox").ok_or_else(unavailable)?;
        let normalized = wefton_isolation_rules::iso_policy::normalize_sandbox(sandbox)?
            .ok_or_else(unavailable)?;
        if normalized.runtime != "bubblewrap" {
            return Err(unavailable());
        }
        let engine = bubblewrap_engine(Path::new(&normalized.executable))?;
        if self
            .probe_executable
            .as_ref()
            .is_some_and(|path| path != &engine)
        {
            return Err(refused(
                ErrorCode::Conflict,
                &format!(
                    "retained executable {} differs from the initialized bubblewrap",
                    engine.display()
                ),
                "bubblewrap_preflight_path_mismatch",
            ));
        }
        let decision = self.services.authorize_launch_retained(r, owner.as_ref())?;
        if decision.status != PolicyDecisionStatus::Authorized
            || decision.scope != r.scope
            || decision.effective_policy_revision != r.policy.policy_revision
            || decision.request_id != r.policy.request_id
        {
            return Err(unavailable());
        }
        let agent = Arc::new(wefton_host_state::agent_codex::AgentCodexOwner::new(
            self.state.clone(),
            r.scope.data_dir_identity.clone().into(),
        )?);
        let acp = if r.mode == "acp" {
            let open = open
                .filter(|o| o.runtime_id == r.runtime_id && o.scope == launch && o.mode == r.mode)
                .ok_or_else(unavailable)?;
            Some(Arc::new(super::acp_plan::Catalog::read(
                self.state.clone(),
                r,
                open.model.as_ref().map(|id| id.as_str().to_owned()),
                open.effort.clone(),
            )?))
        } else {
            None
        };
        let catalog: Arc<dyn wefton_isolation_backends::runtime_owner_common::RuntimeCatalog> =
            match &acp {
                Some(c) => c.clone(),
                None => Arc::new(super::retained_plan::EmbeddedCodexCatalog),
            };
        let profiles = Arc::new(
            wefton_isolation_backends::runtime_profile::RuntimeProfileOwner::new(
                r.profile_ref.clone(),
                r.argv_template_ref.clone(),
                format!("{}:settings", r.profile_ref),
                r.runtime_id.clone(),
                r.mode.clone(),
                catalog.clone(),
            )
            .ok_or_else(unavailable)?,
        );
        let executables = Arc::new(
            wefton_isolation_backends::runtime_executable::RuntimeExecutableOwner::new(
                self.filesystem.clone(),
                engine,
                {
                    let profiles =
                        super::retained_plan::catalog_profiles().map_err(|_| unavailable())?;
                    let row = if let Some(c) = &acp {
                        Some(c.row())
                    } else if one_shot {
                        signed_print_row(self.state.as_ref(), r, &profiles)
                    } else {
                        let identity = super::runtime_launch::backend_identity(
                            self.state.as_ref(),
                            &r.scope.data_dir_identity,
                        );
                        executable_row_for_launch(&profiles, &identity)
                    }
                    .ok_or_else(unavailable)?;
                    #[cfg(all(test, target_os = "linux"))]
                    super::runtime_test_support::record_bound_row(&row);
                    row
                },
            )
            .ok_or_else(unavailable)?,
        );
        let service: Arc<dyn IsolationService> = self.services.clone();
        // Failover: the retained container runs with the
        // selected account's own login home, not the ambient HOME. An unknown
        // reference fails closed here, before the container is bound. A
        // runtime without a login (pi runs on an API route) gets no login
        // home at all: resolving one would also gratuitously require a
        // host HOME for a launch that needs none.
        let takes_login =
            wefton_isolation_backends::bwrap_launch::login::runtime_takes_host_login(&r.runtime_id);
        let failover = if takes_login {
            wefton_transports::account_login::resolve_account_login_dir(&r.account_login_ref)?
        } else {
            None
        };
        let login_home = if takes_login {
            Some(match failover.clone() {
                Some(dir) => dir,
                None => std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .ok_or_else(unavailable)?,
            })
        } else {
            None
        };
        // The person's folder variables, as this process (daemon or command)
        // inherited them, so the turn finds a vendor sign-in under them as
        // the person's own commands do. A chosen failover account resolves
        // its login from its own folder only: nothing of the person's
        // ambient environment is mixed in, and sign-in files of another
        // account are never bound.
        let person_vars = login_vars_for_failover(&failover);
        let admitted_manifest = acp
            .map(|c| c.manifest())
            .or_else(|| wefton_transports::acp_manifest::manifest_for(&r.runtime_id));
        let mut owner_auth =
            wefton_isolation_backends::runtime_authorization::RuntimeAuthorizationOwner::new_retained(
                service,
                owner.clone(),
                agent,
                self.filesystem.clone(),
                catalog,
                r.runtime_id.clone(),
                r.mode.clone(),
            )
            .ok_or_else(unavailable)?
            .with_person_vars(person_vars)
            .with_git_identity(wefton_process::worktree_git::launch_identity(
                &match project.fields.get("repo") {
                    Some(JsonValue::String(repo)) => {
                        wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                            wefton_foundation::git_repo::VerifiedGitFolder::from_row(
                                &project.fields,
                            ),
                            Path::new(repo),
                        )
                    }
                    _ => wefton_foundation::git_repo::GitRepo::wefton_made(),
                },
                &r.work.agent_id,
            ));
        if let Some(login_home) = login_home {
            owner_auth = owner_auth.with_host_login(login_home);
        }
        if let Some(manifest) = admitted_manifest {
            owner_auth = owner_auth.with_manifest(manifest);
        }
        #[cfg(all(test, target_os = "linux"))]
        super::runtime_test_support::record_owner_environment(&owner_auth.added_environment());
        let authorization = Arc::new(owner_auth);
        let inputs = LinuxLaunchInputs {
            admissions: admissions(r)?,
            profiles,
            executables,
            authorization,
            stdio: Arc::new(wefton_process::linux_stdio::NativeStdioRetention::default()),
        };
        let work_ref = owner.work_ref().ok_or_else(unavailable)?.to_owned();
        // One resolver for every launch: stored project limits (explicit
        // values only) plus the sandbox file plus the role defaults.
        let stored_limits = policy.get("limits").cloned().unwrap_or(JsonValue::Null);
        // Propagate resolve refusals unchanged: the leader role must keep its
        // leader_identity_only refusal, as role_limits gave it before.
        let review_builds = matches!(r.policy.role.as_str(), "reviewer" | "dispatcher")
            && crate::space_inventory::policy_configures_checks(policy);
        let budget = wefton_isolation_rules::space_budget::resolve_with(
            &stored_limits,
            Some(&normalized),
            &r.policy.role,
            &wefton_isolation_rules::space_budget::HostCaps::linux(),
            &wefton_isolation_rules::space_budget::ResolveOpts {
                review_builds,
                is_check: false,
            },
        )?;
        let scope_limits = wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy(
            &budget.memory.value,
            budget.processes.amount,
            budget.cpu_cores,
        )
        .map_err(|_| unavailable())?
        .with_resolved_cpu(
            budget.cpu_scope_cap_bp,
            budget.cpu_shared.then_some(budget.cpu_weight),
        )
        .with_run_slice(
            std::path::PathBuf::from(&r.scope.data_dir_identity),
            budget.cpu_quota_bp,
            true,
        )
        .require_pool_quota(budget.cpu_pool_required)
        .with_detect_budget_ms(budget.launch_timeout_ms);
        let mut books = books_for_launch(
            self.state.clone(),
            &r.work.project_id,
            &r.work.agent_id,
            Path::new(&r.scope.data_dir_identity),
            budget,
        );
        books.reviewer = matches!(r.policy.role.as_str(), "reviewer" | "dispatcher");
        // Best-effort books: settle the previous launches' records first
        // (reconcile is idempotent and reruns every bind), before the
        // admission walk, so a launch the reconcile would have freed is
        // never refused for the previous turn's leftovers. This launch
        // records its row after spawn succeeds, through the wrapper below,
        // so a refused launch records nothing. Bookkeeping never fails a
        // launch, except the host floor's wait, which refuses here with
        // the reason instead of piling on.
        if let Some(wait) =
            reconcile_launch_books(self.state.as_ref(), r, &stored_limits, Some(&normalized))
        {
            return Err(wait);
        }
        books.admit_disk(&stored_limits)?;
        #[cfg(all(test, target_os = "linux"))]
        super::runtime_test_support::record_scope_memory(&scope_limits.memory_bytes().to_string());
        let backend = with_launch_inputs(process, inputs, Some(granted(r)))
            .with_scope_limits(scope_limits.clone())
            .with_role_tool_pruning(wefton_policy_rules::policy_limits::role_tool_pruning(
                &stored_limits,
            ))
            .with_work_ref(&work_ref)
            .with_verified_outer_boundary();
        let backend = if let Some(binding) = resource {
            #[cfg(feature = "stall-zero-a")]
            {
                backend.with_resource_mount(verify_resource_mount(self.state.as_ref(), r, binding)?)
            }
            #[cfg(not(feature = "stall-zero-a"))]
            {
                let _ = binding;
                return Err(unavailable());
            }
        } else {
            backend
        };
        let covers = super::tool_servers::TurnCovers::default();
        let backend = if host_masks_apply(&r.policy.role) {
            backend.with_host_masks(host_mask_planner(self.state.clone(), covers.clone()))
        } else {
            backend
        };
        // The per-turn channel also carries the read-only library
        // routes, so reviewer and researcher get it too (their task
        // writes stay refused host-side); the dispatcher's carries
        // its decision and its question only, and it gets no index mount. The launch table names
        // the channeled roles; anything else launches without one.
        let backend = if wefton_isolation_backends::launch_table::endpoint_for(
            wefton_isolation_backends::launch_table::LaunchPath::LinuxAgent,
            &r.policy.role,
        ) {
            backend.with_worker_cli(super::worker_cli::open(r, covers)?)
        } else {
            backend
        };
        // The project's code index is project content: the launch
        // table names which roles mount it (never the dispatcher, whose
        // view stays its pack).
        let backend = if let Some(mount) = wefton_isolation_backends::launch_table::index_for(
            wefton_isolation_backends::launch_table::LaunchPath::LinuxAgent,
            &r.policy.role,
        )
        .then(|| crate::code_index_triggers::prepare_space_code_index_mount(self.state.as_ref(), r))
        .flatten()
        {
            backend.with_code_index_mount(mount)
        } else {
            backend
        };
        let backend = match &self.release {
            Some(release) => backend.with_run_use_lease_release(release.clone()),
            None => backend,
        };
        let backend = if r.policy.role == "reviewer" {
            let limit = std::time::Duration::from_millis(r.deadline.remaining_ms)
                .min(std::time::Duration::from_secs(15));
            let (_, _, assignment) =
                super::current_policy::review_assignment(self.state.as_ref(), &r.work)?;
            let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
                self.state.clone(),
                r.work.project_id.clone(),
                Arc::new(wefton_process::clock::NativeClock),
                Arc::new(wefton_process::worktree_git::GitRunAdapter),
            );
            let lock = wefton_review::review_copy::prepare_linux_review_scratch(
                &copies,
                r,
                &assignment,
                std::time::Instant::now() + limit,
            )?;
            backend.with_review_scratch(*lock.downcast().map_err(|_| unavailable())?)
        } else {
            backend
        };
        Ok(Arc::new(SpaceBooksBackend::new(Arc::new(backend), books)))
    }
}

#[cfg(all(feature = "stall-zero-a", target_os = "linux"))]
fn verify_resource_mount(
    state: &dyn StatePorts,
    request: &BackendSpawnRequest,
    binding: &wefton_execution_ports::resource_grant::ResourceLaunchBinding,
) -> Result<wefton_execution_ports::linux_launch_inputs::LinuxResourceMount, WeftonError> {
    use std::os::unix::fs::MetadataExt;
    use wefton_contracts::stall_zero::DispatchPhase;
    use wefton_execution_ports::linux_launch_inputs::LinuxResourceMount;
    use wefton_state_ports::stall_zero::DispatchLedger;

    let scope = &binding.broker.scope;
    if scope.project != request.work.project_id
        || request.policy.network.mode
            != wefton_contracts::platform_policy_records::NetworkMode::None
        || super::resource_broker::socket_identity(&binding.pinned_socket)
            .ok()
            .as_ref()
            != Some(&binding.socket_identity)
    {
        return Err(unavailable());
    }
    let store = state.project_store(&scope.project)?;
    let snapshot = DispatchLedger::new(store, &scope.project)
        .read_liveness_snapshot(&scope.dispatch_id)?
        .ok_or_else(unavailable)?;
    if snapshot.dispatch.phase != DispatchPhase::Running
        || snapshot.dispatch.generation != scope.generation
        || snapshot.dispatch.run_id.as_deref() != Some(&request.work.run_id)
        || snapshot.dispatch.grant_requirement != Some(scope.resource)
    {
        return Err(unavailable());
    }
    let cli = std::fs::read_link("/proc/self/exe").map_err(|_| unavailable())?;
    let current = std::fs::metadata("/proc/self/exe").map_err(|_| unavailable())?;
    let pinned = std::fs::symlink_metadata(&cli).map_err(|_| unavailable())?;
    if !cli.is_absolute()
        || cli.canonicalize().ok().as_ref() != Some(&cli)
        || !pinned.is_file()
        || pinned.dev() != current.dev()
        || pinned.ino() != current.ino()
        || pinned.mode() & 0o6022 != 0
    {
        return Err(unavailable());
    }
    Ok(LinuxResourceMount {
        binding: binding.clone(),
        cli,
        cli_identity: format!("{}:{}", current.dev(), current.ino()),
    })
}

/// Non-leader agent rows of a project: the spaces the inventory covers.
/// Read directly (no service handles here).
#[cfg(target_os = "linux")]
fn launch_spaces(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Vec<(String, String, Option<String>)> {
    use wefton_foundation::core_error::JsonValue;
    state
        .project_store(project_id)
        .and_then(|store| store.list("agents", &|_| true))
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let role = match row.fields.get("role") {
                        Some(JsonValue::String(role)) if role != "leader" => role.clone(),
                        _ => return None,
                    };
                    let worktree = match row.fields.get("worktree") {
                        Some(JsonValue::String(path)) if !path.is_empty() => Some(path.clone()),
                        _ => None,
                    };
                    Some((row.id.clone(), role, worktree))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn books_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Best-effort pre-launch reconcile for space budgets. Settles every space
/// of the project (breaches for dead trees, closes) before the new launch
/// records its row. Recording itself happens after spawn succeeds (see
/// [`SpaceBooksBackend`]), so a refused launch records nothing. All errors
/// are swallowed: broken books never fail a launch. The one exception is
/// the host floor's wait: when free space is under the floor and nobody is
/// stopped, the new launch waits with the reason instead of piling on.
#[cfg(target_os = "linux")]
fn reconcile_launch_books(
    state: &dyn wefton_state_ports::store::StatePorts,
    r: &BackendSpawnRequest,
    stored_limits: &JsonValue,
    sandbox: Option<&wefton_isolation_rules::iso_policy::SandboxPolicy>,
) -> Option<WeftonError> {
    let project_id = r.work.project_id.clone();
    let space_id = r.work.agent_id.clone();
    let actor = format!("agent:{space_id}");
    let spaces = launch_spaces(state, &project_id);
    let data_dir = std::path::PathBuf::from(&r.scope.data_dir_identity);
    let outcomes = crate::space_inventory::reconcile_project(
        state,
        &data_dir,
        &project_id,
        &spaces,
        stored_limits,
        sandbox,
        Some(&space_id),
        books_now_ms(),
        &actor,
    );
    outcomes.get(&space_id).and_then(|outcome| {
        outcome.floor_wait.as_ref().map(|reason| WeftonError {
            code: ErrorCode::LimitExceeded,
            message: format!("new launches wait: {reason}"),
            details: [
                (
                    "reason".into(),
                    JsonValue::String("worker_disk_floor_wait".into()),
                ),
                (
                    "setting".into(),
                    JsonValue::String("policy.limits.disk.worker".into()),
                ),
                (
                    "command".into(),
                    JsonValue::String("project limits spaces".into()),
                ),
            ]
            .into(),
        })
    })
}

/// Bookkeeping context a bound launch carries into spawn and close.
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct SpaceBooks {
    pub(crate) state: Arc<dyn StatePorts>,
    pub(crate) project_id: String,
    pub(crate) space_id: String,
    pub(crate) data_dir: PathBuf,
    pub(crate) worktree: Option<String>,
    pub(crate) budget: wefton_isolation_rules::space_budget::SpaceBudget,
    pub(crate) cache_settings: wefton_state_ports::filesystem::CargoCacheSettings,
    pub(crate) reviewer: bool,
}

#[cfg(target_os = "linux")]
fn books_for_launch(
    state: Arc<dyn StatePorts>,
    project_id: &str,
    space_id: &str,
    data_dir: &Path,
    budget: wefton_isolation_rules::space_budget::SpaceBudget,
) -> SpaceBooks {
    let worktree = state
        .project_store(project_id)
        .and_then(|store| store.get("agents", space_id))
        .ok()
        .flatten()
        .and_then(|row| match row.fields.get("worktree") {
            Some(JsonValue::String(path)) if !path.is_empty() => Some(path.clone()),
            _ => None,
        });
    SpaceBooks {
        state,
        project_id: project_id.to_string(),
        space_id: space_id.to_string(),
        data_dir: data_dir.to_path_buf(),
        worktree,
        budget,
        cache_settings: Default::default(),
        reviewer: false,
    }
}

#[cfg(target_os = "linux")]
impl SpaceBooks {
    fn admit_disk(&mut self, stored_limits: &JsonValue) -> Result<(), WeftonError> {
        use wefton_execution_ports::process::{LimitResource, LimitStop};
        use wefton_process::space_disk::walk_roots;

        let mut roots = crate::space_inventory::space_measure_roots(
            &self.data_dir,
            &self.project_id,
            &self.space_id,
            self.worktree.as_deref(),
        );
        roots.retain(|root| !root.is_kept_build());
        let walk = walk_roots(
            &roots,
            std::time::Instant::now() + wefton_process::space_observe::DISK_WALK_BUDGET,
        );
        let over = if self.budget.disk.amount > 0 && walk.total_allocated >= self.budget.disk.amount
        {
            Some(LimitStop::new(
                LimitResource::Disk,
                Some(walk.total_allocated),
                Some(self.budget.disk.amount),
            ))
        } else if self.budget.entries.amount > 0 && walk.entries >= self.budget.entries.amount {
            Some(LimitStop::new(
                LimitResource::Entries,
                Some(walk.entries),
                Some(self.budget.entries.amount),
            ))
        } else {
            None
        };
        if let Some(mut stop) = over {
            stop.reviewer = self.reviewer;
            stop.space_id.clone_from(&self.space_id);
            let mut failure = stop.failure();
            failure.message = format!("Launch refused. {}", failure.message);
            return Err(failure);
        }
        let retention = wefton_policy_rules::policy_limits::retention_limits_of(stored_limits)
            .unwrap_or(JsonValue::Null);
        let (project_bytes, total_bytes, project_entries) =
            wefton_policy_rules::policy_limits::cargo_cache_settings(&retention);
        self.cache_settings = wefton_state_ports::filesystem::CargoCacheSettings {
            project_bytes,
            total_bytes,
            project_entries,
        };
        Ok(())
    }
}

/// A retained backend that hands one launch's facts to the space limit
/// books: it records the launch facts after spawn succeeds, reads and
/// writes the final kernel counters before close removes the scope, and
/// closes the row after close. Every other call forwards unchanged, and
/// every book write is best-effort: books never fail a spawn or a close.
#[cfg(target_os = "linux")]
pub(crate) struct SpaceBooksBackend {
    inner: Arc<dyn RetainedBackend>,
    books: SpaceBooks,
    cache_closed: std::sync::Once,
}

#[cfg(target_os = "linux")]
impl SpaceBooksBackend {
    pub(crate) fn new(inner: Arc<dyn RetainedBackend>, books: SpaceBooks) -> Self {
        Self {
            inner,
            books,
            cache_closed: std::sync::Once::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn books_for_test(&self) -> &SpaceBooks {
        &self.books
    }

    fn for_this_launch(&self, r: &BackendSpawnRequest) -> bool {
        r.work.project_id == self.books.project_id && r.work.agent_id == self.books.space_id
    }

    fn books_on_started(&self, started: &wefton_contracts::platform_records::StartedTree) {
        let books = &self.books;
        let actor = format!("agent:{}", books.space_id);
        let launch = crate::space_inventory::record_applied(
            books.state.as_ref(),
            &books.project_id,
            &books.space_id,
            &started.tree.tree_id,
            "cgroup_scope",
            "whole_space",
            &books.budget,
            &crate::space_inventory::LaunchBaseline::default(),
            &actor,
            books_now_ms(),
        );
        if let Ok(id) = launch {
            let state = books.state.clone();
            let project = books.project_id.clone();
            wefton_process::tree_supervision::watch_memory_for_tree(&started.tree, move || {
                super::memory_notice::report(state.as_ref(), &project, &id, books_now_ms()).is_ok()
            });
        }
        // Mid-turn disk enforcement on the same roots the spaces view
        // counts, so the view and the stop agree
        let roots = crate::space_inventory::space_measure_roots(
            &books.data_dir,
            &books.project_id,
            &books.space_id,
            books.worktree.as_deref(),
        );
        wefton_process::tree_supervision::watch_disk_for_tree(
            &started.tree,
            &wefton_process::space_disk::DiskWatch {
                roots,
                budget_bytes: books.budget.disk.amount,
                entries_limit: books.budget.entries.amount,
                kept: Some(wefton_process::space_disk::KeptBuildBudget::new(
                    books.cache_settings,
                )),
                memory_bytes: Some(books.budget.memory.amount),
                reviewer: books.reviewer,
            },
        );
    }

    /// Stream drainage can stop and reap the scope before close. Save its
    /// observed stop before either operation, falling back to the sample
    /// already written by the supervisor if the registry has retired.
    fn books_record_stop(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<crate::space_inventory::UsageFile> {
        use crate::space_inventory::{UsageFile, is_disk_stop, read_usage, record_disk_limit_stop};

        let books = &self.books;
        wefton_process::tree_supervision::report_memory_for_tree(tree);
        let stop = wefton_process::tree_supervision::recorded_limit_stop(&tree.tree_id);
        let usage = read_usage(&books.data_dir, &books.space_id);
        let observation = stop
            .and_then(|stop| {
                let resource = stop.resource.name();
                is_disk_stop(resource).then_some((resource, stop.observed?, stop.budget?))
            })
            .or_else(|| {
                usage
                    .as_ref()
                    .filter(|file| file.tree_id == tree.tree_id)
                    .and_then(UsageFile::disk_stop)
            });
        if let Some((resource, observed, limit)) = observation {
            let _ = record_disk_limit_stop(
                books.state.as_ref(),
                &books.project_id,
                &books.space_id,
                &tree.tree_id,
                resource,
                observed,
                limit,
                books_now_ms(),
            );
        }
        usage
    }

    /// The one final read, BEFORE the inner close removes the scope.
    /// The cgroup comes from the newest observation of this tree, else
    /// from the live root pid. This covers a breach before the first
    /// sample ever arrived. Breaches are written here, before removal.
    fn books_pre_close(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> crate::space_inventory::FinalFacts {
        let books = &self.books;
        let actor = format!("agent:{}", books.space_id);
        let usage = self.books_record_stop(tree);
        let cgroup = usage
            .as_ref()
            .filter(|file| file.tree_id == tree.tree_id)
            .map(|file| file.cgroup.clone())
            .filter(|c| !c.is_empty())
            .or_else(|| {
                // Only a scope this product made is read.
                wefton_process::space_observe::scope_cgroup_for_pid(tree.root_pid)
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(wefton_isolation_backends::bwrap_launch::is_own_scope)
                    })
                    .map(|p| p.to_string_lossy().into_owned())
            });
        let Some(cgroup) = cgroup else {
            return crate::space_inventory::FinalFacts {
                cgroup: String::new(),
                sample: None,
                read_ok: false,
            };
        };
        if !Path::new(&cgroup).is_dir() {
            return crate::space_inventory::FinalFacts {
                cgroup,
                sample: None,
                read_ok: false,
            };
        }
        let sample = wefton_process::space_observe::sample_cgroup(Path::new(&cgroup));
        let _ = crate::space_inventory::note_kernel_counters(
            books.state.as_ref(),
            &books.project_id,
            &books.space_id,
            &tree.tree_id,
            &sample,
            &actor,
            books_now_ms(),
        );
        let read_ok = sample.oom_kill.is_some() || sample.pids_max_events.is_some();
        crate::space_inventory::FinalFacts {
            cgroup,
            sample: Some(sample),
            read_ok,
        }
    }

    fn books_on_close(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        tree_dead: bool,
        finals: &crate::space_inventory::FinalFacts,
    ) {
        if tree_dead {
            let books = &self.books;
            let _ = crate::space_inventory::close_launch_row(
                books.state.as_ref(),
                &books.project_id,
                &books.space_id,
                &tree.tree_id,
                "turn_closed",
                books_now_ms(),
                finals,
            );
        }
    }
}

#[cfg(target_os = "linux")]
impl wefton_execution_ports::isolation_backend::IsolationBackend for SpaceBooksBackend {
    fn engine_command(
        &self,
        argv: &[String],
        timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.inner.engine_command(argv, timeout)
    }

    fn engine_command_tail(
        &self,
        argv: &[String],
        timeout: std::time::Duration,
        max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), WeftonError> {
        self.inner.engine_command_tail(argv, timeout, max_bytes)
    }

    fn probe(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        self.inner.probe(request)
    }

    fn preflight_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendProbeRequest,
        isolated_network: bool,
    ) -> Result<(), WeftonError> {
        self.inner.preflight_retained(request, isolated_network)
    }

    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        let result = self.inner.spawn(request);
        // Record only after the launch really started, and only for this
        // launch's own space: refused launches record nothing.
        if self.for_this_launch(request) {
            match &result {
                wefton_contracts::platform_records::BackendLaunchResult::Started(started)
                | wefton_contracts::platform_records::BackendLaunchResult::Attached(started) => {
                    self.books_on_started(started);
                }
                _ => {}
            }
        }
        result
    }

    fn network_apply(
        &self,
        request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        self.inner.network_apply(request)
    }

    fn exec_bounded(
        &self,
        request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        self.inner.exec_bounded(request)
    }

    fn run_check(
        &self,
        request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        clock: &dyn wefton_execution_ports::clock::ClockPort,
        cancel: &dyn Fn() -> Result<bool, WeftonError>,
        on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<wefton_execution_ports::isolation_backend::CheckExecutionResult, WeftonError> {
        // Check runs keep their books in their own wrapper.
        self.inner.run_check(request, clock, cancel, on_output)
    }

    fn run_usage_query(
        &self,
        request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    ) -> Result<String, WeftonError> {
        self.inner.run_usage_query(request)
    }
}

#[cfg(target_os = "linux")]
impl RetainedBackend for SpaceBooksBackend {
    fn outer_bubblewrap_verified(
        &self,
        started: &wefton_contracts::platform_records::StartedTree,
    ) -> bool {
        self.inner.outer_bubblewrap_verified(started)
    }

    fn outer_mxc_verified(
        &self,
        started: &wefton_contracts::platform_records::StartedTree,
    ) -> bool {
        self.inner.outer_mxc_verified(started)
    }

    fn verified_mxc_launch(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        started: &wefton_contracts::platform_records::StartedTree,
    ) -> Result<wefton_execution_ports::isolation_backend::VerifiedMxcLaunch, WeftonError> {
        self.inner.verified_mxc_launch(request, started)
    }

    fn reconcile(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<Option<String>, WeftonError> {
        self.inner.reconcile(request)
    }

    fn stop(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        if self.for_this_launch(request) {
            self.books_record_stop(tree);
        }
        self.inner.stop(request, tree)
    }

    fn take_stdio(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        refs: &[String],
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.inner.take_stdio(request, tree, refs)
    }

    fn close(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<(), WeftonError> {
        // Read and write breaches before the inner close removes the scope.
        let finals = if self.for_this_launch(request) {
            self.books_pre_close(tree)
        } else {
            crate::space_inventory::FinalFacts::default()
        };
        let result = self.inner.close(request, tree);
        if self.for_this_launch(request) {
            self.books_on_close(tree, result.is_ok(), &finals);
            if result.is_ok()
                && let Some(worktree) = self.books.worktree.as_deref()
            {
                self.cache_closed.call_once(|| {
                    let _ = wefton_host_state::cargo_targets::clean_after_turn(
                        &self.books.data_dir,
                        &self.books.project_id,
                        Path::new(worktree),
                        self.books.cache_settings,
                    );
                });
            }
        }
        result
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "n01_process_tests.rs"]
mod tests;
