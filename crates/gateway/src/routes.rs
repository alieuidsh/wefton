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

/// Sentinel for a gateway usage count that was not reported. Real token
/// counts never reach `u64::MAX` (the accounting cap is 2^53-1), so this
/// value unambiguously means "not reported", never a zero count.
pub(crate) const USAGE_MISSING: u64 = u64::MAX;

/// Upper bound on gateway usage payload bytes inspected for one turn.
pub const MAX_GATEWAY_USAGE_BYTES: usize = 64 * 1024;

/// Per-response token counters from one gateway response, if the upstream
/// reported any. `None` from [`parse_gateway_usage_for_turn`] means the
/// response carried no usage (unknown), never a zero. Counters are that
/// response's own values, never a running total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayTurnUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

/// Parse one gateway response's usage for exact per-turn attribution.
/// Returns `None` when the response carries no usage. Bounded: payloads
/// past [`MAX_GATEWAY_USAGE_BYTES`] count as not reported. The money
/// books do not use this bound: they settle from the full parse.
pub fn parse_gateway_usage_for_turn(v: &Value, api: ApiFormat) -> Option<GatewayTurnUsage> {
    let len = serde_json::to_vec(v)
        .map(|body| body.len())
        .unwrap_or(usize::MAX);
    if len > MAX_GATEWAY_USAGE_BYTES {
        return None;
    }
    let parsed = parse_usage(v, api);
    let known = |count: u64| (count != USAGE_MISSING).then_some(count);
    let usage = GatewayTurnUsage {
        input: known(parsed.input),
        output: known(parsed.output),
        cache_read: known(parsed.cached),
        cache_write: known(parsed.cache_creation),
    };
    (usage.input.is_some()
        || usage.output.is_some()
        || usage.cache_read.is_some()
        || usage.cache_write.is_some())
    .then_some(usage)
}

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

/// One masking for everything a provider sends to the agent: streams,
/// translated streams, whole bodies, error texts. Masked are only the
/// secrets the gateway itself holds — the exact bytes of every
/// provider's key, as it is, as it reads inside a JSON string and in
/// base64 — searched on BYTES, never looked at as UTF-8, never
/// by pattern: the agent's own work passes through byte for byte.
/// `feed` holds back the last (longest key - 1) bytes between pieces so
/// a key split across pieces is still masked; `finish` flushes the
/// held tail masked.
pub(crate) struct Masking {
    /// Held keys, longest first; empty keys are never held.
    keys: Vec<Vec<u8>>,
    /// First bytes of held keys, to skip plain bytes fast.
    starts: [bool; 256],
    /// Bytes held back between pieces: longest key length minus one.
    tail: usize,
    held: Vec<u8>,
}

/// The ways a provider can say a key back: as it is, escaped inside a JSON
/// string, in base64 of either alphabet, and escaped for a URL. They are
/// masked here, before an answer is cut into chunks: afterwards a chunk header
/// can stand in the middle of one.
pub fn key_forms(key: &str) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use base64::Engine as _;
    let quoted = serde_json::Value::from(key).to_string();
    let mut forms = vec![
        key.to_owned(),
        quoted[1..quoted.len() - 1].to_owned(),
        STANDARD.encode(key),
        URL_SAFE_NO_PAD.encode(key),
    ];
    if let Ok(mut url) = reqwest::Url::parse("https://localhost/") {
        url.query_pairs_mut().append_key_only(key);
        forms.extend(url.query().map(str::to_owned));
    }
    let mut seen = std::collections::HashSet::new();
    forms.retain(|form| seen.insert(form.clone()));
    forms
}

impl Masking {
    pub(crate) fn new(providers: &[crate::state::ProviderState]) -> Self {
        let mut keys: Vec<Vec<u8>> = providers
            .iter()
            .map(|p| p.api_key.as_str())
            .filter(|key| !key.is_empty())
            .flat_map(key_forms)
            .map(String::into_bytes)
            .collect();
        keys.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        keys.dedup();
        let mut starts = [false; 256];
        for key in &keys {
            starts[key[0] as usize] = true;
        }
        let tail = keys.first().map_or(0, |key| key.len() - 1);
        Self {
            keys,
            starts,
            tail,
            held: Vec::new(),
        }
    }

    /// Mask one piece of a stream, holding the tail back for the next.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(bytes);
        let emit = self.held.len().saturating_sub(self.tail);
        let mut out = Vec::with_capacity(emit);
        let consumed = self.mask_into(emit, &mut out);
        self.held.drain(..consumed);
        out
    }

    /// Flush the held tail, masked.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.held.len());
        let emit = self.held.len();
        let consumed = self.mask_into(emit, &mut out);
        self.held.drain(..consumed);
        debug_assert!(self.held.is_empty(), "finish must flush the tail");
        out
    }

    /// Mask a piece of a key that the text ends or begins with.
    fn mask_ends(&self, mut text: String) -> String {
        let pieces = |key: &Vec<u8>| KEY_PIECE..key.len();
        let end = self.keys.iter().filter_map(|key| {
            pieces(key)
                .rev()
                .find(|len| text.as_bytes().ends_with(&key[..*len]))
        });
        if let Some(len) = end.max() {
            text.truncate(text.len() - len);
            text.push_str("***");
        }
        let start = self.keys.iter().filter_map(|key| {
            pieces(key)
                .rev()
                .find(|len| text.as_bytes().starts_with(&key[key.len() - *len..]))
        });
        if let Some(len) = start.max() {
            text.replace_range(..len, "***");
        }
        text
    }

    /// Mask one whole body.
    pub(crate) fn mask_bytes(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = self.feed(bytes);
        out.extend_from_slice(&self.finish());
        out
    }

    /// Mask the held piece into `out`, one left-to-right pass over the
    /// first `emit` bytes: at each byte the longest held key wins, and
    /// anything else passes through unchanged. An occurrence is matched
    /// against the whole held piece (it is always complete there: the
    /// tail holds longest - 1 bytes), but one crossing into the held
    /// tail is not started: emitting stops and the tail keeps it whole
    /// for the next piece. Returns the bytes consumed.
    fn mask_into(&self, emit: usize, out: &mut Vec<u8>) -> usize {
        let held = &self.held;
        let mut i = 0;
        while i < emit {
            if !self.starts[held[i] as usize] {
                out.push(held[i]);
                i += 1;
                continue;
            }
            let hit = self.keys.iter().find_map(|key| {
                (held.len() - i >= key.len() && &held[i..i + key.len()] == key.as_slice())
                    .then_some(key.len())
            });
            match hit {
                Some(len) if i + len <= emit => {
                    out.extend_from_slice(b"***");
                    i += len;
                }
                Some(_) => break,
                None => {
                    out.push(held[i]);
                    i += 1;
                }
            }
        }
        i
    }
}

/// Mask one error text with the same one-pass longest-first masking
/// the streams use: only the exact bytes of held keys change. The
/// output stays valid UTF-8: a held key is valid UTF-8, so a match
/// starts at a character boundary (its first byte is never a
/// continuation byte) and consumes whole characters.
///
/// A text can begin or end inside a key: the provider split it over two fields,
/// or the reading stopped there. Such a piece of a key is masked too.
fn scrub(text: &str, providers: &[crate::state::ProviderState]) -> String {
    let mut masking = Masking::new(providers);
    let text = String::from_utf8(masking.mask_bytes(text.as_bytes()))
        .expect("key masking preserves UTF-8");
    masking.mask_ends(text)
}

/// Shortest piece of a key that is masked at the end or the beginning of a text.
const KEY_PIECE: usize = 8;

/// Most that is read of a provider's error.
const MAX_ERROR_BODY: usize = 1024 * 1024;

fn scrub_bytes(bytes: &Bytes, providers: &[crate::state::ProviderState]) -> Bytes {
    Bytes::from(Masking::new(providers).mask_bytes(bytes))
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

/// The outcomes of one request. What an entry failed with is remembered for
/// the turn: a later request finds the entry only cooling, and says why.
struct Outcomes {
    list: Vec<CandidateOutcome>,
    budget: Option<Arc<TurnBudget>>,
}

impl Outcomes {
    fn push(&mut self, mut outcome: CandidateOutcome) {
        if let Some(budget) = &self.budget {
            match &mut outcome {
                CandidateOutcome::Failed {
                    provider,
                    model,
                    status,
                    text,
                    text_zh,
                    ..
                } => budget.entry_failed(
                    provider,
                    model,
                    failed_words(*status, text),
                    failed_words_zh(*status, text_zh),
                ),
                CandidateOutcome::Spent {
                    provider,
                    model,
                    status,
                    text,
                    text_zh,
                    ..
                } => budget.entry_failed(
                    provider,
                    model,
                    spent_words(provider, *status, text),
                    spent_words_zh(provider, *status, text_zh),
                ),
                CandidateOutcome::Cooling {
                    provider,
                    model,
                    busy: false,
                    after,
                    after_zh,
                    ..
                } => {
                    *after = budget.last_failure(provider, model);
                    *after_zh = budget.last_failure_zh(provider, model);
                }
                _ => {}
            }
        }
        self.list.push(outcome);
    }
}

fn failed_words(status: u16, text: &str) -> String {
    if text.is_empty() {
        format!("failed with status {status} and no error text")
    } else {
        format!("failed with status {status}: {text}")
    }
}

/// A spent account, in its own sentence and with its next step: add credit
/// to the account, or store a new key for the entry, then ask again.
fn spent_words(provider: &str, status: u16, text: &str) -> String {
    let said = if text.is_empty() {
        "its account is spent".to_owned()
    } else {
        text.to_owned()
    };
    let set = wefton_foundation::next_command::PrintedCommand::wefton(&["api-route", "set"])
        .flag("provider", provider)
        .flag_raw("actor", "human:<name>");
    format!(
        "account spent (status {status}: {said}); add credit to the account or store a new key \
         with `{set}`, then ask again"
    )
}

/// The leader's own line for one candidate of the wait's `others`: the same
/// shape as the English one, with the fault's Traditional Chinese sentence.
fn failed_words_zh(status: u16, text_zh: &str) -> String {
    if text_zh.is_empty() {
        format!("失敗，狀態 {status}")
    } else {
        format!("失敗，狀態 {status}：{text_zh}")
    }
}

fn spent_words_zh(provider: &str, status: u16, text_zh: &str) -> String {
    let said = if text_zh.is_empty() {
        "其帳戶餘額已用盡".to_owned()
    } else {
        text_zh.to_owned()
    };
    let set = wefton_foundation::next_command::PrintedCommand::wefton(&["api-route", "set"])
        .flag("provider", provider)
        .flag_raw("actor", "human:<name>");
    format!("帳戶餘額用盡（狀態 {status}：{said}）；或執行 `{set}` 設定新金鑰")
}

/// What the entries that do not only wait failed with is capped: a route with
/// many entries must not grow the turn reason without end.
const OTHERS_CAP_CHARS: usize = 2000;

fn cap_others(text: String) -> String {
    if text.chars().count() <= OTHERS_CAP_CHARS {
        return text;
    }
    let mut capped: String = text.chars().take(OTHERS_CAP_CHARS).collect();
    capped.push('…');
    capped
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

/// The answer at the end of the entry loop, made by [`answer_loop`].
/// `refused` is `Some` exactly when the answer is the 403 limit
/// refusal, and only then does the handler mark the budget refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoopAnswer {
    pub refused: Option<AdmitFail>,
    pub message_en: String,
    pub message_zh: String,
    pub retry_after_secs: Option<u64>,
    /// At least one candidate only waits for its rate limit: the route serves
    /// again later. Holds what every other candidate failed with, in English
    /// and in Traditional Chinese, each capped.
    pub busy: Option<(String, String)>,
}

/// Whole seconds, rounded up: a retry at that time is never too early.
fn seconds_until(until: Instant, now: Instant) -> u64 {
    let rest = until.saturating_duration_since(now);
    rest.as_secs() + u64::from(rest.subsec_nanos() > 0)
}

/// The one decision at the end of the entry loop: the outcomes list
/// in, the answer out. Pure: no locks, no I/O. Every entry out by a
/// limit is the one 403 refusal; one that only waits for a rate limit makes it
/// a 429; anything else is a 502. Both name each candidate and why; an empty list (no candidate was ever touched) is
/// its own 502. A pinned stateful follow-up keeps its specific lead
/// sentence and still names every candidate after it.
pub(crate) fn answer_loop(
    outcomes: &[CandidateOutcome],
    failure_noun: &str,
    route: &str,
    now: Instant,
    pinned: Option<(&str, &str)>,
) -> LoopAnswer {
    if outcomes.is_empty() {
        return LoopAnswer {
            refused: None,
            message_en: format!("No upstream {failure_noun} provider was tried for this request"),
            message_zh: "此要求未能嘗試任何上游提供者".to_string(),
            retry_after_secs: None,
            busy: None,
        };
    }
    if outcomes
        .iter()
        .all(|o| matches!(o, CandidateOutcome::LimitReached { .. }))
    {
        // A day that is spent is named before the turn's own limit: the
        // task then waits for the day as well.
        let fails = outcomes.iter().filter_map(|outcome| match outcome {
            CandidateOutcome::LimitReached { fail, .. } => Some(fail),
            _ => None,
        });
        let Some(fail) = fails.min_by_key(|fail| matches!(fail, AdmitFail::Turn { .. })) else {
            unreachable!("all outcomes are LimitReached and the list is not empty")
        };
        let (limit_en, limit_zh) = limit_refusal_text(fail, route);
        return LoopAnswer {
            refused: Some(fail.clone()),
            message_en: format!("{limit_en} / {limit_zh}"),
            message_zh: limit_zh,
            retry_after_secs: None,
            busy: None,
        };
    }
    let mut parts = Vec::with_capacity(outcomes.len());
    let mut limits_zh = Vec::new();
    let mut others = Vec::new();
    let mut others_zh = Vec::new();
    let mut busy = false;
    let mut earliest: Option<u64> = None;
    let mut wait = |until: &Instant| {
        let rest = seconds_until(*until, now);
        earliest = Some(earliest.map_or(rest, |best: u64| best.min(rest)));
        rest
    };
    for outcome in outcomes {
        let waits = matches!(
            outcome,
            CandidateOutcome::Busy { .. } | CandidateOutcome::Cooling { busy: true, .. }
        );
        let mut part_zh = String::new();
        match outcome {
            CandidateOutcome::LimitReached {
                provider,
                model,
                fail,
            } => {
                let (limit_en, limit_zh) = limit_refusal_text(fail, route);
                limits_zh.push(limit_zh.clone());
                parts.push(format!("{provider}/{model} out by limit: {limit_en}"));
                part_zh = format!("{provider}/{model} 受限未能送出：{limit_zh}");
            }
            CandidateOutcome::Failed {
                provider,
                model,
                status,
                text,
                text_zh,
            } => {
                parts.push(format!(
                    "{provider}/{model} {}",
                    failed_words(*status, text)
                ));
                part_zh = format!("{provider}/{model} {}", failed_words_zh(*status, text_zh));
            }
            CandidateOutcome::Busy {
                provider,
                model,
                status,
                text,
                until,
                ..
            } => {
                let rest = wait(until);
                let said = if text.is_empty() { "busy" } else { text };
                parts.push(format!(
                    "{provider}/{model} is busy (status {status}: {said}), retry in {rest}s"
                ));
            }
            CandidateOutcome::Spent {
                provider,
                model,
                status,
                text,
                text_zh,
            } => {
                parts.push(format!(
                    "{provider}/{model} {}",
                    spent_words(provider, *status, text)
                ));
                part_zh = format!(
                    "{provider}/{model} {}",
                    spent_words_zh(provider, *status, text_zh)
                );
            }
            CandidateOutcome::Cooling {
                provider,
                model,
                until,
                after,
                after_zh,
                ..
            } => {
                let rest = wait(until);
                let why = if after.is_empty() {
                    String::new()
                } else {
                    format!(" ({after})")
                };
                parts.push(format!("{provider}/{model} cooling{why}, retry in {rest}s"));
                let why_zh = if after_zh.is_empty() {
                    String::new()
                } else {
                    format!("（{after_zh}）")
                };
                part_zh = format!("{provider}/{model} 冷卻中{why_zh}，{rest} 秒後重試");
            }
            CandidateOutcome::NotUsable {
                provider,
                model,
                reason,
            } => {
                parts.push(format!("{provider}/{model} not usable: {reason}"));
                part_zh = format!("{provider}/{model} 無法使用：{reason}");
            }
        }
        busy |= waits;
        // A spent account is never a wait, so it always joins the others:
        // the leader hears what needs a person.
        if !waits {
            others.extend(parts.last().cloned());
            others_zh.push(part_zh);
        }
    }
    let mut message_en = format!(
        "All upstream {failure_noun} providers failed or are rate-limited: {}",
        parts.join("; ")
    );
    let mut message_zh = ALL_UPSTREAMS_FAILED_ZH_TW.to_string();
    for limit_zh in &limits_zh {
        message_zh = format!("{message_zh}；{limit_zh}");
    }
    if let Some((id, provider)) = pinned {
        let (status, text) = outcomes
            .iter()
            .rev()
            .find_map(|o| match o {
                CandidateOutcome::Failed { status, text, .. }
                | CandidateOutcome::Spent { status, text, .. } => Some((*status, text.as_str())),
                _ => None,
            })
            .unwrap_or((0, ""));
        message_en = format!(
            "Provider '{provider}' holds the state for '{id}' and failed or is unavailable; \
             stateful follow-ups cannot fail over. Last error ({status}): {text}. \
             Candidates: {}",
            parts.join("; ")
        );
    }
    LoopAnswer {
        refused: None,
        message_en,
        message_zh,
        retry_after_secs: earliest,
        busy: busy.then(|| {
            (
                cap_others(others.join("; ")),
                cap_others(others_zh.join("; ")),
            )
        }),
    }
}

/// Why one untouched candidate was skipped when selection found
/// nothing: the cooldown with its time, or a reason. Reads the same
/// state the selection read (manual flag, rate-limit holds, circuits,
/// probe claims).
async fn skipped_outcome(provider: &ProviderState, model: &str) -> CandidateOutcome {
    if provider
        .manual_disabled
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return CandidateOutcome::NotUsable {
            provider: provider.name.clone(),
            model: model.to_string(),
            reason: "disabled by operator".to_string(),
        };
    }
    let now = Instant::now();
    let mut busy = false;
    let mut until: Option<Instant> = None;
    let mut later = |at: Instant| {
        until = Some(until.map_or(at, |known: Instant| known.max(at)));
    };
    if let Some(at) = *provider.rate_limited_until.read().await {
        if at > now {
            busy = true;
            later(at);
        }
    }
    let health = provider.model_health.get(model);
    if let Some(at) = *health.rate_limited_until.read().await {
        if at > now {
            busy = true;
            later(at);
        }
    }
    if let CircuitState::Open { until: at } = *provider.circuit.read().await {
        if at > now {
            later(at);
        }
    }
    if let CircuitState::Open { until: at } = *health.circuit.read().await {
        if at > now {
            later(at);
        }
    }
    if let Some(until) = until {
        return CandidateOutcome::Cooling {
            provider: provider.name.clone(),
            model: model.to_string(),
            until,
            busy,
            after: String::new(),
            after_zh: String::new(),
        };
    }
    let probe_held = provider
        .probe_in_flight
        .load(std::sync::atomic::Ordering::SeqCst)
        || health
            .probe_in_flight
            .load(std::sync::atomic::Ordering::SeqCst);
    CandidateOutcome::NotUsable {
        provider: provider.name.clone(),
        model: model.to_string(),
        reason: if probe_held {
            "a half-open probe is already in flight".to_string()
        } else {
            "skipped by selection".to_string()
        },
    }
}

/// Account for the bounded response to a direct diagnostic request using
/// the same cache and cost rules as a relayed request.
pub fn diagnostic_usage(v: &Value, api: ApiFormat) -> Option<crate::budget::ReportedUsage> {
    recorded_usage(&parse_usage(v, api))
}

/// The provider's numbers from one parsed body, when it named any:
/// `None` means no usage was seen, never a zero.
fn recorded_usage(parsed: &Usage) -> Option<crate::budget::ReportedUsage> {
    let known = |count: u64| (count != USAGE_MISSING).then_some(count);
    let cache_read = known(parsed.cached);
    let usage = crate::budget::ReportedUsage {
        // Cached input is its own heading; some formats fold it into the
        // input, where it comes out again.
        input: known(parsed.input).map(|input| match cache_read {
            Some(cached) if parsed.cached_in_input => input.saturating_sub(cached),
            _ => input,
        }),
        output: known(parsed.output),
        cache_read,
        cache_write: known(parsed.cache_creation),
        cost: known(parsed.cost),
    };
    usage.any().then_some(usage)
}

/// One refusal because of a limit, in both languages: which limit, its
/// number, and the command that raises it.
fn limit_refusal_text(fail: &AdmitFail, route: &str) -> (String, String) {
    match fail {
        AdmitFail::Turn { limit } => {
            let raise = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "api-route",
                "route-limits",
            ])
            .flag("route", route)
            .flag_raw("turn-tokens", "<n>")
            .flag_raw("actor", "human:<name>");
            (
                format!(
                    "limit reached: the turn's token limit ({limit}) is spent; raise it with `{raise}`"
                ),
                format!("已達上限：本回合的用量上限（{limit}）已用完；請執行 `{raise}` 提高上限"),
            )
        }
        AdmitFail::RouteDay { limit } => {
            let raise = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "api-route",
                "route-limits",
            ])
            .flag("route", route)
            .flag_raw("day-tokens", "<n>")
            .flag_raw("actor", "human:<name>");
            (
                format!(
                    "limit reached: the day limit of route {route} ({limit}) is spent; raise it with `{raise}`"
                ),
                format!("已達上限：路由 {route} 的今日用量上限（{limit}）已用完；請執行 `{raise}` 提高上限"),
            )
        }
        AdmitFail::ProviderDay { provider, limit } => {
            let raise = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "api-route",
                "route-limits",
            ])
            .flag("route", provider)
            .flag_raw("day-tokens", "<n>")
            .flag_raw("actor", "human:<name>");
            (
                format!(
                    "limit reached: the day limit of provider {provider} ({limit}) is spent; raise it with `{raise}`"
                ),
                format!("已達上限：供應商 {provider} 的今日用量上限（{limit}）已用完；請執行 `{raise}` 提高上限"),
            )
        }
    }
}

const LATENCY_EXPLORE_EVERY: u64 = 20;

#[derive(Serialize)]
struct ModelObject {
    id: String,
    object: &'static str,
    created: u64,
    owned_by: &'static str,

    #[serde(rename = "type")]
    kind: &'static str,
    display_name: String,
    created_at: &'static str,
}

#[derive(Serialize)]
struct ModelsResponse {
    object: &'static str,
    data: Vec<ModelObject>,

    has_more: bool,
    first_id: Option<String>,
    last_id: Option<String>,
}

const MODEL_CREATED_AT: &str = "2024-05-30T12:00:00Z";

pub async fn list_models(State(app_state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut data = Vec::new();
    let now = Instant::now();

    for (vm_name, targets) in &app_state.virtual_models {
        let mut is_healthy = false;

        for target in targets {
            if let Some(provider) = app_state
                .providers
                .iter()
                .find(|p| p.name == target.provider)
            {
                let circuit = *provider.circuit.read().await;
                let is_tripped = match circuit {
                    CircuitState::Closed | CircuitState::HalfOpen => false,
                    CircuitState::Open { until } => now < until,
                };

                let rl = *provider.rate_limited_until.read().await;
                let is_rate_limited = match rl {
                    Some(until) => now < until,
                    None => false,
                };

                if !is_tripped && !is_rate_limited {
                    is_healthy = true;
                    break;
                }
            }
        }

        if is_healthy {
            data.push(ModelObject {
                id: vm_name.clone(),
                object: "model",
                created: 1717070400,
                owned_by: "wefton-virtual",
                kind: "model",
                display_name: vm_name.clone(),
                created_at: MODEL_CREATED_AT,
            });
        }
    }

    let mut aliases: Vec<(&String, &String)> = app_state.aliases.iter().collect();
    aliases.sort();
    for (alias, vm) in aliases {
        if data.iter().any(|m| m.id == *vm) {
            data.push(ModelObject {
                id: alias.clone(),
                object: "model",
                created: 1717070400,
                owned_by: "wefton-alias",
                kind: "model",
                display_name: alias.clone(),
                created_at: MODEL_CREATED_AT,
            });
        }
    }

    Json(ModelsResponse {
        object: "list",
        has_more: false,
        first_id: data.first().map(|m| m.id.clone()),
        last_id: data.last().map(|m| m.id.clone()),
        data,
    })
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

fn ordered_candidates<'a>(
    app_state: &AppState,
    route_name: &str,
    session_key: Option<&str>,
    candidates: &[RouteCandidate<'a>],
) -> Vec<RouteCandidate<'a>> {
    let mut ordered: Vec<RouteCandidate<'a>> = candidates.to_vec();
    if ordered.len() >= 2 {
        let mut pinned_hit = false;
        if let Some(key) = session_key {
            if let Some(pinned) = app_state.session_affinity.pinned_provider(key) {
                if let Some(pos) = ordered.iter().position(|c| {
                    c.provider.name == pinned
                        && !c
                            .provider
                            .manual_disabled
                            .load(std::sync::atomic::Ordering::Relaxed)
                }) {
                    let chosen = ordered.remove(pos);
                    ordered.insert(0, chosen);
                    pinned_hit = true;
                }
            }
        }

        if !pinned_hit {
            let policy = app_state.policies.get(route_name).copied();
            if matches!(policy, None | Some(RoutingPolicy::Priority)) {
                apply_weighted_sharing(&mut ordered);
            } else {
                let call_index = app_state
                    .routing_calls
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

                let described: Vec<LatencyCandidate> = ordered
                    .iter()
                    .map(|c| LatencyCandidate {
                        provider: c.provider.name.clone(),
                        model: c.model.clone(),
                        ewma_ttft_ms: c
                            .provider
                            .model_stats
                            .ewma_ttft_ms(&c.provider.name, &c.model),
                        cost_per_mtok: c.provider.cost_per_mtok,
                    })
                    .collect();

                let order = match policy {
                    Some(RoutingPolicy::Cheapest) => order_by_cost(&described, call_index),
                    _ => {
                        let bands: Vec<u32> = described
                            .iter()
                            .map(|c| latency_band(c.ewma_ttft_ms))
                            .collect();
                        let base = order_by_latency(&described, call_index, LATENCY_EXPLORE_EVERY);

                        rotate_within_band(base, &bands, call_index / LATENCY_EXPLORE_EVERY)
                    }
                };
                ordered = order.into_iter().map(|i| ordered[i].clone()).collect();
            }
        }
    }

    // The same source (provider) as the head
    // candidate is tried before any other source; other sources are only
    // reached when the launch config allows cross-source failover.
    order_same_source_first(&mut ordered);
    if !app_state.server.cross_source_failover {
        if let Some(first) = ordered.first().map(|c| c.provider.name.clone()) {
            ordered.retain(|c| c.provider.name == first);
        }
    }
    ordered
}

/// Stable same-source-first grouping: every candidate of the head
/// candidate's source moves up behind it in order; the rest follow in
/// order. A single candidate or an empty list is unchanged.
fn order_same_source_first(ordered: &mut Vec<RouteCandidate<'_>>) {
    if ordered.len() < 2 {
        return;
    }
    let first = ordered[0].provider.name.clone();
    let mut same = Vec::with_capacity(ordered.len());
    let mut rest = Vec::new();
    for candidate in ordered.drain(..) {
        if candidate.provider.name == first {
            same.push(candidate);
        } else {
            rest.push(candidate);
        }
    }
    ordered.extend(same);
    ordered.extend(rest);
}

fn apply_weighted_sharing(ordered: &mut [RouteCandidate<'_>]) {
    if !ordered.iter().any(|c| c.weight.is_some()) {
        return;
    }
    let mut rng = rand::rng();
    let mut result: Vec<usize> = Vec::with_capacity(ordered.len());

    let mut start = 0;
    while start < ordered.len() {
        let tier_priority = ordered[start].priority;
        let mut end = start + 1;
        while end < ordered.len() && ordered[end].priority == tier_priority {
            end += 1;
        }
        if ordered[start..end].iter().any(|c| c.weight.is_some()) {
            let weights: Vec<u64> = ordered[start..end]
                .iter()
                .map(|c| c.weight.unwrap_or(0) as u64)
                .collect();
            result.extend(
                weighted_lottery(&weights, &mut rng)
                    .into_iter()
                    .map(|i| start + i),
            );
        } else {
            result.extend(start..end);
        }
        start = end;
    }

    let source: Vec<RouteCandidate<'_>> = ordered.to_vec();
    for (dest, src) in result.into_iter().enumerate() {
        ordered[dest] = source[src].clone();
    }
}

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

#[allow(clippy::too_many_arguments)]
async fn proxy_inner(
    spec: &EndpointSpec,
    app_state: Arc<AppState>,
    request_id: String,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let turn_tag = read_turn_tag(&headers);
    let mut payload: Value = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                spec.api,
                &format!("Invalid JSON payload: {}", e),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            )
        }
    };

    // The request that goes out is built new from typed fields: for the
    // three counted formats, anything not on the format's allowed list
    // is refused by name here, in the handler, before any reservation.
    let typed = match crate::budget::RequestKind::of_path(spec.path) {
        Some(kind) => match crate::budget::TypedRequest::parse(kind, &payload) {
            Ok(typed) => Some(typed),
            Err(message) => {
                return error_response(
                    spec.api,
                    &message,
                    "invalid_request_error",
                    StatusCode::BAD_REQUEST,
                )
            }
        },
        None => None,
    };
    let budget = app_state.request_log.budget.get().cloned();
    // Provider-held context is safe only when the selected attempt has no limit.
    let hidden_context = typed.as_ref().is_some_and(|request| {
        request.kind == crate::budget::RequestKind::Responses
            && ["previous_response_id", "conversation"].iter().any(|name| {
                request
                    .fields
                    .get(*name)
                    .is_some_and(|value| !value.is_null())
            })
    });
    let input_est = body.len() as u64 / 3;

    if spec.model != ModelField::Required && !payload.is_object() {
        return error_response(
            spec.api,
            "Request body must be a JSON object",
            "invalid_request_error",
            StatusCode::BAD_REQUEST,
        );
    }
    let body_model = payload
        .get("model")
        .and_then(|m| m.as_str())
        .map(String::from);
    let header_model = || {
        headers
            .get(MODEL_HEADER)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let requested_model = match spec.model {
        ModelField::Required => match body_model {
            Some(m) => m,
            None => {
                return error_response(
                    spec.api,
                    "Missing required 'model' field",
                    "invalid_request_error",
                    StatusCode::BAD_REQUEST,
                )
            }
        },
        ModelField::Optional => body_model.or_else(header_model).unwrap_or_default(),
        ModelField::Absent => header_model().unwrap_or_default(),
    };

    let route_name = match app_state.resolve_route(&requested_model) {
        Some(route) => route.to_string(),
        None if requested_model.is_empty() => {
            return error_response(
                spec.api,
                &format!(
                    "No model for this request: name a virtual model in the {} header, \
                     or configure server.default_model",
                    MODEL_HEADER
                ),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            )
        }
        None => {
            return error_response(
                spec.api,
                &format!("Invalid or unmapped virtual model: {}", requested_model),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            )
        }
    };

    // Translated endpoints (chat, messages) serve from any-format
    // upstream; every other endpoint keeps its historical same-format
    // filter. Excluded sources are removed inside selection either way.
    let candidates = if spec.translate {
        app_state.resolve_candidates(&route_name)
    } else {
        app_state.resolve_candidates_for(&route_name, Some(spec.api))
    };
    if candidates.is_empty() {
        return empty_candidates_response(&app_state, spec, &route_name, &requested_model);
    }

    let is_streaming = payload
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);
    // Read from the client-shaped body: translation drops stream_options
    // (Anthropic streams always carry usage), but the Anthropic->OpenAI
    // stream translator needs the flag to know whether to emit a usage
    // chunk at all.
    let include_usage = payload
        .get("stream_options")
        .and_then(|o| o.get("include_usage"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let strategy = AdaptivePriorityStrategy {
        circuit: app_state.circuit,
    };
    let mut attempts = 0;
    let mut hidden_refused = false;
    let start_time = Instant::now();

    let mut candidates = ordered_candidates(
        &app_state,
        &route_name,
        session_key(&app_state, &headers, &payload).as_deref(),
        &candidates,
    );

    // One monotonic deadline spans selection and every attempt: slow
    // candidates share the budget instead of each spending a fresh
    // timeout (no multiples of the configured budget). Discovery
    // below is inside the budget, never before it.
    let deadline = start_time
        + Duration::from_secs(attempt_budget_secs(
            &candidates,
            app_state.upstream_timeout_secs,
        ));

    let refs = if spec.stateful {
        referenced_state_ids(&payload)
    } else {
        Vec::new()
    };
    let mut pinned = refs.iter().find_map(|r| {
        app_state
            .response_affinity
            .pinned_provider(&r.kind.owner_key(&r.id))
            .map(|provider| (r.id.clone(), provider))
    });
    if pinned.is_none() {
        if let Some(r) = refs.first() {
            let mut providers: Vec<&ProviderState> = Vec::new();
            for c in &candidates {
                if !providers.iter().any(|p| p.name == c.provider.name) {
                    providers.push(c.provider);
                }
            }
            if hidden_context {
                if let (Some(budget), Some(tp)) = (&budget, &typed) {
                    let asked = tp.output_limit.unwrap_or(crate::budget::DEFAULT_OUTPUT);
                    let allowed: std::collections::HashSet<&str> = candidates
                        .iter()
                        .filter(|c| {
                            let free = c.provider.cost_per_mtok == Some(0.0)
                                || budget.is_free(&c.provider.name, &c.model);
                            if free {
                                return true;
                            }
                            match budget.begin_attempt(
                                &c.provider.name,
                                &c.model,
                                input_est,
                                asked,
                                false,
                            ) {
                                Ok((attempt, _, limited)) => {
                                    drop(attempt);
                                    !limited
                                }
                                Err(_) => false,
                            }
                        })
                        .map(|c| c.provider.name.as_str())
                        .collect();
                    providers.retain(|p| allowed.contains(p.name.as_str()));
                    if providers.is_empty() {
                        return error_response(
                            spec.api,
                            "a token limit cannot count stored context; send the full input without previous_response_id or conversation / 用量上限無法計算儲存的上下文；請不帶 previous_response_id 或 conversation，改送完整輸入",
                            "invalid_request_error",
                            StatusCode::BAD_REQUEST,
                        );
                    }
                }
            }
            match discover_state_owner(&app_state, r, &providers, deadline).await {
                OwnerLookup::Found(owner) => pinned = Some((r.id.clone(), owner)),
                // A confirmed-absent reference is a client error: fail
                // without a stateless upstream retry.
                OwnerLookup::Absent => {
                    return error_response(
                        spec.api,
                        &format!("No configured provider holds '{}'", r.id),
                        "invalid_request_error",
                        StatusCode::NOT_FOUND,
                    )
                }
                // A failed owner lookup never authorizes a stateless
                // retry: fail closed with no follow-up POST.
                OwnerLookup::Unavailable => {
                    if launch_shutting_down(&app_state) {
                        return shutdown_response(spec.api);
                    }
                    return no_eligible_upstream_response(
                        spec.api,
                        NO_ELIGIBLE_UPSTREAM_EN,
                        NO_ELIGIBLE_UPSTREAM_ZH_TW,
                        StatusCode::BAD_GATEWAY,
                    );
                }
            }
        }
    }
    if let Some((id, provider)) = &pinned {
        candidates.retain(|c| &c.provider.name == provider);
        if candidates.is_empty() {
            return error_response(
                spec.api,
                &format!(
                    "'{}' is held by provider '{}', which does not serve model '{}'",
                    id, provider, route_name
                ),
                "invalid_request_error",
                StatusCode::BAD_REQUEST,
            );
        }
    }

    let route_counters = app_state.route_stats.counters(&route_name);
    route_counters
        .requests
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    if let Some(budget) = &budget {
        budget.set_busy(None);
    }
    let mut tried = vec![false; candidates.len()];
    // What every touched candidate came to, in touch order. The answer
    // at the end of the loop is made from this list alone.
    let mut outcomes = Outcomes {
        list: Vec::new(),
        budget: budget.clone(),
    };
    loop {
        if deadline.saturating_duration_since(Instant::now()).is_zero() {
            // Shared budget exhausted before selecting the next candidate.
            break;
        }
        if launch_shutting_down(&app_state) {
            // The launch stopped: an in-flight request starts no new
            // upstream attempt after shutdown returns.
            break;
        }
        let remaining: Vec<usize> = (0..candidates.len()).filter(|i| !tried[*i]).collect();
        let entries: Vec<(&ProviderState, &str)> = remaining
            .iter()
            .map(|&i| (candidates[i].provider, candidates[i].model.as_str()))
            .collect();
        let Some((picked, selected, mut probe_guard)) = strategy.select_entry(&entries).await
        else {
            // Selection found nothing: every untouched candidate was
            // skipped on a cooldown or cannot be used at all. Each
            // leaves its outcome here, and only here.
            for &untried in &remaining {
                outcomes.push(
                    skipped_outcome(candidates[untried].provider, &candidates[untried].model).await,
                );
            }
            break;
        };
        attempts += 1;
        let entry = remaining[picked];
        tried[entry] = true;
        let target_model = candidates[entry].model.clone();
        // Abort-safe probe ownership: `select_entry` built this guard
        // around its admissions, so a cancelled attempt frees the claims
        // it would otherwise wedge half-open. The stream handoff
        // disarms it and the worker releases instead.
        let claim = probe_guard.claim();
        let upstream_api = candidates[entry].provider.api;
        let need_translate = spec.translate && upstream_api != spec.api;

        if spec.model != ModelField::Absent {
            payload["model"] = Value::String(target_model.clone());
        }
        // Translate the client-shaped request to the upstream
        // wire format. An untranslatable request skips this candidate
        // without punishing its circuit: the provider is not at fault.
        // One attempt is one reservation, made here after the caller
        // and this entry are known. A free entry has no reservation of
        // cost and never touches a paid one's.
        let free_entry = candidates[entry].provider.cost_per_mtok == Some(0.0)
            || budget
                .as_ref()
                .is_some_and(|budget| budget.is_free(&selected.name, &target_model));
        let (attempt, capped_output) = match (&budget, &typed) {
            (Some(budget), Some(tp)) => {
                let asked = tp.output_limit.unwrap_or(crate::budget::DEFAULT_OUTPUT);
                match budget.begin_attempt(
                    &selected.name,
                    &target_model,
                    input_est,
                    asked,
                    free_entry,
                ) {
                    Ok((attempt, allowed, limited)) => {
                        if hidden_context && limited {
                            drop(attempt);
                            hidden_refused = true;
                            outcomes.push(CandidateOutcome::NotUsable {
                                provider: selected.name.clone(),
                                model: target_model.clone(),
                                reason: "stored context cannot be counted under a token limit"
                                    .to_owned(),
                            });
                            strategy.release_probes(
                                candidates[entry].provider,
                                &target_model,
                                claim,
                            );
                            continue;
                        }
                        (Some(attempt), Some(allowed))
                    }
                    Err(NotAdmitted::NoBooks) => {
                        outcomes.push(CandidateOutcome::NotUsable {
                            provider: selected.name.clone(),
                            model: target_model.clone(),
                            reason:
                                "the token account cannot be written, so nothing is sent uncounted"
                                    .to_owned(),
                        });
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        continue;
                    }
                    Err(NotAdmitted::Limit(fail)) => {
                        // Out by a limit on the way is one outcome, never
                        // an answer: the refusal is decided once, at the
                        // end of the loop. A free entry still gets its turn.
                        outcomes.push(CandidateOutcome::LimitReached {
                            provider: selected.name.clone(),
                            model: target_model.clone(),
                            fail,
                        });
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        continue;
                    }
                }
            }
            _ => (None, typed.as_ref().and_then(|tp| tp.output_limit)),
        };
        let mut request_dropped = 0u64;
        // Compat as data: never send `store` to an upstream that refuses
        // it (Gemini answers 400). The strip is per attempt, from the
        // provider's own flag.
        let strip_store = !candidates[entry].provider.compat_supports_store;
        let outbound_body = if let Some(tp) = &typed {
            let client_value = tp.client_value(&target_model);
            let base = if need_translate {
                match translate_request(&client_value, spec.api, upstream_api) {
                    Ok(translated) => {
                        request_dropped = translated.dropped_fields;
                        translated.value
                    }
                    Err(error) => {
                        // Untranslatable: nothing was ever sent, so no
                        // fact is recorded and the settle finds nothing.
                        outcomes.push(CandidateOutcome::NotUsable {
                            provider: selected.name.clone(),
                            model: target_model.clone(),
                            reason: format!("request cannot be translated for it: {error}"),
                        });
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        continue;
                    }
                }
            } else {
                client_value
            };
            let mut value = base;
            if strip_store && drop_store(&mut value) {
                request_dropped += 1;
            }
            let final_limit = capped_output
                .or(tp.output_limit)
                .or_else(|| (upstream_api == ApiFormat::Anthropic).then_some(1024));
            crate::budget::TypedRequest::set_output(
                &mut value,
                upstream_api,
                upstream_path(spec, upstream_api),
                final_limit,
                is_streaming,
            );
            Bytes::from(serde_json::to_vec(&value).unwrap())
        } else if need_translate {
            match translate_request(&payload, spec.api, upstream_api) {
                Ok(translated) => {
                    request_dropped = translated.dropped_fields;
                    let mut value = translated.value;
                    if strip_store && drop_store(&mut value) {
                        request_dropped += 1;
                    }
                    Bytes::from(serde_json::to_vec(&value).unwrap())
                }
                Err(error) => {
                    outcomes.push(CandidateOutcome::NotUsable {
                        provider: selected.name.clone(),
                        model: target_model.clone(),
                        reason: format!("request cannot be translated for it: {error}"),
                    });
                    strategy.release_probes(candidates[entry].provider, &target_model, claim);
                    continue;
                }
            }
        } else if strip_store {
            let mut value = payload.clone();
            if drop_store(&mut value) {
                request_dropped += 1;
            }
            Bytes::from(serde_json::to_vec(&value).unwrap())
        } else {
            Bytes::from(serde_json::to_vec(&payload).unwrap())
        };

        let endpoint_url = match selected.base_url.join(upstream_path(spec, upstream_api)) {
            Ok(url) => url,
            Err(e) => {
                error!("Invalid base URL path join for {}: {}", selected.name, e);
                // A local failure before sending: no fact is recorded
                // and the settle finds nothing.
                outcomes.push(CandidateOutcome::NotUsable {
                    provider: selected.name.clone(),
                    model: target_model.clone(),
                    reason: format!("invalid upstream URL: {e}"),
                });
                strategy.release_probes(candidates[entry].provider, &target_model, claim);
                continue;
            }
        };

        let Some(attempt_timeout) = remaining_timeout(
            deadline,
            selected.upstream_timeout_secs,
            app_state.upstream_timeout_secs,
        ) else {
            // Shared budget exhausted: release any half-open probe slot
            // claimed by select_entry before stopping. Nothing was sent,
            // so no fact is recorded and the settle finds nothing.
            outcomes.push(CandidateOutcome::NotUsable {
                provider: selected.name.clone(),
                model: target_model.clone(),
                reason: "no time left before sending".to_string(),
            });
            strategy.release_probes(candidates[entry].provider, &target_model, claim);
            break;
        };

        let mut req = app_state
            .upstreams
            .to(&endpoint_url)
            .post(endpoint_url.as_str())
            .body(outbound_body)
            .timeout(attempt_timeout)
            .header("Content-Type", "application/json");
        req = match upstream_api {
            ApiFormat::Openai => with_provider_auth(
                req,
                selected.auth_header.as_ref(),
                selected.api_key.as_str(),
            ),
            ApiFormat::Anthropic => {
                let version = headers
                    .get("anthropic-version")
                    .cloned()
                    .unwrap_or_else(|| HeaderValue::from_static(DEFAULT_ANTHROPIC_VERSION));
                let mut r = req
                    .header("x-api-key", selected.api_key.as_str())
                    .header("anthropic-version", version);

                for (key, value) in headers.iter() {
                    let name = key.as_str();
                    if name.starts_with("anthropic-") && name != "anthropic-version" {
                        r = r.header(key.clone(), value.clone());
                    }
                }
                r
            }
        };

        for name in &["traceparent", "tracestate", "accept"] {
            if let Some(value) = headers.get(*name) {
                req = req.header(*name, value.clone());
            }
        }
        for (key, value) in headers.iter() {
            if key.as_str().starts_with("x-") && key.as_str() != "x-api-key" {
                req = req.header(key.clone(), value.clone());
            }
        }

        debug!(
            "{} request routing to {} (attempt {})",
            spec.operation, selected.name, attempts
        );

        if let Some(target) = app_state.providers.iter().find(|p| p.name == selected.name) {
            target
                .requests
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            target
                .model_stats
                .counters(&ModelStats::key(&selected.name, &target_model))
                .requests
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        let first_byte = app_state
            .providers
            .iter()
            .find(|p| p.name == selected.name)
            .and_then(|p| p.tuning.first_byte_timeout_secs)
            .filter(|_| is_streaming && spec.streaming)
            .map(Duration::from_secs);
        // Attempt send starts here: per-attempt stream latencies are
        // measured from this instant. The send is recorded before it
        // goes out, so a request cut by a gone client still counts as
        // sent: it was lost, not unsent.
        let attempt_start = Instant::now();
        if let Some(attempt) = &attempt {
            attempt.sent();
        }
        let res = match first_byte {
            Some(limit) => match tokio::time::timeout(limit, req.send()).await {
                Ok(r) => r,
                Err(_) => {
                    warn!(
                        request_id = %request_id,
                        "{} request upstream {} sent no response headers within {}s",
                        spec.operation,
                        selected.name,
                        limit.as_secs()
                    );
                    // No first byte of an answer: sent with no status,
                    // so the settle keeps the whole reservation.
                    outcomes.push(CandidateOutcome::failed_ours(
                        selected.name.clone(),
                        target_model.clone(),
                        0,
                        format!(
                            "no response headers within first_byte_timeout_secs ({}s)",
                            limit.as_secs()
                        ),
                    ));
                    if let Some(state) =
                        app_state.providers.iter().find(|p| p.name == selected.name)
                    {
                        strategy
                            .feedback_entry(
                                state,
                                &target_model,
                                claim,
                                Outcome::ModelTimeout,
                                None,
                            )
                            .await;
                    }
                    continue;
                }
            },
            None => req.send().await,
        };

        match res {
            Ok(res) if res.status().is_success() => {
                let status_code = res.status().as_u16();
                let upstream_headers = res.headers().clone();
                if let Some(attempt) = &attempt {
                    attempt.status(status_code);
                }

                if spec.streaming
                    && is_streaming
                    && upstream_headers
                        .get("content-length")
                        .is_some_and(|v| v.as_bytes() == b"0")
                {
                    // An explicitly empty 200 stream is not a usable reply
                    // (same rule as the buffered empty body below): fail
                    // over instead of streaming a truncated body.
                    warn!(
                        request_id = %request_id,
                        "{} request upstream {} returned 200 with an explicitly empty stream; failing over",
                        spec.operation,
                        selected.name,
                    );
                    // An explicitly empty stream is unreadable: it
                    // lacks its terminal event, so the whole
                    // reservation stays.
                    if let Some(attempt) = &attempt {
                        attempt.complete();
                        attempt.unreadable();
                    }
                    outcomes.push(CandidateOutcome::failed_ours(
                        selected.name.clone(),
                        target_model.clone(),
                        status_code,
                        format!("upstream {} returned an empty body", selected.name),
                    ));
                    let target_provider_state = app_state
                        .providers
                        .iter()
                        .find(|p| p.name == selected.name)
                        .unwrap();
                    strategy
                        .feedback_entry(
                            target_provider_state,
                            &target_model,
                            claim,
                            Outcome::ModelError,
                            None,
                        )
                        .await;
                    continue;
                }

                if spec.streaming && is_streaming {
                    if let Some(budget) = &budget {
                        budget.set_answered();
                    }
                    info!(
                        request_id = %request_id,
                        "{} stream served by {}",
                        spec.operation,
                        served_summary(
                            &selected.name,
                            &target_model,
                            need_translate.then_some((upstream_api, spec.api)),
                            request_dropped,
                        ),
                    );
                    // The worker owns the probe claims from here: disarm the
                    // attempt guard so its drop cannot release them early,
                    // and let the worker release at stream end.
                    probe_guard.disarm();
                    return stream_upstream_body(
                        res,
                        upstream_headers,
                        status_code,
                        app_state.clone(),
                        selected.name.clone(),
                        claim,
                        spec.operation,
                        route_name.clone(),
                        target_model,
                        request_id.clone(),
                        start_time,
                        attempt_start,
                        deadline,
                        attempts,
                        upstream_api,
                        spec.api,
                        include_usage,
                        request_dropped,
                        turn_tag.clone(),
                        session_key(&app_state, &headers, &payload),
                        attempt,
                    )
                    .into_response();
                }

                // Read through the stream so a cut keeps what arrived:
                // what was read is looked at first, and a complete usage
                // object in it counts. The request timeout still bounds
                // this read: reqwest wraps the body stream in it.
                let mut body_buf = Vec::new();
                let mut body_stream = res.bytes_stream();
                let mut body_error: Option<reqwest::Error> = None;
                while let Some(item) = body_stream.next().await {
                    match item {
                        Ok(chunk) => body_buf.extend_from_slice(&chunk),
                        Err(e) => {
                            body_error = Some(e);
                            break;
                        }
                    }
                }
                let res_body = Bytes::from(body_buf);
                if let Some(e) = body_error {
                    warn!(
                        request_id = %request_id,
                        "Failed to read success response body from {}: {}",
                        selected.name,
                        scrub(&cause(&e), &app_state.providers)
                    );
                    // What was read is looked at first: a complete usage
                    // object in the partial body counts; anything else
                    // stays Unknown. Every byte counts, but no complete
                    // is recorded: a cut keeps the whole reservation
                    // unless a report was seen.
                    if let Some(attempt) = &attempt {
                        attempt.answer_bytes(res_body.len() as u64);
                        if let Some(seen) = serde_json::from_slice::<Value>(&res_body)
                            .ok()
                            .map(|parsed| parse_usage(&parsed, upstream_api))
                            .as_ref()
                            .and_then(recorded_usage)
                        {
                            attempt.usage(seen);
                        }
                    }
                    // The body broke on THIS attempt: attribute the
                    // failure to the current provider and its own read
                    // error, never to an earlier attempt's status.
                    outcomes.push(CandidateOutcome::failed_ours(
                        selected.name.clone(),
                        target_model.clone(),
                        status_code,
                        scrub(
                            &format!(
                                "upstream {} response body could not be read: {}",
                                selected.name,
                                cause(&e)
                            ),
                            &app_state.providers,
                        ),
                    ));
                    let target_provider_state = app_state
                        .providers
                        .iter()
                        .find(|p| p.name == selected.name)
                        .unwrap();
                    strategy
                        .feedback_entry(
                            target_provider_state,
                            &target_model,
                            claim,
                            Outcome::ModelError,
                            None,
                        )
                        .await;
                    continue;
                }

                // A 200 with an empty body is
                // not a usable reply (seen from Groq at tiny max_tokens);
                // fail over to the next upstream instead of passing the
                // empty body to the client.
                if is_empty_body(&res_body) {
                    warn!(
                        request_id = %request_id,
                        "{} request upstream {} returned 200 with an empty body; failing over",
                        spec.operation,
                        selected.name,
                    );
                    // An empty body is unreadable: nothing to read,
                    // so the whole reservation stays.
                    if let Some(attempt) = &attempt {
                        attempt.complete();
                        attempt.unreadable();
                    }
                    outcomes.push(CandidateOutcome::failed_ours(
                        selected.name.clone(),
                        target_model.clone(),
                        status_code,
                        format!("upstream {} returned an empty body", selected.name),
                    ));
                    let target_provider_state = app_state
                        .providers
                        .iter()
                        .find(|p| p.name == selected.name)
                        .unwrap();
                    strategy
                        .feedback_entry(
                            target_provider_state,
                            &target_model,
                            claim,
                            Outcome::ModelError,
                            None,
                        )
                        .await;
                    continue;
                }

                let res_body_len = res_body.len() as u64;
                let parsed_body = serde_json::from_slice::<Value>(&res_body).ok();
                // The shared bounded usage core is the single production
                // reader of response usage: the per-turn record below takes
                // exactly what it parsed (declining the body when it is
                // oversized or carries no usage), while proxy accounting
                // falls back to the direct parse when the core declines so
                // process-wide counters keep their historical totals.
                let turn_usage = parsed_body
                    .as_ref()
                    .and_then(|v| parse_gateway_usage_for_turn(v, upstream_api));
                let usage = turn_usage
                    .as_ref()
                    .map(|turn| Usage {
                        input: turn.input.unwrap_or(USAGE_MISSING),
                        output: turn.output.unwrap_or(USAGE_MISSING),
                        cached: turn.cache_read.unwrap_or(USAGE_MISSING),
                        cache_creation: turn.cache_write.unwrap_or(USAGE_MISSING),
                        ..Usage::default()
                    })
                    .or_else(|| parsed_body.as_ref().map(|v| parse_usage(v, upstream_api)))
                    .unwrap_or_default();
                // The books see the full body at any size: every byte and
                // every usage report is a fact, also on an answer that is
                // refused or cannot be translated afterwards.
                if let Some(attempt) = &attempt {
                    attempt.answer_bytes(res_body_len);
                    attempt.complete();
                    if let Some(seen) = parsed_body
                        .as_ref()
                        .map(|v| parse_usage(v, upstream_api))
                        .as_ref()
                        .and_then(recorded_usage)
                    {
                        attempt.usage(seen);
                    }
                }
                // A 200 that is no answer of the upstream's API is handled
                // as a refusal with the body's own fault: only the fault
                // goes on, never the body. A fault the client owns is
                // served at once in the client's form; anything else tries
                // the next entry, like every refusal.
                let body_is_answer = parsed_body
                    .as_ref()
                    .is_some_and(|parsed| is_answer_body(body_shape(spec, upstream_api), parsed));
                if !body_is_answer {
                    warn!(
                        request_id = %request_id,
                        "{} request upstream {} returned 200 with no answer; treating it as a refusal",
                        spec.operation,
                        selected.name,
                    );
                    let fault =
                        ProviderFault::of_frame(&String::from_utf8_lossy(&res_body), &target_model);
                    let fault_status = fault.status();
                    if decide(fault_status, &fault) == Decision::Passthrough {
                        strategy.release_probes(candidates[entry].provider, &target_model, claim);
                        app_state.request_log.record(RequestRecord {
                            ts_ms: unix_millis(),
                            endpoint: spec.operation.to_string(),
                            route: route_name.clone(),
                            model: target_model.clone(),
                            provider: selected.name.clone(),
                            status: fault_status,
                            attempts,
                            latency_ms: start_time.elapsed().as_millis() as u64,
                            ttft_ms: None,
                            streamed: false,
                            error: Some(fault.sentence_en()),
                            request_id: request_id.clone(),
                            usage_input: None,
                            usage_output: None,
                            usage_cache_read: None,
                            usage_cache_write: None,
                            turn_tag: turn_tag.clone(),
                        });
                        // Only the fault goes on, in the client's form, with
                        // the status the body itself names: no word of it.
                        let own = match spec.api {
                            ApiFormat::Openai => fault.openai(),
                            ApiFormat::Anthropic => fault.anthropic(),
                        };
                        let client_body = Bytes::from(own.to_string());
                        let client_body = scrub_bytes(&client_body, &app_state.providers);
                        let mut response = Response::new(Body::from(client_body));
                        *response.status_mut() =
                            StatusCode::from_u16(fault_status).unwrap_or(StatusCode::BAD_REQUEST);
                        copy_response_headers(
                            &upstream_headers,
                            response.headers_mut(),
                            &app_state.providers,
                        );
                        response.headers_mut().insert(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        );
                        return response;
                    }

                    let target_provider_state = app_state
                        .providers
                        .iter()
                        .find(|p| p.name == selected.name)
                        .unwrap();
                    let Decision::Failover(outcome) = decide(fault_status, &fault) else {
                        unreachable!("passthrough was handled above")
                    };
                    if let Some(attempt) = &attempt {
                        attempt.unreadable();
                    }
                    let retry_after = extract_retry_after(&upstream_headers);
                    strategy
                        .feedback_entry(
                            target_provider_state,
                            &target_model,
                            claim,
                            outcome,
                            retry_after,
                        )
                        .await;
                    let (provider, model) = (selected.name.clone(), target_model.clone());
                    outcomes.push(if outcome == Outcome::RateLimited {
                        if let Some(budget) = &budget {
                            budget.rate_limited(&provider, &model, retry_after.is_some());
                        }
                        let until = match skipped_outcome(target_provider_state, &model).await {
                            CandidateOutcome::Cooling { until, .. } => until,
                            _ => Instant::now(),
                        };
                        CandidateOutcome::busy_fault(provider, model, &fault, until)
                    } else if outcome == Outcome::Spent {
                        CandidateOutcome::spent_fault(provider, model, &fault)
                    } else {
                        CandidateOutcome::failed_fault(provider, model, &fault)
                    });
                    continue;
                }
                // Translate the upstream-shaped response back
                // to the client format. Garbage from this upstream fails
                // over; same-format bodies still pass through untouched.
                let mut response_dropped = 0u64;
                let client_body = if need_translate {
                    let parsed = match parsed_body.as_ref() {
                        Some(parsed) => parsed,
                        None => {
                            warn!(
                                request_id = %request_id,
                                "{} request upstream {} returned invalid JSON; failing over",
                                spec.operation,
                                selected.name,
                            );
                            // Garbage after the provider had the request:
                            // complete but not readable keeps the whole
                            // reservation.
                            if let Some(attempt) = &attempt {
                                attempt.unreadable();
                            }
                            outcomes.push(CandidateOutcome::failed_ours(
                                selected.name.clone(),
                                target_model.clone(),
                                status_code,
                                format!("upstream {} returned invalid JSON", selected.name),
                            ));
                            let target_provider_state = app_state
                                .providers
                                .iter()
                                .find(|p| p.name == selected.name)
                                .unwrap();
                            strategy
                                .feedback_entry(
                                    target_provider_state,
                                    &target_model,
                                    claim,
                                    Outcome::ModelError,
                                    None,
                                )
                                .await;
                            continue;
                        }
                    };
                    match translate_response(parsed, upstream_api, spec.api) {
                        Ok(translated) => {
                            response_dropped = translated.dropped_fields;
                            Bytes::from(serde_json::to_vec(&translated.value).unwrap())
                        }
                        Err(error) => {
                            warn!(
                                request_id = %request_id,
                                "{} request upstream {} response cannot be translated: {}; failing over",
                                spec.operation,
                                selected.name,
                                error,
                            );
                            // A local translation failure belongs to this
                            // attempt: never label it with an earlier
                            // attempt's HTTP status. The usage recorded
                            // above still wins; without a report the whole
                            // reservation stays.
                            if let Some(attempt) = &attempt {
                                attempt.unreadable();
                            }
                            outcomes.push(CandidateOutcome::failed_ours(
                                selected.name.clone(),
                                target_model.clone(),
                                status_code,
                                format!(
                                    "upstream {} response cannot be translated: {}",
                                    selected.name, error
                                ),
                            ));
                            let target_provider_state = app_state
                                .providers
                                .iter()
                                .find(|p| p.name == selected.name)
                                .unwrap();
                            strategy
                                .feedback_entry(
                                    target_provider_state,
                                    &target_model,
                                    claim,
                                    Outcome::ModelError,
                                    None,
                                )
                                .await;
                            continue;
                        }
                    }
                } else {
                    // Same-format bodies pass through untouched, but one
                    // that cannot be read as the JSON it claims is still
                    // unreadable: the whole reservation stays, and the
                    // answer never counts a request.
                    if parsed_body.is_none() {
                        if let Some(attempt) = &attempt {
                            attempt.unreadable();
                        }
                    }
                    res_body
                };
                if spec.stateful {
                    if let Some(v) = &parsed_body {
                        // A bare created id belongs to the created
                        // collection.
                        let bare = if spec.path == "conversations" {
                            StateKind::Conversation
                        } else {
                            StateKind::Response
                        };
                        for created in created_state_ids(v, bare) {
                            app_state
                                .response_affinity
                                .pin(&created.kind.owner_key(&created.id), &selected.name);
                        }
                    }
                }
                let input_tokens = if usage.input != USAGE_MISSING {
                    usage.input
                } else {
                    0
                };
                let output_tokens = if usage.output != USAGE_MISSING {
                    usage.output
                } else {
                    0
                };
                let cached_tokens = if usage.cached != USAGE_MISSING {
                    usage.cached
                } else {
                    0
                };

                let target_provider_state = app_state
                    .providers
                    .iter()
                    .find(|p| p.name == selected.name)
                    .unwrap();
                strategy
                    .feedback_entry(
                        target_provider_state,
                        &target_model,
                        claim,
                        Outcome::Success,
                        None,
                    )
                    .await;

                target_provider_state
                    .successes
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                target_provider_state
                    .tokens_input
                    .fetch_add(input_tokens, std::sync::atomic::Ordering::Relaxed);
                target_provider_state
                    .tokens_output
                    .fetch_add(output_tokens, std::sync::atomic::Ordering::Relaxed);
                let attempt_ms = attempt_start.elapsed().as_millis() as u64;
                let route_ms = start_time.elapsed().as_millis() as u64;
                {
                    let model_counters = target_provider_state
                        .model_stats
                        .counters(&ModelStats::key(&selected.name, &target_model));
                    if let Some(key) = session_key(&app_state, &headers, &payload).as_deref() {
                        app_state.session_affinity.pin(key, &selected.name);
                    }
                    for counters in [&model_counters, &route_counters] {
                        counters
                            .successes
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        counters
                            .tokens_input
                            .fetch_add(input_tokens, std::sync::atomic::Ordering::Relaxed);
                        counters
                            .tokens_output
                            .fetch_add(output_tokens, std::sync::atomic::Ordering::Relaxed);
                        counters
                            .cached_tokens
                            .fetch_add(cached_tokens, std::sync::atomic::Ordering::Relaxed);
                    }
                    // Serving model learns only this attempt's latency; route
                    // latency covers the whole request including failed attempts
                    //
                    model_counters.latency.record(attempt_ms);
                    model_counters.record_ttft(attempt_ms * 1000);
                    route_counters.latency.record(route_ms);
                    route_counters.record_ttft(route_ms * 1000);
                }

                // This attempt's answer goes to the client. The facts
                // above (bytes, usage at any size, complete) already
                // decide the charge: the report when it came, else the
                // estimate from the bytes received.
                if let Some(attempt) = &attempt {
                    attempt.served();
                }
                if let Some(budget) = &budget {
                    budget.set_answered();
                }
                app_state.request_log.record(RequestRecord {
                    ts_ms: unix_millis(),
                    endpoint: spec.operation.to_string(),
                    route: route_name.clone(),
                    model: target_model.clone(),
                    provider: selected.name.clone(),
                    status: status_code,
                    attempts,
                    latency_ms: route_ms,

                    ttft_ms: Some(attempt_ms),
                    streamed: false,
                    error: None,
                    request_id: request_id.clone(),
                    usage_input: turn_usage.as_ref().and_then(|turn| turn.input),
                    usage_output: turn_usage.as_ref().and_then(|turn| turn.output),
                    usage_cache_read: turn_usage.as_ref().and_then(|turn| turn.cache_read),
                    usage_cache_write: turn_usage.as_ref().and_then(|turn| turn.cache_write),
                    turn_tag: turn_tag.clone(),
                });

                info!(
                    request_id = %request_id,
                    "{} request served by {}",
                    spec.operation,
                    served_summary(
                        &selected.name,
                        &target_model,
                        need_translate.then_some((upstream_api, spec.api)),
                        request_dropped + response_dropped,
                    ),
                );
                let client_body = scrub_bytes(&client_body, &app_state.providers);
                let mut response = Response::new(Body::from(client_body));
                *response.status_mut() = StatusCode::OK;
                copy_response_headers(
                    &upstream_headers,
                    response.headers_mut(),
                    &app_state.providers,
                );
                if need_translate {
                    if let Ok(value) =
                        HeaderValue::from_str(&(request_dropped + response_dropped).to_string())
                    {
                        response.headers_mut().insert(DROPPED_FIELDS_HEADER, value);
                    }
                }
                return response.into_response();
            }
            Ok(res) => {
                let status_code = res.status().as_u16();
                warn!(
                    request_id = %request_id,
                    "{} request upstream {} failed with status {}",
                    spec.operation,
                    selected.name, status_code
                );

                let retry_after = extract_retry_after(res.headers());
                let upstream_headers = res.headers().clone();
                if let Some(attempt) = &attempt {
                    attempt.status(status_code);
                }
                // A read error of an error body is not an empty body: no
                // complete is recorded, so the settle keeps the input
                // estimate instead of counting an empty refusal. What
                // arrived before the cut is kept and looked at below: a
                // complete usage object in it still counts.
                let mut error_buf = Vec::new();
                let mut error_stream = res.bytes_stream();
                let mut error_complete = true;
                let mut error_cut = false;
                while let Some(item) = error_stream.next().await {
                    match item {
                        Ok(chunk) => {
                            let room = MAX_ERROR_BODY - error_buf.len();
                            error_buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
                            if chunk.len() > room {
                                error_complete = false;
                                error_cut = true;
                                break;
                            }
                        }
                        Err(e) => {
                            warn!(
                                request_id = %request_id,
                                "Failed to read error response body from {}: {}",
                                selected.name,
                                scrub(&cause(&e), &app_state.providers),
                            );
                            error_complete = false;
                            break;
                        }
                    }
                }
                let error_bytes = Bytes::from(error_buf);
                let error_text = String::from_utf8_lossy(&error_bytes);
                // The one classification of this refusal, for the client, the
                // log, and the leader's notices: only the kind goes on, never
                // a word of the body; the raw text stays in this block.
                let end = match (error_complete, error_cut) {
                    (true, _) => ErrorEnd::Whole,
                    (false, true) => ErrorEnd::Cut,
                    (false, false) => ErrorEnd::Broken,
                };
                let fault = ProviderFault::of(
                    status_code,
                    &error_text,
                    &target_model,
                    end,
                    // The route cannot hold an entry longer than this;
                    // give the client the same time the router will use.
                    retry_after.map(|wait| wait.as_secs().min(crate::router::MAX_BACKOFF_SECS)),
                );
                // A failed attempt's reported tokens are kept against its
                // entry at any size of the body; the request still counts
                // once, at the end.
                if let Some(attempt) = &attempt {
                    attempt.answer_bytes(error_bytes.len() as u64);
                    if error_complete {
                        attempt.complete();
                    }
                    if let Some(seen) = serde_json::from_slice::<Value>(&error_bytes)
                        .ok()
                        .map(|parsed| parse_usage(&parsed, upstream_api))
                        .as_ref()
                        .and_then(recorded_usage)
                    {
                        attempt.usage(seen);
                    }
                }
                // The one decision for every format: a form error is
                // the client's fault, never the provider's, and passes
                // back as-is with no circuit charge and no failover.
                if decide(status_code, &fault) == Decision::Passthrough {
                    strategy.release_probes(candidates[entry].provider, &target_model, claim);
                    app_state.request_log.record(RequestRecord {
                        ts_ms: unix_millis(),
                        endpoint: spec.operation.to_string(),
                        route: route_name.clone(),
                        model: target_model.clone(),
                        provider: selected.name.clone(),
                        status: status_code,
                        attempts,
                        latency_ms: start_time.elapsed().as_millis() as u64,
                        ttft_ms: None,
                        streamed: false,
                        error: Some(fault.sentence_en()),
                        request_id: request_id.clone(),
                        usage_input: None,
                        usage_output: None,
                        usage_cache_read: None,
                        usage_cache_write: None,
                        turn_tag: turn_tag.clone(),
                    });
                    // The facts above already decide the charge: a
                    // complete refusal without usage costs nothing, and a
                    // report on the way still wins.
                    // Only the fault goes on, in the client's form, with the
                    // status seen: no word of the provider's body.
                    let own = match spec.api {
                        ApiFormat::Openai => fault.openai(),
                        ApiFormat::Anthropic => fault.anthropic(),
                    };
                    let client_body = Bytes::from(own.to_string());
                    let client_body = scrub_bytes(&client_body, &app_state.providers);
                    let mut response = Response::new(Body::from(client_body));
                    *response.status_mut() =
                        StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_REQUEST);
                    copy_response_headers(
                        &upstream_headers,
                        response.headers_mut(),
                        &app_state.providers,
                    );
                    response.headers_mut().insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/json"),
                    );
                    return response;
                }

                let target_provider_state = app_state
                    .providers
                    .iter()
                    .find(|p| p.name == selected.name)
                    .unwrap();
                // A spent account (402, like a 429 that says so) ends the
                // use of this entry, with its own sentence; then the request
                // moves on. Never waited for.
                let Decision::Failover(outcome) = decide(status_code, &fault) else {
                    unreachable!("passthrough was handled above")
                };
                // The facts above already decide the charge: a complete
                // 3xx or 4xx costs nothing, a 5xx keeps the input
                // estimate, and a report on the way still wins.
                strategy
                    .feedback_entry(
                        target_provider_state,
                        &target_model,
                        claim,
                        outcome,
                        retry_after,
                    )
                    .await;
                let (provider, model) = (selected.name.clone(), target_model.clone());
                outcomes.push(if outcome == Outcome::RateLimited {
                    if let Some(budget) = &budget {
                        budget.rate_limited(&provider, &model, retry_after.is_some());
                    }
                    let until = match skipped_outcome(target_provider_state, &model).await {
                        CandidateOutcome::Cooling { until, .. } => until,
                        _ => Instant::now(),
                    };
                    CandidateOutcome::busy_fault(provider, model, &fault, until)
                } else if outcome == Outcome::Spent {
                    CandidateOutcome::spent_fault(provider, model, &fault)
                } else {
                    CandidateOutcome::failed_fault(provider, model, &fault)
                });
            }
            Err(e) => {
                warn!(
                    request_id = %request_id,
                    "{} request upstream {} connection failed: {}",
                    spec.operation,
                    selected.name,
                    scrub(&cause(&e), &app_state.providers)
                );
                // Never connected: take the send back, so the settle
                // finds nothing. Lost after that: sent with no status,
                // so the settle keeps the whole reservation.
                if e.is_connect() {
                    if let Some(attempt) = &attempt {
                        attempt.unsent();
                    }
                }
                outcomes.push(CandidateOutcome::failed_ours(
                    selected.name.clone(),
                    target_model.clone(),
                    0,
                    scrub(&cause(&e), &app_state.providers),
                ));
                let target_provider_state = app_state
                    .providers
                    .iter()
                    .find(|p| p.name == selected.name)
                    .unwrap();
                let outcome = if e.is_timeout() {
                    Outcome::ModelTimeout
                } else {
                    Outcome::Unreachable
                };
                strategy
                    .feedback_entry(target_provider_state, &target_model, claim, outcome, None)
                    .await;
            }
        }
    }

    if hidden_refused {
        return error_response(
            spec.api,
            "a token limit cannot count stored context; send the full input without previous_response_id or conversation / 用量上限無法計算儲存的上下文；請不帶 previous_response_id 或 conversation，改送完整輸入",
            "invalid_request_error",
            StatusCode::BAD_REQUEST,
        );
    }
    let outcomes = outcomes.list;
    // The answer at the end of the loop is made from the outcomes
    // alone: every entry out by a limit is the one 403 refusal, and
    // only then is the limit marked reached. A served request never
    // lands here, so a free entry served is nothing reached.
    let answer = answer_loop(
        &outcomes,
        spec.failure_noun,
        &route_name,
        Instant::now(),
        pinned
            .as_ref()
            .map(|(id, provider)| (id.as_str(), provider.as_str())),
    );
    if answer.refused.is_some() {
        if let (Some(budget), Some(refused)) = (&budget, &answer.refused) {
            let fails: Vec<&AdmitFail> = outcomes
                .iter()
                .filter_map(|outcome| match outcome {
                    CandidateOutcome::LimitReached { fail, .. } => Some(fail),
                    _ => None,
                })
                .collect();
            budget.mark_refused(refused, &fails);
        }
        let refusal = answer.message_en.clone();
        let (provider, model) = outcomes
            .first()
            .map(|o| (o.provider().to_string(), o.model().to_string()))
            .unwrap_or_default();
        app_state.request_log.record(RequestRecord {
            ts_ms: unix_millis(),
            endpoint: spec.operation.to_string(),
            route: route_name.clone(),
            model,
            provider,
            status: StatusCode::FORBIDDEN.as_u16(),
            attempts,
            latency_ms: start_time.elapsed().as_millis() as u64,
            ttft_ms: None,
            streamed: false,
            error: Some(refusal.clone()),
            request_id: request_id.clone(),
            usage_input: None,
            usage_output: None,
            usage_cache_read: None,
            usage_cache_write: None,
            turn_tag,
        });
        return error_response(
            spec.api,
            &refusal,
            crate::budget::LIMIT_REACHED,
            StatusCode::FORBIDDEN,
        );
    }
    // The route is only busy: the turn's owner learns until when, and what
    // the entries that do not come back by themselves failed with.
    let status = match &answer.busy {
        Some((others, others_zh)) => {
            if let Some(budget) = &budget {
                let now = Instant::now();
                let waits: Vec<(&str, &str, u64)> = outcomes
                    .iter()
                    .filter_map(|outcome| match outcome {
                        CandidateOutcome::Busy {
                            provider,
                            model,
                            until,
                            ..
                        }
                        | CandidateOutcome::Cooling {
                            provider,
                            model,
                            until,
                            busy: true,
                            ..
                        } => Some((
                            provider.as_str(),
                            model.as_str(),
                            seconds_until(*until, now),
                        )),
                        _ => None,
                    })
                    .collect();
                budget.set_busy(Some(budget.busy_route(&waits, others, others_zh)));
            }
            StatusCode::TOO_MANY_REQUESTS
        }
        None => StatusCode::BAD_GATEWAY,
    };
    route_counters
        .failures
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(key) = session_key(&app_state, &headers, &payload).as_deref() {
        app_state.session_affinity.unpin(key);
    }

    // The record names the last failure, else the last outcome.
    let (provider, model) = outcomes
        .iter()
        .rev()
        .find(|o| {
            matches!(
                o,
                CandidateOutcome::Failed { .. } | CandidateOutcome::Spent { .. }
            )
        })
        .or(outcomes.last())
        .map(|o| (o.provider().to_string(), o.model().to_string()))
        .unwrap_or_default();
    app_state.request_log.record(RequestRecord {
        ts_ms: unix_millis(),
        endpoint: spec.operation.to_string(),
        route: route_name.clone(),
        model,
        provider,
        status: status.as_u16(),
        attempts,
        latency_ms: start_time.elapsed().as_millis() as u64,
        ttft_ms: None,
        streamed: false,
        error: Some(answer.message_en.clone()),
        request_id: request_id.clone(),
        usage_input: None,
        usage_output: None,
        usage_cache_read: None,
        usage_cache_write: None,
        turn_tag,
    });
    // Every exhaustion is the stable bilingual refusal; a stateful
    // follow-up pinned to a failed owner keeps its specific lead
    // sentence inside it. A cooldown anywhere sets Retry-After to the
    // earliest time a candidate cools down to.
    let mut response =
        no_eligible_upstream_response(spec.api, &answer.message_en, &answer.message_zh, status);
    if let Some(secs) = answer.retry_after_secs {
        if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

include!("routes_tail.rs");
