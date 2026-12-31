#[cfg(not(windows))]
use std::path::PathBuf;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use wefton_contracts::{
    child_env::ChildEnvironment,
    launch_scope::LaunchScope,
    platform_tree_records::TreeCloseMode,
    steer::{SteerOutcome, SteerRequest},
    turn_contract::{
        CancellationRequest, CleanupStatus, CloseRequest, CloseResult, TurnEvent, TurnRequest,
        TurnResult,
    },
};
use wefton_execution_ports::transport::{TurnAcceptCallback, TurnActivity};
use wefton_execution_ports::{
    clock::ClockPort,
    process::ProcessPort,
    transport::{
        EffortSwitch, RuntimeOpenRequest, RuntimeProbeInputPort, RuntimeWriteAccess, TransportPort,
    },
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn missing(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("Unknown {what}"),
        details: Default::default(),
    }
}

#[cfg(not(windows))]
const GUEST_CWD: &str = "/work";

pub(super) fn refused(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

pub(super) fn guest_request(
    request: &RuntimeOpenRequest,
) -> Result<RuntimeOpenRequest, WeftonError> {
    #[cfg(windows)]
    if let Some(prepared) = request.prepared_windows_muse.as_ref() {
        if request.retained_backend.is_some() {
            return Err(refused(
                ErrorCode::InvalidInput,
                "Prepared Muse cannot carry a started binding / 已準備的 Muse 不可攜帶已啟動的繫結",
                "prepared_binding_exclusive",
            ));
        }
        prepared
            .evidence()
            .verify_open(request, std::time::Instant::now())?;
        return Ok(request.clone());
    }
    let binding = request.retained_backend.as_ref().ok_or_else(|| {
        refused(
            ErrorCode::InvalidInput,
            "Runtime opening needs its retained launch",
            "retained_binding_required",
        )
    })?;
    let work = &binding.request().work;
    let policy = &binding.request().policy;
    let review_copy = matches!((policy.approved_root_identities.as_slice(), policy.review_roots.as_slice()), ([root], [copy, scratch]) if root == copy && copy != scratch && std::path::Path::new(copy).is_absolute() && std::path::Path::new(scratch).is_absolute() && std::path::Path::new(copy) == request.cwd);
    let allowed = matches!(
        (
            &request.write_access,
            policy.role.as_str(),
            policy.work_access.as_str()
        ),
        (RuntimeWriteAccess::Write, "worker" | "engineer", "rw")
            | (
                RuntimeWriteAccess::Read,
                "worker" | "engineer" | "researcher" | "reviewer" | "dispatcher" | "integrator",
                "ro"
            )
    ) || (request.write_access == RuntimeWriteAccess::Write
        && policy.role == "reviewer"
        && policy.work_access == "rw"
        && review_copy);
    if work.project_id != request.scope.project_id
        || work.agent_id != request.scope.agent_id
        || work.session_id != request.scope.session_id
        || work.runtime_id != request.runtime_id
        || request.scope.mode != request.write_access
        || binding.request().account_login_ref != request.account_login_ref
        || !allowed
    {
        return Err(refused(
            ErrorCode::InvalidInput,
            "Runtime opening does not match its retained launch",
            "retained_binding_mismatch",
        ));
    }
    #[cfg(windows)]
    {
        let normalize = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix;
        if !matches!(policy.approved_root_identities.as_slice(), [root]
            if request.cwd.is_absolute() && request.cwd.to_str().is_some_and(|cwd| normalize(root) == normalize(cwd)))
        {
            return Err(refused(
                ErrorCode::Forbidden,
                "Runtime working directory differs from the retained Windows root / 執行階段工作目錄與保留的 Windows 根目錄不符",
                "retained_work_root_mismatch",
            ));
        }
        Ok(request.clone())
    }
    #[cfg(not(windows))]
    Ok(RuntimeOpenRequest {
        cwd: PathBuf::from(GUEST_CWD),
        ..request.clone()
    })
}

pub(crate) trait TransportMaker: Send + Sync {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError>;

    fn pre_opening_refusal(&self, _runtime_id: &str) -> Result<(), WeftonError> {
        Ok(())
    }

    /// Whether this maker's transports apply a changed effort TO
    /// `new_effort` (`None` is back to "none given") to a resumed
    /// conversation. The default keeps the old behavior (a changed effort
    /// starts a new conversation, silently).
    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        EffortSwitch::Unknown
    }
}

struct Route {
    transport: Arc<dyn TransportPort>,
    scope: LaunchScope,
}
#[derive(Default)]
struct Routes {
    sessions: BTreeMap<String, Route>,
    turns: BTreeMap<String, String>,
}

pub(crate) struct NativeRpcRouter {
    runtime_id: String,
    maker: Box<dyn TransportMaker>,
    routes: Mutex<Routes>,
    pub(super) orphans: Mutex<Vec<Arc<dyn TransportPort>>>,
}
struct ActiveTurn<'a> {
    router: &'a NativeRpcRouter,
    turn_id: String,
}
impl Drop for ActiveTurn<'_> {
    fn drop(&mut self) {
        self.router.routes().turns.remove(&self.turn_id);
    }
}
impl NativeRpcRouter {
    pub(crate) fn new(
        process: Arc<dyn ProcessPort>,
        parent: ChildEnvironment,
        clock: Arc<dyn ClockPort>,
        probe: Arc<dyn RuntimeProbeInputPort>,
        admitted: wefton_transports::session_rpc::ReviewedCodexIdentity,
    ) -> Self {
        Self::with_maker(super::runtime_factories::codex_maker(
            process, parent, clock, probe, admitted,
        ))
    }
    pub(super) fn with_maker(maker: Box<dyn TransportMaker>) -> Self {
        Self::with_runtime_maker(
            wefton_transports::session_rpc::reviewed_codex_identity()
                .runtime_id
                .to_owned(),
            maker,
        )
    }
    pub(crate) fn with_runtime_maker(runtime_id: String, maker: Box<dyn TransportMaker>) -> Self {
        Self {
            runtime_id,
            maker,
            routes: Mutex::new(Routes::default()),
            orphans: Mutex::new(Vec::new()),
        }
    }
    fn routes(&self) -> std::sync::MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub(super) fn route(&self, session: &str) -> Result<Arc<dyn TransportPort>, WeftonError> {
        self.routes()
            .sessions
            .get(session)
            .map(|route| route.transport.clone())
            .ok_or_else(|| missing("runtime session"))
    }

    fn begin_turn(
        &self,
        request: &TurnRequest,
    ) -> Result<(Arc<dyn TransportPort>, ActiveTurn<'_>), WeftonError> {
        let mut routes = self.routes();
        let route = routes
            .sessions
            .get(&request.runtime_session_id)
            .ok_or_else(|| missing("runtime session"))?;
        if route.scope.project_id != request.project_id || route.scope.agent_id != request.agent_id
        {
            return Err(missing("runtime session"));
        }
        let transport = route.transport.clone();
        if routes.turns.contains_key(&request.turn_id) {
            return Err(refused(
                ErrorCode::Conflict,
                "Runtime turn already active",
                "turn_id_in_use",
            ));
        }
        routes
            .turns
            .insert(request.turn_id.clone(), request.runtime_session_id.clone());
        Ok((
            transport,
            ActiveTurn {
                router: self,
                turn_id: request.turn_id.clone(),
            },
        ))
    }

    fn adopt(
        &self,
        id: String,
        transport: Arc<dyn TransportPort>,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        let reason = {
            let mut routes = self.routes();
            if id.is_empty() {
                "runtime_session_id_empty"
            } else if routes.sessions.contains_key(&id) {
                "runtime_session_id_duplicate"
            } else {
                routes.sessions.insert(
                    id.clone(),
                    Route {
                        transport,
                        scope: request.scope.clone(),
                    },
                );
                return Ok(id);
            }
        };
        let closed = transport.drain(&CloseRequest {
            runtime_session_id: id,
            mode: TreeCloseMode::Cancel,
            deadline: request.deadline.clone(),
        });
        let mut error = refused(ErrorCode::Conflict, "Runtime session id refused", reason);
        if closed.cleanup != CleanupStatus::VerifiedStopped {
            error.details.insert(
                "cleanup".into(),
                JsonValue::String("cleanup_unconfirmed".into()),
            );
            self.orphans
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(transport);
        }
        Err(error)
    }
}
impl NativeRpcRouter {
    fn finish_turn(
        &self,
        request: &TurnRequest,
        transport: &dyn TransportPort,
        result: TurnResult,
    ) -> Result<TurnResult, WeftonError> {
        if self.runtime_id == "cursor.cursor"
            && result.runtime_session_id != request.runtime_session_id
            && !result.runtime_session_id.is_empty()
        {
            let mut routes = self.routes();
            if routes.sessions.contains_key(&result.runtime_session_id) {
                let closed = transport.drain(&CloseRequest {
                    runtime_session_id: request.runtime_session_id.clone(),
                    mode: TreeCloseMode::Cancel,
                    deadline: request.deadline.clone(),
                });
                if closed.cleanup == CleanupStatus::VerifiedStopped {
                    routes.sessions.remove(&request.runtime_session_id);
                }
                let mut error = refused(
                    ErrorCode::Conflict,
                    "Cursor session identity already routed / Cursor 工作階段識別已使用",
                    "runtime_session_id_duplicate",
                );
                if closed.cleanup != CleanupStatus::VerifiedStopped {
                    error.details.insert(
                        "cleanup".into(),
                        JsonValue::String("cleanup_unconfirmed".into()),
                    );
                }
                return Err(error);
            }
            if let Some(route) = routes.sessions.remove(&request.runtime_session_id) {
                routes
                    .sessions
                    .insert(result.runtime_session_id.clone(), route);
            }
        }
        Ok(result)
    }
}

impl TransportPort for NativeRpcRouter {
    fn runtime_id(&self) -> Option<&str> {
        Some(&self.runtime_id)
    }
    fn effort_switch(&self, new_effort: Option<&str>) -> EffortSwitch {
        self.maker.effort_switch(new_effort)
    }
    fn preflight_runtime(&self) -> Result<(), WeftonError> {
        self.maker.pre_opening_refusal(&self.runtime_id)
    }
    fn offers_compaction(&self, runtime_session_id: &str) -> bool {
        self.route(runtime_session_id)
            .is_ok_and(|transport| transport.offers_compaction(runtime_session_id))
    }
    fn compact_runtime(
        &self,
        runtime_session_id: &str,
        request: &RuntimeOpenRequest,
    ) -> wefton_execution_ports::transport::RuntimeCompaction {
        self.route(runtime_session_id).map_or(
            wefton_execution_ports::transport::RuntimeCompaction::Interrupted,
            |transport| transport.compact_runtime(runtime_session_id, request),
        )
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.maker.pre_opening_refusal(&request.runtime_id)?;
        let request = guest_request(request)?;
        if request.runtime_id != self.runtime_id {
            return Err(refused(
                ErrorCode::NotFound,
                "Runtime mismatch",
                "runtime_mismatch",
            ));
        }
        let transport = self.maker.make(&request)?;
        let id = transport.open_runtime(&request)?;
        self.adopt(id, transport, &request)
    }
    fn send_turn(
        &self,
        request: &TurnRequest,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        let (transport, _turn) = self.begin_turn(request)?;
        let result = transport.send_turn(request, on_event)?;
        self.finish_turn(request, transport.as_ref(), result)
    }
    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        let (transport, _turn) = self.begin_turn(request)?;
        transport.send_turn_with_acceptance(request, on_accept, on_event)
    }
    fn send_turn_observed(
        &self,
        request: &TurnRequest,
        accept: Option<TurnAcceptCallback<'_>>,
        activity: &mut dyn FnMut(TurnActivity),
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        let (transport, _turn) = self.begin_turn(request)?;
        let migrate_cursor = accept.is_none();
        let result = transport.send_turn_observed(request, accept, activity, on_event)?;
        if migrate_cursor {
            self.finish_turn(request, transport.as_ref(), result)
        } else {
            Ok(result)
        }
    }
    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        self.route(&request.runtime_session_id)?.steer(request)
    }
    fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        let session = self
            .routes()
            .turns
            .get(&request.turn_id)
            .cloned()
            .ok_or_else(|| missing("active turn"))?;
        self.route(&session)?.interrupt(request)
    }
    fn resume_runtime(
        &self,
        runtime_session_id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.maker.pre_opening_refusal(&request.runtime_id)?;
        let request = guest_request(request)?;
        if request.runtime_id != self.runtime_id {
            return Err(refused(
                ErrorCode::NotFound,
                "Runtime mismatch",
                "runtime_mismatch",
            ));
        }
        let transport = self.maker.make(&request)?;
        let id = transport.resume_runtime(runtime_session_id, &request)?;
        self.adopt(id, transport, &request)
    }
    fn drain(&self, request: &CloseRequest) -> CloseResult {
        let Ok(transport) = self.route(&request.runtime_session_id) else {
            return CloseResult {
                runtime_session_id: request.runtime_session_id.clone(),
                cleanup: CleanupStatus::CleanupUnconfirmed,
                reason: Some("unknown_session".into()),
            };
        };
        let result = transport.drain(request);
        if result.cleanup == CleanupStatus::VerifiedStopped {
            let mut routes = self.routes();
            routes.sessions.remove(&request.runtime_session_id);
            routes
                .turns
                .retain(|_, session| session != &request.runtime_session_id);
        }
        result
    }
}
