use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    InstallationLease, LeaseOperation, LeasePurpose, LeaseRequest,
};
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformScope};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::transport::{ScopedRuntimeProbeContext, ScopedRuntimeProbeInputPort};
use wefton_feature_ports::isolation::RetainedLaunchOwner;
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_feature_ports::updates::UpdateService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation::current_policy::CurrentPolicy;
use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};
use wefton_state_ports::store::StatePorts;

const CLEANUP_BUDGET_MS: u64 = 30_000;
const INTERFACE: &str = "S15-IF-2";

type UpdatesFor = dyn Fn(&PlatformScope) -> Arc<dyn UpdateService> + Send + Sync;

/// Runtimes whose mid-turn `AuthFailed` is retried with a fresh copy
/// instead of waiting for the person at once: way A (stripped copies,
/// renewed outside by one forced renewal) and private copies (Muse,
/// Grok, Copilot: another seat's take-back lands in the holder, and the
/// start gate goes on once its bytes moved, so one retry with the fresh
/// copy passes by itself). Asked of the ONE vendor table.
#[cfg(target_os = "linux")]
fn sign_in_retries_fresh(runtime: &str) -> bool {
    wefton_isolation_backends::login_holder::is_stripped_copy(runtime)
        || wefton_isolation_backends::login_holder::seat_mode(runtime)
            == Some(wefton_isolation_backends::login_holder::SeatMode::PrivateCopy)
}

fn refuse(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "retained launch plan unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

pub(crate) fn host_install_id(probe: &ScopedRuntimeProbeContext) -> Result<String, WeftonError> {
    wefton_host_state::run_locks::install_for_digest(&probe.binary_hash)
        .ok_or_else(|| refuse(ErrorCode::PluginNotReady, "retained_install_unknown"))
}

/// A live process of this data folder's install (its environment SID), if any.
#[cfg(windows)]
pub(crate) fn install_holder(
    data_dir: std::path::PathBuf,
) -> wefton_artifacts::native_lease::InstallHolder {
    Arc::new(move || {
        use wefton_isolation_backends::win_rt_acl::ops;
        let environment = ops::probe_launch_sids(&data_dir)?
            .map(|(_, environment, _)| environment)
            .ok_or_else(|| refuse(ErrorCode::Conflict, "sandbox_setup_required"))?;
        let holders =
            wefton_process::win_process::install_sid_holders(std::slice::from_ref(&environment))?;
        Ok(holders.first().map(|(_, pid)| *pid))
    })
}

pub struct HostRetainedPlanner {
    state: Arc<dyn StatePorts>,
    clock: Arc<dyn ClockPort>,
    probes: Arc<dyn ScopedRuntimeProbeInputPort>,
    issuer: Arc<super::version_issuer::VersionIssuer>,
    policy: super::current_policy::ScopedCurrentPolicy,
    updates: Arc<UpdatesFor>,
    install_holder: Arc<std::sync::OnceLock<wefton_artifacts::native_lease::InstallHolder>>,
    launch_probe: Option<super::launch_probe::LaunchProbe>,
    login_health: Option<super::n01_login::RuntimeLoginHealth>,
    #[cfg(windows)]
    prepared_muse:
        Option<Arc<dyn wefton_execution_ports::isolation_backend::PreparedMuseBinderFactory>>,
}

impl HostRetainedPlanner {
    #[cfg(any(target_os = "linux", windows))]
    fn review_copies(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> wefton_review::review_copy::ReviewCopies {
        wefton_review::review_copy::archive_copy::review_copies_with_git(
            self.state.clone(),
            work.project_id.clone(),
            self.clock.clone(),
            Arc::new(wefton_process::worktree_git::GitRunAdapter),
        )
    }

    pub fn new(
        state: Arc<dyn StatePorts>,
        clock: Arc<dyn ClockPort>,
        probes: Arc<dyn ScopedRuntimeProbeInputPort>,
        issuer: Arc<super::version_issuer::VersionIssuer>,
        policy: super::current_policy::ScopedCurrentPolicy,
        lifecycle: Arc<dyn LifecycleService>,
        http: Arc<dyn wefton_execution_ports::http::HttpPort>,
    ) -> Self {
        let updates_state = state.clone();
        let updates_clock = clock.clone();
        let install_holder = Arc::new(std::sync::OnceLock::new());
        let holder = Arc::clone(&install_holder);
        Self {
            state,
            clock,
            probes,
            issuer,
            policy,
            launch_probe: None,
            login_health: None,
            #[cfg(windows)]
            prepared_muse: None,
            install_holder,
            updates: Arc::new(move |scope| {
                let service = wefton_artifacts::native_version::launch_update_service(
                    updates_state.clone(),
                    scope.clone(),
                    lifecycle.clone(),
                    http.clone(),
                    updates_clock.clone(),
                );
                match holder.get() {
                    Some(probe) => Arc::new(service.with_install_holder(probe.clone())),
                    None => Arc::new(service),
                }
            }),
        }
    }

    #[cfg(windows)]
    pub(crate) fn with_install_holder(self, data_dir: std::path::PathBuf) -> Self {
        let _ = self.install_holder.set(install_holder(data_dir));
        self
    }

    pub(crate) fn with_launch_probe(mut self, probe: super::launch_probe::LaunchProbe) -> Self {
        self.launch_probe = Some(probe);
        self
    }

    pub(crate) fn with_login_health(
        mut self,
        health: super::n01_login::RuntimeLoginHealth,
    ) -> Self {
        self.login_health = Some(health);
        self
    }

    fn install_generation(
        &self,
        project: &str,
        runtime: &str,
        install: &str,
    ) -> Result<Option<u64>, WeftonError> {
        let store = self.state.project_store(project)?;
        let Some(record) = store.get("native-leases", &format!("{runtime}--{install}"))? else {
            return Ok(None);
        };
        match record.fields.get("install_generation") {
            None => Ok(Some(0)),
            Some(JsonValue::Number(JsonNumber::Unsigned(generation))) => Ok(Some(*generation)),
            Some(JsonValue::Number(JsonNumber::Signed(generation))) => {
                u64::try_from(*generation).map(Some).map_err(|_| {
                    refuse(
                        ErrorCode::IntegrityFailure,
                        "retained_generation_unreadable",
                    )
                })
            }
            _ => Err(refuse(
                ErrorCode::IntegrityFailure,
                "retained_generation_unreadable",
            )),
        }
    }

    #[cfg(windows)]
    pub(super) fn with_prepared_muse(
        mut self,
        factory: Arc<dyn wefton_execution_ports::isolation_backend::PreparedMuseBinderFactory>,
    ) -> Self {
        self.prepared_muse = Some(factory);
        self
    }

    fn plan_lease(
        &self,
        need: &RetainedLaunchNeed<'_>,
        prepared: bool,
    ) -> Result<LeaseRequest, WeftonError> {
        let work = need.work;
        #[cfg(target_os = "linux")]
        if wefton_contracts::acp_manifest_facts::uses_generic_acp(&need.open.runtime_id)
            && !wefton_contracts::acp_manifest_facts::generic_acp_mode(
                std::env::consts::OS,
                &need.open.mode,
            )
        {
            return Err(super::current_policy::agent_refusal(
                "role",
                &need.open.runtime_id,
            ));
        }
        if work.runtime_id.starts_with("unverified.") {
            super::runtime_launch::checked_plan(
                self.state.as_ref(),
                &work.scope.data_dir_identity,
                &work.runtime_id,
                self.clock.now(),
            )?;
        }
        self.policy
            .preflight_launch(&work.scope, &need.open.scope, &need.open.runtime_id)?;
        #[cfg(windows)]
        self.policy.check_network_precondition(
            &work.scope,
            &need.open.scope,
            &need.open.runtime_id,
        )?;
        #[cfg(any(windows, target_os = "linux"))]
        self.policy.check_egress_precondition(
            &work.scope,
            &need.open.scope,
            &need.open.runtime_id,
        )?;
        if let Some(launch_probe) = &self.launch_probe {
            launch_probe.ensure(&need.open.scope, &need.open.runtime_id)?;
        }
        let probe = self
            .probes
            .context(&need.open.scope, &need.open.runtime_id)?;
        let install_id = host_install_id(&probe)?;
        let project = work
            .scope
            .project_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| refuse(ErrorCode::InvalidInput, "retained_scope_project_missing"))?;
        let generation = self.install_generation(project, &work.runtime_id, &install_id)?;
        let now = self.clock.now();
        let valid_ms = need
            .deadline
            .remaining_ms
            .checked_add(CLEANUP_BUDGET_MS)
            .ok_or_else(|| refuse(ErrorCode::InvalidInput, "retained_deadline_out_of_range"))?;
        let since_epoch = now
            .checked_add(Duration::from_millis(valid_ms))
            .and_then(|end| end.duration_since(UNIX_EPOCH).ok())
            .ok_or_else(|| refuse(ErrorCode::InvalidInput, "retained_clock_unavailable"))?;
        let expires_at_utc = UNIX_EPOCH
            + Duration::from_millis(
                u64::try_from(since_epoch.as_millis())
                    .map_err(|_| refuse(ErrorCode::InvalidInput, "retained_clock_unavailable"))?,
            );
        let stamp = now
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let attempt = format!("{}/{}", work.run_id, work.attempt_id);
        let reason_code = "session_retained_launch".to_string();
        let lease = InstallationLease {
            interface_revision: INTERFACE.into(),
            schema_version: 1,
            request_id: format!("lease-req:{attempt}:{stamp}"),
            scope: work.scope.clone(),
            reason_code: reason_code.clone(),
            lease_id: format!("lease:{}:{}:{stamp}", work.run_id, work.attempt_id),
            runtime_id: work.runtime_id.clone(),
            install_id,
            version_identity_ref: probe.evidence_ref.clone(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "session-owner".into(),
            owner_epoch: work.owner_epoch,
            // The grant assigns the lease number itself, inside its own
            // transaction; the plan carries the install and its generation.
            fencing_revision: 0,
            expires_at_utc,
            operation_id: need.deadline.operation_id.clone(),
        };
        Ok(LeaseRequest {
            interface_revision: INTERFACE.into(),
            schema_version: 1,
            request_id: format!("lease-acquire:{attempt}:{stamp}"),
            scope: work.scope.clone(),
            reason_code,
            operation: LeaseOperation::Acquire,
            lease,
            expected_fencing_revision: 0,
            expected_install_generation: generation,
            work_identity_ref: Some(format!("work:{attempt}")),
            tree_identity_ref: (!prepared).then(|| format!("tree:{attempt}")),
            deadline: need.deadline.clone(),
        })
    }

    fn plan_spawn(
        &self,
        need: &RetainedLaunchNeed<'_>,
        owner: &dyn RetainedLaunchOwner,
        (profile_ref, argv_template_ref): (String, String),
    ) -> Result<BackendSpawnRequest, WeftonError> {
        let work = need.work;
        let open = need.open;
        let issued = self
            .issuer
            .issue_retained(&work.scope, &open.scope, owner, &need.deadline)?;
        let policy =
            self.policy
                .current_retained(&work.scope, &open.scope, owner, &need.deadline)?;
        #[cfg(windows)]
        if !matches!(policy.approved_root_identities.as_slice(), [pinned]
            if open.cwd.to_str().is_some_and(|cwd|
                wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(cwd)
                    == wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(pinned)))
        {
            return Err(refuse(ErrorCode::Forbidden, "retained_work_root_mismatch"));
        }
        if policy.role == "reviewer"
            && wefton_isolation_backends::win_mxc_plan::check_reviewer_workspace(
                &policy.role,
                &policy.work_access,
                &policy.approved_root_identities,
                &policy.review_roots,
                (!cfg!(windows)).then_some(open.cwd.as_path()),
            )
            .is_err()
        {
            let mut error = refuse(ErrorCode::Forbidden, "retained_review_workspace_mismatch");
            error
                .details
                .insert("field".into(), JsonValue::String("reviewCopy.dir".into()));
            return Err(error);
        }
        // Failover: the selected account login travels with the launch; an unknown reference is
        // refused before any bind or spawn, so a turn never runs on the ambient login instead.
        wefton_transports::account_login::resolve_account_login_dir(&open.account_login_ref)?;
        let attempt = format!("{}/{}", work.run_id, work.attempt_id);
        Ok(BackendSpawnRequest {
            interface_revision: INTERFACE.into(),
            schema_version: 1,
            request_id: format!("spawn:{attempt}:{}", issued.lease.lease_id),
            scope: work.scope.clone(),
            reason_code: "session_retained_launch".into(),
            work: work.clone(),
            parent_tree: None,
            version: issued.version,
            lease: issued.lease,
            policy,
            profile_ref,
            runtime_id: open.runtime_id.clone(),
            mode: open.mode.clone(),
            argv_template_ref,
            transient_input_ref: format!("retained-stdio:{attempt}"),
            deadline: need.deadline.clone(),
            cancel_ref: open.cancellation_ref.clone(),
            account_login_ref: open.account_login_ref.clone(),
            model: open.model.clone(),
            effort: open.effort.clone(),
            session_id: open.session_id.clone(),
            compact: open.compact,
        })
    }
}

fn fallback_in_list(
    list: &wefton_contracts::runtime_list::document::ListDocument,
    admitted: &wefton_contracts::runtime_list::resolve::ResolvedIdentity,
    os: &str,
    arch: &str,
    retired: &str,
) -> Option<String> {
    list.block(&admitted.runtime_id)
        .and_then(|block| {
            block
                .row_by_version(&admitted.version, os, arch)
                .ok()
                .flatten()
        })
        .filter(|row| row.executable.sha256 == admitted.executable_sha256)
        .and_then(|row| row.fallback_models.as_ref())
        .filter(|models| models.default != retired)
        .map(|models| models.default.clone())
}

pub(super) fn admitted_model_fallback(
    state: &dyn StatePorts,
    now: std::time::SystemTime,
    runtime: &str,
    retired: &str,
) -> Option<String> {
    use super::runtime_fetch::{NoFetch, RuntimeListInputs, cached_list};
    // Pi's model is an explicit API route. Changing it here could bill
    // a different provider. Community manifests have their own policy.
    if runtime == "pi.pi" || runtime.starts_with("unverified.") {
        return None;
    }
    let root = state.filesystem().bound_data_root().ok()?;
    let inputs = RuntimeListInputs::try_production(Arc::new(NoFetch)).ok()?;
    let list = cached_list(&inputs, state, now).ok()?;
    let admitted = super::runtime_launch::resolve_admitted_from_list(
        state,
        &root.to_string_lossy(),
        &inputs,
        runtime,
        &list,
    )
    .ok()?;
    fallback_in_list(&list, &admitted, inputs.os, inputs.arch, retired)
}

impl RetainedLaunchPlanner for HostRetainedPlanner {
    fn worker_repair(
        &self,
        project: &str,
        worker: &str,
        task: &str,
        review: &str,
    ) -> Option<String> {
        wefton_review::review_record::worker_repair(
            self.state.as_ref(),
            project,
            worker,
            task,
            review,
        )
    }

    #[cfg(any(target_os = "linux", windows))]
    fn review_round_preview(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<Option<String>, WeftonError> {
        let (_, revision, request) =
            super::current_policy::review_assignment(self.state.as_ref(), work)?;
        wefton_review::review_copy::review_round_preview(
            &self.review_copies(work),
            work,
            &request,
            revision,
        )
    }

    fn require_review_policy(
        &self,
        task: &std::collections::BTreeMap<String, JsonValue>,
    ) -> Result<(), WeftonError> {
        wefton_review::review_copy::require_prompt_policy(self.state.as_ref(), task)
    }

    #[cfg(target_os = "linux")]
    fn seat_tools(
        &self,
        root: &std::path::Path,
        project: &str,
        role: &str,
        write: bool,
        network: &str,
    ) -> wefton_sessions::retained_plan::SeatTools {
        use wefton_isolation_backends::{
            desktop_launch,
            launch_table::{self, LaunchPath},
        };
        use wefton_sessions::retained_plan::SeatTools;
        let path = LaunchPath::LinuxAgent;
        if !launch_table::endpoint_for(path, role) {
            return SeatTools::default();
        }
        let desktop = std::env::current_exe().is_ok_and(|exe| {
            desktop_launch::plan_for(
                root,
                role,
                if write { "rw" } else { "ro" },
                network != "on",
                &exe,
            )
            .plan
                == desktop_launch::DesktopLaunch::Enabled
        });
        SeatTools {
            page: crate::browser_embedded::embedded() && !network.starts_with("off"),
            desktop,
            library: wefton_library::query::has_library(self.state.store(), Some(project)),
            find: launch_table::index_for(path, role),
            // The host batch dispatcher is outside the turn channel.
            batch: wefton_cli::cli_dispatch::local_in_sandbox("batch"),
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn prepare_review_copy(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<Option<String>, WeftonError> {
        let (_, revision, request) =
            super::current_policy::review_assignment(self.state.as_ref(), work)?;
        wefton_review::review_copy::prepare_review_copy_turn(
            &self.review_copies(work),
            work,
            &request,
            revision,
        )
    }

    #[cfg(any(target_os = "linux", windows))]
    fn finish_review_copy(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<(), WeftonError> {
        let (_, revision, request) =
            super::current_policy::review_assignment(self.state.as_ref(), work)?;
        wefton_review::review_copy::finish_review_copy_turn(
            &self.review_copies(work),
            work,
            &request,
            revision,
        )
    }

    fn retired_model_fallback(&self, runtime: &str, retired: &str) -> Option<String> {
        admitted_model_fallback(self.state.as_ref(), self.clock.now(), runtime, retired)
    }

    fn runtime_labels(
        &self,
        id: &str,
    ) -> Result<std::collections::BTreeMap<String, JsonValue>, WeftonError> {
        let mut fields = std::collections::BTreeMap::new();
        // Capture admission evidence before charging a turn. Native binary
        // validation belongs to the scoped launch probe, which names the field.
        let state = self.state.as_ref();
        let admission = if id.starts_with("unverified.") {
            super::runtime_reporting::admission(state, id)?
        } else {
            let root = state.filesystem().bound_data_root()?;
            let inputs = super::runtime_fetch::RuntimeListInputs::try_production(
                std::sync::Arc::new(super::runtime_fetch::NoFetch),
            )?;
            super::runtime_launch::resolve_admitted(
                state,
                &root.to_string_lossy(),
                &inputs,
                id,
                std::time::SystemTime::now(),
            )
            .ok()
            .map(|identity| identity.admission.as_str().to_owned())
        };
        if let Some(value) = admission
            && let serde_json::Value::Object(labels) = super::runtime_reporting::label(id, &value)
        {
            for (key, label) in labels {
                if let serde_json::Value::String(label) = label {
                    fields.insert(key, JsonValue::String(label));
                }
            }
        }
        Ok(fields)
    }

    fn check_login(&self, runtime: &str, account: Option<&str>) -> Result<(), WeftonError> {
        match &self.login_health {
            Some(health) => health.require(runtime, account),
            None => Ok(()),
        }
    }
    fn sign_in_one_way(&self, runtime: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            sign_in_retries_fresh(runtime)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = runtime;
            false
        }
    }
    fn sign_in_fingerprint(&self, runtime: &str) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let data_dir = self.state.filesystem().bound_data_root().ok()?;
            // Settle a crashed turn's dead seat first, so the gate reads the renewal.
            let _settled = wefton_isolation_backends::login_holder::settle_dead_private_seats(
                &data_dir,
                runtime,
                wefton_isolation_backends::login_holder::LockCaller::Turn,
            );
            wefton_isolation_backends::login_holder::fingerprint_for(&data_dir, runtime)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = runtime;
            None
        }
    }
    fn renew_sign_in_at_start(
        &self,
        runtime: &str,
        attempt_fingerprint: Option<&str>,
    ) -> Option<wefton_sessions::retained_plan::StartRenewal> {
        #[cfg(target_os = "linux")]
        {
            use wefton_isolation_backends::codex_renew::FreshOutcome;
            use wefton_sessions::retained_plan::StartRenewal;
            let canonical = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
            if canonical.as_str() == "openai.codex" {
                let data_dir = self.state.filesystem().bound_data_root().ok()?;
                return match wefton_isolation_backends::codex_renew::ensure_fresh_forced_from(
                    &data_dir,
                    attempt_fingerprint,
                ) {
                    FreshOutcome::Ready { renewed: true } => Some(StartRenewal::Renewed),
                    FreshOutcome::Ready { renewed: false } => Some(StartRenewal::ValidUnchanged),
                    FreshOutcome::SignInRequired => Some(StartRenewal::SignInRequired),
                    FreshOutcome::CouldNotAsk => Some(StartRenewal::CouldNotAsk),
                };
            }
            if sign_in_retries_fresh(&canonical) {
                // Private copies (Muse, Grok, Copilot): a renewal is
                // never asked from the vendor here. Same holder bytes
                // at a retry start mean the other seat's take-back has
                // not landed yet, so the request waits for a sign-in:
                // held until the holder's fingerprint moves (by a
                // take-back or by the person), then one retry with the
                // fresh copy passes by itself.
                return Some(StartRenewal::SignInRequired);
            }
            None
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (runtime, attempt_fingerprint);
            None
        }
    }
    fn live_routing_catalog(
        &self,
        services: &wefton_feature_ports::compose::ServiceHandles,
        project_id: &str,
        role: &str,
    ) -> Result<Option<Vec<wefton_dispatcher_rules::route::CatalogModel>>, WeftonError> {
        #[cfg(target_os = "linux")]
        {
            let login_check = |rt: &str| {
                self.login_health
                    .as_ref()
                    .and_then(|health| health.sign_in_fact(rt))
            };
            let catalog =
                crate::commands::dispatch::dispatch_command::catalog::live_catalog_for_state(
                    &self.state,
                    services,
                    project_id,
                    role,
                    self.clock.now(),
                    &login_check,
                    &std::collections::BTreeMap::new(),
                )?;
            Ok(Some(catalog))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (services, project_id, role);
            Ok(None)
        }
    }
    fn launch_conditions(
        &self,
        project: &str,
        runtime: &str,
    ) -> Vec<(
        wefton_session_rules::launch_conditions::Condition,
        Result<(), WeftonError>,
    )> {
        use wefton_session_rules::launch_conditions::Condition;
        let row = self
            .state
            .store()
            .get("projects", project)
            .and_then(|found| {
                found.ok_or_else(|| {
                    super::spawn_preflight::reason(
                        ErrorCode::NotFound,
                        "project_not_found",
                        "unknown project",
                    )
                })
            });
        let policy = match &row {
            Ok(row) => super::spawn_preflight::policy_present(row),
            Err(_) => Ok(()),
        };
        vec![
            (Condition::ScopeInDataRoot, row.map(|_| ())),
            (Condition::PolicyPresent, policy),
            (
                Condition::LoginApproved,
                super::spawn_preflight::login_approved(self.state.as_ref(), Some(runtime)),
            ),
        ]
    }

    fn updates(&self, scope: &PlatformScope) -> Arc<dyn UpdateService> {
        (self.updates)(scope)
    }

    fn lease_request(&self, need: &RetainedLaunchNeed<'_>) -> Result<LeaseRequest, WeftonError> {
        #[cfg(windows)]
        check_eager_windows_runtime(&need.open.runtime_id)?;
        self.plan_lease(need, false)
    }

    fn spawn_request(
        &self,
        need: &RetainedLaunchNeed<'_>,
        owner: &dyn RetainedLaunchOwner,
    ) -> Result<BackendSpawnRequest, WeftonError> {
        self.plan_spawn(
            need,
            owner,
            profile_refs_for(&need.open.runtime_id, &need.open.mode)?,
        )
    }

    #[cfg(windows)]
    fn prepared_lease_request(
        &self,
        need: &RetainedLaunchNeed<'_>,
    ) -> Result<LeaseRequest, WeftonError> {
        if self.prepared_muse.is_none()
            || need.open.runtime_id != "meta.muse"
            || need.open.mode != "one-shot"
            || need.work.mode != "one-shot"
            || need.work.scope.os != "windows"
            || need.open.write_access
                != wefton_execution_ports::transport::RuntimeWriteAccess::Write
        {
            return Err(muse_prepared_required());
        }
        self.plan_lease(need, true)
    }

    #[cfg(windows)]
    fn prepare_muse(
        &self,
        need: &RetainedLaunchNeed<'_>,
        owner: Arc<dyn RetainedLaunchOwner>,
        process: Arc<dyn wefton_execution_ports::process::ProcessPort>,
    ) -> Result<
        (
            BackendSpawnRequest,
            wefton_execution_ports::isolation_backend::OpaquePreparedBinder,
        ),
        WeftonError,
    > {
        let factory = self
            .prepared_muse
            .as_ref()
            .ok_or_else(muse_prepared_required)?;
        let request = self.plan_spawn(
            need,
            owner.as_ref(),
            (
                "native-catalog:meta.muse:one-shot".into(),
                "native-catalog:meta.muse:one-shot:argv".into(),
            ),
        )?;
        let binder = factory.bind_prepared(&request, need.open, owner, process)?;
        Ok((request, binder))
    }
}

pub(super) const PROFILE_REF: &str = "native-catalog:openai.codex:app-server";
pub(super) const ARGV_REF: &str = "native-catalog:openai.codex:app-server:argv";

pub(crate) struct EmbeddedCodexCatalog;
impl wefton_isolation_backends::runtime_owner_common::RuntimeCatalog for EmbeddedCodexCatalog {
    fn profiles(&self) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(wefton_environment_rules::native_catalog::native_catalog()?.profiles)
    }
}

pub(crate) fn find_codex_profile(profiles: &[JsonValue]) -> Option<&JsonValue> {
    profiles.iter().find(|value| {
        matches!(
            value,
            JsonValue::Object(row)
                if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == "openai.codex")
                    && matches!(row.get("mode"), Some(JsonValue::String(mode)) if mode == "app-server")
        )
    })
}

pub(crate) fn catalog_profiles() -> Result<Vec<JsonValue>, WeftonError> {
    use wefton_isolation_backends::runtime_owner_common::RuntimeCatalog;
    EmbeddedCodexCatalog.profiles()
}

#[cfg(test)]
pub(crate) fn codex_profile(
    profile_ref: String,
    argv_ref: String,
    settings_ref: String,
) -> Option<wefton_isolation_backends::runtime_profile::RuntimeProfileOwner> {
    wefton_isolation_backends::runtime_profile::RuntimeProfileOwner::new(
        profile_ref,
        argv_ref,
        settings_ref,
        "openai.codex".into(),
        "app-server".into(),
        std::sync::Arc::new(EmbeddedCodexCatalog),
    )
}

fn profile_unavailable(runtime_id: &str, mode: &str) -> WeftonError {
    let mut error = refuse(ErrorCode::PluginNotReady, "runtime_profile_unavailable");
    error.message = format!(
        "retained launch plan unavailable: {runtime_id} has no native-catalog profile for mode {mode} / 保留啟動計畫無法使用：{runtime_id} 沒有模式 {mode} 的原生目錄設定檔"
    );
    error
        .details
        .insert("runtime".into(), JsonValue::String(runtime_id.into()));
    error
        .details
        .insert("mode".into(), JsonValue::String(mode.into()));
    error
}

fn profile_refs_for(runtime_id: &str, mode: &str) -> Result<(String, String), WeftonError> {
    #[cfg(windows)]
    check_eager_windows_runtime(runtime_id)?;
    let catalog = wefton_environment_rules::native_catalog::native_catalog()?;
    #[cfg(target_os = "linux")]
    if wefton_contracts::acp_manifest_facts::generic_acp_mode(std::env::consts::OS, mode)
        && wefton_contracts::acp_manifest_facts::uses_generic_acp(runtime_id)
    {
        let reference = format!("native-catalog:{runtime_id}:acp");
        return Ok((reference.clone(), format!("{reference}:argv")));
    }
    let mut matching = catalog.profiles.iter().filter(|profile| {
        matches!(profile, JsonValue::Object(row)
            if matches!(row.get("runtime_id"), Some(JsonValue::String(id)) if id == runtime_id)
                && matches!(row.get("mode"), Some(JsonValue::String(found)) if found == mode))
    });
    if matching.next().is_none() || matching.next().is_some() {
        return Err(profile_unavailable(runtime_id, mode));
    }
    Ok((
        format!("native-catalog:{runtime_id}:{mode}"),
        format!("native-catalog:{runtime_id}:{mode}:argv"),
    ))
}

#[cfg(windows)]
pub(super) fn muse_prepared_required() -> WeftonError {
    let mut error = refuse(ErrorCode::Unsupported, "muse_prepared_required");
    error.message = "Windows Muse one-shot needs its prepared launch binding / Windows Muse 單次執行需要預先授權的啟動綁定".into();
    error
}

#[cfg(windows)]
fn check_eager_windows_runtime(runtime_id: &str) -> Result<(), WeftonError> {
    if runtime_id == wefton_isolation_backends::win_mxc_plan::MUSE_RUNTIME_ID {
        return Err(muse_prepared_required());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[path = "retained_plan_tests.rs"]
pub(super) mod tests;
