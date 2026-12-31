//! The pi one-shot maker, Linux only.
//!
//! One turn owns one relay and one private config file. The maker opens
//! the relay for the turn's route, writes the config that points pi at
//! it, and wraps the retained one-shot child. When the turn ends (reply,
//! failure, stop, timeout, crash of the child) the wrapper drops the
//! relay and scrubs the token; when the host itself crashed, the next
//! make scrubs the stale files first.

use std::path::PathBuf;
use std::sync::Arc;
use wefton_execution_ports::transport::{EffortSwitch, RuntimeOpenRequest, TransportPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::super::native_runtime_router::TransportMaker;
use super::RuntimeTransportFactory;

#[cfg_attr(not(test), allow(dead_code))]
#[path = "pi_launch.rs"]
mod launch;

const PI_RUNTIME_ID: &str = "pi.pi";

pub(crate) struct PiFactory {
    pub(crate) parent: wefton_contracts::child_env::ChildEnvironment,
    pub(crate) data_dir: PathBuf,
}

impl RuntimeTransportFactory for PiFactory {
    fn runtime_id(&self) -> &str {
        PI_RUNTIME_ID
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(PiMaker {
            parent: self.parent.clone(),
            data_dir: self.data_dir.clone(),
        })
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct PiMaker {
    parent: wefton_contracts::child_env::ChildEnvironment,
    data_dir: PathBuf,
}

fn refusal(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: [
            ("reason".to_owned(), JsonValue::String(reason.into())),
            ("message_zh_tw".to_owned(), JsonValue::String(zh.into())),
        ]
        .into(),
    }
}

#[cfg(not(target_os = "linux"))]
impl TransportMaker for PiMaker {
    fn make(&self, _request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        Err(refusal(
            ErrorCode::Unsupported,
            "pi_linux_only",
            "pi runs on Linux in this release",
            "這個版本的 pi 只在 Linux 上執行",
        ))
    }

    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        EffortSwitch::NoSwitch
    }
}

#[cfg(target_os = "linux")]
mod linux_turn {
    use super::*;
    use std::path::Path;
    use wefton_contracts::turn_contract::{
        API_ROUTE_BEGAN, API_ROUTE_DAY_LIMIT, API_ROUTE_TURN_LIMIT, TurnRequest, TurnResult,
        TurnStatus,
    };
    use wefton_execution_ports::transport::RuntimeWriteAccess;
    use wefton_gateway::budget::AdmitFail;

    use super::super::super::turn_relay::{TurnRelay, open_turn_relay_at};
    use super::launch::{GatewayGrant, write_config};

    /// The config file pi reads in its private folder. Same name as
    /// [`write_config`] writes; the tests fail loudly if they diverge.
    const MODELS_FILE: &str = "models.json";

    /// Remove the turn's token, socket and pi's auth caches. pi recreates
    /// the caches from the fresh models.json; stale ones break the next
    /// turn inside the sandbox (EACCES on auth.json) and could carry auth
    /// state across the turn boundary. The folder is the sandbox's to write:
    /// whatever it left under these names goes, and no link is followed.
    pub(crate) fn scrub_turn_files(state_dir: &Path) -> Result<(), WeftonError> {
        for name in [
            MODELS_FILE,
            wefton_transports::pi_pi::RELAY_SOCKET_NAME,
            "auth.json",
            "models-store.json",
        ] {
            let path = state_dir.join(name);
            let removed = match std::fs::symlink_metadata(&path) {
                Ok(seen) if seen.is_dir() => std::fs::remove_dir_all(&path),
                Ok(_) => std::fs::remove_file(&path),
                Err(error) => Err(error),
            };
            match removed {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(state_unwritable(error)),
            }
        }
        Ok(())
    }

    fn state_unwritable(error: std::io::Error) -> WeftonError {
        refusal(
            ErrorCode::IoError,
            "pi_state_unwritable",
            &format!("the turn's state folder is not writable: {}", error.kind()),
            &format!("回合狀態資料夾無法寫入：{}", error.kind()),
        )
    }

    /// The host never reads pi's session files in the state dir: the folder is
    /// the agent's side to write, and whatever the host read there could
    /// mislead it (a link in the place of `sessions` can point anywhere on
    /// the host). Every turn that goes on after an unfinished one starts with
    /// the same lead, true whether pi's session survived or not (see the
    /// cut-off lead); pi itself resumes a good file, skips a cut last line,
    /// and starts a new session for a damaged one.
    ///
    /// The turn's end in wefton's words: the usage is always the relay's
    /// count, and a token limit or a busy route is an ending of its own. The relay knows which
    /// limit it was; nothing is read out of what pi quotes. The texts are
    /// masked last: whatever pi quotes can never carry the route's key or the
    /// turn's token into the turn's messages.
    pub(crate) fn map_pi_turn_result(mut result: TurnResult, relay: &TurnRelay) -> TurnResult {
        let began = if relay.answered() {
            API_ROUTE_BEGAN
        } else {
            ""
        };
        let reason = if let Some(limit) = relay.limit_reached()
            && matches!(result.status, TurnStatus::Failed | TurnStatus::TimedOut)
        {
            Some(match limit {
                AdmitFail::Turn { limit } => format!("{began}{API_ROUTE_TURN_LIMIT}{limit}"),
                AdmitFail::RouteDay { .. } | AdmitFail::ProviderDay { .. } => {
                    format!("{began}{API_ROUTE_DAY_LIMIT}")
                }
            })
        } else if let Some(busy) = relay.busy()
            && matches!(result.status, TurnStatus::Failed | TurnStatus::TimedOut)
        {
            Some(format!("{began}{}", busy.reason()))
        } else {
            None
        };
        if let Some(reason) = reason {
            // A relay limit is authoritative. Pi may report the refused
            // request as a sign-in failure, which would block resumption.
            result.ok = false;
            result.status = TurnStatus::Failed;
            result.reply = None;
            result.reason = Some(reason);
            result.failure_class = None;
            result.failure_detail = None;
            result.failure_retry_after_ms = None;
        }
        // Here, while the relay still holds the route's key and the turn's
        // token as secrets: after its end nobody knows them any more.
        result.redact();
        result.usage = relay.usage();
        result
    }

    pub(crate) struct PiTurnTransport {
        inner: wefton_transports::session_oneshot::OneShotTransport,
        relay: std::sync::Mutex<Option<TurnRelay>>,
        state_dir: PathBuf,
    }

    impl PiTurnTransport {
        pub(crate) fn wrap(
            inner: wefton_transports::session_oneshot::OneShotTransport,
            relay: TurnRelay,
            state_dir: PathBuf,
        ) -> Self {
            Self {
                inner,
                relay: std::sync::Mutex::new(Some(relay)),
                state_dir,
            }
        }

        /// The end of a turn: map the result, then drop the relay and
        /// scrub the token, also when the child failed.
        fn end_turn(
            &self,
            mut relay: Option<TurnRelay>,
            outcome: Result<TurnResult, WeftonError>,
        ) -> Result<TurnResult, WeftonError> {
            // The books are read only after the last request has settled.
            if let Some(relay) = relay.as_mut() {
                relay.finish();
            }
            let mapped = match (relay.as_ref(), outcome) {
                (Some(relay), Ok(result)) => Ok(map_pi_turn_result(result, relay)),
                (_, outcome) => outcome,
            };
            drop(relay);
            // Best effort: whatever is left, the next make refuses loudly
            // on it instead of running with a stale token.
            let _ = scrub_turn_files(&self.state_dir);
            mapped
        }

        fn take_relay(&self) -> Option<TurnRelay> {
            self.relay
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        }
    }

    impl Drop for PiTurnTransport {
        fn drop(&mut self) {
            drop(self.take_relay());
            let _ = scrub_turn_files(&self.state_dir);
        }
    }

    impl TransportPort for PiTurnTransport {
        fn runtime_id(&self) -> Option<&str> {
            self.inner.runtime_id()
        }
        fn preflight_runtime(&self) -> Result<(), WeftonError> {
            self.inner.preflight_runtime()
        }
        fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
            self.inner.open_runtime(request)
        }
        fn send_turn(
            &self,
            request: &TurnRequest,
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<TurnResult, WeftonError> {
            let relay = self.take_relay();
            if let Some(relay) = &relay {
                relay.name_turn(request)?;
            }
            let outcome = self.inner.send_turn(request, on_event);
            self.end_turn(relay, outcome)
        }
        fn send_turn_with_acceptance(
            &self,
            request: &TurnRequest,
            on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<TurnResult, WeftonError> {
            let relay = self.take_relay();
            if let Some(relay) = &relay {
                relay.name_turn(request)?;
            }
            let outcome = self
                .inner
                .send_turn_with_acceptance(request, on_accept, on_event);
            self.end_turn(relay, outcome)
        }
        fn send_turn_observed(
            &self,
            request: &TurnRequest,
            accept: Option<wefton_execution_ports::transport::TurnAcceptCallback<'_>>,
            activity: &mut dyn FnMut(wefton_execution_ports::transport::TurnActivity),
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<TurnResult, WeftonError> {
            let relay = self.take_relay();
            if let Some(relay) = &relay {
                relay.name_turn(request)?;
            }
            let outcome = self
                .inner
                .send_turn_observed(request, accept, activity, on_event);
            self.end_turn(relay, outcome)
        }
        fn steer(
            &self,
            request: &wefton_contracts::steer::SteerRequest,
        ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
            self.inner.steer(request)
        }
        fn interrupt(
            &self,
            request: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<TurnResult, WeftonError> {
            let relay = self.take_relay();
            let outcome = self.inner.interrupt(request);
            self.end_turn(relay, outcome)
        }
        fn resume_runtime(
            &self,
            runtime_session_id: &str,
            request: &RuntimeOpenRequest,
        ) -> Result<String, WeftonError> {
            self.inner.resume_runtime(runtime_session_id, request)
        }
        fn drain(
            &self,
            request: &wefton_contracts::turn_contract::CloseRequest,
        ) -> wefton_contracts::turn_contract::CloseResult {
            let outcome = self.inner.drain(request);
            drop(self.take_relay());
            let _ = scrub_turn_files(&self.state_dir);
            outcome
        }
        fn lock_loss_retry_observed_turn_over(&self) {
            self.inner.lock_loss_retry_observed_turn_over()
        }
        fn lock_loss_retry_thread_exited(&self) {
            self.inner.lock_loss_retry_thread_exited()
        }
    }

    impl TransportMaker for super::PiMaker {
        fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
            EffortSwitch::NoSwitch
        }

        fn make(
            &self,
            request: &RuntimeOpenRequest,
        ) -> Result<Arc<dyn TransportPort>, WeftonError> {
            // The maker signature is the shared transport trait's, so the
            // gate takes the token resolved here through the one admission.
            let consent = crate::app_entry::paid_models::stored_consent(&self.data_dir);
            let consent = crate::app_entry::paid_models::check(
                consent,
                &self.data_dir,
                Some(&request.scope.project_id),
            )?;
            self.make_paid(request, consent)
        }
    }

    impl super::PiMaker {
        fn make_paid(
            &self,
            request: &RuntimeOpenRequest,
            consent: crate::app_entry::paid_models::PaidConsent,
        ) -> Result<Arc<dyn TransportPort>, WeftonError> {
            let binding = request.retained_backend.as_ref().ok_or_else(|| {
                refusal(
                    ErrorCode::InvalidInput,
                    "pi_retained_binding_required",
                    "Pi opening needs its retained launch process",
                    "pi 開啟需要其保留的啟動程序",
                )
            })?;
            let route = request.model.as_deref().ok_or_else(|| {
                refusal(
                    ErrorCode::InvalidInput,
                    "pi_route_required",
                    "pi turns need a route: the agent needs a model (the route name)",
                    "pi 回合需要路由：代理須指定 model（路由名稱）",
                )
            })?;
            if !wefton_usage::api_route::name_ok(route) {
                return Err(refusal(
                    ErrorCode::InvalidInput,
                    "pi_route_invalid",
                    "the route name is invalid: lowercase letters, digits, - and _, up to 64",
                    "路由名稱無效：小寫字母、數字、- 與 _，最多 64 字",
                ));
            }
            let state = PathBuf::from(binding.request().policy.state_identity.clone());
            if !state.is_dir() {
                return Err(refusal(
                    ErrorCode::InvalidInput,
                    "pi_state_unavailable",
                    "the turn's state folder is missing",
                    "回合狀態資料夾遺失",
                ));
            }
            // A crashed host left the last turn's files: clean them before
            // anything of this turn is written.
            scrub_turn_files(&state)?;
            // Before any secret exists: the sandbox must be the verified one.
            let process = wefton_transports::retained_pi_process(request)?;
            let socket = state.join(wefton_transports::pi_pi::RELAY_SOCKET_NAME);
            let relay = open_turn_relay_at(consent, &self.data_dir, route, &socket)?;
            let grant = GatewayGrant {
                base_url: TurnRelay::base_url(wefton_transports::pi_pi::PI_RELAY_PORT),
                token: relay.token().to_owned(),
                model: wefton_transports::pi_pi::PI_MODEL.to_owned(),
            };
            if let Err(error) = write_config(consent, &state, &grant) {
                drop(relay);
                let _ = scrub_turn_files(&state);
                return Err(state_unwritable(error));
            }
            let built = (|| {
                let manifest = wefton_transports::session_oneshot::manifest_transport("pi.pi")?;
                let options = wefton_transports::session_oneshot::OneShotSessionOptions {
                    cwd: request.cwd.clone(),
                    // The route rides the relay on the host; the fixed
                    // guest argument list carries no model.
                    model: None,
                    effort: None,
                    options: Default::default(),
                    placeholders: Default::default(),
                    instructions: None,
                    recap: None,
                    write: request.write_access == RuntimeWriteAccess::Write,
                    conversation: false,
                    resume: None,
                };
                let inner = wefton_transports::session_oneshot::open_one_shot_transport(
                    process,
                    self.parent.clone(),
                    manifest,
                    options,
                )?
                .with_verified_linux_stdin(binding)?;
                Ok::<_, WeftonError>(PiTurnTransport::wrap(inner, relay, state.clone()))
            })();
            match built {
                Ok(transport) => Ok(Arc::new(transport)),
                Err(error) => {
                    let _ = scrub_turn_files(&state);
                    Err(error)
                }
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux_turn::{PiTurnTransport, map_pi_turn_result, scrub_turn_files};
