//! Per-launch host for the embedded model gateway.
//!
//! The gateway lives inside the single `wefton` process: [`GatewayHost::start`]
//! binds it to 127.0.0.1 on an OS-chosen port with a fresh per-launch bearer
//! token, hands the caller only the endpoint and the token, and the returned
//! guard stops the listener when the launch ends. While idle nothing listens
//! and no extra process exists. All entry points are synchronous; call them
//! from non-async code only.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wefton_contracts::turn_contract::TurnUsage;
use wefton_contracts::usage_records::TokenCounters;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const TOKEN_BYTES: usize = 32;
const STOP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_CONFIRM_POLL: Duration = Duration::from_millis(50);

fn host_error(code: ErrorCode, reason: &str, en: &str, zh_tw: &str) -> WeftonError {
    WeftonError {
        code,
        message: en.to_string(),
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            (
                "message_zh_tw".to_string(),
                JsonValue::String(zh_tw.to_string()),
            ),
        ]),
    }
}

/// A [`host_error`] that says what the gateway itself found wrong.
fn caused(
    cause: &impl std::fmt::Display,
    code: ErrorCode,
    reason: &str,
    en: &str,
    zh_tw: &str,
) -> WeftonError {
    let mut error = host_error(code, reason, en, zh_tw);
    error.message = format!("{en}: {cause}");
    error
        .details
        .insert("cause".to_owned(), JsonValue::String(cause.to_string()));
    error
}

fn fresh_token() -> String {
    use base64::Engine as _;
    let bytes: [u8; TOKEN_BYTES] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn confirm_port_released(addr: SocketAddr) -> Result<(), WeftonError> {
    let start = Instant::now();
    loop {
        match std::net::TcpListener::bind(addr) {
            Ok(listener) => {
                drop(listener);
                return Ok(());
            }
            Err(_) if start.elapsed() < STOP_CONFIRM_TIMEOUT => {
                std::thread::sleep(STOP_CONFIRM_POLL);
            }
            Err(_) => {
                return Err(host_error(
                    ErrorCode::IoError,
                    "gateway_port_not_released",
                    "embedded model gateway did not release its port in time",
                    "內嵌模型閘道未能及時釋放通訊埠",
                ));
            }
        }
    }
}

/// Owns the async runtime the embedded gateway serves on.
pub struct GatewayHost {
    runtime: Arc<tokio::runtime::Runtime>,
}

impl std::fmt::Debug for GatewayHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayHost")
            .field("runtime", &"<tokio runtime>")
            .finish()
    }
}

impl GatewayHost {
    /// Build a host. The runtime threads exist but nothing listens yet.
    pub fn new() -> Result<Self, WeftonError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|_| {
                host_error(
                    ErrorCode::IoError,
                    "gateway_host_runtime_failed",
                    "embedded model gateway runtime failed to start",
                    "內嵌模型閘道執行環境啟動失敗",
                )
            })?;
        Ok(Self {
            runtime: Arc::new(runtime),
        })
    }

    /// Start the gateway on 127.0.0.1 with an OS-chosen port and a fresh
    /// per-launch token. The configured host, port and inbound keys are
    /// replaced; every route requires the returned token.
    pub fn start(
        &self,
        mut config: wefton_gateway::config::Config,
    ) -> Result<LaunchedGateway, WeftonError> {
        let token = fresh_token();
        config.server.api_keys = vec![wefton_gateway::config::SecretString::from(token.clone())];
        let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let handle = self
            .runtime
            .block_on(wefton_gateway::start(config, bind))
            .map_err(|error| {
                caused(
                    &error,
                    ErrorCode::IoError,
                    "gateway_start_failed",
                    "embedded model gateway failed to start",
                    "內嵌模型閘道啟動失敗",
                )
            })?;
        let port = handle.local_addr().port();
        Ok(LaunchedGateway {
            runtime: self.runtime.clone(),
            handle: Some(handle),
            endpoint: format!("http://127.0.0.1:{port}"),
            port,
            token,
        })
    }
}

/// A running embedded gateway: its endpoint, its token, and its stop guard.
///
/// Dropping the guard stops the gateway; prefer [`LaunchedGateway::stop`] to
/// observe a failure to release the port.
pub struct LaunchedGateway {
    runtime: Arc<tokio::runtime::Runtime>,
    handle: Option<wefton_gateway::GatewayHandle>,
    endpoint: String,
    port: u16,
    token: String,
}

impl std::fmt::Debug for LaunchedGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaunchedGateway")
            .field("endpoint", &self.endpoint)
            .field("port", &self.port)
            .field("running", &self.handle.is_some())
            .field("token", &"<redacted>")
            .finish()
    }
}

impl Drop for LaunchedGateway {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl LaunchedGateway {
    /// The loopback endpoint, e.g. `http://127.0.0.1:41231`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// The OS-chosen loopback port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The fresh per-launch bearer token every route requires.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Put a token limit on this launch, before its first request.
    pub fn set_budget(&self, budget: Arc<wefton_gateway::budget::TurnBudget>) {
        if let Some(handle) = self.handle.as_ref() {
            handle.set_budget(budget);
        }
    }

    /// Receive entry health transitions on this launch, before its first
    /// request.
    pub fn set_health_sink(&self, sink: Arc<dyn wefton_gateway::state::HealthSink>) {
        if let Some(handle) = self.handle.as_ref() {
            handle.set_health_sink(sink);
        }
    }

    /// Whether the gateway is still running (not yet stopped).
    pub fn running(&self) -> bool {
        self.handle.is_some()
    }

    /// Reload the gateway configuration in place. The launch token is kept:
    /// any inbound keys in `config` are replaced with it.
    pub fn reload(&self, mut config: wefton_gateway::config::Config) -> Result<(), WeftonError> {
        let Some(handle) = self.handle.as_ref() else {
            return Err(host_error(
                ErrorCode::InvalidInput,
                "gateway_reload_failed",
                "embedded model gateway reload failed: the gateway is stopped",
                "內嵌模型閘道重新載入失敗：閘道已經停止",
            ));
        };
        config.server.api_keys = vec![wefton_gateway::config::SecretString::from(
            self.token.clone(),
        )];
        handle.reload(config).map_err(|error| {
            caused(
                &error,
                ErrorCode::InvalidInput,
                "gateway_reload_failed",
                "embedded model gateway reload failed: the configuration is invalid",
                "內嵌模型閘道重新載入失敗：設定無效",
            )
        })
    }

    /// Stop the gateway within its configured shutdown deadline and confirm
    /// the port is released. Idempotent: stopping a stopped gateway is Ok.
    pub fn stop(&mut self) -> Result<(), WeftonError> {
        let Some(handle) = self.handle.take() else {
            return Ok(());
        };
        let addr = handle.local_addr();
        self.runtime.block_on(handle.shutdown());
        confirm_port_released(addr)
    }

    /// Exactly-attributed token usage for one session turn: the usage of
    /// the turn's own gateway requests, or `None` (unknown) unless the
    /// request log holds exactly one request carrying this tag and it
    /// carries usage. The caller tags its turn's gateway requests with
    /// [`wefton_gateway::routes::TURN_TAG_HEADER`]; anything else stays
    /// unknown rather than risk attributing another turn's counters.
    pub fn turn_usage(&self, turn_tag: &str, source: &str) -> Option<TurnUsage> {
        let handle = self.handle.as_ref()?;
        let requests = handle.turn_requests(turn_tag);
        let only = select_turn_usage(&requests)?;
        build_turn_usage(only, source)
    }
}

/// Accounting cap shared with the CLI usage parser
/// (`turn_usage::MAX_SAFE`): counts past it are not real counts.
const MAX_SAFE_COUNT: u64 = 9_007_199_254_740_991;

/// The turn's single gateway request, when attribution is exact: exactly
/// one tagged request exists and it carries usage. No requests (no
/// evidence, or evicted from the bounded log), several (retries or a
/// reused tag), and a request without usage all stay unknown.
fn select_turn_usage(
    requests: &[wefton_gateway::state::RequestTurnUsage],
) -> Option<&wefton_gateway::state::RequestTurnUsage> {
    let [only] = requests else {
        return None;
    };
    (only.input.is_some()
        || only.output.is_some()
        || only.cache_read.is_some()
        || only.cache_write.is_some())
    .then_some(only)
}

fn sane_count(count: Option<u64>) -> Option<u64> {
    count.filter(|seen| *seen <= MAX_SAFE_COUNT)
}

/// Same shape as the CLI usage parser's model check
/// (`turn_usage::known_model_name`): short visible names only, so vendor
/// text can never reach the record.
fn allowed_model_name(value: &str) -> Option<String> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte);
    ((1..=128).contains(&value.len()) && value.bytes().all(allowed)).then(|| value.to_string())
}

fn build_turn_usage(
    only: &wefton_gateway::state::RequestTurnUsage,
    source: &str,
) -> Option<TurnUsage> {
    let input = sane_count(only.input);
    let output = sane_count(only.output);
    let cache_read = sane_count(only.cache_read);
    let cache_write = sane_count(only.cache_write);
    if input.is_none() && output.is_none() && cache_read.is_none() && cache_write.is_none() {
        return None;
    }
    // The record carries no reported total: derive the disjoint sum only
    // when no cache side is known (mirrors the CLI usage parser); with
    // any cache counter known the total stays unknown rather than
    // guessing how the runtime folds cache into its total.
    let total = if cache_read.is_some() || cache_write.is_some() {
        None
    } else {
        match (input, output) {
            (Some(a), Some(b)) => a.checked_add(b).filter(|t| *t <= MAX_SAFE_COUNT),
            _ => None,
        }
    };
    let source = source.trim();
    if source.is_empty() || source.len() > 256 {
        return None;
    }
    let model = allowed_model_name(&only.model);
    let provider = allowed_model_name(&only.provider);
    let providers = match (provider, model.clone()) {
        (Some(provider), Some(model)) => {
            vec![wefton_contracts::turn_contract::TurnProviderUsage {
                provider,
                model,
                requests: 1,
                input,
                output,
                ..Default::default()
            }]
        }
        _ => Vec::new(),
    };
    Some(TurnUsage {
        counters: TokenCounters {
            input_count: input,
            output_count: output,
            cache_read_count: cache_read,
            cache_write_count: cache_write,
            total_count: total,
        },
        source: source.to_string(),
        model,
        providers,
        reasoning_count: None,
        requests: None,
    })
}

#[cfg(test)]
mod turn_attribution_tests {
    use super::*;
    use wefton_gateway::state::RequestTurnUsage;

    fn req(
        input: Option<u64>,
        output: Option<u64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
    ) -> RequestTurnUsage {
        RequestTurnUsage {
            input,
            output,
            cache_read,
            cache_write,
            model: "up-a".to_string(),
            provider: "up".to_string(),
        }
    }

    #[test]
    fn turn_attribution_single_request_with_usage_attributes() {
        let requests = [req(Some(11), Some(3), None, None)];
        let only = select_turn_usage(&requests).expect("selected");
        let usage = build_turn_usage(only, "pi.pi").expect("usage");
        assert_eq!(usage.counters.input_count, Some(11));
        assert_eq!(usage.counters.output_count, Some(3));
        assert_eq!(usage.counters.total_count, Some(14));
        assert_eq!(usage.source, "pi.pi");
        assert_eq!(usage.model.as_deref(), Some("up-a"));
    }

    #[test]
    fn turn_attribution_no_requests_stays_unknown() {
        assert_eq!(select_turn_usage(&[]), None);
    }

    #[test]
    fn turn_attribution_two_requests_stay_unknown() {
        let requests = [
            req(Some(11), Some(3), None, None),
            req(Some(5), Some(1), None, None),
        ];
        assert_eq!(select_turn_usage(&requests), None);
    }

    #[test]
    fn turn_attribution_request_without_usage_stays_unknown() {
        assert_eq!(select_turn_usage(&[req(None, None, None, None)]), None);
    }

    #[test]
    fn turn_attribution_cache_known_leaves_total_unknown() {
        let requests = [req(Some(10), Some(5), Some(100), Some(20))];
        let only = select_turn_usage(&requests).expect("selected");
        let usage = build_turn_usage(only, "pi.pi").expect("usage");
        assert_eq!(usage.counters.input_count, Some(10));
        assert_eq!(usage.counters.cache_read_count, Some(100));
        assert_eq!(usage.counters.total_count, None);
    }

    #[test]
    fn turn_attribution_insane_counts_are_dropped() {
        let requests = [req(Some(u64::MAX), Some(3), None, None)];
        let only = select_turn_usage(&requests).expect("selected");
        let usage = build_turn_usage(only, "pi.pi").expect("usage");
        assert_eq!(usage.counters.input_count, None);
        assert_eq!(usage.counters.output_count, Some(3));
        assert_eq!(usage.counters.total_count, None);
        let requests = [req(Some(u64::MAX), None, None, None)];
        let only = select_turn_usage(&requests).expect("selected");
        assert_eq!(build_turn_usage(only, "pi.pi"), None);
    }

    #[test]
    fn turn_attribution_rejects_bad_model_and_source() {
        let mut bad_model = req(Some(11), Some(3), None, None);
        bad_model.model = "has spaces".to_string();
        let usage = build_turn_usage(&bad_model, "pi.pi").expect("usage");
        assert_eq!(usage.model, None);
        let only = req(Some(11), Some(3), None, None);
        assert_eq!(build_turn_usage(&only, ""), None);
        assert_eq!(build_turn_usage(&only, &"s".repeat(257)), None);
    }
}
