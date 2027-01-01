use super::*;

/// The outcomes of one request. What an entry failed with is remembered for
/// the turn: a later request finds the entry only cooling, and says why.
pub(super) struct Outcomes {
    pub(super) list: Vec<CandidateOutcome>,
    pub(super) budget: Option<Arc<TurnBudget>>,
}

impl Outcomes {
    pub(super) fn push(&mut self, mut outcome: CandidateOutcome) {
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
pub(super) fn seconds_until(until: Instant, now: Instant) -> u64 {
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
pub(super) async fn skipped_outcome(provider: &ProviderState, model: &str) -> CandidateOutcome {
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

#[cfg(test)]
mod tests;
