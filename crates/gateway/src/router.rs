use crate::state::{
    CircuitConfig, CircuitState, EntryHealth, EntryState, ModelHealth, ProviderState,
    SelectedProvider,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::info;

/// Documented finite upper bound for every computed backoff and every
/// honored `Retry-After`: backoff arithmetic saturates here instead of
/// wrapping or panicking, and stays recoverable.
pub const MAX_BACKOFF_SECS: u64 = 3600;

#[allow(async_fn_in_trait)]
pub trait RoutingStrategy: Send + Sync {
    async fn select(&self, candidates: &[&ProviderState]) -> Option<SelectedProvider>;

    async fn feedback(
        &self,
        provider: &ProviderState,
        success: bool,
        is_probe: bool,
        status_code: Option<u16>,
        retry_after: Option<Duration>,
    );
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AdaptivePriorityStrategy {
    pub circuit: CircuitConfig,
}

pub struct CircuitView<'a> {
    pub name: &'a str,
    pub circuit: &'a RwLock<CircuitState>,
    pub failures: &'a RwLock<u32>,
    pub rate_limited_until: &'a RwLock<Option<Instant>>,
    pub last_attempt: &'a RwLock<Option<Instant>>,
    pub probe: &'a AtomicBool,
    pub generation: &'a AtomicU64,
    /// The launch's health sink and who a note from this view is about,
    /// so an admission that ends a wait can say so itself.
    sink: Option<Arc<dyn crate::state::HealthSink>>,
    health_provider: &'a str,
    health_model: Option<&'a str>,
}

fn sink_of(p: &ProviderState) -> Option<Arc<dyn crate::state::HealthSink>> {
    p.health_sink
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

impl<'a> CircuitView<'a> {
    fn of_provider(p: &'a ProviderState) -> Self {
        Self {
            name: &p.name,
            circuit: &p.circuit,
            failures: &p.consecutive_failures,
            rate_limited_until: &p.rate_limited_until,
            last_attempt: &p.last_attempt_time,
            probe: &p.probe_in_flight,
            generation: &p.probe_generation,
            sink: sink_of(p),
            health_provider: &p.name,
            health_model: None,
        }
    }

    fn of_model(provider: &'a ProviderState, name: &'a str, h: &'a ModelHealth) -> Self {
        Self {
            name,
            circuit: &h.circuit,
            failures: &h.consecutive_failures,
            rate_limited_until: &h.rate_limited_until,
            last_attempt: &h.last_attempt_time,
            probe: &h.probe_in_flight,
            generation: &h.probe_generation,
            sink: sink_of(provider),
            health_provider: &provider.name,
            health_model: Some(name),
        }
    }

    /// Claim the half-open probe. Returns the claim generation (the value
    /// after this claim bumped the counter), so a release carrying a stale
    /// generation is a no-op and can never clear a newer probe.
    fn claim_probe(&self) -> Option<u64> {
        self.probe
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some(self.generation.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn release_probe(&self, generation: u64) {
        if self.generation.load(Ordering::SeqCst) == generation {
            self.probe.store(false, Ordering::SeqCst);
        }
    }
}

/// Abort-safe record of one admission's probe claims. Dropping the guard
/// releases the claims it still holds, so a cancelled proxy future frees
/// its half-open probes instead of wedging them. The generation
/// check keeps a stale guard from releasing a newer probe.
pub struct ProbeGuard<'a> {
    provider: &'a ProviderState,
    model: Arc<ModelHealth>,
    provider_claim: Option<u64>,
    model_claim: Option<u64>,
    disarmed: bool,
}

impl<'a> ProbeGuard<'a> {
    fn with_refs(provider: &'a ProviderState, model: Arc<ModelHealth>) -> Self {
        Self {
            provider,
            model,
            provider_claim: None,
            model_claim: None,
            disarmed: false,
        }
    }

    fn set_provider(&mut self, generation: u64) {
        self.provider_claim = Some(generation);
    }

    fn set_model(&mut self, generation: u64) {
        self.model_claim = Some(generation);
    }

    pub fn claim(&self) -> ProbeClaim {
        ProbeClaim {
            provider_probe: self.provider_claim.is_some(),
            model_probe: self.model_claim.is_some(),
            provider_generation: self.provider_claim.unwrap_or(0),
            model_generation: self.model_claim.unwrap_or(0),
        }
    }

    pub fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for ProbeGuard<'_> {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Some(generation) = self.provider_claim {
            if self.provider.probe_generation.load(Ordering::SeqCst) == generation {
                self.provider.probe_in_flight.store(false, Ordering::SeqCst);
            }
        }
        if let Some(generation) = self.model_claim {
            if self.model.probe_generation.load(Ordering::SeqCst) == generation {
                self.model.probe_in_flight.store(false, Ordering::SeqCst);
            }
        }
    }
}

/// The probe claims one admission holds: flags plus the generations they
/// were claimed at, so every release is checked against a newer claim.
#[derive(Clone, Copy, Debug)]
pub struct ProbeClaim {
    pub provider_probe: bool,
    pub model_probe: bool,
    pub provider_generation: u64,
    pub model_generation: u64,
}

impl ProbeClaim {
    /// No claim held: releases are no-ops.
    pub fn none() -> Self {
        Self {
            provider_probe: false,
            model_probe: false,
            provider_generation: 0,
            model_generation: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Limits {
    threshold: u32,
    base_cooldown_secs: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Admit {
    Skip,
    Go,

    Probe,
}

/// Who a health note is about, and where it goes. `None` sends nothing.
#[derive(Clone, Copy)]
struct HealthCtx<'a> {
    sink: Option<&'a Arc<dyn crate::state::HealthSink>>,
    provider: &'a str,
    model: Option<&'a str>,
}

impl HealthCtx<'_> {
    // Both holds have to clear before the entry can serve. Overlapping
    // replies can finish in any order, so report the router's current
    // deadline even when the last reply asked for a shorter wait.
    async fn note_current(&self, view: &CircuitView<'_>) {
        if self.sink.is_none() {
            return;
        }
        let limited = *view.rate_limited_until.read().await;
        let circuit = *view.circuit.read().await;
        match (limited, circuit) {
            (rate, CircuitState::Open { until }) if rate.is_none_or(|at| at < until) => {
                self.note(EntryState::Waiting, Some(until_unix(until)), "circuit open");
            }
            (Some(until), _) => {
                self.note(EntryState::Waiting, Some(until_unix(until)), "rate-limited");
            }
            _ => self.note(EntryState::Well, None, "serving"),
        }
    }

    fn note(&self, state: EntryState, until_unix: Option<u64>, reason: &str) {
        if let Some(sink) = self.sink {
            sink.note(
                self.provider,
                self.model,
                EntryHealth {
                    state,
                    until_unix,
                    reason: reason.to_string(),
                },
            );
        }
    }
}

fn until_unix(until: Instant) -> u64 {
    let rest = until.saturating_duration_since(Instant::now());
    std::time::SystemTime::now()
        .checked_add(rest)
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(u64::MAX, |since| since.as_secs())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,

    Unreachable,

    RateLimited,

    /// The account behind the entry is spent: it serves no more until a
    /// person acts. Counts as a fault like [`Outcome::ModelError`], but never
    /// sets a rate window: nobody waits for it.
    Spent,

    ModelError,

    ModelTimeout,

    /// The downstream went away (or stalled past the request budget):
    /// release the probes without charging any provider failure (G11, G27).
    Abandoned,
}

impl AdaptivePriorityStrategy {
    fn threshold(&self, provider: &ProviderState) -> u32 {
        provider
            .tuning
            .circuit_failure_threshold
            .unwrap_or(self.circuit.failure_threshold)
    }

    pub async fn feedback_timeout(&self, provider: &ProviderState, is_probe: bool) {
        {
            let mut failures = provider.consecutive_failures.write().await;
            *failures = (*failures).max(self.threshold(provider).saturating_sub(1));
        }
        self.feedback(provider, false, is_probe, None, None).await;
    }

    async fn admit(&self, v: &CircuitView<'_>, threshold: u32) -> (Admit, Option<u64>) {
        let now = Instant::now();

        let mut recovered = false;
        {
            let mut failures = v.failures.write().await;
            let mut last_attempt = v.last_attempt.write().await;
            if *failures > 0 {
                if let Some(last_time) = *last_attempt {
                    let elapsed = now.saturating_duration_since(last_time);
                    let decay_steps = elapsed.as_secs() / 300;
                    if decay_steps > 0 {
                        *failures = failures.saturating_sub(decay_steps as u32);
                        *last_attempt = Some(last_time + Duration::from_secs(decay_steps * 300));

                        if *failures < threshold {
                            let mut circ = v.circuit.write().await;
                            if let CircuitState::Open { .. } = *circ {
                                *circ = CircuitState::Closed;
                                recovered = true;
                            }
                        }
                    }
                }
            }
        }

        let limited = {
            let mut rl = v.rate_limited_until.write().await;
            if rl.is_some_and(|until| now >= until) {
                *rl = None;
                recovered = true;
            }
            rl.is_some()
        };
        if recovered {
            HealthCtx {
                sink: v.sink.as_ref(),
                provider: v.health_provider,
                model: v.health_model,
            }
            .note_current(v)
            .await;
        }
        if limited {
            return (Admit::Skip, None);
        }

        let current_state = *v.circuit.read().await;
        // No await sits between a claim and its return below, so an
        // aborted caller can never strand a claim outside the guard
        // that `select_entry` builds around these admissions.
        match current_state {
            CircuitState::Closed => (Admit::Go, None),
            CircuitState::Open { until } => {
                if now >= until {
                    *v.circuit.write().await = CircuitState::HalfOpen;
                    if let Some(generation) = v.claim_probe() {
                        return (Admit::Probe, Some(generation));
                    }
                }
                (Admit::Skip, None)
            }
            CircuitState::HalfOpen => match v.claim_probe() {
                Some(generation) => (Admit::Probe, Some(generation)),
                None => (Admit::Skip, None),
            },
        }
    }

    async fn record_success(&self, v: &CircuitView<'_>, is_probe: bool, health: HealthCtx<'_>) {
        let now = Instant::now();
        // A success notes Well only on a real transition back: no note for
        // the steady stream of successes, and never while a rate-limit
        // hold still waits.
        let was_open = health.sink.is_some() && *v.circuit.read().await != CircuitState::Closed;
        let was_unwell = health.sink.is_some()
            && (was_open
                || *v.failures.read().await > 0
                || v.rate_limited_until.read().await.is_some());
        *v.failures.write().await = 0;
        *v.circuit.write().await = CircuitState::Closed;
        *v.last_attempt.write().await = Some(now);
        // A success never lifts an active rate-limit hold: an older
        // in-flight result must not erase a newer `Retry-After`.
        // Expired holds still clear on the way through.
        let still_waiting = {
            let mut limited = v.rate_limited_until.write().await;
            if limited.is_some_and(|until| now >= until) {
                *limited = None;
            }
            limited.is_some()
        };
        if was_unwell && (!still_waiting || was_open) {
            health.note_current(v).await;
        }

        if is_probe {
            v.probe.store(false, Ordering::SeqCst);
            info!(
                target: "wefton_gateway::router",
                "HalfOpen probe succeeded for {} — circuit closed",
                v.name
            );
        } else {
            info!(
                target: "wefton_gateway::router",
                "Circuit closed for {} after successful request",
                v.name
            );
        }
    }

    async fn record_failure(
        &self,
        v: &CircuitView<'_>,
        limits: Limits,
        is_probe: bool,
        status_code: Option<u16>,
        retry_after: Option<Duration>,
        health: HealthCtx<'_>,
    ) {
        let Limits {
            threshold,
            base_cooldown_secs,
        } = limits;
        let now = Instant::now();
        // A rate limit (429) waits and goes on: it never counts as a
        // fault, so it can never open a circuit, alone or mixed with
        // real failures. A spent account (402) is a fault: nobody waits
        // for it.
        let rate_limited = status_code == Some(429);
        let mut failures = v.failures.write().await;
        if !rate_limited {
            *failures += 1;
        }
        *v.last_attempt.write().await = Some(now);

        if rate_limited {
            let cooldown = retry_after
                .map(|d| d.min(Duration::from_secs(MAX_BACKOFF_SECS)))
                .unwrap_or_else(|| Duration::from_secs(self.circuit.rate_limit_fallback_secs));
            // Overlapping 429s keep the latest hold: a shorter (or older)
            // in-flight result never shortens a longer active hold.
            // Every honored interval is finite.
            let until = now
                .checked_add(cooldown)
                .unwrap_or(now + Duration::from_secs(MAX_BACKOFF_SECS));
            let mut limited = v.rate_limited_until.write().await;
            if limited.is_none_or(|current| current < until) {
                *limited = Some(until);
            }
            // State first, then both guards are given back, then the note.
            drop(limited);
            drop(failures);
            info!(
                target: "wefton_gateway::router",
                "Rate-limited {} for {}s",
                v.name, cooldown.as_secs()
            );
            // No file or database work while an async lock is held:
            // the guards are dropped before the sink is called.
            health.note_current(v).await;
        } else if *failures >= threshold || is_probe {
            // Saturating arithmetic with a documented cap: a burst of
            // failures stays finite and recoverable instead of wrapping
            // or panicking.
            let shift = failures.saturating_sub(threshold).min(16);
            let backoff_secs = base_cooldown_secs
                .saturating_mul(2u64.saturating_pow(shift))
                .clamp(1, MAX_BACKOFF_SECS);
            let cooldown = Duration::from_secs(backoff_secs);
            let until = now
                .checked_add(cooldown)
                .unwrap_or(now + Duration::from_secs(MAX_BACKOFF_SECS));
            *v.circuit.write().await = CircuitState::Open { until };
            let failures_now = *failures;
            drop(failures);
            info!(
                target: "wefton_gateway::router",
                "Circuit opened for {} for {}s ({} consecutive failures)",
                v.name, cooldown.as_secs(), failures_now
            );
            health.note_current(v).await;
        }

        if is_probe {
            v.probe.store(false, Ordering::SeqCst);
        }
    }

    fn limits(&self, provider: &ProviderState) -> Limits {
        Limits {
            threshold: self.threshold(provider),
            base_cooldown_secs: provider
                .tuning
                .circuit_base_cooldown_secs
                .unwrap_or(self.circuit.base_cooldown_secs),
        }
    }

    pub async fn select_entry<'a>(
        &self,
        entries: &[(&'a ProviderState, &'a str)],
    ) -> Option<(usize, SelectedProvider, ProbeGuard<'a>)> {
        for (idx, (provider, model)) in entries.iter().enumerate() {
            if provider.manual_disabled.load(Ordering::Acquire) {
                continue;
            }
            // The guard exists before the first admission await: an abort
            // parked inside either admission still drops it and frees the
            // claims it already recorded.
            let mut guard = ProbeGuard::with_refs(provider, provider.model_health.get(model));
            let pv = CircuitView::of_provider(provider);
            let (provider_admit, provider_generation) =
                self.admit(&pv, self.threshold(provider)).await;
            if provider_admit == Admit::Skip {
                continue;
            }
            if let Some(generation) = provider_generation {
                guard.set_provider(generation);
            }
            let health = provider.model_health.get(model);
            let model_view = CircuitView::of_model(provider, model, &health);
            let (model_admit, model_generation) =
                self.admit(&model_view, self.threshold(provider)).await;
            if model_admit == Admit::Skip {
                continue;
            }
            if let Some(generation) = model_generation {
                guard.set_model(generation);
            }
            return Some((
                idx,
                SelectedProvider {
                    name: provider.name.clone(),
                    base_url: provider.base_url.clone(),
                    api_key: provider.api_key.clone(),
                    is_probe: provider_admit == Admit::Probe,
                    model_probe: model_admit == Admit::Probe,
                    upstream_timeout_secs: provider.upstream_timeout_secs,
                    auth_header: provider.tuning.auth_header.clone(),
                },
                guard,
            ));
        }
        None
    }

    pub async fn feedback_entry(
        &self,
        provider: &ProviderState,
        model: &str,
        claim: ProbeClaim,
        outcome: Outcome,
        retry_after: Option<Duration>,
    ) {
        let health = provider.model_health.get(model);
        let pv = CircuitView::of_provider(provider);
        let mv = CircuitView::of_model(provider, model, &health);
        let limits = self.limits(provider);
        let threshold = limits.threshold;
        let release = |view: &CircuitView<'_>, held: bool, generation: u64| {
            if held {
                view.release_probe(generation);
            }
        };
        let sink = provider
            .health_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let at_provider = HealthCtx {
            sink: sink.as_ref(),
            provider: &provider.name,
            model: None,
        };
        let at_entry = HealthCtx {
            sink: sink.as_ref(),
            provider: &provider.name,
            model: Some(model),
        };

        match outcome {
            Outcome::Success => {
                self.record_success(&pv, claim.provider_probe, at_provider)
                    .await;
                self.record_success(&mv, claim.model_probe, at_entry).await;
            }
            Outcome::Abandoned => {
                release(&pv, claim.provider_probe, claim.provider_generation);
                release(&mv, claim.model_probe, claim.model_generation);
            }
            Outcome::Unreachable => {
                self.record_failure(&pv, limits, claim.provider_probe, None, None, at_provider)
                    .await;
                release(&mv, claim.model_probe, claim.model_generation);
            }
            Outcome::ModelError | Outcome::ModelTimeout | Outcome::RateLimited | Outcome::Spent => {
                if outcome == Outcome::ModelTimeout {
                    let mut failures = mv.failures.write().await;
                    *failures = (*failures).max(threshold.saturating_sub(1));
                }
                let (status, retry) = if outcome == Outcome::RateLimited {
                    (Some(429), retry_after)
                } else {
                    (None, None)
                };
                self.record_failure(&mv, limits, claim.model_probe, status, retry, at_entry)
                    .await;

                if claim.provider_probe {
                    self.record_success(&pv, true, at_provider).await;
                }
            }
        }
    }

    pub fn release_probes(&self, provider: &ProviderState, model: &str, claim: ProbeClaim) {
        if claim.provider_probe {
            CircuitView::of_provider(provider).release_probe(claim.provider_generation);
        }
        if claim.model_probe {
            CircuitView::of_model(provider, model, &provider.model_health.get(model))
                .release_probe(claim.model_generation);
        }
    }
}

impl RoutingStrategy for AdaptivePriorityStrategy {
    async fn select(&self, candidates: &[&ProviderState]) -> Option<SelectedProvider> {
        for provider in candidates {
            if provider.manual_disabled.load(Ordering::Acquire) {
                continue;
            }
            let (admit, _) = self
                .admit(
                    &CircuitView::of_provider(provider),
                    self.threshold(provider),
                )
                .await;
            if admit != Admit::Skip {
                return Some(SelectedProvider {
                    name: provider.name.clone(),
                    base_url: provider.base_url.clone(),
                    api_key: provider.api_key.clone(),
                    is_probe: admit == Admit::Probe,
                    model_probe: false,
                    upstream_timeout_secs: provider.upstream_timeout_secs,
                    auth_header: provider.tuning.auth_header.clone(),
                });
            }
        }
        None
    }

    async fn feedback(
        &self,
        provider: &ProviderState,
        success: bool,
        is_probe: bool,
        status_code: Option<u16>,
        retry_after: Option<Duration>,
    ) {
        let view = CircuitView::of_provider(provider);
        let sink = provider
            .health_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let health = HealthCtx {
            sink: sink.as_ref(),
            provider: &provider.name,
            model: None,
        };
        if success {
            self.record_success(&view, is_probe, health).await;
        } else {
            self.record_failure(
                &view,
                self.limits(provider),
                is_probe,
                status_code,
                retry_after,
                health,
            )
            .await;
        }
    }
}

#[derive(Debug, Clone)]
pub struct LatencyCandidate {
    pub provider: String,
    pub model: String,

    pub ewma_ttft_ms: Option<f64>,

    pub cost_per_mtok: Option<f64>,
}

pub const LATENCY_BAND_RATIO: f64 = 1.20;

pub fn latency_band(ms: Option<f64>) -> u32 {
    match ms {
        None => 0,
        Some(v) if !v.is_finite() || v <= 0.0 => 1,
        Some(v) => 1 + (v.ln() / LATENCY_BAND_RATIO.ln()).floor().max(0.0) as u32,
    }
}

pub fn order_by_cost(candidates: &[LatencyCandidate], call_index: u64) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..candidates.len()).collect();
    indices.sort_by(|&a, &b| {
        let cost_a = candidates[a].cost_per_mtok.unwrap_or(0.0);
        let cost_b = candidates[b].cost_per_mtok.unwrap_or(0.0);
        cost_a
            .partial_cmp(&cost_b)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let ta = candidates[a].ewma_ttft_ms.unwrap_or(f64::MAX);
                let tb = candidates[b].ewma_ttft_ms.unwrap_or(f64::MAX);
                ta.partial_cmp(&tb).unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    if call_index.is_multiple_of(20) && indices.len() > 1 {
        indices.rotate_left(1);
    }
    indices
}

pub fn rotate_within_band(order: Vec<usize>, bands: &[u32], call_index: u64) -> Vec<usize> {
    if bands.is_empty() {
        return order;
    }

    let mut result = Vec::with_capacity(order.len());
    let mut i = 0;
    while i < order.len() {
        let band = bands[order[i]];
        let mut group: Vec<usize> = Vec::new();
        while i < order.len() && bands[order[i]] == band {
            group.push(order[i]);
            i += 1;
        }

        let len = group.len();
        if len > 1 {
            group.rotate_right((call_index % len as u64) as usize);
        }
        result.extend(group);
    }
    result
}

pub fn order_by_latency(
    candidates: &[LatencyCandidate],
    call_index: u64,
    explore_every: u64,
) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..candidates.len()).collect();
    indices.sort_by_key(|&i| latency_band(candidates[i].ewma_ttft_ms));
    if explore_every > 1 && call_index.is_multiple_of(explore_every) && indices.len() > 1 {
        indices.rotate_left(1);
    }
    indices
}

pub fn weighted_lottery(weights: &[u64], rng: &mut impl rand::Rng) -> Vec<usize> {
    let mut remaining: Vec<(usize, u64)> = weights.iter().copied().enumerate().collect();
    let mut total: u64 = remaining.iter().map(|(_, w)| w).sum();
    let mut order = Vec::with_capacity(weights.len());
    while !remaining.is_empty() {
        if total == 0 {
            order.extend(remaining.iter().map(|(i, _)| *i));
            break;
        }
        let mut pick = rng.random_range(0..total);
        let mut chosen = remaining.len() - 1;
        for (pos, (_, w)) in remaining.iter().enumerate() {
            if pick < *w {
                chosen = pos;
                break;
            }
            pick -= *w;
        }
        let (index, weight) = remaining.remove(chosen);
        total -= weight;
        order.push(index);
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use reqwest::Url;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn setup_provider(name: &str) -> ProviderState {
        ProviderState {
            name: name.to_string(),
            base_url: Url::parse("https://api.example.com").unwrap(),
            api_key: "test_key".to_string().into(),
            models: vec!["gpt-4".to_string()],
            upstream_timeout_secs: None,
            cost_per_mtok: None,
            api: Default::default(),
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
            model_stats: Arc::new(crate::state::ModelStats::default()),
            model_health: Default::default(),
        }
    }

    #[tokio::test]
    async fn test_router_select_healthy_first() {
        let p1 = setup_provider("prov1");
        let p2 = setup_provider("prov2");
        let candidates = vec![&p1, &p2];

        let strategy = AdaptivePriorityStrategy::default();
        let selected = strategy.select(&candidates).await.unwrap();

        assert_eq!(selected.name, "prov1");
        assert!(!selected.is_probe);
    }

    #[tokio::test]
    async fn test_router_feedback_success() {
        let p = setup_provider("prov1");
        {
            let mut failures = p.consecutive_failures.write().await;
            *failures = 2;
            let mut circ = p.circuit.write().await;
            *circ = CircuitState::Open {
                until: Instant::now() + Duration::from_secs(60),
            };
        }

        let strategy = AdaptivePriorityStrategy::default();
        strategy.feedback(&p, true, false, Some(200), None).await;

        assert_eq!(*p.consecutive_failures.read().await, 0);
        assert_eq!(*p.circuit.read().await, CircuitState::Closed);
    }

    #[tokio::test]
    async fn test_router_feedback_failure_trips_circuit() {
        let p = setup_provider("prov1");
        let strategy = AdaptivePriorityStrategy::default();

        strategy.feedback(&p, false, false, Some(500), None).await;
        assert_eq!(*p.consecutive_failures.read().await, 1);
        assert_eq!(*p.circuit.read().await, CircuitState::Closed);

        strategy.feedback(&p, false, false, Some(500), None).await;
        assert_eq!(*p.consecutive_failures.read().await, 2);
        assert_eq!(*p.circuit.read().await, CircuitState::Closed);

        strategy.feedback(&p, false, false, Some(500), None).await;
        assert_eq!(*p.consecutive_failures.read().await, 3);
        match *p.circuit.read().await {
            CircuitState::Open { .. } => {}
            _ => panic!("Expected Open circuit state"),
        };
    }

    #[tokio::test]
    async fn test_health_note_runs_with_no_async_lock_held() {
        // The sink (a store call in production) must be able to take
        // every lock at once, on every path that notes: the 429 wait,
        // the circuit-open wait, the recovery to well, and the admit
        // path. State first, locks given back, then note.
        #[derive(Debug)]
        struct Probe {
            failures: Arc<RwLock<u32>>,
            circuit: Arc<RwLock<CircuitState>>,
            limited: Arc<RwLock<Option<Instant>>>,
            held_during_note: Arc<std::sync::Mutex<Vec<&'static str>>>,
            notes: Arc<std::sync::atomic::AtomicU64>,
        }
        impl crate::state::HealthSink for Probe {
            fn note(&self, _provider: &str, _model: Option<&str>, _health: EntryHealth) {
                self.notes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut held = self.held_during_note.lock().unwrap();
                if self.failures.try_write().is_err() {
                    held.push("failures");
                }
                if self.circuit.try_write().is_err() {
                    held.push("circuit");
                }
                if self.limited.try_write().is_err() {
                    held.push("rate_limited_until");
                }
            }
        }
        let p = setup_provider("prov1");
        let held = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        *p.health_sink.lock().unwrap() = Some(Arc::new(Probe {
            failures: p.consecutive_failures.clone(),
            circuit: p.circuit.clone(),
            limited: p.rate_limited_until.clone(),
            held_during_note: held.clone(),
            notes: notes.clone(),
        }));
        let strategy = AdaptivePriorityStrategy::default();
        // The 429 wait (expired at once, so recovery below can note).
        strategy
            .feedback(&p, false, false, Some(429), Some(Duration::ZERO))
            .await;
        assert_eq!(notes.load(std::sync::atomic::Ordering::SeqCst), 1);
        // The circuit-open wait after three real failures.
        for _ in 0..3 {
            strategy.feedback(&p, false, false, Some(500), None).await;
        }
        assert_eq!(notes.load(std::sync::atomic::Ordering::SeqCst), 2);
        // Recovery to well on the next success.
        strategy.feedback(&p, true, false, Some(200), None).await;
        assert_eq!(notes.load(std::sync::atomic::Ordering::SeqCst), 3);
        // The admit path: an expired hold clears and notes well.
        *p.rate_limited_until.write().await = Some(Instant::now() - Duration::from_secs(60));
        let candidates = vec![&p];
        assert!(strategy.select(&candidates).await.is_some());
        assert_eq!(notes.load(std::sync::atomic::Ordering::SeqCst), 4);
        assert!(
            held.lock().unwrap().is_empty(),
            "health.note() ran with a lock held: {:?}",
            held.lock().unwrap()
        );
    }

    #[tokio::test]
    async fn test_router_feedback_rate_limited() {
        let p = setup_provider("prov1");
        let strategy = AdaptivePriorityStrategy::default();

        strategy
            .feedback(&p, false, false, Some(429), Some(Duration::from_secs(10)))
            .await;

        assert!(p.rate_limited_until.read().await.is_some());
    }

    #[tokio::test]
    async fn test_router_half_open_single_probe() {
        let p = setup_provider("prov1");
        {
            let mut failures = p.consecutive_failures.write().await;
            *failures = 3;

            let mut circ = p.circuit.write().await;
            *circ = CircuitState::Open {
                until: Instant::now() - Duration::from_secs(10),
            };
        }

        let strategy = AdaptivePriorityStrategy::default();
        let candidates = vec![&p];

        let selected1 = strategy.select(&candidates).await.unwrap();
        assert_eq!(selected1.name, "prov1");
        assert!(selected1.is_probe);
        assert!(p.probe_in_flight.load(Ordering::SeqCst));

        let selected2 = strategy.select(&candidates).await;
        assert!(selected2.is_none());

        strategy.feedback(&p, true, true, Some(200), None).await;
        assert_eq!(*p.circuit.read().await, CircuitState::Closed);
        assert!(!p.probe_in_flight.load(Ordering::SeqCst));
    }

    #[test]
    fn test_latency_band_separates_by_twenty_percent() {
        assert_eq!(latency_band(Some(100.0)), latency_band(Some(110.0)));

        assert_ne!(latency_band(Some(100.0)), latency_band(Some(200.0)));

        assert!(latency_band(None) < latency_band(Some(1.0)));
    }

    #[test]
    fn test_order_by_latency_prefers_faster_band_and_keeps_ties_stable() {
        let candidates = vec![
            LatencyCandidate {
                provider: "slow".into(),
                model: "m".into(),
                cost_per_mtok: None,
                ewma_ttft_ms: Some(900.0),
            },
            LatencyCandidate {
                provider: "fast".into(),
                model: "m".into(),
                cost_per_mtok: None,
                ewma_ttft_ms: Some(120.0),
            },
            LatencyCandidate {
                provider: "peers".into(),
                model: "m".into(),
                cost_per_mtok: None,
                ewma_ttft_ms: Some(130.0),
            },
        ];

        let order = order_by_latency(&candidates, 1, 20);
        let names: Vec<&str> = order
            .iter()
            .map(|&i| candidates[i].provider.as_str())
            .collect();
        assert_eq!(names, vec!["fast", "peers", "slow"]);
    }

    #[test]
    fn test_order_by_latency_explores_on_schedule() {
        let candidates = vec![
            LatencyCandidate {
                provider: "slow".into(),
                model: "m".into(),
                cost_per_mtok: None,
                ewma_ttft_ms: Some(900.0),
            },
            LatencyCandidate {
                provider: "fast".into(),
                model: "m".into(),
                cost_per_mtok: None,
                ewma_ttft_ms: Some(120.0),
            },
        ];

        let steady = order_by_latency(&candidates, 1, 20);
        assert_eq!(candidates[steady[0]].provider, "fast");

        let exploring = order_by_latency(&candidates, 0, 20);
        assert_eq!(candidates[exploring[0]].provider, "slow");
        assert_ne!(steady, exploring, "exploration must rotate the order");
    }

    #[test]
    fn test_order_by_cost_prefers_cheap_then_fast() {
        let candidates = vec![
            LatencyCandidate {
                provider: "expensive-fast".into(),
                model: "m".into(),
                ewma_ttft_ms: Some(100.0),
                cost_per_mtok: Some(5.0),
            },
            LatencyCandidate {
                provider: "cheap-slow".into(),
                model: "m".into(),
                ewma_ttft_ms: Some(900.0),
                cost_per_mtok: Some(0.5),
            },
            LatencyCandidate {
                provider: "free".into(),
                model: "m".into(),
                ewma_ttft_ms: Some(300.0),
                cost_per_mtok: None,
            },
        ];

        let order = order_by_cost(&candidates, 1);
        let names: Vec<&str> = order
            .iter()
            .map(|&i| candidates[i].provider.as_str())
            .collect();

        assert_eq!(names, vec!["free", "cheap-slow", "expensive-fast"]);
    }

    #[test]
    fn test_rotate_within_band_spreads_equal_speed_providers() {
        let candidates = vec![
            LatencyCandidate {
                provider: "a".into(),
                model: "m".into(),
                ewma_ttft_ms: Some(100.0),
                cost_per_mtok: None,
            },
            LatencyCandidate {
                provider: "b".into(),
                model: "m".into(),
                ewma_ttft_ms: Some(105.0),
                cost_per_mtok: None,
            },
            LatencyCandidate {
                provider: "c".into(),
                model: "m".into(),
                ewma_ttft_ms: Some(5000.0),
                cost_per_mtok: None,
            },
        ];
        let bands: Vec<u32> = candidates
            .iter()
            .map(|c| latency_band(c.ewma_ttft_ms))
            .collect();
        assert_eq!(bands[0], bands[1], "a and b share a band");
        assert_ne!(bands[2], bands[0], "c is in a slower band");

        let base = order_by_latency(&candidates, 1, 20);
        assert_eq!(candidates[base[0]].provider, "a");

        let r0 = rotate_within_band(base.clone(), &bands, 0);
        let r1 = rotate_within_band(base.clone(), &bands, 1);
        assert_eq!(candidates[*r0.last().unwrap()].provider, "c");
        assert_eq!(candidates[*r1.last().unwrap()].provider, "c");
        assert_ne!(r0, r1, "equal-band providers should rotate between calls");
    }

    #[tokio::test]
    async fn test_router_decay() {
        let p = setup_provider("prov1");
        {
            let mut failures = p.consecutive_failures.write().await;
            *failures = 4;
            let mut last_attempt = p.last_attempt_time.write().await;

            *last_attempt = Some(Instant::now() - Duration::from_secs(660));
        }

        let strategy = AdaptivePriorityStrategy::default();
        let candidates = vec![&p];

        let _ = strategy.select(&candidates).await;

        assert_eq!(*p.consecutive_failures.read().await, 2);
    }

    #[test]
    fn test_weighted_lottery_zero_weights_keep_order() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        assert_eq!(weighted_lottery(&[0, 0, 0], &mut rng), vec![0, 1, 2]);
        assert_eq!(weighted_lottery(&[], &mut rng), Vec::<usize>::new());
    }

    #[test]
    fn test_weighted_lottery_zero_weight_sorts_last() {
        for seed in 0..100u64 {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let order = weighted_lottery(&[3, 0, 1], &mut rng);
            assert_eq!(order.len(), 3);
            assert_ne!(order[0], 1, "zero weight drawn first: {:?}", order);
            assert!(
                order.iter().position(|&i| i == 1).unwrap() == 2,
                "zero weight not last: {:?}",
                order
            );
        }
    }

    #[test]
    fn test_weighted_lottery_distribution_tracks_weights() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(42);
        let mut firsts = [0usize; 2];
        for _ in 0..2000 {
            let order = weighted_lottery(&[3, 1], &mut rng);
            firsts[order[0]] += 1;
        }
        let ratio = firsts[0] as f64 / 2000.0;
        assert!(
            (0.70..=0.80).contains(&ratio),
            "expected ~0.75, got {}",
            ratio
        );
    }

    #[tokio::test]
    async fn test_circuit_threshold_is_configurable() {
        let twitchy = setup_provider("twitchy");
        let strategy = AdaptivePriorityStrategy {
            circuit: CircuitConfig {
                failure_threshold: 1,
                ..CircuitConfig::default()
            },
        };
        strategy
            .feedback(&twitchy, false, false, Some(500), None)
            .await;
        assert!(
            matches!(*twitchy.circuit.read().await, CircuitState::Open { .. }),
            "threshold=1 must open on the first failure"
        );

        let patient = setup_provider("patient");
        let default_strategy = AdaptivePriorityStrategy::default();
        default_strategy
            .feedback(&patient, false, false, Some(500), None)
            .await;
        assert_eq!(*patient.circuit.read().await, CircuitState::Closed);
    }

    #[tokio::test]
    async fn test_circuit_cooldown_and_rate_limit_fallback_are_configurable() {
        let p = setup_provider("prov1");
        {
            let mut failures = p.consecutive_failures.write().await;
            *failures = 3;
        }
        let strategy = AdaptivePriorityStrategy {
            circuit: CircuitConfig {
                base_cooldown_secs: 10,
                rate_limit_fallback_secs: 5,
                ..CircuitConfig::default()
            },
        };
        strategy.feedback(&p, false, false, Some(500), None).await;
        let state = *p.circuit.read().await;
        match state {
            CircuitState::Open { until } => {
                let cooldown = until.saturating_duration_since(Instant::now());
                assert!(
                    cooldown >= Duration::from_secs(9),
                    "cooldown should start from the 10s base, got {:?}",
                    cooldown
                );
            }
            state => panic!("Expected Open circuit state, got {:?}", state),
        }

        let q = setup_provider("prov2");
        strategy.feedback(&q, false, false, Some(429), None).await;
        let rl = *q.rate_limited_until.read().await;
        match rl {
            Some(until) => {
                let backoff = until.saturating_duration_since(Instant::now());
                assert!(
                    backoff >= Duration::from_secs(4),
                    "no-Retry-After 429 should use the 5s fallback, got {:?}",
                    backoff
                );
            }
            None => panic!("expected a rate-limit window"),
        }
    }

    #[tokio::test]
    async fn test_per_provider_threshold_and_cooldown_override_server_values() {
        let mut p = setup_provider("flaky");
        p.tuning.circuit_failure_threshold = Some(1);
        p.tuning.circuit_base_cooldown_secs = Some(7);

        let strategy = AdaptivePriorityStrategy::default();
        strategy.feedback(&p, false, false, Some(500), None).await;
        let state = *p.circuit.read().await;
        match state {
            CircuitState::Open { until } => {
                let left = until.saturating_duration_since(Instant::now());
                assert!(left <= Duration::from_secs(7), "cooldown {:?}", left);
            }
            other => panic!("expected Open after one failure, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_timeout_feedback_respects_per_provider_threshold() {
        let mut p = setup_provider("slow");
        p.tuning.circuit_failure_threshold = Some(5);
        let strategy = AdaptivePriorityStrategy::default();
        strategy.feedback_timeout(&p, false).await;

        assert!(matches!(*p.circuit.read().await, CircuitState::Open { .. }));
    }
}
