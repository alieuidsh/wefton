//! A route that is busy: no entry could serve, and at least one only waits for
//! its rate limit. The turn ends as a wait, the route is held until an entry
//! may serve again, and the work goes on by itself.

use std::collections::BTreeMap;

use wefton_contracts::turn_contract::RouteBusy;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_foundation::local_time::local_text;
use wefton_state_ports::store::StorePort;

use super::books::transact;
use super::{Teller, held};
use crate::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};

/// Since when an agent's work has been waiting for a busy route.
const BUSY: &str = "api-route-busy";
/// The first wait when no provider names a time; it doubles while the route
/// stays busy.
const FIRST_WAIT_SECS: u64 = 30;
const LONGEST_WAIT_SECS: u64 = 15 * 60;
/// After so long the leader is told, once.
const LONG_BUSY_SECS: u64 = 24 * 60 * 60;
/// After so long past the hold's end, a waiting row found again is a new
/// wait, not the old one going on.
const WAIT_OVER_GRACE_MS: u64 = 3_600_000;
const HOLD_REASON: &str = "rate";

/// One agent's wait for a busy route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub route: String,
    message_id: String,
    /// When it began, in seconds: tells one wait from the next.
    pub since: u64,
    pub now: u64,
    /// When the route is asked again.
    pub until: u64,
    /// What the entries that do not wait for a rate limit failed with.
    pub others: String,
    /// The same, in Traditional Chinese, for the leader's own line.
    pub others_zh: String,
}

/// Seconds to wait before the route is asked again, for the `attempt`th time
/// in a row that it was busy. A time a provider names is kept, but a very short
/// one grows too: a provider that always says "now" is not asked in a circle.
pub fn wait_secs(attempt: u32, busy: &RouteBusy) -> u64 {
    let doubled = |first: u64| {
        let factor = 1u64
            .checked_shl(attempt.saturating_sub(1))
            .unwrap_or(u64::MAX);
        first.saturating_mul(factor).min(LONGEST_WAIT_SECS)
    };
    let named = busy.named.map(|secs| secs.max(doubled(1)));
    let unnamed = (busy.unnamed || named.is_none()).then(|| doubled(FIRST_WAIT_SECS));
    match (named, unnamed) {
        (Some(named), Some(unnamed)) => named.min(unnamed),
        (named, unnamed) => named.or(unnamed).unwrap_or(FIRST_WAIT_SECS),
    }
}

fn wait_id(who: &Teller) -> String {
    format!("{}.{}", who.project, who.agent)
}

/// A turn of `who` found the route busy: hold the route, and remember since
/// when this agent waits.
pub fn begin_wait(
    store: &dyn StorePort,
    who: &Teller,
    route: &str,
    message_id: &str,
    busy: &RouteBusy,
    now_ms: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<Wait, WeftonError> {
    let key = HoldKey::for_model(super::RUNTIME, Some(route))?;
    // Turns that end together are one time busy, not several.
    let loaded = runtime_holds::load(store, &key, now_ms, relay)?;
    let attempt = match loaded.as_ref().map(|hold| &hold.kind) {
        Some(HoldKind::Rate { attempt, .. }) => (*attempt).max(1),
        _ => runtime_holds::next_rate_attempt(store, &key)?,
    };
    // A wait whose hold ended long ago is over, even when its row was
    // never ended: whoever finds it starts the next wait from now, so a
    // second wait another day never reuses the first day's beginning. A
    // hold that only just ended is the wait going on: the agent asked
    // again right when it was told to.
    let fresh = match &loaded {
        Some(_) => false,
        None => match runtime_holds::rate_hold_end_ms(store, &key)? {
            Some(end) => now_ms.saturating_sub(end) > WAIT_OVER_GRACE_MS,
            None => true,
        },
    };
    let until_ms = now_ms.saturating_add(wait_secs(attempt, busy).saturating_mul(1_000));
    runtime_holds::advance_rate(
        store,
        RuntimeHold {
            key,
            set_at: now_ms,
            reason: HOLD_REASON.into(),
            kind: HoldKind::Rate {
                attempt,
                next_eligible: until_ms,
                retry_after: None,
            },
            notice_sent: false,
        },
        relay,
    )?;
    let now = now_ms / 1_000;
    let since = transact(store, |batch| {
        let id = wait_id(who);
        let row = batch.fields(BUSY, &id)?;
        let same = matches!(row.get("route"), Some(JsonValue::String(name)) if name == route)
            && matches!(row.get("messageId"), Some(JsonValue::String(id)) if id == message_id);
        if same
            && !fresh
            && let Some(since) = super::tokens(row.get("since"))
        {
            return Ok(since);
        }
        let fields: BTreeMap<String, JsonValue> = [
            ("route".to_string(), JsonValue::String(route.to_owned())),
            ("messageId".into(), JsonValue::String(message_id.into())),
            (
                "since".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(now)),
            ),
        ]
        .into();
        batch.put(BUSY, &id, Some(fields));
        Ok(now)
    })?;
    Ok(Wait {
        route: route.to_owned(),
        message_id: message_id.to_owned(),
        since,
        now,
        until: until_ms.div_ceil(1_000),
        others: busy.others.clone(),
        others_zh: busy.others_zh.clone(),
    })
}

/// A turn of `who` ended in another way: its wait is over, and the next one
/// starts with the first time again.
pub fn end_wait(
    store: &dyn StorePort,
    who: &Teller,
    route: &str,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    let key = HoldKey::for_model(super::RUNTIME, Some(route))?;
    runtime_holds::reset_rate_streak(store, &key, relay)?;
    clear_wait(store, who, route)
}

/// End this agent's wait after a transport failure without changing the
/// route's shared rate hold.
pub fn clear_wait(store: &dyn StorePort, who: &Teller, route: &str) -> Result<(), WeftonError> {
    let id = wait_id(who);
    if store.get(BUSY, &id)?.is_none() {
        return Ok(());
    }
    transact(store, |batch| {
        let row = batch.fields(BUSY, &id)?;
        if matches!(row.get("route"), Some(JsonValue::String(name)) if name == route) {
            batch.put(BUSY, &id, None);
        }
        Ok(())
    })
}

impl Wait {
    /// The refusal of a turn while the route is busy. The message goes back to
    /// the queue; the turn is no failure of the agent.
    pub fn error(&self) -> WeftonError {
        let (en, zh) = self.text();
        let until = self.until.saturating_mul(1_000);
        let mut error = held(&self.route, Some(until), en, zh);
        error.details.insert(
            "reason".into(),
            JsonValue::String("runtime_rate_held".into()),
        );
        error
    }

    fn text(&self) -> (String, String) {
        let Self {
            route,
            others,
            others_zh,
            ..
        } = self;
        let at = local_text(self.until);
        let mut en =
            format!("route {route} waits: its providers are busy. It goes on by itself at {at}");
        let mut zh = format!("路由 {route} 等待中：供應商忙碌。{at} 會自動繼續");
        if !others.is_empty() {
            en.push_str(&format!(
                ". These entries do not only wait and may need you: {others}"
            ));
        }
        if !others_zh.is_empty() {
            zh.push_str(&format!(
                "。以下項目不只是等待，可能需要你處理：{others_zh}"
            ));
        }
        (en, zh)
    }

    /// The wait itself, for the leader: short, without the failed entries
    /// (those have their own notice when there are any).
    fn wait_text(agent: &str, route: &str) -> (String, String) {
        (
            format!(
                "{agent} waits for route {route}: its providers are busy. \
                 The work goes on by itself when an entry serves again"
            ),
            format!("{agent} 正在等待路由 {route}：供應商忙碌。有供應商恢復時，工作會自動繼續"),
        )
    }

    /// What the leader has to hear about this wait, each once: that the work
    /// waits (also when all entries only wait), that entries failed for
    /// another reason, and that it has lasted a whole day. The wait is named
    /// at any age: the leader hears it once because the sent message says so,
    /// not because less than a minute went by, so a word that could not be
    /// written goes out at the next look. The key is the same for one wait
    /// however often it is said.
    pub fn notices(&self, agent: &str) -> Vec<(String, (String, String))> {
        let Self {
            route,
            message_id,
            since,
            ..
        } = self;
        let key = |what: &str| format!("route-busy:{what}:{agent}:{route}:{message_id}:{since}");
        let mut notices = Vec::new();
        notices.push((key("wait"), Self::wait_text(agent, route)));
        if !self.others.is_empty() {
            notices.push((key("others"), self.text()));
        }
        if self.now.saturating_sub(*since) >= LONG_BUSY_SECS {
            let began = local_text(*since);
            let add = wefton_foundation::next_command::PrintedCommand::wefton(&[
                "api-route",
                "route-add",
            ])
            .flag("route", route)
            .flag_raw("provider", "<name>")
            .flag_raw("actor", "<you>");
            notices.push((
                key("day"),
                (
                    format!(
                        "{agent} has waited for route {route} since {began}: its providers are busy all the time. It goes on waiting; add another provider to the route: {add}"
                    ),
                    format!(
                        "{agent} 自 {began} 起一直在等路由 {route}：供應商持續忙碌。它會繼續等待；可為路由加入其他供應商：{add}"
                    ),
                ),
            ));
        }
        notices
    }
}
