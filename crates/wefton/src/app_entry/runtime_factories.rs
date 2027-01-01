use super::native_runtime_router::{NativeRpcRouter, TransportMaker};
use std::sync::Arc;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::{
    clock::ClockPort,
    process::ProcessPort,
    transport::{RuntimeProbeInputPort, TransportPort},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[path = "grok_factory.rs"]
mod grok_factory;

#[path = "pi_factory.rs"]
pub(crate) mod pi_factory;

#[path = "runtime_factories_abort.rs"]
mod runtime_factories_abort;

pub(crate) trait RuntimeTransportFactory: Send + Sync {
    fn runtime_id(&self) -> &str;
    fn maker(&self) -> Box<dyn TransportMaker>;
}
#[derive(Default)]
pub(crate) struct RuntimeFactoryRegistry {
    factories: Vec<Box<dyn RuntimeTransportFactory>>,
}
impl RuntimeFactoryRegistry {
    pub(crate) fn register(
        &mut self,
        factory: Box<dyn RuntimeTransportFactory>,
    ) -> Result<(), WeftonError> {
        if factory.runtime_id().is_empty()
            || self
                .factories
                .iter()
                .any(|f| f.runtime_id() == factory.runtime_id())
        {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "Invalid runtime factory id".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("runtime_factory_id_invalid".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
        self.factories.push(factory);
        Ok(())
    }
    pub(crate) fn production_routers(&self) -> Result<Vec<Arc<dyn TransportPort>>, WeftonError> {
        if self.factories.iter().any(|factory| {
            !wefton_review::review_copy::instructions::covers_runtime(factory.runtime_id())
        }) {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message:
                    "Runtime review instruction paths are missing / 缺少執行環境的審查指示檔案路徑"
                        .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("runtime_review_instruction_paths_missing".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
        Ok(self.routers())
    }
    pub(crate) fn routers(&self) -> Vec<Arc<dyn TransportPort>> {
        self.factories
            .iter()
            .map(|f| {
                Arc::new(NativeRpcRouter::with_runtime_maker(
                    f.runtime_id().to_owned(),
                    f.maker(),
                )) as Arc<dyn TransportPort>
            })
            .collect()
    }
}
pub(crate) struct CodexFactory {
    pub(crate) process: Arc<dyn ProcessPort>,
    pub(crate) parent: ChildEnvironment,
    pub(crate) clock: Arc<dyn ClockPort>,
    pub(crate) probe: Arc<dyn RuntimeProbeInputPort>,
    pub(crate) admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
}

pub(crate) struct SharedFactoryDeps {
    pub(crate) levels: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
    pub(crate) process: Arc<dyn ProcessPort>,
    pub(crate) parent: ChildEnvironment,
    pub(crate) clock: Arc<dyn ClockPort>,
    pub(crate) probe: Arc<dyn RuntimeProbeInputPort>,
    pub(crate) admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
    pub(crate) data_dir: std::path::PathBuf,
}

pub(crate) fn register_factories(
    registry: &mut RuntimeFactoryRegistry,
    factories: Vec<Box<dyn RuntimeTransportFactory>>,
) -> Result<(), WeftonError> {
    for factory in factories {
        registry.register(factory)?;
    }
    Ok(())
}

pub(crate) fn muse_transport_admitted(
    admitted: &wefton_transports::session_rpc::ReviewedCodexIdentity,
) -> bool {
    let shipped = wefton_transports::runtime_identity::production_table()
        .lookup(wefton_transports::meta_muse::muse_runtime_id())
        .is_some();
    let admitted = super::n01_sessions::launch_registry(admitted)
        .iter()
        .any(|entry| entry.runtime_id == wefton_transports::meta_muse::muse_runtime_id());
    shipped && admitted
}

fn invalid_input(field: &str) -> WeftonError {
    factory_error(
        ErrorCode::InvalidInput,
        &format!("Invalid muse {field}"),
        "muse_manifest_invalid",
    )
}

pub(crate) fn retained_process(request: &RuntimeOpenRequest) -> Option<Arc<dyn ProcessPort>> {
    request
        .retained_backend
        .as_ref()
        .and_then(RetainedRuntimeBinding::process)
        .cloned()
}

pub(crate) struct MuseFactory {
    pub(crate) parent: ChildEnvironment,
    pub(crate) manifest: wefton_foundation::core_error::JsonValue,
}
impl RuntimeTransportFactory for MuseFactory {
    fn runtime_id(&self) -> &str {
        wefton_transports::meta_muse::muse_runtime_id()
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(MuseOneShotMaker {
            parent: self.parent.clone(),
            manifest: self.manifest.clone(),
        })
    }
}

struct MuseOneShotMaker {
    parent: ChildEnvironment,
    manifest: wefton_foundation::core_error::JsonValue,
}
impl TransportMaker for MuseOneShotMaker {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        use wefton_transports::session_oneshot::open_one_shot_transport;
        let mut manifest = self.manifest.clone();
        if request.retained_backend.is_some() && request.prepared_windows_muse.is_some() {
            return Err(factory_error(
                ErrorCode::InvalidInput,
                "Muse opening carries both retained and prepared bindings",
                "prepared_binding_exclusive",
            ));
        }
        let process: Arc<dyn ProcessPort> = if let Some(prepared) =
            request.prepared_windows_muse.as_ref()
        {
            if request.runtime_id != wefton_transports::meta_muse::muse_runtime_id()
                || request.mode != "one-shot"
            {
                return Err(factory_error(
                    ErrorCode::InvalidInput,
                    "Unknown muse mode for prepared binding",
                    "muse_mode_unsupported",
                ));
            }
            let now = std::time::Instant::now();
            if let Err(error) = prepared.evidence().verify_open(request, now) {
                let reason = error
                    .details
                    .get("reason")
                    .and_then(|value| match value {
                        JsonValue::String(reason) => Some(reason.as_str()),
                        _ => None,
                    })
                    .unwrap_or("prepared_binding_unverified");
                return Err(factory_error(
                    error.code,
                    "Muse prepared binding unverified",
                    reason,
                ));
            }
            let carrier_evidence = prepared.evidence().clone();
            let (mut session_prepared, start_claim) =
                match prepared
                    .claim_start::<wefton_sessions::session_command::SessionPreparedMuse>()
                {
                    Ok(session_prepared) => session_prepared,
                    Err(error) => {
                        let reason = error
                            .details
                            .get("reason")
                            .and_then(|value| match value {
                                JsonValue::String(reason) => Some(reason.as_str()),
                                _ => None,
                            })
                            .unwrap_or("prepared_binding_unverified");
                        return Err(factory_error(
                            error.code,
                            "Muse prepared binding unverified",
                            reason,
                        ));
                    }
                };
            if session_prepared.evidence() != &carrier_evidence {
                return Err(factory_error(
                    ErrorCode::InvalidInput,
                    "Muse prepared binding unverified",
                    "prepared_binding_unverified",
                ));
            }
            if let Err(error) =
                session_prepared.check_start(request, now, std::time::SystemTime::now())
            {
                let reason = error
                    .details
                    .get("reason")
                    .and_then(|value| match value {
                        JsonValue::String(reason) => Some(reason.as_str()),
                        _ => None,
                    })
                    .unwrap_or("prepared_binding_unverified");
                return Err(factory_error(
                    error.code,
                    "Muse prepared binding unverified",
                    reason,
                ));
            }
            let armed = session_prepared
                .take_binder::<PreparedFactoryStart>()
                .map_err(|_| factory_error(
                    ErrorCode::PluginNotReady,
                    "Windows Muse needs a verified prepared launch / Windows Muse 需要已驗證的預先啟動綁定",
                    "muse_deferred_backend_unavailable",
                ))?;
            let starter = armed.0.into_inner().map_err(|_| {
                prepared_process_error(ErrorCode::InvalidInput, "prepared_binding_unverified")
            })?;
            let mut process = PreparedMuseProcess::new(session_prepared, request.clone(), starter)?;
            if let Some(arm) = process.arm.get_mut().ok().and_then(Option::as_mut) {
                arm.start_claim = Some(start_claim);
            }
            let JsonValue::Object(fields) = &mut manifest else {
                return Err(invalid_input("catalog"));
            };
            fields.insert(
                "executable".into(),
                JsonValue::String(process.pinned.program.clone()),
            );
            Arc::new(process)
        } else {
            #[cfg(windows)]
            return Err(super::retained_plan::muse_prepared_required());
            #[cfg(target_os = "linux")]
            {
                if request.retained_backend.is_none() {
                    return Err(factory_error(
                        ErrorCode::InvalidInput,
                        "Muse opening needs its retained launch binding (retained_backend) / Muse 開啟需要其保留的啟動綁定",
                        "muse_retained_binding_required",
                    ));
                }
                let process = wefton_transports::retained_muse_process(request)?;
                let JsonValue::Object(fields) = &mut manifest else {
                    return Err(invalid_input("catalog"));
                };
                let args = JsonValue::Array(
                    wefton_transports::meta_muse::linux_args_with_session(
                        "{prompt_file}",
                        request.model.as_ref(),
                        request.effort.as_deref(),
                        request.session_id.as_deref(),
                        request.compact,
                    )
                    .into_iter()
                    .map(JsonValue::String)
                    .collect(),
                );
                fields.insert("args".into(), args.clone());
                fields.insert("write_args".into(), args);
                fields.remove("option_flags");
                process
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            retained_process(request).ok_or_else(|| {
                factory_error(
                    ErrorCode::InvalidInput,
                    "Muse opening needs its retained launch binding (retained_backend) / Muse 開啟需要其保留的啟動綁定",
                    "muse_retained_binding_required",
                )
            })?
        };
        let options = muse_turn_options(
            request.cwd.clone(),
            request.model.as_ref().map(|id| id.as_str().to_owned()),
            request.effort.clone(),
            request.write_access.clone(),
            cfg!(windows) && request.prepared_windows_muse.is_some(),
        );
        #[cfg(target_os = "linux")]
        let options = if request.retained_backend.is_some() {
            wefton_transports::session_oneshot::OneShotSessionOptions {
                model: None,
                effort: None,
                ..options
            }
        } else {
            options
        };
        let transport = open_one_shot_transport(process, self.parent.clone(), manifest, options)?;
        // Item observation stays at the transport default (on): release
        // builds do not enable the stall-zero-a flag, and routing it here
        // left tool activity unobserved in the shipped exe.
        #[cfg(target_os = "linux")]
        let transport = if let Some(binding) = &request.retained_backend {
            transport
                .with_verified_linux_stdin(binding)?
                .with_muse_compact_on_launch(request.compact)
        } else {
            transport
        };
        Ok(Arc::new(
            if cfg!(windows) && request.prepared_windows_muse.is_some() {
                transport.with_verified_windows_argv()
            } else {
                transport
            },
        ))
    }

    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        // A resumed one-shot run keeps its opening flags.
        EffortSwitch::NoSwitch
    }
}

fn muse_turn_options(
    cwd: std::path::PathBuf,
    model: Option<String>,
    effort: Option<String>,
    access: RuntimeWriteAccess,
    copy_only: bool,
) -> wefton_transports::session_oneshot::OneShotSessionOptions {
    wefton_transports::session_oneshot::OneShotSessionOptions {
        cwd,
        model,
        effort,
        options: Default::default(),
        placeholders: Default::default(),
        instructions: None,
        recap: None,
        write: access == RuntimeWriteAccess::Write && !copy_only,
        conversation: false,
        resume: None,
    }
}

include!("prepared_muse_process.rs");

pub(super) fn muse_factory(
    parent: &ChildEnvironment,
    admitted: &wefton_transports::session_rpc::ReviewedCodexIdentity,
) -> Result<Option<MuseFactory>, WeftonError> {
    if !muse_transport_admitted(admitted) {
        return Ok(None);
    }
    Ok(Some(MuseFactory {
        parent: parent.clone(),
        manifest: wefton_transports::session_oneshot::manifest_transport("meta.muse")?,
    }))
}

pub(crate) fn production_factories(
    deps: SharedFactoryDeps,
) -> Result<Vec<Box<dyn RuntimeTransportFactory>>, WeftonError> {
    let mut factories: Vec<Box<dyn RuntimeTransportFactory>> = vec![Box::new(CodexFactory {
        process: deps.process.clone(),
        parent: deps.parent.clone(),
        clock: deps.clock.clone(),
        probe: deps.probe.clone(),
        admitted: deps.admitted.clone(),
    })];
    if let Some(muse) = muse_factory(&deps.parent, &deps.admitted)? {
        factories.push(Box::new(muse));
    }
    // GrokMaker delegates ACP opens to GenericAcpFactory and retains the one-shot contract.
    factories.push(Box::new(
        grok_factory::GrokFactory::from_catalog(deps.parent.clone())?
            .with_levels(deps.levels.clone()),
    ));
    factories.push(Box::new(pi_factory::PiFactory {
        parent: deps.parent.clone(),
        data_dir: deps.data_dir.clone(),
    }));
    factories.push(Box::new(
        GenericAcpFactory::embedded("github.copilot").with_levels(deps.levels.clone()),
    ));
    #[cfg(windows)]
    factories.push(Box::new(AgyRefusal));
    Ok(factories)
}

#[cfg(windows)]
struct AgyRefusal;

#[cfg(windows)]
impl RuntimeTransportFactory for AgyRefusal {
    fn runtime_id(&self) -> &str {
        // agy-alias-reviewed: the executable selected for this runtime.
        "agy"
    }

    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(Self)
    }
}

#[cfg(windows)]
impl TransportMaker for AgyRefusal {
    fn make(&self, _: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        Err(agy_refused())
    }

    fn pre_opening_refusal(&self, runtime_id: &str) -> Result<(), WeftonError> {
        if runtime_id == self.runtime_id() {
            return Err(agy_refused());
        }
        Ok(())
    }

    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        EffortSwitch::NoSwitch
    }
}

#[cfg(windows)]
fn agy_refused() -> WeftonError {
    factory_error(
        ErrorCode::Unsupported,
        "Runtime dispatch is not supported in this release",
        "agy_dispatch_not_in_first_release",
    )
}

impl RuntimeTransportFactory for CodexFactory {
    fn runtime_id(&self) -> &str {
        wefton_transports::session_rpc::reviewed_codex_identity().runtime_id
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        codex_maker(
            self.process.clone(),
            self.parent.clone(),
            self.clock.clone(),
            self.probe.clone(),
            self.admitted.clone(),
        )
    }
}

use super::retained_plan::PROFILE_REF;
use std::collections::BTreeMap;
use wefton_execution_ports::transport::{
    EffortSwitch, RetainedRuntimeBinding, RuntimeOpenRequest, RuntimeWriteAccess,
};
use wefton_transports::{
    session_rpc::{
        NativeRpcAdmissionInputs, NativeRpcEvidenceContext, NativeRpcProtocolProfile,
        NativeRpcSessionConfig, ThreadSandbox, open_native_rpc_transport,
    },
    xport_native_rpc::{codex, default_native_methods},
};
fn factory_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
#[cfg(test)]
pub(super) fn runtime_model_id(
    policy: &wefton_feature_ports::models::SpawnModelPolicy,
    runtime: &str,
    agent: &str,
    selected: &str,
) -> Result<String, WeftonError> {
    runtime_model_id_dated(policy, runtime, agent, selected, &|| false)
}

#[cfg(test)]
fn runtime_model_id_dated(
    policy: &wefton_feature_ports::models::SpawnModelPolicy,
    runtime: &str,
    agent: &str,
    selected: &str,
    is_old: &dyn Fn() -> bool,
) -> Result<String, WeftonError> {
    use wefton_contracts::launch_answer::{
        CatalogRow, MachineFacts, StartAnswer, StartQuery, answer_dated,
    };
    // The launch composes its wire id with the same one function the
    // prediction uses, so the two cannot differ. The role is gated by
    // the policy preflight of the same turn, not here.
    let rows: Vec<CatalogRow> = policy
        .catalog
        .iter()
        .map(|row| CatalogRow {
            model: row.model.clone(),
            cli_id: row.cli_id.clone(),
            efforts: row.efforts.clone(),
            namespace: row.runtime.clone(),
        })
        .collect();
    // The role is gated by the turn's policy preflight; a writing role
    // keeps that rule out of the wire id. The facts come from the one
    // builder, so a stored level never breaks the wire id.
    let query = StartQuery {
        runtime,
        role: "worker",
        os: std::env::consts::OS,
        model: Some(selected),
        effort: None,
        network: None,
        machine: MachineFacts::default(),
        catalog: &rows,
        acp: wefton_contracts::acp_live_facts::acp_input_for(
            std::env::consts::OS,
            runtime,
            None,
            &rows,
            Some(selected),
        ),
        agent: Some(agent),
    };
    match answer_dated(&query, is_old) {
        StartAnswer::Launch(launch) => Ok(launch.wire_id.unwrap_or_else(|| selected.to_owned())),
        // The wire id does not depend on an effort.
        StartAnswer::Refused(refusal) if refusal.reason == "effort_required" => Ok(rows
            .iter()
            .find(|row| row.model == selected || row.cli_id.as_deref() == Some(selected))
            .and_then(|row| row.cli_id.clone())
            .unwrap_or_else(|| selected.to_owned())),
        StartAnswer::Refused(refusal) => {
            let mut error =
                factory_error(ErrorCode::PluginNotReady, &refusal.message, refusal.reason);
            // A model withdrawn after spawn refuses with the exact
            // command that repairs the agent; the leader notice carries
            // this text. Kept short: the wake keeps 300 characters.
            if let Some(repair) = refusal.repair {
                error.message = format!(
                    "{}. Repair: {repair} / 模型識別未確認。修正：{repair}",
                    error.message
                );
            }
            Err(error)
        }
    }
}

struct NativeTransports {
    process: Arc<dyn ProcessPort>,
    parent: ChildEnvironment,
    clock: Arc<dyn ClockPort>,
    probe: Arc<dyn RuntimeProbeInputPort>,
    held: Arc<wefton_foundation::redact::HeldValueRegistry>,
    admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
}
pub(crate) fn codex_maker(
    process: Arc<dyn ProcessPort>,
    parent: ChildEnvironment,
    clock: Arc<dyn ClockPort>,
    probe: Arc<dyn RuntimeProbeInputPort>,
    admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
) -> Box<dyn TransportMaker> {
    Box::new(NativeTransports {
        process,
        parent,
        clock,
        probe,
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        admitted,
    })
}
impl TransportMaker for NativeTransports {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        let verified = request.retained_backend.as_ref().is_some_and(|bound| {
            if cfg!(windows) {
                bound.backend().outer_mxc_verified(bound.started())
            } else {
                bound.backend().outer_bubblewrap_verified(bound.started())
            }
        });
        if !verified {
            if cfg!(windows) {
                return Err(factory_error(
                    ErrorCode::PluginNotReady,
                    "Codex requires verified retained Windows isolation / Codex 需要已驗證的 Windows 保留隔離",
                    "outer_mxc_unverified",
                ));
            }
            return Err(factory_error(
                ErrorCode::PluginNotReady,
                "Codex requires verified outer bubblewrap isolation / Codex 需要經過驗證的外層 bubblewrap 隔離",
                "outer_bubblewrap_unverified",
            ));
        }
        let context = self
            .probe
            .scoped_context(&request.scope, &request.runtime_id)?;
        let wire_model = request.model.as_deref().map(str::to_owned);
        let mut methods = default_native_methods();
        methods.initialized = Some("initialized".into());
        methods.interrupt = Some(codex::TURN_INTERRUPT.into());
        methods.steer = Some(codex::TURN_STEER.into());
        methods.compact = Some(codex::THREAD_COMPACT_START.into());
        let profile = NativeRpcProtocolProfile {
            runtime_id: context.runtime_id.clone(),
            candidate_id: PROFILE_REF.into(),
            protocol_id: "openai.codex.app-server.v2".into(),
            runtime_version: context.version.clone(),
            binary_hash: context.binary_hash.clone(),
            schema_hash: context.schema_hash.clone(),
            manifest_revision: String::new(),
            evidence_context: NativeRpcEvidenceContext::Scoped(context.clone()),
            evidence_ref: context.evidence_ref.clone(),
            evidence_expires_at: context.expires_at,
            required_capabilities: Vec::new(),
        };
        let admission = NativeRpcAdmissionInputs {
            now: self.clock.now(),
            caller_context: NativeRpcEvidenceContext::Scoped(context.clone()),
            binary_hash: context.binary_hash.clone(),
            schema_hash: context.schema_hash.clone(),
        };
        let config = NativeRpcSessionConfig {
            profile,
            command: context.binary_path.to_string_lossy().into_owned(),
            argv: vec!["app-server".into()],
            cwd: request.cwd.clone(),
            env: BTreeMap::new(),
            methods,
            model: request.model.as_ref().map(|id| id.as_str().to_owned()),
            sandbox: match request.write_access {
                RuntimeWriteAccess::Write => ThreadSandbox::WorkspaceWrite,
                RuntimeWriteAccess::Read => ThreadSandbox::ReadOnly,
            },
            approval_policy: "never".into(),
            ephemeral: false,
            effort: request.effort.clone(),
            instructions: None,
            thread_overrides: None,
            resume_session_id: None,
            admitted: self.admitted.clone(),
        };
        let process = retained_process(request).unwrap_or_else(|| self.process.clone());
        // The vendor's program on the host keeps the base names plus the
        // two login folders for its sign-in lookup, as every other native
        // transport: the daemon's own folder variables (custom sign-in
        // folders, sockets, state, cache) stay out of its environment.
        let parent = wefton_contracts::child_env::allowlisted_env(
            &self.parent,
            &Default::default(),
            &wefton_contracts::child_env::LOGIN_XDG_DIR_NAMES
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>(),
            &[],
        )?;
        Ok(Arc::new(
            open_native_rpc_transport(
                process,
                parent,
                self.held.clone(),
                config,
                &admission,
                self.clock.clone(),
            )?
            .with_runtime_model_id(wire_model),
        ))
    }

    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        // The native RPC opening binds model and effort at open time and
        // refuses a resumed request that differs (`runtime_open_binding_mismatch`).
        EffortSwitch::NoSwitch
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "runtime_factories_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "int_rt_transport_pi_tests.rs"]
mod int_rt_transport_pi_tests;

#[cfg(target_os = "linux")]
pub(super) struct AntigravityFactory;

#[cfg(target_os = "linux")]
impl RuntimeTransportFactory for AntigravityFactory {
    fn runtime_id(&self) -> &str {
        "google.agy"
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(Self)
    }
}

#[cfg(target_os = "linux")]
impl TransportMaker for AntigravityFactory {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        Ok(Arc::new(wefton_transports::antigravity::open(request)?))
    }

    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        // A resumed one-shot run keeps its opening flags.
        EffortSwitch::NoSwitch
    }
}

/// The effort-switch answer for an agent's runtime, for commands that hold
/// no live transport (the session path asks the transport itself instead).
/// Every runtime the records say speaks ACP — an `acp` mode on either
/// platform, embedded or admitted community — answers through its
/// manifest and the one helper, on every platform; other served runtimes
/// are native or one-shot and answer `NoSwitch`; anything unserved stays
/// silent (`Unknown`). No runtime names are listed here: the records
/// decide.
pub(crate) fn effort_switch_for_runtime(
    runtime_id: &str,
    state: Option<Arc<dyn wefton_state_ports::store::StatePorts>>,
    new_effort: Option<&str>,
) -> EffortSwitch {
    let linux = wefton_contracts::acp_manifest_facts::runtime_mode("linux", runtime_id).ok();
    let windows = wefton_contracts::acp_manifest_facts::runtime_mode("windows", runtime_id).ok();
    if linux.as_deref() == Some("acp") || windows.as_deref() == Some("acp") {
        // The admitted community manifest when there is one, else the
        // embedded one; the one helper decides from the manifest.
        let manifest = state
            .as_ref()
            .and_then(|state| community_manifest(state, runtime_id))
            .or_else(|| wefton_transports::acp_manifest::manifest_for(runtime_id));
        return manifest
            .map(|manifest| wefton_transports::acp_manifest::effort_switch(&manifest, new_effort))
            .unwrap_or(EffortSwitch::Unknown);
    }
    if linux.is_some() || windows.is_some() {
        // Native RPC binds effort at open; one-shot keeps its opening flags.
        EffortSwitch::NoSwitch
    } else {
        EffortSwitch::Unknown
    }
}

/// The second answer line of `agent set-model` when the stored effort
/// changed: whether the stored conversation goes on or a new one begins at
/// the next turn. Same voice as the session-run restart sentence.
pub(crate) fn effort_change_notice(
    old_effort: Option<&str>,
    new_effort: &str,
    runtime_id: &str,
    continues: bool,
) -> JsonValue {
    let old = old_effort.unwrap_or("unset");
    let (reason, message_en, message_zh_tw) = if continues {
        (
            "effort_continues_next_turn",
            format!(
                "Effort changed from {old} to {new_effort}; the conversation goes on with the new effort at the next turn."
            ),
            format!("effort 已從 {old} 改為 {new_effort}；對話將在下一個回合以新的 effort 繼續。"),
        )
    } else {
        (
            "effort_restarts_next_turn",
            format!(
                "Effort changed from {old} to {new_effort}, but {runtime_id} cannot switch effort inside a running conversation, so a new conversation begins at the next turn."
            ),
            format!(
                "effort 已從 {old} 改為 {new_effort}，但 {runtime_id} 無法在進行中的對話內切換 effort，因此下一個回合將開始新的對話。"
            ),
        )
    };
    JsonValue::Object(
        [
            ("reason".into(), JsonValue::String(reason.into())),
            ("runtimeId".into(), JsonValue::String(runtime_id.to_owned())),
            ("messageEn".into(), JsonValue::String(message_en)),
            ("messageZhTw".into(), JsonValue::String(message_zh_tw)),
        ]
        .into(),
    )
}

/// The `agent set-model` cleared-level sentence: `--model X` without
/// `--effort` dropped a stored level X does not offer, in the same
/// write. One sentence, what X offers, and the exact command to choose
/// a level with, in both languages.
pub(crate) fn cleared_effort_notice(
    cleared: &wefton_agents::agent_lifecycle::ClearedEffort,
    agent_id: &str,
    actor: &str,
    project_id: Option<&str>,
) -> JsonValue {
    let (message_en, message_zh_tw) = match cleared.offered.first() {
        Some(first) => {
            let mut choose =
                wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "set-model"])
                    .arg(agent_id)
                    .flag("effort", first)
                    .flag("actor", actor);
            if let Some(project) = project_id.filter(|project| !project.is_empty()) {
                choose = choose.flag("project", project);
            }
            let choose = choose.to_string();
            (
                format!(
                    "level {} is not offered by {} and was cleared; {} offers: {}; choose with `{choose}`.",
                    cleared.old_effort,
                    cleared.model,
                    cleared.model,
                    cleared.offered.join(", ")
                ),
                format!(
                    "effort {} 不受 {} 支援，已清除；{} 提供：{}；請以 `{choose}` 選擇。",
                    cleared.old_effort,
                    cleared.model,
                    cleared.model,
                    cleared.offered.join(", ")
                ),
            )
        }
        None => (
            format!(
                "level {} is not offered by {} and was cleared; {} offers no effort choice.",
                cleared.old_effort, cleared.model, cleared.model
            ),
            format!(
                "effort {} 不受 {} 支援，已清除；{} 不接受 effort 選擇。",
                cleared.old_effort, cleared.model, cleared.model
            ),
        ),
    };
    JsonValue::Object(
        [
            (
                "reason".into(),
                JsonValue::String("stored_effort_cleared".into()),
            ),
            ("agentId".into(), JsonValue::String(agent_id.to_owned())),
            ("modelId".into(), JsonValue::String(cleared.model.clone())),
            (
                "clearedEffort".into(),
                JsonValue::String(cleared.old_effort.clone()),
            ),
            (
                "offeredEfforts".into(),
                JsonValue::Array(
                    cleared
                        .offered
                        .iter()
                        .map(|level| JsonValue::String(level.clone()))
                        .collect(),
                ),
            ),
            ("messageEn".into(), JsonValue::String(message_en)),
            ("messageZhTw".into(), JsonValue::String(message_zh_tw)),
        ]
        .into(),
    )
}

/// The `agent set-model` effort sentence, if any: only when the stored
/// effort changed, the model stayed the same (a model change restarts the
/// conversation on its own), and a stored conversation exists to continue
/// or restart. The sentence says what the next turn will really do: an
/// expired record, or one whose model already diverged on an earlier
/// `set-model`, is discarded there, so the answer is a new conversation.
/// `Unknown` makers stay silent.
pub(crate) fn effort_notice_for_set_model(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    before: &JsonValue,
    updated: &wefton_agents::agent_registry::AgentRecord,
    new_effort: Option<&str>,
) -> Result<Option<JsonValue>, WeftonError> {
    let Some(new_effort) = new_effort else {
        return Ok(None);
    };
    let field = |key: &str| match before {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
            _ => None,
        },
        _ => None,
    };
    let old_effort = field("effort");
    if old_effort == Some(new_effort) {
        return Ok(None);
    }
    if field("modelId") != updated.model_id.as_deref() {
        return Ok(None);
    }
    let Some(runtime) = field("runtimePluginId") else {
        return Ok(None);
    };
    let store = state.project_store(&updated.project_id)?;
    let Some((record, _)) = wefton_sessions::continuity::get(store, &updated.id)? else {
        return Ok(None);
    };
    if wefton_sessions::continuity::is_expired(&record, std::time::SystemTime::now())
        || record.model != updated.model_id
    {
        return Ok(Some(effort_change_notice(
            old_effort, new_effort, runtime, false,
        )));
    }
    if record.effort.as_deref() == Some(new_effort) {
        return Ok(Some(effort_change_notice(
            old_effort, new_effort, runtime, true,
        )));
    }
    match effort_switch_for_runtime(runtime, Some(state), Some(new_effort)) {
        EffortSwitch::SwitchInSession => Ok(Some(effort_change_notice(
            old_effort, new_effort, runtime, true,
        ))),
        EffortSwitch::NoSwitch => Ok(Some(effort_change_notice(
            old_effort, new_effort, runtime, false,
        ))),
        EffortSwitch::Unknown => Ok(None),
    }
}

include!("generic_acp_factory.rs");
