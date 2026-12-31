use crate::config::Config;
use crate::state::{
    AppState, CircuitConfig, CircuitState, ModelStats, ProviderState, RequestLog, RoutingPolicy,
    SessionAffinity,
};
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use http_body::Body as HttpBody;
use reqwest::Url;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc,
};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::warn;

/// Launch-local in-flight request limiter. The count (not a semaphore) is
/// the limit: reload stores a new limit here and later admissions see it
/// at once, while in-flight requests drain under the old count.
#[derive(Debug)]
struct InflightLimiter {
    count: AtomicUsize,
    limit: AtomicUsize,
}

/// Release guard: returns the admission slot when the response body ends
/// or is dropped, so a streaming body keeps its slot while open.
struct InflightRelease(Arc<InflightLimiter>);

impl Drop for InflightRelease {
    fn drop(&mut self) {
        self.0.count.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Response body that holds the admission slot until the body ends or
/// is dropped, so a streaming body keeps its slot while it is still open.
struct PermitBody {
    inner: Body,
    _release: Option<InflightRelease>,
}

impl HttpBody for PermitBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}
pub mod budget;
pub mod config;
pub mod error;
mod provider_error;
pub mod router;
pub mod routes;
pub mod state;
pub mod translate;
pub mod translate_stream;
pub mod upstream;
#[derive(Clone)]
struct ReloadableState {
    app_state: tokio::sync::watch::Receiver<Arc<AppState>>,
}
impl axum::extract::FromRef<ReloadableState> for Arc<AppState> {
    fn from_ref(state: &ReloadableState) -> Self {
        state.app_state.borrow().clone()
    }
}

fn build_app_state(config: Config, previous: Option<&AppState>) -> Result<AppState, String> {
    let virtual_models = config.flatten_virtual_models().map_err(|e| e.to_string())?;
    let mut providers = Vec::new();
    for p in config.providers {
        if !p.enabled {
            continue;
        }
        let mut url = Url::parse(&p.base_url).map_err(|e| {
            format!(
                "Invalid base URL '{}' for provider '{}': {}",
                p.base_url, p.name, e
            )
        })?;
        // A base without a trailing slash would lose its last segment on
        // every relative join (`Url::join` replaces it): normalize once so
        // `/proxy/v1` and `/proxy/v1/` reach the same upstream paths.
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }

        let auth_header = match p.auth_header.as_deref() {
            Some(h) => Some(
                reqwest::header::HeaderName::from_bytes(h.as_bytes()).map_err(|e| {
                    format!(
                        "Invalid auth_header '{}' for provider '{}': {}",
                        h, p.name, e
                    )
                })?,
            ),
            None => None,
        };
        let mut state = ProviderState {
            name: p.name,
            base_url: url,
            api_key: p.api_key,
            models: p.models,
            upstream_timeout_secs: p.upstream_timeout_secs,
            cost_per_mtok: p.cost_per_mtok,
            api: p.api,
            compat_supports_store: p
                .compat
                .as_ref()
                .and_then(|compat| compat.supports_store)
                .unwrap_or(true),
            health_sink: std::sync::Mutex::new(None),
            tuning: crate::state::ProviderTuning {
                circuit_failure_threshold: p.circuit_failure_threshold,
                circuit_base_cooldown_secs: p.circuit_base_cooldown_secs,
                first_byte_timeout_secs: p.first_byte_timeout_secs,
                auth_header,
            },
            circuit: Arc::new(RwLock::new(CircuitState::Closed)),
            consecutive_failures: Arc::new(RwLock::new(0)),
            rate_limited_until: Arc::new(RwLock::new(None)),
            last_attempt_time: Arc::new(RwLock::new(None)),
            probe_in_flight: Arc::new(AtomicBool::new(false)),
            probe_generation: Arc::new(AtomicU64::new(0)),
            manual_disabled: AtomicBool::new(false),
            requests: AtomicU64::new(0),
            successes: AtomicU64::new(0),
            tokens_input: AtomicU64::new(0),
            tokens_output: AtomicU64::new(0),
            model_stats: Arc::new(ModelStats::default()),
            model_health: Default::default(),
        };

        // Live state transfers only to the same endpoint: a provider entry
        // that changed its base URL starts fresh instead of inheriting the
        // old circuit, counters and health.
        if let Some(old) = previous.and_then(|prev| {
            prev.providers
                .iter()
                .find(|o| o.name == state.name && o.base_url == state.base_url)
        }) {
            state.circuit = old.circuit.clone();
            state.consecutive_failures = old.consecutive_failures.clone();
            state.rate_limited_until = old.rate_limited_until.clone();
            state.last_attempt_time = old.last_attempt_time.clone();
            state.probe_in_flight = old.probe_in_flight.clone();
            state.probe_generation = old.probe_generation.clone();
            state.manual_disabled = AtomicBool::new(
                old.manual_disabled
                    .load(std::sync::atomic::Ordering::Acquire),
            );
            state.requests =
                AtomicU64::new(old.requests.load(std::sync::atomic::Ordering::Relaxed));
            state.successes =
                AtomicU64::new(old.successes.load(std::sync::atomic::Ordering::Relaxed));
            state.tokens_input =
                AtomicU64::new(old.tokens_input.load(std::sync::atomic::Ordering::Relaxed));
            state.tokens_output =
                AtomicU64::new(old.tokens_output.load(std::sync::atomic::Ordering::Relaxed));
            state.model_stats = old.model_stats.clone();
            state.model_health = old.model_health.clone();
            state.health_sink = std::sync::Mutex::new(
                old.health_sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            );
        }
        providers.push(state);
    }

    let upstreams =
        upstream::Upstreams::new().map_err(|e| format!("Failed to build HTTP client: {}", e))?;

    let policies: std::collections::HashMap<String, RoutingPolicy> = config
        .policies
        .iter()
        .map(|(vm, policy)| {
            let mapped = match policy {
                crate::config::PolicyConfig::Priority => RoutingPolicy::Priority,
                crate::config::PolicyConfig::Fastest => RoutingPolicy::Fastest,
                crate::config::PolicyConfig::Cheapest => RoutingPolicy::Cheapest,
            };
            (vm.clone(), mapped)
        })
        .collect();

    let upstream_timeout_secs = config.server.upstream_timeout_secs;
    let request_log_capacity = config.server.request_log_capacity;
    // Affinity caches and the request log survive a reload only when their
    // settings are unchanged: a successful reload enacts the new limits
    // instead of silently keeping the old ones.
    let keep_session_affinity = previous.is_some_and(|p| {
        p.server.session_affinity_ttl_secs == config.server.session_affinity_ttl_secs
            && p.server.session_affinity_capacity == config.server.session_affinity_capacity
    });
    let keep_response_affinity = previous.is_some_and(|p| {
        p.server.response_affinity_ttl_secs == config.server.response_affinity_ttl_secs
            && p.server.response_affinity_capacity == config.server.response_affinity_capacity
    });
    let keep_request_log =
        previous.is_some_and(|p| p.server.request_log_capacity == request_log_capacity);
    let route_stats = previous.map(|p| p.route_stats.clone()).unwrap_or_default();
    // The launch's budget survives a reload even when the request log
    // is replaced: the new log's slot inherits the same budget, so
    // admissions and settlements keep meeting in one account.
    let inherited_budget = previous.and_then(|p| p.request_log.budget.get().cloned());
    if previous.is_some() {
        // Prune counters and health the new config no longer references:
        // route/model storage must stay bounded in the reload count, while
        // an unchanged reload keeps every live entry.
        let mut keep_routes: std::collections::HashSet<String> = config
            .virtual_models
            .keys()
            .chain(config.aliases.keys())
            .chain(config.aliases.values())
            .cloned()
            .collect();
        if let Some(default) = &config.server.default_model {
            keep_routes.insert(default.clone());
        }
        route_stats.retain(&keep_routes);
        for state in &providers {
            let mut keep_models: std::collections::HashSet<String> =
                state.models.iter().cloned().collect();
            for target in virtual_models.values().flatten() {
                if target.provider == state.name {
                    keep_models.insert(target.model.clone());
                }
            }
            state.model_health.retain(&keep_models);
            let keep_keys: std::collections::HashSet<String> = keep_models
                .iter()
                .map(|m| ModelStats::key(&state.name, m))
                .collect();
            state.model_stats.retain(&keep_keys);
        }
    }
    Ok(AppState {
        shutdown: previous
            .map(|p| p.shutdown.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
        busy_clock: previous.map(|p| p.busy_clock.clone()).unwrap_or_default(),
        providers,
        virtual_models,
        aliases: config.aliases,
        default_model: config.server.default_model.clone(),
        circuit: CircuitConfig {
            failure_threshold: config.server.circuit_failure_threshold,
            base_cooldown_secs: config.server.circuit_base_cooldown_secs,
            rate_limit_fallback_secs: config.server.rate_limit_fallback_secs,
        },
        route_stats,
        policies,
        routing_calls: AtomicU64::new(
            previous
                .map(|p| p.routing_calls.load(std::sync::atomic::Ordering::Relaxed))
                .unwrap_or(0),
        ),
        api_keys: config.server.api_keys.clone(),
        session_affinity: if keep_session_affinity {
            previous
                .map(|p| p.session_affinity.clone())
                .expect("previous state exists when keeping affinity")
        } else {
            Arc::new(SessionAffinity::new(
                std::time::Duration::from_secs(config.server.session_affinity_ttl_secs),
                config.server.session_affinity_capacity,
            ))
        },
        session_affinity_header: config.server.session_affinity_header.clone(),

        response_affinity: if keep_response_affinity {
            previous
                .map(|p| p.response_affinity.clone())
                .expect("previous state exists when keeping affinity")
        } else {
            Arc::new(SessionAffinity::new(
                std::time::Duration::from_secs(config.server.response_affinity_ttl_secs),
                config.server.response_affinity_capacity,
            ))
        },
        server: config.server,
        request_log: if keep_request_log {
            previous
                .map(|p| p.request_log.clone())
                .expect("previous state exists when keeping the log")
        } else {
            let log = RequestLog::new(request_log_capacity);
            if let Some(budget) = &inherited_budget {
                let _ = log.budget.set(budget.clone());
            }
            Arc::new(log)
        },
        upstreams,
        upstream_timeout_secs,
    })
}

fn generate_request_id() -> String {
    format!("wefton-gw-{:016x}", rand::random::<u64>())
}

async fn add_request_id(mut req: Request<Body>, next: Next) -> Response {
    let request_id = generate_request_id();
    req.extensions_mut().insert(request_id.clone());
    let mut response = next.run(req).await;
    if !response.headers().contains_key("x-request-id") {
        response.headers_mut().insert(
            "x-request-id",
            HeaderValue::from_str(&request_id)
                .expect("generated request ID contains invalid characters"),
        );
    }
    response
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn require_api_key(
    State(app_state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let api_keys = &app_state.api_keys;
    if api_keys.is_empty() {
        return next.run(req).await;
    }

    let is_messages = req.uri().path().starts_with("/v1/messages");
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            is_messages
                .then(|| req.headers().get("x-api-key").and_then(|v| v.to_str().ok()))
                .flatten()
        });

    let authorized = presented.is_some_and(|key| {
        api_keys
            .iter()
            .any(|candidate| constant_time_eq(candidate.as_str().as_bytes(), key.as_bytes()))
    });

    if authorized {
        next.run(req).await
    } else {
        warn!(target: "wefton_gateway::security", "Rejected /v1 request with invalid or missing API key");
        if is_messages {
            return routes::anthropic_bilingual_error_response(
                "Missing or invalid API key",
                "缺少或無效的金鑰",
                "gateway_unauthorized",
                "authentication_error",
                StatusCode::UNAUTHORIZED,
            );
        }
        let body = serde_json::json!({
            "error": {
                "reason": "gateway_unauthorized",
                "message": "Missing or invalid API key",
                "message_zh_tw": "缺少或無效的金鑰",
                "type": "invalid_request_error",
                "code": 401
            }
        });
        (StatusCode::UNAUTHORIZED, Json(body)).into_response()
    }
}

pub const MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;

async fn limit_request_size(req: Request<Body>, next: Next) -> Response {
    let (parts, body) = req.into_parts();
    match axum::body::to_bytes(body, MAX_REQUEST_BYTES).await {
        Ok(bytes) => {
            next.run(Request::from_parts(parts, Body::from(bytes)))
                .await
        }
        Err(_) => {
            let body = serde_json::json!({
                "error": {
                    "reason": "gateway_payload_too_large",
                    "message": "Request body exceeds the size limit",
                    "message_zh_tw": "要求本文超出大小限制",
                    "type": "invalid_request_error",
                    "code": 413
                }
            });
            (StatusCode::PAYLOAD_TOO_LARGE, Json(body)).into_response()
        }
    }
}

fn loopback_host(host: &str) -> bool {
    let bare = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else if host.chars().filter(|c| *c == ':').count() > 1 {
        host.trim_end_matches('.')
    } else {
        host.split(':')
            .next()
            .unwrap_or_default()
            .trim_end_matches('.')
    };
    matches!(
        bare.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

async fn require_loopback_host(req: Request<Body>, next: Next) -> Response {
    let foreign = req
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|host| !loopback_host(host));
    if foreign {
        warn!(target: "wefton_gateway::security", "Rejected /v1 request with non-loopback Host");
        let body = serde_json::json!({
            "error": {
                "reason": "gateway_forbidden_host",
                "message": "Host must be a loopback address",
                "message_zh_tw": "主機必須是回送位址",
                "type": "invalid_request_error",
                "code": 403
            }
        });
        return (StatusCode::FORBIDDEN, Json(body)).into_response();
    }
    next.run(req).await
}

async fn limit_in_flight(
    State(limiter): State<Arc<InflightLimiter>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let admitted = limiter.count.fetch_add(1, Ordering::SeqCst);
    if admitted >= limiter.limit.load(Ordering::SeqCst) {
        limiter.count.fetch_sub(1, Ordering::SeqCst);
        let body = serde_json::json!({
            "error": {
                "reason": "gateway_concurrency_limited",
                "message": "Gateway is at its concurrent request limit; retry shortly",
                "message_zh_tw": "閘道已達並行要求上限，請稍後再試",
                "type": "server_error",
                "code": 503
            }
        });
        return (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response();
    }
    let release = InflightRelease(limiter);
    let response = next.run(req).await;
    let (parts, body) = response.into_parts();
    let wrapped = Body::new(PermitBody {
        inner: body,
        _release: Some(release),
    });
    Response::from_parts(parts, wrapped)
}

pub struct GatewayHandle {
    sender: tokio::sync::watch::Sender<Arc<AppState>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
    shutdown_timeout_secs: Arc<AtomicU64>,
    limiter: Arc<InflightLimiter>,
    health_sink: std::sync::Mutex<Option<Arc<dyn state::HealthSink>>>,
}
impl GatewayHandle {
    /// Put a token limit on this launch. It is set once, before the first
    /// request; a second one is ignored.
    pub fn set_budget(&self, budget: Arc<budget::TurnBudget>) {
        let slot = self.sender.borrow().request_log.budget.clone();
        let _ = slot.set(budget);
    }

    /// Receive entry health transitions on every provider of this launch,
    /// kept across reloads to the same endpoints.
    pub fn set_health_sink(&self, sink: Arc<dyn state::HealthSink>) {
        *self.health_sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink.clone());
        for provider in &self.sender.borrow().providers {
            *provider
                .health_sink
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(sink.clone());
        }
    }

    pub fn reload(&self, config: Config) -> Result<(), String> {
        config.validate().map_err(|error| error.to_string())?;
        let old = self.sender.borrow().clone();
        let next =
            build_app_state(config, Some(&old)).map_err(|_| "invalid configuration".to_string())?;
        // Enact the new launch limits at once: later admissions see the
        // new concurrency limit while in-flight requests drain, and the
        // next stop uses the new shutdown deadline.
        // The launch's health sink follows a reload to every provider,
        // new or re-pointed ones included.
        if let Some(sink) = self
            .health_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            for provider in &next.providers {
                *provider
                    .health_sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(sink.clone());
            }
        }
        self.limiter
            .limit
            .store(next.server.max_in_flight_requests.max(1), Ordering::SeqCst);
        self.shutdown_timeout_secs
            .store(next.server.shutdown_timeout_secs, Ordering::SeqCst);
        self.sender
            .send(Arc::new(next))
            .map_err(|_| "gateway stopped".to_string())
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
    /// One turn's gateway requests, oldest first: the per-request usage the
    /// proxy parsed for requests carrying `turn_tag`. Synchronous; the
    /// caller attributes only when this identifies exactly the turn's own
    /// requests.
    pub fn turn_requests(&self, turn_tag: &str) -> Vec<state::RequestTurnUsage> {
        self.sender
            .borrow()
            .request_log
            .usage_for_turn_tag(turn_tag)
    }
    pub async fn shutdown(mut self) {
        // Launch-local cancellation first: in-flight work starts no new
        // upstream attempt once this flag is set. The listener stops
        // below; separately spawned connections drain until the deadline.
        self.sender.borrow().shutdown.store(true, Ordering::SeqCst);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let limit = Duration::from_secs(self.shutdown_timeout_secs.load(Ordering::SeqCst));
        if tokio::time::timeout(limit, &mut self.task).await.is_err() {
            self.task.abort();
        }
    }
}
pub async fn start(
    config: Config,
    bind: SocketAddr,
) -> Result<GatewayHandle, Box<dyn std::error::Error + Send + Sync>> {
    config.validate()?;
    let app_state =
        Arc::new(build_app_state(config.clone(), None).map_err(|_| "invalid configuration")?);
    let shutdown_timeout_secs = Arc::new(AtomicU64::new(config.server.shutdown_timeout_secs));
    let limiter = Arc::new(InflightLimiter {
        count: AtomicUsize::new(0),
        limit: AtomicUsize::new(config.server.max_in_flight_requests.max(1)),
    });
    let (sender, app_state) = tokio::sync::watch::channel(app_state);
    let state = ReloadableState { app_state };
    use axum::routing::{get, post};
    let state_for_middleware = state.clone();
    let app = axum::Router::new()
        .route("/v1/models", get(routes::list_models))
        .route("/v1/embeddings", post(routes::create_embeddings))
        .route("/v1/decisions", post(routes::create_decisions))
        .route("/v1/systemone", post(routes::create_systemone))
        .route("/v1/completions", post(routes::create_completions))
        .route(
            "/v1/chat/completions",
            post(routes::create_chat_completions),
        )
        .route("/v1/messages", post(routes::create_messages))
        .route("/v1/messages/count_tokens", post(routes::count_tokens))
        .route("/v1/responses", post(routes::create_responses))
        .route(
            "/v1/responses/{id}",
            get(routes::response_by_id).delete(routes::response_by_id),
        )
        .route(
            "/v1/responses/{id}/{action}",
            get(routes::response_action).post(routes::response_action),
        )
        .route("/v1/responses/compact", post(routes::compact_responses))
        .route(
            "/v1/responses/input_tokens",
            post(routes::count_response_input_tokens),
        )
        .route("/v1/conversations", post(routes::create_conversation))
        .route(
            "/v1/conversations/{id}",
            get(routes::conversation_by_id)
                .post(routes::conversation_by_id)
                .delete(routes::conversation_by_id),
        )
        .route(
            "/v1/conversations/{id}/items",
            get(routes::conversation_items).post(routes::conversation_items),
        )
        .route(
            "/v1/conversations/{id}/items/{item_id}",
            get(routes::conversation_item).delete(routes::conversation_item),
        )
        // Execution order is the reverse of stacking: request id, then
        // where from, who are you, size, how many at once, then the
        // budget's endpoint guard, then the handler (which reserves).
        .layer(middleware::from_fn_with_state(
            state_for_middleware.clone(),
            budget::guard,
        ))
        .layer(middleware::from_fn_with_state(
            limiter.clone(),
            limit_in_flight,
        ))
        .layer(middleware::from_fn(limit_request_size))
        .layer(middleware::from_fn_with_state(
            state_for_middleware.clone(),
            require_api_key,
        ))
        .layer(middleware::from_fn(require_loopback_host))
        .layer(middleware::from_fn(add_request_id))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let addr = listener.local_addr()?;
    let (stop, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
    });
    Ok(GatewayHandle {
        sender,
        stop: Some(stop),
        task,
        addr,
        shutdown_timeout_secs,
        limiter,
        health_sink: std::sync::Mutex::new(None),
    })
}

#[cfg(test)]
mod gateway_tests {
    use super::*;
    use axum::{routing::post, Json};
    use serde_json::{json, Value};

    // Answer-shaped for both routes it serves, carrying the label
    // along: a 200 that is no answer of the route's API becomes our fault
    // instead of passing through.
    fn answer(label: &'static str) -> Json<Value> {
        Json(
            json!({"source":label,"type":"message","content":[{"type":"text","text":"hi"}],
            "choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}]}),
        )
    }

    async fn upstream(label: &'static str) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let router = axum::Router::new()
            .route(
                "/v1/chat/completions",
                post(move |Json(_): Json<Value>| async move { answer(label) }),
            )
            .route(
                "/v1/messages",
                post(move |Json(_): Json<Value>| async move { answer(label) }),
            );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap();
        });
        (addr, task)
    }

    fn config(providers: &[(&str, SocketAddr, &str)]) -> Config {
        let mut s = String::from("[server]\nhost='127.0.0.1'\nport=0\n");
        for (name, addr, api) in providers {
            s.push_str(&format!("\n[[providers]]\nname='{name}'\nenabled=true\nbase_url='http://{addr}/v1/'\napi_key='test-key'\nmodels=['m']\napi='{api}'\n"));
        }
        s.push_str("\n[virtual_models]\nroute = [");
        for (name, _, _) in providers {
            s.push_str(&format!("{{provider='{name}',model='m'}},"));
        }
        s.push_str("]\n");
        toml::from_str(&s).unwrap()
    }

    async fn request(addr: SocketAddr, path: &str) -> Value {
        reqwest::Client::new().post(format!("http://{addr}{path}"))
            .json(&json!({"model":"route","messages":[{"role":"user","content":"hi"}],"max_tokens":10}))
            .send().await.unwrap().error_for_status().unwrap().json().await.unwrap()
    }

    #[tokio::test]
    async fn forwards_reloads_and_shuts_down() {
        let (first, first_task) = upstream("first").await;
        let (second, second_task) = upstream("second").await;
        let h = start(
            config(&[("first", first, "openai")]),
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let addr = h.local_addr();
        assert_eq!(
            request(addr, "/v1/chat/completions").await["source"],
            "first"
        );
        h.reload(config(&[("second", second, "anthropic")]))
            .unwrap();
        assert_eq!(request(addr, "/v1/messages").await["source"], "second");
        h.shutdown().await;
        let rebound = tokio::net::TcpListener::bind(addr).await.unwrap();
        drop(rebound);
        first_task.abort();
        second_task.abort();
    }

    #[tokio::test]
    async fn fails_over_on_connect_error() {
        let dead = tokio::net::TcpSocket::new_v4().unwrap();
        dead.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let dead_addr = dead.local_addr().unwrap();
        let (live, task) = upstream("live").await;
        let h = start(
            config(&[("dead", dead_addr, "openai"), ("live", live, "openai")]),
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            request(h.local_addr(), "/v1/chat/completions").await["source"],
            "live"
        );
        h.shutdown().await;
        task.abort();
    }
}

#[cfg(test)]
mod regression;
