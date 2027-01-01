use axum::{
    body::Body,
    extract::{Extension, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use futures_util::{stream::unfold, StreamExt};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

use crate::budget::{AdmitFail, NotAdmitted, TurnBudget};
use crate::config::ApiFormat;
use crate::provider_error::{ErrorEnd, ProviderFault};
use crate::router::{
    latency_band, order_by_cost, order_by_latency, rotate_within_band, weighted_lottery,
    AdaptivePriorityStrategy, LatencyCandidate, Outcome, ProbeClaim,
};
use crate::state::{
    unix_millis, AppState, CircuitState, ModelStats, ProviderState, RequestRecord, RouteCandidate,
    RoutingPolicy,
};
use crate::translate::{translate_request, translate_response};
use crate::translate_stream::{
    is_answer_body, AnswerShape, AnthropicToOpenAiStream, DirectStreamGate, OpenAiToAnthropicStream,
};
use crate::upstream::cause;

mod endpoints;
mod errors;
mod masking;
mod outcomes;
mod proxy;
mod selection;
mod stateful;
mod stream;
mod usage;

pub use endpoints::*;
pub(crate) use errors::*;
pub use masking::key_forms;
pub(crate) use masking::Masking;
use masking::{scrub, scrub_bytes};
pub(crate) use outcomes::*;
use proxy::proxy_inner;
pub use selection::list_models;
use selection::ordered_candidates;
pub use stateful::*;
pub(crate) use stream::*;
pub use usage::*;

/// Remove the top-level request field `store`. True when it was there.
fn drop_store(value: &mut Value) -> bool {
    value
        .as_object_mut()
        .is_some_and(|fields| fields.remove("store").is_some())
}

/// What one answer of a provider means, decided in this one place for
/// every format, streaming or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    /// The client's fault, in a form every provider would refuse: pass
    /// it back as-is, with no circuit charge and no failover.
    Passthrough,
    /// Try the next entry. `RateLimited` (429) waits out the entry
    /// and never counts as a fault; the rest charge the entry only.
    Failover(crate::router::Outcome),
}

/// The one decision table: status (and, for a 400, 410 or 422, the error's own
/// fields) alone says
/// what happens next, the same on all three formats. Every class of
/// status is named; there is no wildcard arm. A 3xx redirect is never
/// followed and never passed on: the next entry serves instead. Decided from
/// the fault alone, and the fault's text is the only text that goes on.
fn decide(status: u16, fault: &ProviderFault) -> Decision {
    use crate::router::Outcome;
    match status {
        // Not an HTTP answer at all: never pass garbage to the client.
        0..=99 | 600..=u16::MAX => Decision::Failover(Outcome::ModelError),
        // Interim answers never arrive whole; a lone one fails over.
        100..=199 => Decision::Failover(Outcome::ModelError),
        // Success is not a failure: never fail over (the success arm
        // above answers these; named here so the table stays closed).
        200..=299 => Decision::Passthrough,
        // Redirects are never followed and never passed on.
        300..=399 => Decision::Failover(Outcome::ModelError),
        // This entry's model is not there: the next entry may have one.
        400 | 410 | 422 if matches!(fault, ProviderFault::ModelUnknown { .. }) => {
            Decision::Failover(Outcome::ModelError)
        }
        400 if matches!(fault, ProviderFault::UsedUp { .. }) => Decision::Failover(Outcome::Spent),
        400 => Decision::Passthrough,
        401 | 403 => Decision::Failover(Outcome::ModelError),
        // The account behind this entry is spent: its use ends here, with
        // its own sentence. Never busy, never waited for.
        402 => Decision::Failover(Outcome::Spent),
        429 if matches!(fault, ProviderFault::UsedUp { .. }) => Decision::Failover(Outcome::Spent),
        429 => Decision::Failover(Outcome::RateLimited),
        404 => Decision::Failover(Outcome::ModelError),
        405..=407 => Decision::Passthrough,
        408 => Decision::Failover(Outcome::ModelTimeout),
        409..=499 => Decision::Passthrough,
        500..=599 => Decision::Failover(Outcome::ModelError),
    }
}

/// Most that is read of a provider's error.
const MAX_ERROR_BODY: usize = 1024 * 1024;

struct EndpointSpec {
    path: &'static str,

    operation: &'static str,

    failure_noun: &'static str,

    streaming: bool,

    api: ApiFormat,

    stateful: bool,

    model: ModelField,

    /// This endpoint serves from any-format upstream by
    /// translating requests and responses (today: chat and messages only).
    translate: bool,
}

/// Upstream path for one attempt: translated attempts use the upstream
/// format's endpoint, direct attempts use the client endpoint's path.
fn upstream_path(spec: &EndpointSpec, upstream_api: ApiFormat) -> &'static str {
    if spec.translate && upstream_api != spec.api {
        match upstream_api {
            ApiFormat::Openai => "chat/completions",
            ApiFormat::Anthropic => "messages",
        }
    } else {
        spec.path
    }
}

/// A 200 whose body is empty or only whitespace carries no usable reply.
/// (fail over, never pass through.)
fn is_empty_body(body: &[u8]) -> bool {
    body.iter().all(|b| b.is_ascii_whitespace())
}

/// Remaining time under the request deadline for one failover attempt,
/// capped by the provider's own timeout. None when the shared budget is
/// exhausted: attempts must stop instead of spending a fresh timeout.
fn remaining_timeout(
    deadline: Instant,
    provider_secs: Option<u64>,
    default_secs: u64,
) -> Option<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return None;
    }
    Some(remaining.min(Duration::from_secs(provider_secs.unwrap_or(default_secs))))
}

/// Largest per-attempt timeout among the final candidates: the single
/// budget the whole request (selection and every attempt) must fit in.
fn attempt_budget_secs(candidates: &[RouteCandidate<'_>], default_secs: u64) -> u64 {
    candidates
        .iter()
        .map(|c| c.provider.upstream_timeout_secs.unwrap_or(default_secs))
        .max()
        .unwrap_or(default_secs)
        .max(1)
}

/// One log line naming which upstream served a request. It carries only
/// the provider name, the upstream model, the translation direction and
/// counters: key material cannot appear because it is never passed in.
pub(crate) fn served_summary(
    provider: &str,
    model: &str,
    translation: Option<(ApiFormat, ApiFormat)>,
    dropped_fields: u64,
) -> String {
    match translation {
        Some((from, to)) => format!(
            "provider '{provider}' model '{model}' translated {}->{} dropped_fields {dropped_fields}",
            from.as_str(),
            to.as_str(),
        ),
        None => format!("provider '{provider}' model '{model}' direct"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelField {
    Required,

    Optional,

    Absent,
}

const MODEL_HEADER: &str = "x-wefton-model";

/// Client-supplied turn tag for exact per-turn usage attribution. The proxy
/// stamps a valid tag onto the request record with the usage it parsed from
/// that response; the session turn path reads it back by tag. Optional and
/// inert: absent or invalid tags only mean the request stays unattributed.
pub const TURN_TAG_HEADER: &str = "x-wefton-turn-tag";

/// A valid turn tag: 1..=128 visible ASCII bytes. Anything else (empty,
/// overlong, control bytes, non-ASCII) fails closed to unattributed.
fn read_turn_tag(headers: &HeaderMap) -> Option<String> {
    let tag = headers.get(TURN_TAG_HEADER)?.to_str().ok()?.trim();
    let bytes = tag.as_bytes();
    ((1..=128).contains(&bytes.len()) && bytes.iter().all(|b| (0x21..=0x7e).contains(b)))
        .then(|| tag.to_string())
}

/// Response when selection yields no candidate: the stable bilingual
/// refusal when live targets exist but exclusion removed them all,
/// otherwise the historical mapping errors.
fn empty_candidates_response(
    app_state: &AppState,
    spec: &EndpointSpec,
    route_name: &str,
    requested_model: &str,
) -> Response {
    let mut any_live_target = false;
    let mut any_kept_target = false;
    if let Some(targets) = app_state.virtual_models.get(route_name) {
        for target in targets {
            let Some(provider) = app_state
                .providers
                .iter()
                .find(|p| p.name == target.provider)
            else {
                continue;
            };
            any_live_target = true;
            if !app_state
                .server
                .excluded_sources
                .iter()
                .any(|s| s == &provider.name)
            {
                any_kept_target = true;
            }
        }
    }
    if any_live_target && !any_kept_target {
        return no_eligible_upstream_response(
            spec.api,
            NO_ELIGIBLE_UPSTREAM_EN,
            NO_ELIGIBLE_UPSTREAM_ZH_TW,
            StatusCode::BAD_GATEWAY,
        );
    }
    let message = if app_state.resolve_candidates(route_name).is_empty() {
        format!("Invalid or unmapped virtual model: {requested_model}")
    } else {
        format!(
            "Virtual model '{}' has no provider configured with api = \"{}\" for this endpoint",
            route_name,
            spec.api.as_str()
        )
    };
    error_response(
        spec.api,
        &message,
        "invalid_request_error",
        StatusCode::BAD_REQUEST,
    )
}

#[allow(clippy::too_many_arguments)]
async fn proxy_request(
    spec: &EndpointSpec,
    app_state: Arc<AppState>,
    request_id: String,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Once the program has acted on an answer of this turn, the turn cannot
    // begin again later: a busy route is waited for here, as a slow answer.
    let mut left = MAX_BUSY_WAIT;
    let mut unnamed = FIRST_BUSY_WAIT;
    let clock = app_state.busy_clock.clone();
    loop {
        let response = proxy_inner(
            spec,
            app_state.clone(),
            request_id.clone(),
            headers.clone(),
            body.clone(),
        )
        .await;
        let busy = app_state
            .request_log
            .budget
            .get()
            .filter(|budget| budget.retry_busy && budget.answered())
            .and_then(|budget| budget.busy());
        let (StatusCode::TOO_MANY_REQUESTS, Some(busy)) = (response.status(), busy) else {
            return response;
        };
        let Some((wait, used_unnamed)) = busy_wait(&busy, unnamed) else {
            return response;
        };
        if wait > left {
            return response;
        }
        info!(
            request_id = %request_id,
            "{} request waits {}s for a busy route",
            spec.operation,
            wait.as_secs()
        );
        left = left.saturating_sub(wait);
        if used_unnamed {
            unnamed = next_unnamed(unnamed);
        }
        let start = clock.now();
        loop {
            if launch_shutting_down(&app_state) {
                return shutdown_response(spec.api);
            }
            let elapsed = clock.now().saturating_duration_since(start);
            let Some(rest) = wait.checked_sub(elapsed) else {
                break;
            };
            if rest.is_zero() {
                break;
            }
            clock.sleep(rest.min(Duration::from_millis(500))).await;
        }
    }
}

/// How long one request waits in all for a busy route: half the time after
/// which a silent turn is stopped, and far less than what the stall watch allows.
const MAX_BUSY_WAIT: Duration = Duration::from_secs(300);
/// The first wait for an entry that names no time; while it is used, each
/// next one is twice as long, up to [`MAX_BUSY_WAIT`].
const FIRST_BUSY_WAIT: Duration = Duration::from_secs(10);

/// Which pause the relay takes for one busy answer: with several busy
/// entries the shortest wait counts. Also says whether the unnamed pause
/// was used: only then it doubles next. `None` when no entry waits at all.
/// Every operation here is total: nothing in the wait arithmetic can panic.
fn busy_wait(busy: &crate::budget::RouteBusy, unnamed: Duration) -> Option<(Duration, bool)> {
    let named = busy.named.map(|secs| Duration::from_secs(secs.max(1)));
    match (named, busy.unnamed) {
        (Some(named), true) if unnamed <= named => Some((unnamed, true)),
        (Some(named), _) => Some((named, false)),
        (None, true) => Some((unnamed, true)),
        (None, false) => None,
    }
}

/// The next unnamed pause after one that was used: twice as long,
/// saturating at the whole in-turn budget (a longer single wait never fits).
fn next_unnamed(used: Duration) -> Duration {
    used.saturating_mul(2).min(MAX_BUSY_WAIT)
}

/// The provider's headers a client may see: a short allowlist, nothing else.
/// No `x-*`, no `anthropic-*`: beside the content type, only `retry-after`
/// and request-limit headers go on, and only as numbers: a `retry-after` date
/// becomes its seconds, and any other text is dropped, never passed on.
fn copy_response_headers(
    src: &HeaderMap,
    dest: &mut HeaderMap,
    providers: &[crate::state::ProviderState],
) {
    let mut masking = Masking::new(providers);
    for (key, value) in src.iter() {
        let name_str = key.as_str();
        // The gateway's own drop-count header is never inherited: a forged
        // upstream value must not reach the client on direct paths, and on
        // translated paths the header carries only the computed count, set
        // by the caller after this copy.
        if name_str == DROPPED_FIELDS_HEADER {
            continue;
        }
        let numbered = |value: &HeaderValue| {
            value
                .to_str()
                .ok()
                .and_then(|text| text.trim().parse::<u64>().ok())
                .and_then(|secs| HeaderValue::from_str(&secs.to_string()).ok())
        };
        let forwarded = if name_str == "content-type" {
            // These routes return JSON or SSE. Parameters can contain
            // arbitrary provider text and are not needed to decode either.
            value.to_str().ok().and_then(|value| {
                let media = value.split(';').next()?.trim();
                HeaderValue::from_bytes(&masking.mask_bytes(media.as_bytes())).ok()
            })
        } else if name_str == "retry-after" {
            extract_retry_after(src).map(|wait| HeaderValue::from(wait.as_secs()))
        } else if matches!(
            name_str,
            "ratelimit-limit" | "ratelimit-remaining" | "ratelimit-reset"
        ) {
            numbered(value)
        } else {
            None
        };
        if let (Some(forwarded), Ok(name)) =
            (forwarded, HeaderName::from_bytes(name_str.as_bytes()))
        {
            // Numeric headers cannot carry a redaction marker; omit any
            // value that would expose a held provider key.
            if name_str != "content-type"
                && masking.mask_bytes(forwarded.as_bytes()) != forwarded.as_bytes()
            {
                continue;
            }
            dest.insert(name, forwarded);
        }
    }
}

/// How long the provider asks to wait: seconds, or a date (RFC 9110).
fn extract_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let text = headers.get("retry-after")?.to_str().ok()?.trim();
    if let Ok(seconds) = text.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let until = httpdate::parse_http_date(text).ok()?;
    let wait = until
        .duration_since(std::time::SystemTime::now())
        .unwrap_or_default();
    // Whole seconds, never earlier than the date.
    Some(Duration::from_secs(wait.as_millis().div_ceil(1000) as u64))
}

#[cfg(test)]
#[test]
fn a_retry_after_is_seconds_or_a_date() {
    let wait = |text: &str| {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_str(text).unwrap());
        extract_retry_after(&headers).map(|wait| wait.as_secs())
    };
    let ahead = std::time::SystemTime::now() + Duration::from_secs(120);
    let seen = wait(&httpdate::fmt_http_date(ahead)).expect("a date is read");
    assert!((100..=120).contains(&seen), "{seen}");
    assert_eq!(wait(" 7 "), Some(7));
    assert_eq!(wait("Sun, 06 Nov 1994 08:49:37 GMT"), Some(0));
    assert_eq!(wait("soon"), None);
}

const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";

/// True once the launch stopped accepting work: proxy paths must start no
/// new upstream attempt after this flips.
fn launch_shutting_down(app_state: &AppState) -> bool {
    app_state.shutdown.load(std::sync::atomic::Ordering::SeqCst)
}

fn shutdown_response(api: ApiFormat) -> Response {
    error_response(
        api,
        "Gateway is shutting down",
        "server_error",
        StatusCode::SERVICE_UNAVAILABLE,
    )
}

fn with_provider_auth(
    req: reqwest::RequestBuilder,
    auth_header: Option<&reqwest::header::HeaderName>,
    api_key: &str,
) -> reqwest::RequestBuilder {
    match auth_header {
        Some(name) => req.header(name, api_key),
        None => req.header("Authorization", format!("Bearer {api_key}")),
    }
}

/// What one candidate of the entry loop came to. Every candidate the
/// loop touches leaves exactly one of these in the outcomes list, in
/// the order it was touched; [`answer_loop`] makes the answer from the
/// whole list, never from one running variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CandidateOutcome {
    /// The candidate was out by a limit and never sent.
    LimitReached {
        provider: String,
        model: String,
        fail: AdmitFail,
    },
    /// The candidate was tried and failed: the status seen (0 when no
    /// status ever arrived) and the failure text, which may be empty.
    /// `text` is the fault's English sentence for the client and the log;
    /// `text_zh` the leader's own line, English where a fault said it.
    Failed {
        provider: String,
        model: String,
        status: u16,
        text: String,
        text_zh: String,
    },
    /// The candidate answered that it is busy (429): it serves again later.
    Busy {
        provider: String,
        model: String,
        status: u16,
        text: String,
        text_zh: String,
        until: Instant,
    },
    /// The candidate's account is spent (402, or 429 naming quota
    /// exhaustion): its use ends here, with its own sentence and next step.
    Spent {
        provider: String,
        model: String,
        status: u16,
        text: String,
        text_zh: String,
    },
    /// The candidate was skipped on a rate-limit or circuit cooldown.
    Cooling {
        provider: String,
        model: String,
        until: Instant,
        /// It is a rate limit it waits for, not the end of a fault.
        busy: bool,
        /// What it last failed with in this turn; empty when that is unknown.
        after: String,
        /// The same in Traditional Chinese.
        after_zh: String,
    },
    /// The candidate could not be used for this request at all.
    NotUsable {
        provider: String,
        model: String,
        reason: String,
    },
}

impl CandidateOutcome {
    fn provider(&self) -> &str {
        match self {
            CandidateOutcome::LimitReached { provider, .. }
            | CandidateOutcome::Failed { provider, .. }
            | CandidateOutcome::Busy { provider, .. }
            | CandidateOutcome::Spent { provider, .. }
            | CandidateOutcome::Cooling { provider, .. }
            | CandidateOutcome::NotUsable { provider, .. } => provider,
        }
    }

    fn model(&self) -> &str {
        match self {
            CandidateOutcome::LimitReached { model, .. }
            | CandidateOutcome::Failed { model, .. }
            | CandidateOutcome::Busy { model, .. }
            | CandidateOutcome::Spent { model, .. }
            | CandidateOutcome::Cooling { model, .. }
            | CandidateOutcome::NotUsable { model, .. } => model,
        }
    }

    /// A failure in our own words, not from a provider's refusal: a timeout,
    /// an unreadable body, a refused connection. The leader reads the same
    /// English line.
    fn failed_ours(provider: String, model: String, status: u16, text: String) -> Self {
        CandidateOutcome::Failed {
            provider,
            model,
            status,
            text_zh: text.clone(),
            text,
        }
    }

    /// A failure from a provider's refusal: both sentences come from the fault.
    fn failed_fault(provider: String, model: String, fault: &ProviderFault) -> Self {
        CandidateOutcome::Failed {
            provider,
            model,
            status: fault.status(),
            text: fault.sentence_en(),
            text_zh: fault.sentence_zh().to_owned(),
        }
    }

    /// A busy answer from a provider's refusal: both sentences come from the
    /// fault.
    fn busy_fault(provider: String, model: String, fault: &ProviderFault, until: Instant) -> Self {
        CandidateOutcome::Busy {
            provider,
            model,
            status: fault.status(),
            text: fault.sentence_en(),
            text_zh: fault.sentence_zh().to_owned(),
            until,
        }
    }

    /// A spent account from a provider's refusal: both sentences come from the
    /// fault.
    fn spent_fault(provider: String, model: String, fault: &ProviderFault) -> Self {
        CandidateOutcome::Spent {
            provider,
            model,
            status: fault.status(),
            text: fault.sentence_en(),
            text_zh: fault.sentence_zh().to_owned(),
        }
    }
}

fn session_key(app_state: &AppState, headers: &HeaderMap, payload: &Value) -> Option<String> {
    let from_header = (!app_state.session_affinity_header.is_empty())
        .then(|| {
            headers
                .get(&app_state.session_affinity_header)
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
        .flatten();
    from_header
        .or_else(|| {
            payload
                .get("prompt_cache_key")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
        .or_else(|| {
            payload
                .get("metadata")
                .and_then(|m| m.get("user_id"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
}

fn error_response(api: ApiFormat, message: &str, error_type: &str, status: StatusCode) -> Response {
    match api {
        ApiFormat::Openai => json_error_response(message, error_type, status),
        ApiFormat::Anthropic => anthropic_error_response(message, error_type, status),
    }
}

#[cfg(test)]
fn order_test_provider(name: &str) -> ProviderState {
    ProviderState {
        name: name.to_string(),
        base_url: reqwest::Url::parse("http://127.0.0.1:9/v1/").unwrap(),
        api_key: "test-key".to_string().into(),
        models: vec!["m".to_string()],
        upstream_timeout_secs: None,
        cost_per_mtok: None,
        api: ApiFormat::Openai,
        compat_supports_store: true,
        health_sink: std::sync::Mutex::new(None),
        tuning: Default::default(),
        circuit: Arc::new(tokio::sync::RwLock::new(CircuitState::Closed)),
        consecutive_failures: Arc::new(tokio::sync::RwLock::new(0)),
        rate_limited_until: Arc::new(tokio::sync::RwLock::new(None)),
        last_attempt_time: Arc::new(tokio::sync::RwLock::new(None)),
        probe_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        probe_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        manual_disabled: std::sync::atomic::AtomicBool::new(false),
        requests: std::sync::atomic::AtomicU64::new(0),
        successes: std::sync::atomic::AtomicU64::new(0),
        tokens_input: std::sync::atomic::AtomicU64::new(0),
        tokens_output: std::sync::atomic::AtomicU64::new(0),
        model_stats: Arc::new(ModelStats::default()),
        model_health: Default::default(),
    }
}

#[cfg(test)]
mod tests;
