use super::host_resource_provider;
use std::sync::Arc;
use wefton_execution_ports::compose::ExecutionInputs;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::WeftonError;
#[cfg(windows)]
use wefton_isolation_backends::win_mxc_retained::WindowsWorkspaceLease;
use wefton_state_ports::compose::StateInputs;

use super::runtime_fetch::{HostFetch, RuntimeListInputs};
#[cfg(target_os = "linux")]
use super::runtime_isolated::BubblewrapRuntimeLaunch;
use super::runtime_isolated::IsolatedRuntimePort;
#[cfg(not(target_os = "windows"))]
use super::runtime_isolated::NoIsolatedLaunch;

#[cfg(windows)]
struct ReviewerWorkspace(wefton_review::review_copy::WindowsReviewRun);

#[cfg(windows)]
impl WindowsWorkspaceLease for ReviewerWorkspace {
    fn verified_aborted(&self, end: std::time::Instant) -> Result<(), WeftonError> {
        self.0.verified_aborted(end)
    }

    fn verified_closed(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        end: std::time::Instant,
    ) -> Result<(), WeftonError> {
        self.0.verified_closed(tree, end)
    }
}

pub(super) fn reviewed_identity(
    state: &StateInputs,
) -> Result<wefton_transports::session_rpc::ReviewedCodexIdentity, WeftonError> {
    let scope = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
    Ok(super::runtime_launch::admitted_identity(
        state.state.as_ref(),
        &scope.data_dir_identity,
    ))
}

pub(super) fn launch_registry(
    admitted: &wefton_transports::session_rpc::ReviewedCodexIdentity,
) -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
    let mut entries = wefton_transports::runtime_identity::production_table()
        .entries()
        .to_vec();
    let mut admitted: wefton_transports::runtime_identity::RuntimeIdentity = admitted.into();
    admitted.os = std::env::consts::OS.into();
    admitted.arch = std::env::consts::ARCH.into();
    if let Some(slot) = entries.iter_mut().find(|entry| {
        entry.runtime_id == admitted.runtime_id
            && entry.os == admitted.os
            && entry.arch == admitted.arch
    }) {
        *slot = admitted;
    } else {
        entries.push(admitted);
    }
    entries
}

fn remove_unsigned_one_shots(
    entries: &mut Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
) {
    entries.retain(|entry| {
        !matches!(
            entry.runtime_id.as_str(),
            "meta.muse" | "google.agy" | "pi.pi"
        )
    });
}

fn with_signed_one_shots(
    mut entries: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir_identity: &str,
    now: std::time::SystemTime,
) -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
    remove_unsigned_one_shots(&mut entries);
    if let Some(muse) = super::runtime_launch::signed_muse_identity(state, data_dir_identity, now) {
        entries.push(muse);
    }
    #[cfg(target_os = "linux")]
    if let Some(agy) =
        super::runtime_launch::signed_print_identity(state, data_dir_identity, "google.agy", now)
    {
        entries.push(agy);
    }
    #[cfg(target_os = "linux")]
    if let Some(pi) =
        super::runtime_launch::signed_print_identity(state, data_dir_identity, "pi.pi", now)
    {
        entries.push(pi);
    }
    entries
}

#[cfg(windows)]
pub(super) fn windows_launch_registry(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir_identity: &str,
    admitted: &wefton_transports::session_rpc::ReviewedCodexIdentity,
    now: std::time::SystemTime,
) -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
    with_signed_one_shots(launch_registry(admitted), state, data_dir_identity, now)
}

pub(super) fn admitted_identities(
    state: &dyn wefton_state_ports::store::StatePorts,
    data_dir_identity: &str,
    admitted: &wefton_transports::session_rpc::ReviewedCodexIdentity,
    now: std::time::SystemTime,
) -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
    let mut identities = Vec::new();
    if !admitted.runtime_version.is_empty() && !admitted.binary_hash.is_empty() {
        let mut identity = wefton_transports::runtime_identity::RuntimeIdentity::from(admitted);
        identity.os = std::env::consts::OS.to_owned();
        identity.arch = std::env::consts::ARCH.to_owned();
        identities.push(identity);
    }
    if let Some(muse) = super::runtime_launch::signed_muse_identity(state, data_dir_identity, now) {
        identities.push(muse);
    }
    #[cfg(target_os = "linux")]
    if let Some(agy) =
        super::runtime_launch::signed_print_identity(state, data_dir_identity, "google.agy", now)
    {
        identities.push(agy);
    }
    #[cfg(target_os = "linux")]
    if let Some(pi) =
        super::runtime_launch::signed_print_identity(state, data_dir_identity, "pi.pi", now)
    {
        identities.push(pi);
    }
    if let Some(copilot) =
        super::runtime_launch::signed_copilot_identity(state, data_dir_identity, now)
    {
        identities.push(copilot);
    }
    if let Some(grok) = super::runtime_launch::signed_acp(state, data_dir_identity, "xai.grok", now)
    {
        identities.push(grok);
    }
    if let Ok(records) = super::runtime_launch::records(std::path::Path::new(data_dir_identity)) {
        for r in records {
            // Registration has no launch authority. Only the selected
            // identity is hashed by the planner, issuer and pinned binder.
            identities.push(super::runtime_launch::record_identity(&r));
        }
    }
    identities
}

pub struct InstalledLaunchStack {
    pub planner: super::retained_plan::HostRetainedPlanner,
    pub policy: super::current_policy::ScopedCurrentPolicy,
    pub issuer: Arc<super::version_issuer::VersionIssuer>,
    pub registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    pub data_dir_identity: String,
}

pub fn installed_launch_stack(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    data_dir: &std::path::Path,
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    http: Arc<dyn wefton_execution_ports::http::HttpPort>,
    lifecycle: Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
) -> Result<InstalledLaunchStack, WeftonError> {
    let host = wefton_host_state::platform_scope::platform_scope(data_dir)?;
    let data_dir_identity = host.data_dir_identity.clone();
    let admitted = super::runtime_launch::admitted_identity(state.as_ref(), &data_dir_identity);
    #[cfg(windows)]
    let registry =
        windows_launch_registry(state.as_ref(), &data_dir_identity, &admitted, clock.now());
    #[cfg(target_os = "linux")]
    let registry = with_signed_one_shots(
        launch_registry(&admitted),
        state.as_ref(),
        &data_dir_identity,
        clock.now(),
    );
    #[cfg(not(any(windows, target_os = "linux")))]
    let registry = launch_registry(&admitted);
    let identities =
        admitted_identities(state.as_ref(), &data_dir_identity, &admitted, clock.now());
    let mut registry = registry;
    for identity in &identities {
        registry.retain(|e| {
            (&e.runtime_id, &e.os, &e.arch) != (&identity.runtime_id, &identity.os, &identity.arch)
        });
        registry.push(identity.clone());
    }
    let probes = Arc::new(super::scoped_probe_inputs::ScopedReader::new(
        state.clone(),
        clock.clone(),
        registry.clone(),
    ));
    let issuer =
        super::version_issuer::VersionIssuer::new(state.clone(), clock.clone(), probes.clone());
    let issuer = issuer.with_admitted(admitted.clone());
    let issuer = Arc::new(issuer);
    let policy = super::current_policy::ScopedCurrentPolicy::new(state.clone(), host)
        .with_issuer(issuer.clone())
        .with_admitted_identities(identities)
        .with_runtime_roles(super::runtime_roles::RuntimeRoleTable::shipped().clone());
    #[cfg(target_os = "linux")]
    let policy = policy.with_review_checks(
        wefton_review::review_isolation::review_isolation_checks(filesystem, backend),
    );
    #[cfg(not(target_os = "linux"))]
    let _ = (filesystem, backend);
    let planner = super::retained_plan::HostRetainedPlanner::new(
        state.clone(),
        clock.clone(),
        probes,
        issuer.clone(),
        policy.clone(),
        lifecycle,
        http,
    );
    Ok(InstalledLaunchStack {
        planner,
        policy,
        issuer,
        registry,
        data_dir_identity,
    })
}

// gitrepo-reviewed: construct
pub(crate) fn construct(
    state: &StateInputs,
    execution: &ExecutionInputs,
    services: &Arc<ServiceHandles>,
) -> Result<(), WeftonError> {
    let stack = installed_launch_stack(
        state.state.clone(),
        &state.data_dir,
        state.filesystem.clone(),
        execution.clock.clone(),
        execution.backend.clone(),
        execution.http.clone(),
        services.clone(),
    )?;
    let registry = stack.registry;
    let planner = stack.planner;
    let data_dir_identity = stack.data_dir_identity;

    #[cfg(target_os = "linux")]
    let isolated: Arc<dyn IsolatedRuntimePort> =
        match super::n01_process::select_backend(std::env::consts::OS, &state.data_dir)? {
            super::n01_process::BackendKind::Bubblewrap => {
                match super::n01_process::recorded_bubblewrap(&state.data_dir) {
                    Ok(bwrap) => Arc::new(BubblewrapRuntimeLaunch::new(
                        bwrap,
                        state.data_dir.join("runtimes"),
                    )),
                    Err(_) => Arc::new(NoIsolatedLaunch),
                }
            }
            super::n01_process::BackendKind::WindowsMxc => Arc::new(
                super::runtime_isolated::WindowsMxcRuntimeLaunch::new(state.data_dir.clone()),
            ),
        };
    #[cfg(target_os = "windows")]
    let isolated: Arc<dyn IsolatedRuntimePort> = Arc::new(
        super::runtime_isolated::WindowsMxcRuntimeLaunch::new(state.data_dir.clone()),
    );
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let isolated: Arc<dyn IsolatedRuntimePort> = Arc::new(NoIsolatedLaunch);
    let fetch_pin = wefton_storage::st_must_exist::pin_data_dir(&state.data_dir)?;
    let launch_probe = super::launch_probe::LaunchProbe::new(
        state.state.clone(),
        execution.clock.clone(),
        super::host_probe::HostProbePorts {
            probe: execution.probe.clone(),
            isolated,
            list: RuntimeListInputs::production(Arc::new(
                HostFetch::new(execution.http.clone(), state.data_dir.join("runtimes"))
                    .with_pin(&fetch_pin),
            )),
            data_dir_identity,
            registry,
            timeout: std::time::Duration::from_secs(10),
        },
    );
    #[cfg(windows)]
    let (native_execution, windows_factory) = {
        let policy = stack.policy.clone();
        let workspaces = state.state.clone();
        let workspace_clock = execution.clock.clone();
        let workspace_git = execution.git_run.clone();
        let writer_holder = super::retained_plan::install_holder(state.data_dir.clone());
        let projects = state.state.clone();
        let mut native = execution.clone();
        let release = wefton_artifacts::native_version::run_use_lease_release(
            state.state.clone(),
            services.clone(),
            execution.http.clone(),
            execution.clock.clone(),
        );
        let factory = Arc::new(
            wefton_isolation_backends::win_mxc_retained::PolicyBoundWindowsFactory::new(
                move |request, launch, owner| {
                    let current = policy.current_windows_retained(request, launch, owner)?;
                    if current != request.policy {
                        return Err(WeftonError {
                            code: wefton_foundation::core_error::ErrorCode::Forbidden,
                            message: "Windows launch policy changed / Windows 啟動原則已變更"
                                .into(),
                            details: [(
                                "reason".into(),
                                wefton_foundation::core_error::JsonValue::String(
                                    "current_policy_changed".into(),
                                ),
                            )]
                            .into_iter()
                            .collect(),
                        });
                    }
                    Ok(())
                },
            )
            .with_lease_release(release)
            .with_workspace_receipt(move |request, end| {
                if request.policy.role == "reviewer" {
                    let (_, _, assignment) = super::current_policy::review_assignment(
                        workspaces.as_ref(),
                        &request.work,
                    )?;
                    let run = wefton_review::review_copy::reserve_windows_review_launch(
                        workspaces.clone(),
                        workspace_clock.clone(),
                        workspace_git.clone(),
                        request,
                        &assignment,
                        end,
                    )?;
                    let receipt: Arc<dyn WindowsWorkspaceLease> = Arc::new(ReviewerWorkspace(run));
                    return Ok(receipt);
                }
                crate::windows_writer::begin(workspaces.clone(), request, end, &writer_holder)
            })
            .with_worker_channel(super::win_worker_cli::open)
            .with_git_identity(move |request| {
                let project = projects
                    .store()
                    .get("projects", &request.work.project_id)
                    .ok()
                    .flatten();
                let repo = project
                    .as_ref()
                    .and_then(|row| match row.fields.get("repo") {
                        Some(wefton_foundation::core_error::JsonValue::String(repo)) => {
                            Some(repo.as_str())
                        }
                        _ => None,
                    });
                let verified = project.as_ref().and_then(|row| {
                    wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields)
                });
                let whose = match repo {
                    Some(repo) => wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                        verified,
                        std::path::Path::new(repo),
                    ),
                    None => wefton_foundation::git_repo::GitRepo::wefton_made(),
                };
                wefton_process::worktree_git::launch_identity(&whose, &request.work.agent_id)
            }),
        );
        native.retained_backend = Some(Arc::new(super::execution_inputs::AuthorizedMxcFactory {
            services: services.clone(),
            native: factory.clone(),
        }));
        (native, factory)
    };
    #[cfg(windows)]
    let execution = &native_execution;
    let planner = planner.with_launch_probe(launch_probe).with_login_health(
        super::n01_login::RuntimeLoginHealth::new(
            state.state.clone(),
            execution.process.clone(),
            execution.clock.clone(),
            state.data_dir.clone(),
        ),
    );
    #[cfg(windows)]
    let planner = planner.with_install_holder(state.data_dir.clone());
    #[cfg(windows)]
    let planner = planner.with_prepared_muse(Arc::new(
        super::runtime_factories::WindowsMuseStarter(windows_factory),
    ));
    let mod_store = Some(Arc::new(wefton_host_state::mod_store::FileModStore)
        as Arc<dyn wefton_state_ports::mod_store::ModStorePort>);
    #[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
    return wefton_sessions::session_command::construct_with_grant_ports_l1_and_mods(
        state,
        execution,
        services,
        Some(Arc::new(planner)),
        host_resource_provider::provider(state.data_dir.clone()),
        super::seat_folders::for_turns(&state.data_dir),
        super::grant_adapter::load(&state.data_dir, execution.process.clone()),
        Some(Arc::new(super::l1_staging::HostL1Staging)),
        mod_store,
        super::brief_guard::for_data_dir(&state.data_dir),
    );
    #[cfg(not(all(target_os = "linux", feature = "stall-zero-a")))]
    wefton_sessions::session_command::construct_with_l1_staging_and_mods(
        state,
        execution,
        services,
        Some(Arc::new(planner)),
        host_resource_provider::provider(state.data_dir.clone()),
        super::seat_folders::for_turns(&state.data_dir),
        Some(Arc::new(super::l1_staging::HostL1Staging)),
        mod_store,
        super::brief_guard::for_data_dir(&state.data_dir),
    )
}

#[cfg(all(test, target_os = "linux"))]
mod agy_registry_tests {
    #[test]
    fn production_registry_does_not_supply_unsigned_agy() {
        let mut entries = wefton_transports::runtime_identity::production_table()
            .entries()
            .to_vec();
        assert!(entries.iter().any(|entry| entry.runtime_id == "google.agy"));
        super::remove_unsigned_one_shots(&mut entries);
        assert!(!entries.iter().any(|entry| entry.runtime_id == "google.agy"));
    }
}
