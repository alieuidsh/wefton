use crate::config::{ApiFormat, SecretString, ServerConfig, VirtualModelTarget};
use reqwest::Url;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::RwLock;

pub fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open { until: Instant },
    HalfOpen,
}

/// The clock the in-turn busy wait sleeps on: real time, unless a test
/// holds it. Production never holds it: the wait is real seconds.
#[derive(Debug, Clone, Default)]
pub struct BusyClock {
    manual: Arc<std::sync::Mutex<Option<Arc<ManualClock>>>>,
}

impl BusyClock {
    /// Hold the clock: from here on the busy wait sleeps on the returned
    /// clock, which only the holder advances. Tests only.
    pub fn hold(&self) -> Arc<ManualClock> {
        let mut slot = self.manual.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(Arc::new(ManualClock::new()));
        }
        slot.clone().expect("just set")
    }

    fn held(&self) -> Option<Arc<ManualClock>> {
        self.manual
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn now(&self) -> Instant {
        self.held().map_or_else(Instant::now, |clock| clock.now())
    }

    pub(crate) async fn sleep(&self, wait: std::time::Duration) {
        match self.held() {
            Some(clock) => clock.sleep(wait).await,
            None => tokio::time::sleep(wait).await,
        }
    }
}

/// A clock a test holds: time stands still until [`ManualClock::advance`].
/// A sleep finishes by the clock: every wake re-checks the time, so an
/// advance before the sleep still counts. The test paces its advances to
/// [`ManualClock::park_epoch`]: one advance per park, so the clock never
/// runs ahead of the waiter.
#[derive(Debug)]
pub struct ManualClock {
    origin: Instant,
    now: std::sync::Mutex<Instant>,
    wake: tokio::sync::Notify,
    parked: std::sync::atomic::AtomicU64,
}

impl ManualClock {
    fn new() -> Self {
        let origin = Instant::now();
        Self {
            origin,
            now: std::sync::Mutex::new(origin),
            wake: tokio::sync::Notify::new(),
            parked: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// How many sleeps have parked so far. The test advances once per new
    /// park; a sleep whose time has already come never parks.
    pub fn park_epoch(&self) -> u64 {
        self.parked.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Virtual seconds the busy wait has slept on this clock.
    pub fn elapsed(&self) -> std::time::Duration {
        self.now().saturating_duration_since(self.origin)
    }

    pub fn now(&self) -> Instant {
        *self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Move the clock forward; every sleep whose time has come finishes.
    /// Saturates instead of overflowing: past the end of time the clock
    /// simply stands still. Wakes one waiter per advance (a stored permit
    /// when it has not parked yet, so no wake is ever missed); a waiter
    /// whose time has not come parks again.
    pub fn advance(&self, wait: std::time::Duration) {
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        *now = now.checked_add(wait).unwrap_or(*now);
        drop(now);
        self.wake.notify_one();
    }

    async fn sleep(&self, wait: std::time::Duration) {
        let start = self.now();
        let Some(deadline) = start.checked_add(wait) else {
            return;
        };
        loop {
            let woken = self.wake.notified();
            if self.now() >= deadline {
                return;
            }
            self.parked
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            woken.await;
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestRecord {
    pub ts_ms: u64,

    pub endpoint: String,

    pub route: String,

    pub model: String,

    pub provider: String,

    pub status: u16,

    pub attempts: u32,
    pub latency_ms: u64,

    pub ttft_ms: Option<u64>,
    pub streamed: bool,

    pub error: Option<String>,
    pub request_id: String,

    /// Per-request token usage the proxy parsed from this response, if the
    /// upstream reported any. `None` means not reported, never 0. Read back
    /// for exact per-turn attribution; aggregate accounting uses the
    /// counters, never these fields.
    pub usage_input: Option<u64>,
    pub usage_output: Option<u64>,
    pub usage_cache_read: Option<u64>,
    pub usage_cache_write: Option<u64>,

    /// Client-supplied turn tag (`TURN_TAG_HEADER`), when the caller sent a
    /// valid one. The session turn path queries the log by this tag to
    /// attribute exactly the requests its own turn made.
    pub turn_tag: Option<String>,
}

/// One gateway request's parsed usage for per-turn attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestTurnUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub model: String,
    /// The provider that served this request.
    pub provider: String,
}

/// Upper bound on tracked per-tag request totals: the totals map proves a
/// retained singleton is really the only request, and stays bounded no
/// matter how many distinct tags pass through.
const MAX_TAG_TOTALS: usize = 4096;

#[derive(Debug)]
pub struct RequestLog {
    capacity: usize,
    inner: std::sync::Mutex<VecDeque<RequestRecord>>,
    /// Total requests ever recorded per tag, oldest-first for eviction.
    /// A tag's total must survive the eviction of its records: otherwise a
    /// retained singleton is indistinguishable from one survivor of many.
    tag_totals: std::sync::Mutex<HashMap<String, u64>>,
    tag_order: std::sync::Mutex<VecDeque<String>>,
    /// The launch's token limit, told of every reported usage.
    pub(crate) budget: Arc<std::sync::OnceLock<Arc<crate::budget::TurnBudget>>>,
}

impl Default for RequestLog {
    fn default() -> Self {
        Self::new(default_request_log_capacity())
    }
}

fn default_request_log_capacity() -> usize {
    256
}

impl RequestLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            inner: std::sync::Mutex::new(VecDeque::with_capacity(capacity.min(1024))),
            tag_totals: std::sync::Mutex::new(HashMap::new()),
            tag_order: std::sync::Mutex::new(VecDeque::new()),
            budget: Arc::default(),
        }
    }

    pub fn disabled() -> Self {
        Self::new(0)
    }

    pub fn record(&self, rec: RequestRecord) {
        // The books are settled by the request's own reservation in the
        // route handlers, exactly once; this log only keeps the record.
        if self.capacity == 0 {
            return;
        }
        if let Some(tag) = rec.turn_tag.clone() {
            let mut totals = self.tag_totals.lock().unwrap_or_else(|e| e.into_inner());
            let mut order = self.tag_order.lock().unwrap_or_else(|e| e.into_inner());
            if !totals.contains_key(&tag) {
                while totals.len() >= MAX_TAG_TOTALS {
                    if let Some(oldest) = order.pop_front() {
                        totals.remove(&oldest);
                    } else {
                        break;
                    }
                }
                order.push_back(tag.clone());
            }
            *totals.entry(tag).or_insert(0) += 1;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.len() == self.capacity {
            inner.pop_front();
        }
        inner.push_back(rec);
    }

    /// One turn's gateway requests, oldest first: the parsed usage of every
    /// record carrying `turn_tag`. Bounded: the scan covers at most the
    /// log's capacity. An empty tag matches nothing (tags are never empty).
    ///
    /// Records are returned only when every request carrying the tag is
    /// still retained: an evicted first record must never surface its
    /// survivor as the whole turn. A tag whose total was itself
    /// evicted is unknown for the same reason.
    pub fn usage_for_turn_tag(&self, turn_tag: &str) -> Vec<RequestTurnUsage> {
        if turn_tag.is_empty() {
            return Vec::new();
        }
        let totals = self.tag_totals.lock().unwrap_or_else(|e| e.into_inner());
        let total = totals.get(turn_tag).copied().unwrap_or(0);
        if total == 0 {
            return Vec::new();
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let retained: Vec<RequestTurnUsage> = inner
            .iter()
            .filter(|rec| rec.turn_tag.as_deref() == Some(turn_tag))
            .map(|rec| RequestTurnUsage {
                input: rec.usage_input,
                output: rec.usage_output,
                cache_read: rec.usage_cache_read,
                cache_write: rec.usage_cache_write,
                model: rec.model.clone(),
                provider: rec.provider.clone(),
            })
            .collect();
        if retained.len() as u64 != total {
            return Vec::new();
        }
        retained
    }

    /// The last record's error text, for tests: what the log kept of a
    /// refusal must be the one quote, never the raw body.
    #[cfg(test)]
    pub fn last_error(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .back()
            .and_then(|rec| rec.error.clone())
    }
}

#[derive(Debug)]
pub struct ModelHealth {
    pub circuit: RwLock<CircuitState>,
    pub consecutive_failures: RwLock<u32>,
    pub rate_limited_until: RwLock<Option<Instant>>,
    pub last_attempt_time: RwLock<Option<Instant>>,

    pub probe_in_flight: AtomicBool,

    /// Claim generation for the half-open probe: each claim bumps this, so
    /// a stale release (e.g. from an aborted attempt) never clears a newer
    /// probe.
    pub probe_generation: AtomicU64,
}

impl Default for ModelHealth {
    fn default() -> Self {
        Self {
            circuit: RwLock::new(CircuitState::Closed),
            consecutive_failures: RwLock::new(0),
            rate_limited_until: RwLock::new(None),
            last_attempt_time: RwLock::new(None),
            probe_in_flight: AtomicBool::new(false),
            probe_generation: AtomicU64::new(0),
        }
    }
}

#[derive(Debug, Default)]
pub struct ModelHealthMap {
    inner: std::sync::RwLock<HashMap<String, Arc<ModelHealth>>>,
}

impl ModelHealthMap {
    pub fn len(&self) -> usize {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop health entries for models the provider no longer serves, so a
    /// reload that removes models cannot leak them.
    pub fn retain(&self, keep: &std::collections::HashSet<String>) {
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|model, _| keep.contains(model));
    }

    pub fn get(&self, model: &str) -> Arc<ModelHealth> {
        if let Some(existing) = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(model)
            .cloned()
        {
            return existing;
        }
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        map.entry(model.to_string()).or_default().clone()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderTuning {
    pub circuit_failure_threshold: Option<u32>,
    pub circuit_base_cooldown_secs: Option<u64>,
    pub first_byte_timeout_secs: Option<u64>,

    pub auth_header: Option<reqwest::header::HeaderName>,
}

/// The health of one route entry, as `api-route list` shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryState {
    /// Serving: the last feedback was a success.
    Well,
    /// Temporarily skipped (rate limit or open circuit) until a time.
    Waiting,
    /// Out of service with a reason.
    Off,
}

/// One entry's health note: its state, until when it waits, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryHealth {
    pub state: EntryState,
    /// For `Waiting`: unix seconds when the entry becomes eligible again.
    pub until_unix: Option<u64>,
    pub reason: String,
}

/// Receives entry health transitions (not every request): circuit opened,
/// rate-limit window set, success after either. The turn relay persists
/// these so `api-route list` shows them with no gateway running.
pub trait HealthSink: Send + Sync + std::fmt::Debug {
    fn note(&self, provider: &str, model: Option<&str>, health: EntryHealth);
}

#[derive(Debug)]
pub struct ProviderState {
    pub name: String,
    pub base_url: Url,
    pub api_key: SecretString,
    pub models: Vec<String>,

    pub upstream_timeout_secs: Option<u64>,

    pub cost_per_mtok: Option<f64>,

    pub api: ApiFormat,

    /// Whether the request field `store` may be sent to this upstream.
    pub compat_supports_store: bool,

    /// Health transitions go here when set (see [`HealthSink`]).
    pub health_sink: std::sync::Mutex<Option<std::sync::Arc<dyn HealthSink>>>,

    pub tuning: ProviderTuning,

    pub circuit: Arc<RwLock<CircuitState>>,
    pub consecutive_failures: Arc<RwLock<u32>>,
    pub rate_limited_until: Arc<RwLock<Option<Instant>>>,
    pub last_attempt_time: Arc<RwLock<Option<Instant>>>,

    pub probe_in_flight: Arc<AtomicBool>,

    /// Claim generation for the half-open probe (see `ModelHealth`).
    pub probe_generation: Arc<AtomicU64>,

    pub manual_disabled: AtomicBool,

    pub requests: AtomicU64,
    pub successes: AtomicU64,
    pub tokens_input: AtomicU64,
    pub tokens_output: AtomicU64,

    pub model_stats: Arc<ModelStats>,

    pub model_health: Arc<ModelHealthMap>,
}

#[derive(Debug)]
pub struct SessionAffinity {
    inner: std::sync::Mutex<AffinityInner>,
    ttl: std::time::Duration,
    capacity: usize,
}

#[derive(Debug, Default)]
struct AffinityInner {
    entries: std::collections::VecDeque<(String, String, std::time::Instant)>,
}

impl Default for SessionAffinity {
    fn default() -> Self {
        Self::new(std::time::Duration::from_secs(30 * 24 * 3600), 4096)
    }
}

impl SessionAffinity {
    pub fn new(ttl: std::time::Duration, capacity: usize) -> Self {
        Self {
            inner: std::sync::Mutex::new(AffinityInner::default()),
            ttl,
            capacity: capacity.max(1),
        }
    }

    pub fn pinned_provider(&self, session_key: &str) -> Option<String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let idx = inner
            .entries
            .iter()
            .position(|(k, _, seen)| k == session_key && now.duration_since(*seen) < self.ttl)?;
        let (key, provider, _) = inner.entries.remove(idx).unwrap();
        inner.entries.push_front((key, provider.clone(), now));
        Some(provider)
    }

    pub fn pin(&self, session_key: &str, provider: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        inner
            .entries
            .retain(|(_, _, seen)| now.duration_since(*seen) < self.ttl);
        inner.entries.retain(|(k, _, _)| k != session_key);
        inner
            .entries
            .push_front((session_key.to_string(), provider.to_string(), now));
        while inner.entries.len() > self.capacity {
            inner.entries.pop_back();
        }
    }

    pub fn unpin(&self, session_key: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.entries.retain(|(k, _, _)| k != session_key);
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|i| i.entries.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub const DEFAULT_SESSION_HEADER: &str = "x-session-id";

pub const BUCKET_BOUNDS_MS: [u64; 21] = [
    1,
    2,
    3,
    5,
    8,
    13,
    21,
    34,
    55,
    89,
    144,
    233,
    377,
    610,
    987,
    1597,
    2584,
    4181,
    6765,
    10946,
    u64::MAX,
];

#[derive(Debug)]
pub struct Histogram {
    buckets: [AtomicU64; BUCKET_BOUNDS_MS.len()],
    count: AtomicU64,
    sum: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            count: AtomicU64::new(0),
            sum: AtomicU64::new(0),
        }
    }
}

impl Histogram {
    pub fn record(&self, ms: u64) {
        let idx = BUCKET_BOUNDS_MS
            .iter()
            .position(|bound| ms <= *bound)
            .unwrap_or(BUCKET_BOUNDS_MS.len() - 1);
        self.buckets[idx].fetch_add(1, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(ms, Ordering::Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    pub fn mean(&self) -> Option<f64> {
        let count = self.count();
        (count > 0).then(|| self.sum.load(Ordering::Relaxed) as f64 / count as f64)
    }

    pub fn percentile(&self, p: f64) -> Option<u64> {
        let total = self.count();
        if total == 0 {
            return None;
        }
        let target = ((p / 100.0) * total as f64).ceil().max(1.0) as u64;
        let mut seen = 0u64;
        for (idx, bucket) in self.buckets.iter().enumerate() {
            seen += bucket.load(Ordering::Relaxed);
            if seen >= target {
                return Some(BUCKET_BOUNDS_MS[idx]);
            }
        }
        Some(*BUCKET_BOUNDS_MS.last().unwrap_or(&u64::MAX))
    }
}

#[derive(Debug, Default)]
pub struct Counters {
    pub requests: AtomicU64,
    pub successes: AtomicU64,
    pub failures: AtomicU64,
    pub tokens_input: AtomicU64,
    pub tokens_output: AtomicU64,

    pub latency: Histogram,

    pub ttft: Histogram,

    pub ewma_ttft_us: AtomicU64,

    pub cached_tokens: AtomicU64,
}

impl Counters {
    const EWMA_ALPHA_NUM: u64 = 1;
    const EWMA_ALPHA_DEN: u64 = 5;

    fn ewma_update(slot: &AtomicU64, sample_us: u64) {
        let prev = slot.load(Ordering::Relaxed);
        let next = if prev == 0 {
            sample_us
        } else {
            (prev * (Self::EWMA_ALPHA_DEN - Self::EWMA_ALPHA_NUM)
                + sample_us * Self::EWMA_ALPHA_NUM)
                / Self::EWMA_ALPHA_DEN
        };
        slot.store(next, Ordering::Relaxed);
    }

    pub fn record_ttft(&self, us: u64) {
        self.ttft.record(us / 1000);
        Self::ewma_update(&self.ewma_ttft_us, us);
    }

    pub fn ewma_ttft_ms(&self) -> Option<f64> {
        let v = self.ewma_ttft_us.load(Ordering::Relaxed);
        (v > 0).then(|| v as f64 / 1000.0)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct CountersSnapshot {
    pub requests: u64,
    pub successes: u64,
    pub failures: u64,
    pub tokens_input: u64,
    pub tokens_output: u64,
    pub latency_p50_ms: Option<u64>,
    pub latency_p95_ms: Option<u64>,
    pub latency_p99_ms: Option<u64>,
    pub latency_mean_ms: Option<f64>,
    pub ttft_p50_ms: Option<u64>,
    pub ttft_p95_ms: Option<u64>,
    pub cached_tokens: u64,
}

#[derive(Debug, Default)]
pub struct ModelStats {
    inner: std::sync::RwLock<HashMap<String, Arc<Counters>>>,
}

impl ModelStats {
    pub fn key(provider: &str, model: &str) -> String {
        format!("{}\u{0}{}", provider, model)
    }

    /// Drop every counter whose key is not in `keep`: reloads must not
    /// accumulate unbounded storage for routes and models that no longer
    /// exist.
    pub fn retain(&self, keep: &std::collections::HashSet<String>) {
        self.inner
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, _| keep.contains(key));
    }

    pub fn len(&self) -> usize {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn counters(&self, key: &str) -> Arc<Counters> {
        if let Some(existing) = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
        {
            return existing;
        }
        let mut map = self.inner.write().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_string()).or_default().clone()
    }

    pub fn snapshot(&self, key: &str) -> CountersSnapshot {
        let Some(counters) = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
        else {
            return CountersSnapshot::default();
        };
        CountersSnapshot {
            requests: counters.requests.load(Ordering::Relaxed),
            successes: counters.successes.load(Ordering::Relaxed),
            failures: counters.failures.load(Ordering::Relaxed),
            tokens_input: counters.tokens_input.load(Ordering::Relaxed),
            tokens_output: counters.tokens_output.load(Ordering::Relaxed),
            latency_p50_ms: counters.latency.percentile(50.0),
            latency_p95_ms: counters.latency.percentile(95.0),
            latency_p99_ms: counters.latency.percentile(99.0),
            latency_mean_ms: counters.latency.mean(),
            ttft_p50_ms: counters.ttft.percentile(50.0),
            ttft_p95_ms: counters.ttft.percentile(95.0),
            cached_tokens: counters.cached_tokens.load(Ordering::Relaxed),
        }
    }

    pub fn ewma_ttft_ms(&self, provider: &str, model: &str) -> Option<f64> {
        let key = Self::key(provider, model);
        let counters = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()?;
        counters.ewma_ttft_ms()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitConfig {
    pub failure_threshold: u32,

    pub base_cooldown_secs: u64,

    pub rate_limit_fallback_secs: u64,
}

impl Default for CircuitConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 3,
            base_cooldown_secs: 60,
            rate_limit_fallback_secs: 30,
        }
    }
}

#[derive(Clone)]
pub struct SelectedProvider {
    pub name: String,
    pub base_url: Url,
    pub api_key: SecretString,

    pub is_probe: bool,

    pub model_probe: bool,
    pub upstream_timeout_secs: Option<u64>,

    pub auth_header: Option<reqwest::header::HeaderName>,
}

pub struct AppState {
    pub providers: Vec<ProviderState>,
    pub virtual_models: HashMap<String, Vec<VirtualModelTarget>>,

    pub aliases: HashMap<String, String>,

    pub default_model: Option<String>,

    pub circuit: CircuitConfig,

    pub route_stats: Arc<ModelStats>,

    pub policies: HashMap<String, RoutingPolicy>,

    pub routing_calls: AtomicU64,

    pub api_keys: Vec<SecretString>,

    pub session_affinity: Arc<SessionAffinity>,

    pub session_affinity_header: String,

    pub response_affinity: Arc<SessionAffinity>,
    pub upstreams: crate::upstream::Upstreams,
    pub upstream_timeout_secs: u64,

    pub server: ServerConfig,

    pub request_log: Arc<RequestLog>,

    /// Launch-local shutdown flag, shared across reloads: set once when
    /// the launch stops, so in-flight work starts no new upstream attempt
    /// after shutdown returns.
    pub shutdown: Arc<AtomicBool>,

    /// The clock the in-turn busy wait sleeps on. Real time, unless a test
    /// holds it; shared across reloads like the shutdown flag.
    pub busy_clock: BusyClock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoutingPolicy {
    #[default]
    Priority,

    Fastest,

    Cheapest,
}

#[derive(Clone)]
pub struct RouteCandidate<'a> {
    pub provider: &'a ProviderState,
    pub model: String,

    pub priority: Option<u32>,

    pub weight: Option<u32>,
}

impl AppState {
    pub fn resolve_route<'a>(&'a self, requested: &'a str) -> Option<&'a str> {
        if self.virtual_models.contains_key(requested) {
            return Some(requested);
        }
        if let Some(vm) = self.aliases.get(requested) {
            return Some(vm);
        }
        match &self.default_model {
            Some(default) if self.virtual_models.contains_key(default) => Some(default),
            _ => None,
        }
    }

    pub fn resolve_candidates(&self, virtual_model: &str) -> Vec<RouteCandidate<'_>> {
        self.resolve_candidates_for(virtual_model, None)
    }

    pub fn resolve_candidates_for(
        &self,
        virtual_model: &str,
        api: Option<ApiFormat>,
    ) -> Vec<RouteCandidate<'_>> {
        let targets = match self.virtual_models.get(virtual_model) {
            Some(t) => t,
            None => return Vec::new(),
        };

        let mut candidates: Vec<RouteCandidate> = Vec::new();
        for target in targets {
            if let Some(provider) = self.providers.iter().find(|p| p.name == target.provider) {
                if api.is_some_and(|a| a != provider.api) {
                    continue;
                }
                // Excluded sources (the author's vendor on a
                // reviewer launch) are removed inside selection, so no
                // policy, pin or last-resort path can ever pick them.
                if self
                    .server
                    .excluded_sources
                    .iter()
                    .any(|s| s == &provider.name)
                {
                    continue;
                }
                candidates.push(RouteCandidate {
                    provider,
                    model: target.model.clone(),
                    priority: target.priority,
                    weight: target.weight,
                });
            }
        }

        candidates.sort_by_key(|c| c.priority.unwrap_or(u32::MAX));
        candidates
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_histogram_percentiles_and_mean() {
        let h = Histogram::default();
        assert_eq!(h.count(), 0);
        assert_eq!(h.percentile(50.0), None);

        for ms in [10, 20, 30, 40, 50, 60, 70, 80, 90, 100] {
            h.record(ms);
        }
        assert_eq!(h.count(), 10);
        assert_eq!(h.mean(), Some(55.0));

        let p50 = h.percentile(50.0).expect("p50");
        assert!((50..=55).contains(&p50), "p50 was {p50}");
        let p99 = h.percentile(99.0).expect("p99");
        assert!(p99 >= 100, "p99 was {p99}");
    }

    #[test]
    fn test_histogram_bucket_boundaries() {
        let h = Histogram::default();
        h.record(0);
        assert_eq!(h.percentile(100.0), Some(1));
        h.record(u64::MAX);
        assert_eq!(h.percentile(100.0), Some(u64::MAX));
    }

    #[test]
    fn test_model_stats_separates_models_on_one_provider() {
        let stats = ModelStats::default();
        let fast = stats.counters(&ModelStats::key("omlx", "small-model"));
        fast.requests.fetch_add(3, Ordering::Relaxed);
        fast.tokens_input.fetch_add(30, Ordering::Relaxed);

        let other = stats.counters(&ModelStats::key("omlx", "big-model"));
        other.requests.fetch_add(1, Ordering::Relaxed);

        let small = stats.snapshot(&ModelStats::key("omlx", "small-model"));
        let big = stats.snapshot(&ModelStats::key("omlx", "big-model"));
        assert_eq!(small.requests, 3);
        assert_eq!(small.tokens_input, 30);
        assert_eq!(big.requests, 1);
        assert_eq!(big.tokens_input, 0, "models must not share counters");
    }

    #[test]
    fn test_ewma_ttft_moves_towards_samples() {
        let stats = ModelStats::default();
        let c = stats.counters(&ModelStats::key("p", "m"));
        c.record_ttft(100_000);
        assert_eq!(c.ewma_ttft_ms(), Some(100.0));
        for _ in 0..20 {
            c.record_ttft(200_000);
        }
        let ewma = c.ewma_ttft_ms().expect("ewma");
        assert!(ewma > 190.0 && ewma <= 200.0, "ewma was {ewma}");
    }
}

#[cfg(test)]
mod affinity_tests {
    use super::*;

    #[test]
    fn test_pin_and_lookup() {
        let aff = SessionAffinity::new(std::time::Duration::from_secs(60), 8);
        assert_eq!(aff.pinned_provider("s1"), None);
        aff.pin("s1", "prov-a");
        assert_eq!(aff.pinned_provider("s1"), Some("prov-a".to_string()));

        aff.pin("s1", "prov-b");
        assert_eq!(aff.pinned_provider("s1"), Some("prov-b".to_string()));
    }

    #[test]
    fn test_capacity_evicts_least_recently_used() {
        let aff = SessionAffinity::new(std::time::Duration::from_secs(60), 2);
        aff.pin("s1", "a");
        aff.pin("s2", "b");

        aff.pinned_provider("s1");
        aff.pin("s3", "c");
        assert_eq!(aff.pinned_provider("s1"), Some("a".to_string()));
        assert_eq!(aff.pinned_provider("s2"), None, "LRU pin must be evicted");
        assert_eq!(aff.pinned_provider("s3"), Some("c".to_string()));
        assert_eq!(aff.len(), 2);
    }

    #[test]
    fn test_ttl_expiry() {
        let aff = SessionAffinity::new(std::time::Duration::from_millis(20), 8);
        aff.pin("s1", "a");
        let expires = std::time::Instant::now() + std::time::Duration::from_millis(20);
        while std::time::Instant::now() < expires {
            std::thread::yield_now();
        }
        assert_eq!(
            aff.pinned_provider("s1"),
            None,
            "expired pin must not match"
        );
    }

    #[test]
    fn test_unpin() {
        let aff = SessionAffinity::new(std::time::Duration::from_secs(60), 8);
        aff.pin("s1", "a");
        aff.unpin("s1");
        assert_eq!(aff.pinned_provider("s1"), None);
    }

    fn provider_with_api(name: &str, api: ApiFormat) -> ProviderState {
        ProviderState {
            name: name.to_string(),
            base_url: Url::parse("http://127.0.0.1:9/v1/").unwrap(),
            api_key: "k".to_string().into(),
            models: vec!["m".to_string()],
            upstream_timeout_secs: None,
            cost_per_mtok: None,
            api,
            compat_supports_store: true,
            health_sink: std::sync::Mutex::new(None),
            tuning: Default::default(),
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
        }
    }

    fn wired_state(excluded_sources: Vec<String>) -> AppState {
        let target = |p: &str| VirtualModelTarget {
            provider: p.to_string(),
            model: "m".to_string(),
            priority: None,
            weight: None,
            virtual_ref: None,
        };
        let mut virtual_models = HashMap::new();
        virtual_models.insert(
            "vm".to_string(),
            vec![target("o"), target("a1"), target("a2")],
        );
        AppState {
            providers: vec![
                provider_with_api("o", ApiFormat::Openai),
                provider_with_api("a1", ApiFormat::Anthropic),
                provider_with_api("a2", ApiFormat::Anthropic),
            ],
            virtual_models,
            aliases: HashMap::new(),
            default_model: None,
            circuit: CircuitConfig::default(),
            route_stats: Arc::new(ModelStats::default()),
            policies: HashMap::new(),
            routing_calls: AtomicU64::new(0),
            api_keys: Vec::new(),
            session_affinity: Arc::new(SessionAffinity::new(
                std::time::Duration::from_secs(900),
                16,
            )),
            session_affinity_header: DEFAULT_SESSION_HEADER.to_string(),
            response_affinity: Default::default(),
            upstreams: crate::upstream::Upstreams::new().unwrap(),
            upstream_timeout_secs: 5,
            shutdown: Arc::new(AtomicBool::new(false)),
            busy_clock: BusyClock::default(),
            server: ServerConfig {
                host: "127.0.0.1".to_string(),
                port: 0,
                upstream_timeout_secs: 5,
                bind_family: "ipv4".to_string(),
                api_keys: Vec::new(),
                session_affinity_header: DEFAULT_SESSION_HEADER.to_string(),
                session_affinity_ttl_secs: 900,
                session_affinity_capacity: 16,
                response_affinity_ttl_secs: 3600,
                response_affinity_capacity: 16,
                circuit_failure_threshold: 3,
                circuit_base_cooldown_secs: 60,
                rate_limit_fallback_secs: 30,
                shutdown_timeout_secs: 30,
                watch_config: false,
                request_log_capacity: 0,
                default_model: None,
                max_in_flight_requests: 64,
                excluded_sources,
                cross_source_failover: true,
            },
            request_log: Default::default(),
        }
    }

    #[test]
    fn test_resolve_candidates_for_filters_by_wire_format() {
        let state = wired_state(Vec::new());
        let names = |api: Option<ApiFormat>| -> Vec<String> {
            state
                .resolve_candidates_for("vm", api)
                .iter()
                .map(|c| c.provider.name.clone())
                .collect()
        };
        assert_eq!(names(None), ["o", "a1", "a2"]);
        assert_eq!(names(Some(ApiFormat::Openai)), ["o"]);
        assert_eq!(names(Some(ApiFormat::Anthropic)), ["a1", "a2"]);

        assert_eq!(state.resolve_candidates("vm").len(), 3);
    }

    #[test]
    fn test_resolve_candidates_for_never_returns_excluded_sources() {
        let state = wired_state(vec!["a1".to_string(), "ghost".to_string()]);
        let names: Vec<String> = state
            .resolve_candidates("vm")
            .iter()
            .map(|c| c.provider.name.clone())
            .collect();
        assert_eq!(names, ["o", "a2"]);
        assert!(state
            .resolve_candidates_for("vm", Some(ApiFormat::Anthropic))
            .iter()
            .all(|c| c.provider.name != "a1"));

        let all_out = wired_state(vec!["o".to_string(), "a1".to_string(), "a2".to_string()]);
        assert!(all_out.resolve_candidates("vm").is_empty());
    }
}
