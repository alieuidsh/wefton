use std::sync::Arc;
use wefton_cli::compose::{ExecutionFactoryOutput, ServiceFactories};
use wefton_execution_ports::runner_host::RunnerLaunchSnapshot;
use wefton_feature_ports::{
    commands::GlobalContext,
    compose::{BoundService, ServiceGraphProfile, ServiceHandles, bind_service},
};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::compose::StateInputs;

pub(crate) type ExecutionFactory = fn(
    &Arc<ServiceHandles>,
    &GlobalContext,
    &StateInputs,
    Option<&RunnerLaunchSnapshot>,
) -> Result<ExecutionFactoryOutput, WeftonError>;

pub(crate) fn scoped_reader(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
    admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
) -> Arc<dyn wefton_execution_ports::transport::RuntimeProbeInputPort> {
    Arc::new(super::scoped_probe_inputs::ScopedReader::new(
        state,
        clock,
        vec![(&admitted).into()],
    ))
}

fn review_with_checks(
    state: &StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<ServiceHandles>,
) -> Result<(), WeftonError> {
    let check_env = super::n01_check_profile::host_check_environment(state, execution);
    #[cfg(feature = "test-runtime")]
    {
        wefton_review::review_assign::construct_router_with_checks_and_fault(
            state,
            execution,
            services,
            check_env,
            super::n01_login::SignInState::of(state, execution),
            super::constructors::repair_checks(state),
            crate::test_seams::auto_part_fault_point(),
        )
    }
    #[cfg(not(feature = "test-runtime"))]
    {
        wefton_review::review_assign::construct_router_with_checks(
            state,
            execution,
            services,
            check_env,
            super::n01_login::SignInState::of(state, execution),
            super::constructors::repair_checks(state),
        )
    }
}

fn isolation(
    state: &StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<ServiceHandles>,
) -> Result<(), WeftonError> {
    let host = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
    let reviewed = super::n01_sessions::reviewed_identity(state)?;
    let admitted = super::n01_sessions::admitted_identities(
        state.state.as_ref(),
        &host.data_dir_identity,
        &reviewed,
        execution.clock.now(),
    );
    let probes = Arc::new(super::scoped_probe_inputs::ScopedReader::new(
        state.state.clone(),
        execution.clock.clone(),
        admitted.clone(),
    ));
    let issuer = super::version_issuer::VersionIssuer::new(
        state.state.clone(),
        execution.clock.clone(),
        probes,
    );
    let issuer = issuer.with_admitted(reviewed.clone());
    let issuer = Arc::new(issuer);
    let resolver =
        super::current_policy::ScopedCurrentPolicy::new(state.state.clone(), host.clone())
            .with_issuer(issuer)
            .with_admitted_identities(admitted)
            .with_runtime_roles(super::runtime_roles::RuntimeRoleTable::shipped().clone());
    #[cfg(target_os = "linux")]
    let resolver =
        resolver.with_review_checks(wefton_review::review_isolation::review_isolation_checks(
            state.filesystem.clone(),
            execution.backend.clone(),
        ));
    let coordinator = Arc::new(
        wefton_isolation::launch::isolation_coordinator(
            execution.backend.clone(),
            state.state.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
        )
        .with_current_policy(Arc::new(resolver)),
    );
    bind_service(services, BoundService::Isolation(coordinator.clone()))?;
    bind_service(services, BoundService::Authorization(coordinator))
}

pub fn discovery_capture() -> std::sync::Arc<dyn wefton_models::models_sync_exec::DiscoveryCapture>
{
    use wefton_contracts::turn_contract::{CancellationRequest, CancellationState};
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    use wefton_models::models_sync_exec::{
        DiscoveryCapture, DiscoveryCaptureOutcome, DiscoveryCaptureRequest,
    };
    use wefton_transports::captured_child::{
        CaptureObserver, CaptureOutcome, CaptureRequest, TransportEventMark, run_captured,
    };

    struct NeverCancelled;
    impl CancellationState for NeverCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn cancellation(&self) -> Option<CancellationRequest> {
            None
        }
    }

    struct NoObserver;
    impl CaptureObserver for NoObserver {
        fn on_activity(&mut self) {}
        fn on_stderr(&mut self, _: &str) -> bool {
            false
        }
        fn on_event(&mut self, _: &JsonValue) {}
        fn on_transport_event(&mut self, _: &TransportEventMark) {}
        fn is_final_result(&mut self, _: &str) -> bool {
            false
        }
        fn on_result(&mut self) -> bool {
            false
        }
    }

    struct TransportsCapture;
    impl DiscoveryCapture for TransportsCapture {
        fn hold_runtime(
            &self,
            root: &std::path::Path,
            entry: &wefton_feature_ports::plugins::ManifestEntry,
        ) -> Option<(String, Box<dyn Send>)> {
            use wefton_isolation_backends::run_lease_sync::{HeldProgram, InstalledStart};
            let path = std::path::Path::new(entry.path.as_deref()?);
            let install = wefton_host_state::run_locks::install_for_digest(&entry.digest)?;
            let held = HeldProgram::hold(
                &InstalledStart {
                    data_dir: root.to_path_buf(),
                    runtime: entry.id.clone(),
                    install,
                },
                path.to_path_buf(),
            )
            .ok()?;
            #[cfg(target_os = "linux")]
            {
                // An updater can replace its own install. This catalogue
                // reads from the private package copy already admitted.
                let root = super::runtime_snapshot::snapshots_dir(root);
                if !path.starts_with(&root) || path.canonicalize().ok()? != path {
                    return None;
                }
            }
            if super::host_pin::path_has_reparse(held.path()) {
                return None;
            }
            let file = super::host_pin::open_nonblocking(held.path()).ok()?;
            let meta = file.metadata().ok()?;
            if !meta.is_file()
                || meta.len() > 1024 * 1024 * 1024
                || !super::host_pin::file_matches_path(&file, held.path())
            {
                return None;
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let hash = super::host_pin::hash_handle_with_deadline(&file, deadline).ok()?;
            if hash != entry.digest || !super::host_pin::file_matches_path(&file, held.path()) {
                return None;
            }
            let launch = super::host_pin::launch_for(&file, held.path()).ok()?;
            Some((launch, Box::new((held, file))))
        }

        fn capture(
            &self,
            request: &DiscoveryCaptureRequest<'_>,
        ) -> Result<DiscoveryCaptureOutcome, WeftonError> {
            let capture = CaptureRequest {
                command: request.command.to_owned(),
                argv: request.argv.to_vec(),
                cwd: request.cwd.to_path_buf(),
                env: request.exact_env.clone(),
                exact_env: true,
                input: None,
                timeout_ms: request.timeout_ms,
                spawn_timeout_ms: request.spawn_timeout_ms,
                max_output_bytes: Some(request.max_output_bytes),
                result_grace_ms: 0,
                stop_on_result: false,
                result_is_json: false,
                result_event: None,
                event_type_field: None,
                fallback_type_field: None,
            };
            let result = run_captured(
                request.process,
                request.parent_env,
                &capture,
                &NeverCancelled,
                &mut NoObserver,
            )?;
            Ok(match result.outcome {
                CaptureOutcome::Exited => DiscoveryCaptureOutcome::Exited {
                    exit_code: result.exit_code,
                    stdout: result.stdout,
                    stderr_tail: result.stderr_tail,
                },
                CaptureOutcome::TimedOut => DiscoveryCaptureOutcome::TimedOut,
                CaptureOutcome::OutputLimit => DiscoveryCaptureOutcome::OutputLimit,
                _ => DiscoveryCaptureOutcome::Failed {
                    stderr_tail: result.stderr_tail,
                },
            })
        }
    }

    std::sync::Arc::new(TransportsCapture)
}

fn models(
    state: &StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<ServiceHandles>,
) -> Result<(), WeftonError> {
    let mut discovered = Vec::new();
    let root = &state.data_dir;
    for row in super::runtime_launch::records(root).unwrap_or_default() {
        if let Ok(manifest) = super::runtime_launch::catalog_manifest(root, &row) {
            let no_switch = manifest.models.kind == "none";
            let ids = if no_switch {
                vec!["runtime-default".into()]
            } else {
                row.models
            };
            for model in ids {
                discovered.push(wefton_feature_ports::models::SpawnCatalogEntry {
                    runtime: row.runtime_id.clone(),
                    cli_id: (!no_switch).then(|| model.clone()),
                    model,
                    efforts: wefton_transports::acp_manifest::offered_efforts(&manifest).to_vec(),
                    tier: None,
                });
            }
        }
    }
    let catalog = wefton_models::models_catalog::model_catalog_service(
        state.state.clone(),
        services.clone(),
        services.clone(),
        execution.backend.clone(),
    )
    .with_community_models(discovered)
    .with_executor(wefton_models::models_sync_exec::DiscoveryExecutor {
        clock: execution.clock.clone(),
        process: execution.process.clone(),
        capture: discovery_capture(),
        environment: execution.child_environment.clone(),
        cwd: state.data_dir.clone(),
        data_dir: state.data_dir.clone(),
        #[cfg(target_os = "linux")]
        acp_session: Some(Arc::new(super::acp_discovery::SessionListProbe::new(
            state.state.clone(),
        ))),
        #[cfg(not(target_os = "linux"))]
        acp_session: None,
    });
    #[cfg(target_os = "linux")]
    let catalog = {
        let inner = state.state.clone();
        catalog.with_reviewed_discovery(Box::new(move |id| {
            super::acp_discovery::reviewed(inner.as_ref(), id)
        }))
    };
    // The person's API routes ride as pi models, so spawn, dispatch
    // and session checks validate `--model <route>` against them.
    // Linux only: the api-route command and its stored routes exist
    // only there; elsewhere the catalog stands alone.
    let models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService> =
        std::sync::Arc::new(catalog);
    #[cfg(target_os = "linux")]
    let models = std::sync::Arc::new(crate::api_route_command::PiRouteModels::wrap(
        models,
        state.data_dir.clone(),
    ));
    bind_service(services, BoundService::Models(models))
}

pub(crate) fn factories(execution: ExecutionFactory) -> ServiceFactories {
    factories_with(execution, isolation)
}

pub(crate) fn windows_factories() -> ServiceFactories {
    factories_with_execution(
        std::sync::Arc::new(windows_execution),
        isolation,
        usage,
        false,
    )
}

pub(super) fn oneshot_audit(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
) -> wefton_isolation_backends::win_launch::OneShotAudit {
    use wefton_foundation::core_error::JsonValue;
    Arc::new(move |event| {
        let data = JsonValue::Object(std::collections::BTreeMap::from([
            ("identity".into(), JsonValue::String(event.identity.into())),
            (
                "grants".into(),
                JsonValue::Array(
                    event
                        .grants
                        .iter()
                        .cloned()
                        .map(JsonValue::String)
                        .collect(),
                ),
            ),
        ]));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "system:sandbox",
            event.action,
            &JsonValue::String(event.identity.into()),
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        state.audit().append(&event, &mut |_| {}).map(|_| ())
    })
}

fn windows_execution(
    services: &Arc<ServiceHandles>,
    _context: &GlobalContext,
    state: &StateInputs,
    runner: Option<&RunnerLaunchSnapshot>,
) -> Result<ExecutionFactoryOutput, WeftonError> {
    let _ = (services, runner);
    // Red-list entries a launch that ended without release (crash, kill) left behind are
    // removed before anything else runs. A failure is not fatal here: every launch reconciles
    // again under the ledger lock and refuses, naming the cause, while the ledger is damaged.
    // Window-station entries of such a launch are settled the same way.
    #[cfg(windows)]
    {
        let _ = wefton_isolation_backends::win_red_list::reconcile(&state.data_dir);
        let _ = wefton_isolation_backends::win_red_list::window_ledger::reconcile(&state.data_dir);
    }
    let parent: wefton_contracts::child_env::ChildEnvironment = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    // Same as the daemon spawn on Linux: exactly the person's folder
    // variables, read from the one list, never inherited by helpers from
    // the base allowlist.
    let daemon_vars: Vec<String> = wefton_contracts::child_env::PERSON_FOLDER_VAR_NAMES
        .iter()
        .map(|name| name.to_string())
        .collect();
    let parent = wefton_contracts::child_env::allowlisted_env(
        &parent,
        &Default::default(),
        &daemon_vars,
        &[],
    )?;
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = Arc::new(
        wefton_process::tree_supervision::native_tree_supervisor(false),
    );
    let admitted = super::n01_sessions::reviewed_identity(state)?;
    #[cfg(windows)]
    let probe_inputs = Arc::new(super::scoped_probe_inputs::ScopedReader::new(
        state.state.clone(),
        clock.clone(),
        super::n01_sessions::windows_launch_registry(
            state.state.as_ref(),
            &wefton_host_state::platform_scope::platform_scope(&state.data_dir)?.data_dir_identity,
            &admitted,
            std::time::SystemTime::now(),
        ),
    ));
    #[cfg(not(windows))]
    let probe_inputs = scoped_reader(state.state.clone(), clock.clone(), admitted.clone());
    let backend: Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend> = Arc::new(
        wefton_isolation_backends::win_launch::WindowsDataBackend::new(state.data_dir.clone())
            .with_audit(oneshot_audit(state.state.clone())),
    );
    #[cfg(windows)]
    let transports = {
        let mut registry = super::runtime_factories::RuntimeFactoryRegistry::default();
        registry.register(Box::new(super::runtime_factories::CodexFactory {
            process: process.clone(),
            parent: parent.clone(),
            clock: clock.clone(),
            probe: probe_inputs.clone(),
            admitted: admitted.clone(),
        }))?;
        if let Some(muse) = super::runtime_factories::muse_factory(&parent, &admitted)? {
            registry.register(Box::new(muse))?;
        }
        registry.production_routers()?
    };
    #[cfg(not(windows))]
    let transports = Vec::new();
    let inputs = wefton_execution_ports::compose::ExecutionInputs {
        process,
        probe: Arc::new(wefton_process::runtime_probe::LocalExecutableProbe),
        backend,
        retained_backend: None,
        verification_probe: None,
        registration: Arc::new(wefton_host_state::registration::HostRegistrationWriter),
        http: Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
        clock: clock.clone(),
        platform_scope: wefton_host_state::platform_scope::platform_scope(&state.data_dir)?,
        transports,
        status_exclusion: Arc::new(wefton_process::worktree_git::StatusExclusionAdapter),
        child_environment: super::runtime_fetch::runner_child_environment(parent),
        git_run: Arc::new(wefton_process::worktree_git::GitRunAdapter),
        runner_host: Arc::new(wefton_process::native_runner_host(None)?),
        os_events: Arc::new(wefton_process::lifecycle_events::NativeOsEventSource),
        runtime_probe_inputs: probe_inputs,
    };
    Ok((inputs, Vec::new()))
}

pub(crate) fn factories_with_boxed(
    execution: wefton_cli::compose::ExecutionFactory,
    usage_owner: wefton_cli::compose::ServiceConstructor,
) -> ServiceFactories {
    factories_with_execution(execution, isolation, usage_owner, false)
}

pub(crate) fn factories_with(
    execution: ExecutionFactory,
    isolation_owner: wefton_cli::compose::ServiceConstructor,
) -> ServiceFactories {
    factories_with_execution(
        std::sync::Arc::new(execution),
        isolation_owner,
        usage,
        false,
    )
}

/// The execution composition of the build target: the one `with_services` uses there.
#[cfg(any(target_os = "linux", windows))]
fn platform_execution() -> wefton_cli::compose::ExecutionFactory {
    #[cfg(target_os = "linux")]
    let execution: ExecutionFactory = super::execution_inputs::create;
    #[cfg(windows)]
    let execution: ExecutionFactory = windows_execution;
    Arc::new(execution)
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn preview_factories() -> ServiceFactories {
    factories_with_execution(platform_execution(), isolation, usage, true)
}

fn factories_with_execution(
    execution: wefton_cli::compose::ExecutionFactory,
    isolation_owner: wefton_cli::compose::ServiceConstructor,
    usage_owner: wefton_cli::compose::ServiceConstructor,
    preview: bool,
) -> ServiceFactories {
    factories_with_state(
        execution,
        isolation_owner,
        usage_owner,
        if preview {
            super::state_inputs::preview_inputs
        } else {
            super::state_inputs::state_inputs
        },
    )
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn update_check_factories() -> ServiceFactories {
    factories_with_state(
        platform_execution(),
        isolation,
        usage,
        super::setup_fetch_ports::update_check_state,
    )
}

fn factories_with_state(
    execution: wefton_cli::compose::ExecutionFactory,
    isolation_owner: wefton_cli::compose::ServiceConstructor,
    usage_owner: wefton_cli::compose::ServiceConstructor,
    state: fn(
        &GlobalContext,
        &Arc<ServiceHandles>,
    ) -> Result<wefton_cli::compose::StateFactoryOutput, WeftonError>,
) -> ServiceFactories {
    let selected = [
        "Agents",
        "Plugins",
        "Messages",
        "Review",
        "Projects",
        "Service",
        "Usage",
        "Models",
        "Sessions",
        "Lifecycle",
        "Isolation",
        "Maintenance",
    ];
    let constructors: Vec<_> = super::registered_constructors()
        .into_iter()
        .filter(|(name, _)| selected.contains(name))
        .map(|(name, constructor)| match name {
            "Isolation" => isolation_owner,
            "Sessions" => super::n01_sessions::construct as wefton_cli::compose::ServiceConstructor,
            "Models" => models,
            "Review" => review_with_checks as wefton_cli::compose::ServiceConstructor,
            "Usage" => usage_owner,
            _ => constructor,
        })
        .collect();
    wefton_cli::compose::with_profile(
        wefton_cli::compose::service_factories(state, execution, constructors, 32),
        ServiceGraphProfile::N01,
    )
}

// Default discovery can display an unknown pool from a copied registry.
// Only a current admission in this data directory may run a usage command.
pub(crate) fn usage(
    state: &StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<ServiceHandles>,
) -> Result<(), WeftonError> {
    wefton_usage::pacing_compose::construct_with_authorization(
        state,
        execution,
        services,
        Some(usage_authorization(state, execution)?),
    )
}

pub(crate) fn usage_authorization(
    state: &StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
) -> Result<Arc<wefton_usage::read_query::SourceAuthorization>, WeftonError> {
    let host = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
    #[cfg(target_os = "linux")]
    let data_dir = state.data_dir.clone();
    let store = state.state.clone();
    let clock = execution.clock.clone();
    let authorize = move |binding: &wefton_contracts::usage_records::UsageBinding| {
        let runtime = binding.runtime_or_route_id.as_str();
        let missing = || Some("usage_source_executable_missing".to_string());
        let unverified = || Some("usage_source_unverified".to_string());
        let Some(exe) = binding.statuses.get("executable") else {
            return missing();
        };
        let path = std::path::Path::new(exe);
        if !path.is_absolute() || !path.is_file() {
            return missing();
        }
        let expected = match runtime {
            "openai.codex" => match super::runtime_launch::resolve_admitted(
                store.as_ref(),
                &host.data_dir_identity,
                &super::runtime_fetch::RuntimeListInputs::production(Arc::new(
                    super::runtime_fetch::NoFetch,
                )),
                runtime,
                clock.now(),
            ) {
                Ok(identity) => identity.executable_sha256,
                Err(_) => return unverified(),
            },
            "meta.muse" => match super::runtime_launch::signed_muse_identity(
                store.as_ref(),
                &host.data_dir_identity,
                clock.now(),
            ) {
                Some(identity) => identity.binary_hash,
                None => return unverified(),
            },
            "xai.grok" | "github.copilot" => match super::runtime_launch::signed_acp(
                store.as_ref(),
                &host.data_dir_identity,
                runtime,
                clock.now(),
            ) {
                Some(identity) => identity.binary_hash,
                None => return unverified(),
            },
            #[cfg(target_os = "linux")]
            "google.agy" => match super::runtime_launch::signed_print_identity(
                store.as_ref(),
                &host.data_dir_identity,
                runtime,
                clock.now(),
            ) {
                Some(identity) => identity.binary_hash,
                None => return unverified(),
            },
            _ => return unverified(),
        };
        let admitted = expected.len() == 64
            && binding.statuses.get("digest") == Some(&expected)
            && super::version_issuer::digest(
                path,
                std::time::Instant::now() + std::time::Duration::from_secs(5),
            )
            .as_ref()
                == Some(&expected);
        if !admitted {
            return unverified();
        }
        // A probe on Linux holds the runtime's sign-in: beside a turn where
        // that is safe, or between turns when no turn is active.
        #[cfg(target_os = "linux")]
        if !probe_may_hold_sign_in_for_binding(
            runtime,
            binding.current_turn.is_some(),
            &|rt: &str| super::platform_check::runtime_login_present(&data_dir, rt),
        ) {
            let (beside, _) = wefton_usage_rules::read_parse::probe_beside_turns(runtime);
            let between = wefton_usage_rules::read_parse::read_between_turns(runtime);
            if !beside && !between {
                return Some("usage_source_turn_reported".to_string());
            }
            if binding.current_turn.is_some() {
                return Some("usage_source_turn_active".to_string());
            }
            if !super::platform_check::runtime_login_present(&data_dir, runtime) {
                return Some("usage_source_not_signed_in".to_string());
            }
            return unverified();
        }
        None
    };
    Ok(Arc::new(authorize))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn g36_usage_verifier_uses_injected_clock_for_all_readers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::SystemTime;
    struct Clock(AtomicUsize);
    impl wefton_execution_ports::clock::ClockPort for Clock {
        fn now(&self) -> SystemTime {
            self.0.fetch_add(1, Ordering::SeqCst);
            SystemTime::UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {
            unreachable!()
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            unreachable!()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let ctx = GlobalContext {
        data_dir: dir.path().to_owned(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let set = wefton_cli::compose::compose(&crate::n01_service_factories(), &ctx, None)
        .unwrap_or_else(|e| panic!("{}", e.cause.message));
    let mut execution = set.execution_inputs().unwrap().clone();
    let clock = Arc::new(Clock(AtomicUsize::new(0)));
    execution.clock = clock.clone();
    let authorize = usage_authorization(set.state_inputs().unwrap(), &execution).unwrap();
    for runtime in [
        "meta.muse",
        "openai.codex",
        "xai.grok",
        "google.agy",
        "github.copilot",
    ] {
        let binding = wefton_contracts::usage_records::UsageBinding {
            project_id: "p".into(),
            runtime_or_route_id: runtime.into(),
            opaque_source_binding: "source".into(),
            pool_model_associations: vec![],
            selected_at: SystemTime::UNIX_EPOCH,
            assigned_at: None,
            statuses: [("executable".into(), "/bin/true".into())].into(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        };
        assert!(authorize(&binding).is_some());
        assert_eq!(clock.0.swap(0, Ordering::SeqCst), 1, "{runtime}");
    }
}

#[cfg(target_os = "linux")]
fn probe_may_hold_sign_in(runtime: &str, signed_in: &dyn Fn(&str) -> bool) -> bool {
    wefton_usage_rules::read_parse::probe_beside_turns(runtime).0 && signed_in(runtime)
}

#[cfg(target_os = "linux")]
fn probe_may_hold_sign_in_for_binding(
    runtime: &str,
    turn_active: bool,
    signed_in: &dyn Fn(&str) -> bool,
) -> bool {
    probe_may_hold_sign_in(runtime, signed_in)
        || (wefton_usage_rules::read_parse::read_between_turns(runtime)
            && !turn_active
            && signed_in(runtime))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_probe_is_given_a_sign_in_only_where_it_is_safe_and_signed_in() {
    assert!(probe_may_hold_sign_in("openai.codex", &|_| true));
    assert!(!probe_may_hold_sign_in("openai.codex", &|_| false));
    for runtime in [
        "meta.muse",
        "xai.grok",
        "google.agy",
        "github.copilot",
        "pi.pi",
    ] {
        assert!(!probe_may_hold_sign_in(runtime, &|_| true), "{runtime}");
    }
    // Between-turns readers hold the sign-in only between turns, signed in.
    for runtime in ["xai.grok", "google.agy", "github.copilot"] {
        assert!(probe_may_hold_sign_in_for_binding(runtime, false, &|_| {
            true
        }));
        assert!(!probe_may_hold_sign_in_for_binding(runtime, true, &|_| {
            true
        }));
        assert!(!probe_may_hold_sign_in_for_binding(runtime, false, &|_| {
            false
        }));
    }
}
