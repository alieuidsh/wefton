//! API-key routes: the one reader of routes, their limits and what they used,
//! and the one answer to "may this turn start".
//!
//! A provider row holds a stored key's address and model; a named route is an
//! ordered list of (provider, model). Names are unique over both, so one name
//! has one day account. The answer is written into the runtime holds every
//! other quota uses: the runner and the session admission then wait, tell the
//! leader and go on by themselves the way they always do.

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::local_time::{local_day, local_text, next_local_day};
use wefton_model_rules::gateway_oxllm::{
    DEFAULT_DAY_TOKENS, DEFAULT_TURN_TOKENS, free_model, provider_table,
};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

mod books;
mod busy;
use books::{Batch, Rows, cache_fields, cache_id, transact};
pub use books::{
    Book, Reserve, Reserved, Runner, Spent, TURNS, UnrecordedTurn, Used, drop_settled, name_turn,
    recorded, reserve, settle, settle_dead, unrecorded,
};

pub use busy::{Wait, begin_wait, clear_wait, end_wait, wait_secs};

use crate::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};

/// The runtime whose turns run on a route; the route is its model name.
pub const RUNTIME: &str = "pi.pi";
/// One row per stored key: address, model, limits.
pub const PROVIDERS: &str = "api-routes";
/// Named routes with their ordered entries.
pub const LISTS: &str = "api-route-lists";
/// Limits of the route of all keys, which has no list of its own.
const LIMITS: &str = "api-route-limits";
const DAYS: &str = "api-usage";
/// What the answers of a provider and model showed about cached input.
const CACHE: &str = "api-route-cache";
const STOPS: &str = "api-route-stops";
/// The route made of every stored key. It is never called `default`: to the
/// runtime holds that word means every model, so its wait would stop all routes.
pub const ALL_KEYS: &str = "all-keys";
/// The word a person may type for [`ALL_KEYS`].
const ALL_KEYS_WORD: &str = "default";
/// Most entries one route may name.
pub const MAX_ENTRIES: usize = 16;
/// The largest number every JSON reader keeps exactly.
const MAX_LIMIT: u64 = 9_007_199_254_740_991;
const DAY_HOLD: &str = "api_route_day_limit";
/// Shortest input for which a provider that caches would show it.
const CACHEABLE_INPUT: u64 = 2_048;
/// So many answers without the figure mean that the provider has none.
const CACHE_EVIDENCE: u64 = 3;

/// A token limit. Off is its own value, never a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Off,
    Tokens(u64),
}

impl Limit {
    /// What a person types: a positive number or `off`.
    pub fn parse(text: &str) -> Option<Self> {
        if text == "off" {
            return Some(Self::Off);
        }
        text.parse()
            .ok()
            .filter(|tokens| (1..=MAX_LIMIT).contains(tokens))
            .map(Self::Tokens)
    }

    /// A stored field; `None` when the row names no limit.
    pub fn stored(value: Option<&JsonValue>) -> Option<Self> {
        match value {
            Some(JsonValue::String(text)) if text == "off" => Some(Self::Off),
            other => tokens(other).filter(|n| *n > 0).map(Self::Tokens),
        }
    }

    pub fn field(self) -> JsonValue {
        match self {
            Self::Off => JsonValue::String("off".into()),
            Self::Tokens(tokens) => number(tokens),
        }
    }

    pub fn tokens(self) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Tokens(tokens) => Some(tokens),
        }
    }

    /// Whether a turn stopped at `at` could go on under this limit.
    fn above(self, at: u64) -> bool {
        self.tokens().is_none_or(|tokens| tokens > at)
    }

    pub fn text(self) -> String {
        self.tokens().map_or("off".into(), |n| n.to_string())
    }

    pub fn text_zh(self) -> String {
        self.tokens().map_or("已關閉".into(), |n| n.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub name: String,
    pub api: String,
    /// (provider, model) in the order they are tried.
    pub entries: Vec<(String, String)>,
    pub turn: Limit,
    /// The route's own day limit. A named route has one only when it was set;
    /// the limits of its providers apply in any case.
    pub day: Limit,
    /// One stored key by its own name: the route is the provider.
    pub single: bool,
}

/// What one name used on one local day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DayUse {
    /// Tokens that count toward the limit.
    pub used: u64,
    pub cached: u64,
    /// The part of `used` that is an estimate or a kept reservation.
    pub estimated: u64,
    /// Tokens of models that cost nothing; not counted.
    pub free: u64,
    /// Reported by the providers, in billionths of their unit.
    pub cost: Option<u64>,
    /// The limit at which a turn found too little left.
    refused_at: Option<u64>,
}

impl DayUse {
    pub fn spent(&self, limit: Limit) -> bool {
        limit.tokens().is_some_and(|tokens| {
            self.used >= tokens || self.refused_at.is_some_and(|at| tokens <= at)
        })
    }
}

/// May a turn on this route start now?
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Entry `entry` is next; `skipped` names what is at its limit before it.
    Go { entry: usize, skipped: Vec<String> },
    /// Nothing is left today: wait until this second, or until a raise.
    WaitDay { until: u64, spent: Vec<String> },
    /// No such route, or one without entries.
    NoRoute,
}

/// A turn that ended at its own limit. Only its agent waits, and only for a
/// higher limit: a new day does not help.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnStop {
    pub project: String,
    pub agent: String,
    pub route: String,
    pub limit: u64,
    /// When it stopped, in seconds: tells one stop from the next.
    pub at: u64,
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn tokens(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

fn text<'a>(row: &'a StoredRecord, name: &str) -> &'a str {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => value,
        _ => "",
    }
}

/// The stored name for what a person typed.
pub fn canonical(name: &str) -> &str {
    if name == ALL_KEYS_WORD {
        ALL_KEYS
    } else {
        name
    }
}

pub fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn model_ok(model: &str) -> bool {
    !model.trim().is_empty() && model.len() <= 256 && !model.chars().any(char::is_control)
}

fn invalid(what: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{what} / {zh}"),
        details: [(
            "reason".to_string(),
            JsonValue::String("api_route_list_invalid".into()),
        )]
        .into(),
    }
}

/// The entries of a stored route: (provider, model) pairs, never an address.
pub fn stored_entries(row: &StoredRecord) -> Result<Vec<(String, String)>, WeftonError> {
    let bad = || {
        invalid(
            "the route does not hold an ordered list of provider entries",
            "此路由不是有序的供應商項目清單",
        )
    };
    let Some(JsonValue::Array(entries)) = row.fields.get("entries") else {
        return Err(bad());
    };
    if entries.len() > MAX_ENTRIES {
        return Err(bad());
    }
    entries
        .iter()
        .map(|entry| {
            let JsonValue::Object(fields) = entry else {
                return Err(bad());
            };
            match (fields.get("provider"), fields.get("model")) {
                (Some(JsonValue::String(provider)), Some(JsonValue::String(model)))
                    if name_ok(provider) && model_ok(model) =>
                {
                    Ok((provider.clone(), model.clone()))
                }
                _ => Err(bad()),
            }
        })
        .collect()
}

/// The wire form a program speaks to a single provider.
pub fn client_api(provider: &str) -> String {
    let anthropic = provider_table().is_ok_and(|table| {
        table
            .iter()
            .any(|row| row.id == provider && row.api == "anthropic")
    });
    if anthropic {
        "anthropic-messages"
    } else {
        "openai-chat"
    }
    .to_string()
}

fn turn_limit(row: &StoredRecord) -> Limit {
    Limit::stored(row.fields.get("turnTokens")).unwrap_or(Limit::Tokens(DEFAULT_TURN_TOKENS))
}

fn listed(row: &StoredRecord) -> Result<Route, WeftonError> {
    let api = match row.fields.get("api") {
        None | Some(JsonValue::Null) => "openai-chat",
        Some(JsonValue::String(api))
            if ["openai-chat", "openai-responses", "anthropic-messages"]
                .contains(&api.as_str()) =>
        {
            api
        }
        _ => {
            return Err(invalid(
                "the route's api is not openai-chat, openai-responses or anthropic-messages",
                "此路由的 api 不是 openai-chat、openai-responses 或 anthropic-messages",
            ));
        }
    };
    Ok(Route {
        name: row.id.clone(),
        api: api.to_owned(),
        entries: stored_entries(row)?,
        turn: turn_limit(row),
        day: Limit::stored(row.fields.get("dayTokens")).unwrap_or(Limit::Off),
        single: false,
    })
}

/// The limits of one route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub turn: Limit,
    pub day: Limit,
    /// The route is one stored key by its own name: its day is the provider's.
    pub single: bool,
}

/// The limits of a route as they stand now. One that was taken away while a
/// turn runs on it has the ordinary ones.
fn limits_of(rows: &(impl Rows + ?Sized), name: &str) -> Result<Limits, WeftonError> {
    let own = match rows.row(LISTS, name)? {
        Some(row) => Some(row),
        None => match rows.row(PROVIDERS, name)? {
            Some(row) => {
                return Ok(Limits {
                    turn: turn_limit(&row),
                    day: provider_day_limit(&row),
                    single: true,
                });
            }
            None => rows.row(LIMITS, name)?,
        },
    };
    Ok(Limits {
        turn: own
            .as_ref()
            .map_or(Limit::Tokens(DEFAULT_TURN_TOKENS), turn_limit),
        day: own
            .and_then(|row| Limit::stored(row.fields.get("dayTokens")))
            .unwrap_or(Limit::Off),
        single: false,
    })
}

/// Set the limits of a route. Nothing is written that the reader would refuse,
/// and nothing for a route that does not exist.
pub fn set_limits(
    store: &dyn StorePort,
    name: &str,
    turn: Option<Limit>,
    day: Option<Limit>,
) -> Result<Option<Route>, WeftonError> {
    let name = canonical(name);
    let Some(known) = load(store, name)? else {
        return Ok(None);
    };
    transact(store, |batch| {
        let mut place = None;
        for collection in [LISTS, PROVIDERS] {
            if batch.row(collection, name)?.is_some() {
                place = Some(collection);
                break;
            }
        }
        let collection = place.unwrap_or(LIMITS);
        let mut fields = batch.fields(collection, name)?;
        for (field, limit) in [("turnTokens", turn), ("dayTokens", day)] {
            if let Some(limit) = limit {
                fields.insert(field.to_string(), limit.field());
            }
        }
        batch.put(collection, name, Some(fields));
        let limits = limits_of(batch, name)?;
        if collection == LISTS
            && let Some(row) = batch.row(LISTS, name)?
        {
            listed(&row)?;
        }
        let wrong = turn.is_some_and(|turn| turn != limits.turn)
            || day.is_some_and(|day| day != limits.day);
        if wrong {
            return Err(invalid(
                "the new limits cannot be read back; nothing was changed",
                "新的上限無法讀回；未做任何變更",
            ));
        }
        Ok(Some(Route {
            turn: limits.turn,
            day: limits.day,
            ..known.clone()
        }))
    })
}

fn provider_day_limit(row: &StoredRecord) -> Limit {
    Limit::stored(row.fields.get("dayTokens")).unwrap_or(Limit::Tokens(DEFAULT_DAY_TOKENS))
}

fn single(row: &StoredRecord) -> Route {
    Route {
        name: row.id.clone(),
        api: client_api(&row.id),
        entries: vec![(row.id.clone(), text(row, "model").to_owned())],
        turn: turn_limit(row),
        day: provider_day_limit(row),
        single: true,
    }
}

/// Every stored key as one route: known providers in the table's order, then
/// the others by name.
fn all_keys(store: &dyn StorePort) -> Result<Route, WeftonError> {
    all_keys_from_rows(store, store.list(PROVIDERS, &|_| true)?)
}

fn all_keys_from_rows(
    store: &dyn StorePort,
    mut rows: Vec<StoredRecord>,
) -> Result<Route, WeftonError> {
    let table = provider_table()?;
    rows.sort_by_key(|row| {
        let at = table.iter().position(|known| known.id == row.id);
        (at.unwrap_or(usize::MAX), row.id.clone())
    });
    let limits = limits_of(store, ALL_KEYS)?;
    Ok(Route {
        name: ALL_KEYS.to_owned(),
        api: "openai-chat".to_owned(),
        entries: rows
            .iter()
            .filter(|row| name_ok(&row.id) && model_ok(text(row, "model")))
            .map(|row| (row.id.clone(), text(row, "model").to_owned()))
            .take(MAX_ENTRIES)
            .collect(),
        turn: limits.turn,
        day: limits.day,
        single: false,
    })
}

/// One route by name: a named list, a stored key, or all keys.
pub fn load(store: &dyn StorePort, name: &str) -> Result<Option<Route>, WeftonError> {
    let name = canonical(name);
    if !name_ok(name) {
        return Ok(None);
    }
    if let Some(row) = store.get(LISTS, name)? {
        return listed(&row).map(Some);
    }
    if let Some(row) = store.get(PROVIDERS, name)? {
        return Ok(Some(single(&row)));
    }
    if name == ALL_KEYS {
        return all_keys(store).map(|route| (!route.entries.is_empty()).then_some(route));
    }
    Ok(None)
}

/// Every route there is, by name. An unreadable row is left out.
pub fn all(store: &dyn StorePort) -> Result<Vec<Route>, WeftonError> {
    routes_from_rows(
        store,
        store.list(LISTS, &|_| true)?,
        store.list(PROVIDERS, &|_| true)?,
    )
}

/// Inventory for seat reports, bounded independently in each collection.
pub fn all_bounded(store: &dyn StorePort, limit: usize) -> Result<Vec<Route>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let rows = |collection| match store.list_bounded(
        collection,
        &|_| true,
        limit,
        limit.saturating_add(1),
    )? {
        Bounded::Complete(rows) => Ok(rows),
        Bounded::Exceeded { .. } => Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "API route inventory exceeds the list limit / API 路由清冊超過清單上限".into(),
            details: Default::default(),
        }),
    };
    routes_from_rows(store, rows(LISTS)?, rows(PROVIDERS)?)
}

fn routes_from_rows(
    store: &dyn StorePort,
    lists: Vec<StoredRecord>,
    providers: Vec<StoredRecord>,
) -> Result<Vec<Route>, WeftonError> {
    let mut routes: Vec<Route> = lists.iter().filter_map(|row| listed(row).ok()).collect();
    routes.extend(
        providers
            .iter()
            .filter(|row| name_ok(&row.id) && model_ok(text(row, "model")))
            .map(single),
    );
    if !routes.iter().any(|route| route.name == ALL_KEYS) {
        // With one key it would be that key's own route once more.
        let every = all_keys_from_rows(store, providers)?;
        if every.entries.len() > 1 {
            routes.push(every);
        }
    }
    routes.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(routes)
}

/// The day limit of a provider's stored key.
pub fn provider_day(store: &dyn StorePort, provider: &str) -> Result<Limit, WeftonError> {
    provider_day_of(store, provider)
}

fn provider_day_of(rows: &(impl Rows + ?Sized), provider: &str) -> Result<Limit, WeftonError> {
    Ok(rows
        .row(PROVIDERS, provider)?
        .map_or(Limit::Tokens(DEFAULT_DAY_TOKENS), |row| {
            provider_day_limit(&row)
        }))
}

/// What `name` used on the local day of `now` (seconds). Reads only.
pub fn day_use(store: &dyn StorePort, name: &str, now: u64) -> Result<DayUse, WeftonError> {
    let Some(row) = store.get(DAYS, &day_id(name, local_day(now)))? else {
        return Ok(DayUse::default());
    };
    let field = |name: &str| tokens(row.fields.get(name));
    Ok(DayUse {
        // A count that cannot be read stops the route instead of freeing it.
        used: field("used").unwrap_or(u64::MAX),
        cached: field("cached").unwrap_or(0),
        estimated: field("estimated").unwrap_or(0),
        free: field("free").unwrap_or(0),
        cost: field("cost"),
        refused_at: field("refusedAt"),
    })
}

fn day_id(name: &str, day: u64) -> String {
    format!("{name}.{day}")
}

/// A turn found too little left under `limit` today: until the day turns or
/// the limit is raised above it, the account counts as spent.
pub fn refused(
    store: &dyn StorePort,
    name: &str,
    limit: Limit,
    now: u64,
) -> Result<(), WeftonError> {
    let Some(at) = limit.tokens() else {
        return Ok(());
    };
    let id = day_id(name, local_day(now));
    transact(store, |batch| {
        let mut fields = batch.fields(DAYS, &id)?;
        fields.entry("used".into()).or_insert(number(0));
        fields.insert("refusedAt".into(), number(at));
        batch.put(DAYS, &id, Some(fields));
        Ok(())
    })
}

/// The one answer to "may a turn on this route start now".
pub fn answer(store: &dyn StorePort, name: &str, now: u64) -> Result<Answer, WeftonError> {
    let Some(route) = load(store, name)?.filter(|route| !route.entries.is_empty()) else {
        return Ok(Answer::NoRoute);
    };
    let own = !route.single && day_use(store, &route.name, now)?.spent(route.day);
    let mut skipped: Vec<String> = Vec::new();
    for (entry, (provider, model)) in route.entries.iter().enumerate() {
        let out = if free_model(provider, model) {
            None
        } else if own {
            Some(route.name.clone())
        } else {
            let limit = provider_day(store, provider)?;
            day_use(store, provider, now)?
                .spent(limit)
                .then(|| provider.clone())
        };
        match out {
            None => return Ok(Answer::Go { entry, skipped }),
            Some(name) if !skipped.contains(&name) => skipped.push(name),
            Some(_) => {}
        }
    }
    Ok(Answer::WaitDay {
        until: next_local_day(now),
        spent: skipped,
    })
}

fn seconds(now_ms: u64) -> u64 {
    now_ms / 1_000
}

/// Whether `hold` is the day-limit hold managed by [`refresh_hold`].
pub fn is_day_hold(hold: &RuntimeHold) -> bool {
    hold.reason == DAY_HOLD
}

/// Bring the runtime hold of a route in line with [`answer`]: set while
/// nothing is left, cleared as soon as a turn may start again. A hold that
/// something else set stays.
pub fn refresh_hold(
    store: &dyn StorePort,
    name: &str,
    now_ms: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<Answer, WeftonError> {
    let name = canonical(name);
    let answer = answer(store, name, seconds(now_ms))?;
    let key = HoldKey::for_model(RUNTIME, Some(name))?;
    if let Answer::WaitDay { until, .. } = &answer {
        runtime_holds::set(
            store,
            RuntimeHold {
                key,
                set_at: now_ms,
                reason: DAY_HOLD.into(),
                kind: HoldKind::Quota {
                    reset_at: Some(until.saturating_mul(1_000)),
                },
                notice_sent: false,
            },
            "system",
            relay,
        )?;
    } else {
        runtime_holds::load_or_clear_day(store, &key, now_ms, relay, true)?;
    }
    Ok(answer)
}

/// [`refresh_hold`] for every route, and an end to stops a raise has lifted.
pub fn refresh_all(
    store: &dyn StorePort,
    now_ms: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    // Deleted routes no longer appear in the inventory. Recheck their
    // holds through the same answer, including a possible re-creation.
    let mut names: std::collections::BTreeSet<_> = all_bounded(store, 25_600)?
        .into_iter()
        .map(|route| route.name)
        .collect();
    for hold in runtime_holds::peek_all(store, now_ms)? {
        if hold.pool() == RUNTIME && is_day_hold(&hold) {
            names.insert(hold.quota_group().to_owned());
        }
    }
    for name in names {
        refresh_hold(store, &name, now_ms, relay)?;
    }
    clear_lifted_stops(store)
}

fn stop_id(project: &str, agent: &str) -> String {
    format!("{project}.{agent}")
}

/// Record that an agent's turn ended at the turn limit it ran under.
pub fn stop_turn(store: &dyn StorePort, stop: &TurnStop) -> Result<(), WeftonError> {
    let id = stop_id(&stop.project, &stop.agent);
    let string = |value: &str| JsonValue::String(value.to_owned());
    let fields: BTreeMap<String, JsonValue> = [
        ("project".to_string(), string(&stop.project)),
        ("agent".to_string(), string(&stop.agent)),
        ("route".to_string(), string(canonical(&stop.route))),
        ("limit".to_string(), number(stop.limit)),
        ("at".to_string(), number(stop.at)),
    ]
    .into();
    if store.get(STOPS, &id)?.is_some() {
        store.update(STOPS, &id, None, &mut |row| {
            row.fields = fields.clone();
            Ok(Some(row.clone()))
        })?;
    } else {
        store.insert(STOPS, &InsertRecord { id, fields })?;
    }
    Ok(())
}

/// The turns that still wait for a higher turn limit. Reads only.
pub fn turn_stops(store: &dyn StorePort) -> Result<Vec<TurnStop>, WeftonError> {
    waiting_stops(store, &|_| true)
}

/// The stops whose leader has not heard of them yet, of every project.
pub fn untold_stops(store: &dyn StorePort) -> Result<Vec<TurnStop>, WeftonError> {
    waiting_stops(store, &|row| !row.fields.contains_key(TOLD))
}

/// The message about a stop went out. A later stop of the agent is another one.
pub fn told_stop(store: &dyn StorePort, stop: &TurnStop) -> Result<(), WeftonError> {
    let id = stop_id(&stop.project, &stop.agent);
    transact(store, |batch| {
        let mut fields = batch.fields(STOPS, &id)?;
        if tokens(fields.get("at")) == Some(stop.at) {
            fields.insert(TOLD.into(), JsonValue::Bool(true));
            batch.put(STOPS, &id, Some(fields));
        }
        Ok(())
    })
}

fn waiting_stops(
    store: &dyn StorePort,
    which: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<TurnStop>, WeftonError> {
    let mut waiting = Vec::new();
    for row in store.list(STOPS, which)? {
        let stop = TurnStop {
            project: text(&row, "project").to_owned(),
            agent: text(&row, "agent").to_owned(),
            route: text(&row, "route").to_owned(),
            limit: tokens(row.fields.get("limit")).unwrap_or(0),
            at: tokens(row.fields.get("at")).unwrap_or(0),
        };
        if load(store, &stop.route)?.is_some_and(|route| !route.turn.above(stop.limit)) {
            waiting.push(stop);
        }
    }
    Ok(waiting)
}

/// Forget the stops whose route has a higher limit now, or is gone.
fn clear_lifted_stops(store: &dyn StorePort) -> Result<(), WeftonError> {
    let waiting = turn_stops(store)?;
    for row in store.list(STOPS, &|_| true)? {
        if !waiting
            .iter()
            .any(|stop| stop_id(&stop.project, &stop.agent) == row.id)
        {
            store.delete(STOPS, &row.id, None)?;
        }
    }
    Ok(())
}

/// The stop of one agent on one route, while it lasts.
pub fn turn_stop_of(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    route: &str,
) -> Result<Option<TurnStop>, WeftonError> {
    Ok(turn_stops(store)?.into_iter().find(|stop| {
        stop.project == project && stop.agent == agent && stop.route == canonical(route)
    }))
}

/// The command that raises a day or turn limit.
pub fn raise_command(name: &str, flag: &str, limit: u64) -> String {
    let suggest = limit.saturating_mul(2).min(MAX_LIMIT);
    wefton_foundation::next_command::PrintedCommand::wefton(&["api-route", "route-limits"])
        .flag("route", name)
        .arg(format!("--{flag}"))
        .arg(suggest.to_string())
        .flag_raw("actor", "<you>")
        .to_string()
}

/// A day account at 80 percent or more of the limit set in wefton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub name: String,
    pub used: u64,
    pub limit: u64,
    pub until: u64,
    pub raise: String,
    /// The same for one name, day and limit: one notice a day, and one more
    /// after a raise.
    pub key: String,
}

impl Notice {
    pub fn text(&self) -> (String, String) {
        let Self {
            name,
            used,
            limit,
            until,
            raise,
            ..
        } = self;
        let percent = u128::from(*used) * 100 / u128::from(*limit).max(1);
        let day = wefton_foundation::local_time::day_text(local_day(until.saturating_sub(1)));
        let until = local_text(*until);
        (
            format!(
                "route {name} has used {percent}% of the limit set in wefton: {used} of {limit} tokens on {day}. The day turns at {until}. Raise it: {raise}"
            ),
            format!(
                "路由 {name} 已用掉 wefton 所設上限的 {percent}%：{day} 已用 {used} / {limit} token；{until} 換日。調高：{raise}"
            ),
        )
    }
}

/// Whether a day is at 80 percent of its limit or more.
fn near(used: u64, limit: u64) -> bool {
    u128::from(used) * 5 >= u128::from(limit) * 4
}

/// The notice of one account, when its day is that far spent.
pub fn notice_of(name: &str, used: u64, limit: Limit, now: u64) -> Option<Notice> {
    let limit = limit.tokens().filter(|limit| near(used, *limit))?;
    Some(Notice {
        name: name.to_owned(),
        used,
        limit,
        until: next_local_day(now),
        raise: raise_command(name, "day-tokens", limit),
        key: format!("api-route-80:{name}:{}:{limit}", local_day(now)),
    })
}

/// Who tells of an account, and whether the message went out.
const TOLD: &str = "told";

/// Who sends the notice of an account: the agent whose turn crossed the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Teller {
    pub project: String,
    pub agent: String,
}

impl Teller {
    fn mark(&self) -> JsonValue {
        JsonValue::Object(
            [
                (
                    "project".to_string(),
                    JsonValue::String(self.project.clone()),
                ),
                ("agent".to_string(), JsonValue::String(self.agent.clone())),
            ]
            .into(),
        )
    }

    fn of(mark: &JsonValue) -> Option<Self> {
        let JsonValue::Object(fields) = mark else {
            return None;
        };
        match (fields.get("project"), fields.get("agent")) {
            (Some(JsonValue::String(project)), Some(JsonValue::String(agent))) => Some(Self {
                project: project.clone(),
                agent: agent.clone(),
            }),
            _ => None,
        }
    }
}

fn marks(fields: &BTreeMap<String, JsonValue>) -> BTreeMap<String, JsonValue> {
    match fields.get(TOLD) {
        Some(JsonValue::Object(marks)) => marks.clone(),
        _ => BTreeMap::new(),
    }
}

/// Keep who crossed the line of an account, unless somebody did before.
fn mark_crossed(fields: &mut BTreeMap<String, JsonValue>, limit: Limit, teller: &Teller) {
    let used = tokens(fields.get("used")).unwrap_or(0);
    let Some(limit) = limit.tokens().filter(|limit| near(used, *limit)) else {
        return;
    };
    let mut marks = marks(fields);
    marks
        .entry(limit.to_string())
        .or_insert_with(|| teller.mark());
    fields.insert(TOLD.into(), JsonValue::Object(marks));
}

/// Whether the project of `teller` is the one to send this notice now: the
/// first that asks is, until [`told`] says that the message went out.
pub fn to_tell(
    store: &dyn StorePort,
    notice: &Notice,
    teller: &Teller,
    now: u64,
) -> Result<bool, WeftonError> {
    let id = day_id(&notice.name, local_day(now));
    transact(store, |batch| {
        let mut fields = batch.fields(DAYS, &id)?;
        let mut marks = marks(&fields);
        let limit = notice.limit.to_string();
        if let Some(mark) = marks.get(&limit) {
            return Ok(Teller::of(mark).is_some_and(|first| first.project == teller.project));
        }
        marks.insert(limit, teller.mark());
        fields.insert(TOLD.into(), JsonValue::Object(marks));
        batch.put(DAYS, &id, Some(fields));
        Ok(true)
    })
}

/// The notices of today that did not go out yet, of every project.
pub fn untold(store: &dyn StorePort, now: u64) -> Result<Vec<(Teller, Notice)>, WeftonError> {
    let today = format!(".{}", local_day(now));
    let mut due = Vec::new();
    for row in store.list(DAYS, &|row| row.id.ends_with(&today))? {
        let name = row.id.trim_end_matches(&today);
        for (limit, mark) in marks(&row.fields) {
            let Some(teller) = Teller::of(&mark) else {
                continue;
            };
            let used = tokens(row.fields.get("used")).unwrap_or(0);
            // After a raise the old line is no news any more.
            let current = limits_of(store, name)?.day;
            if current.text() == limit {
                due.extend(notice_of(name, used, current, now).map(|notice| (teller, notice)));
            }
        }
    }
    Ok(due)
}

/// The notice went out.
pub fn told(store: &dyn StorePort, notice: &Notice, now: u64) -> Result<(), WeftonError> {
    let id = day_id(&notice.name, local_day(now));
    transact(store, |batch| {
        let mut fields = batch.fields(DAYS, &id)?;
        if let Some(JsonValue::Object(marks)) = fields.get_mut(TOLD) {
            marks.insert(notice.limit.to_string(), JsonValue::Bool(true));
        }
        batch.put(DAYS, &id, Some(fields));
        Ok(())
    })
}

/// The notices due for a route and the providers behind it.
pub fn notices(store: &dyn StorePort, name: &str, now: u64) -> Result<Vec<Notice>, WeftonError> {
    let Some(route) = load(store, name)? else {
        return Ok(Vec::new());
    };
    let mut due = Vec::new();
    due.extend(notice_of(
        &route.name,
        day_use(store, &route.name, now)?.used,
        route.day,
        now,
    ));
    if !route.single {
        let mut seen = std::collections::BTreeSet::new();
        for (provider, _) in &route.entries {
            if seen.insert(provider) {
                due.extend(notice_of(
                    provider,
                    day_use(store, provider, now)?.used,
                    provider_day(store, provider)?,
                    now,
                ));
            }
        }
    }
    Ok(due)
}

/// Whether a provider's answers for a model name cached input; `None` is not
/// known yet. Once seen it stays yes; no needs several answers large enough to
/// be cached, over however many turns.
pub fn cache_reported(
    store: &dyn StorePort,
    provider: &str,
    model: &str,
) -> Result<Option<bool>, WeftonError> {
    let fields = cache_fields(store, &cache_id(provider, model))?;
    let count = |name: &str| tokens(fields.get(name)).unwrap_or(0);
    Ok(if count("named") > 0 {
        Some(true)
    } else {
        (count("silent") >= CACHE_EVIDENCE).then_some(false)
    })
}

/// Keep what one usage report showed about cached input.
fn learn_in(
    batch: &Batch<'_>,
    provider: &str,
    model: &str,
    used: &Used,
) -> Result<(), WeftonError> {
    let field = if used.cache_read.is_some() {
        "named"
    } else if used.input >= CACHEABLE_INPUT {
        "silent"
    } else {
        return Ok(());
    };
    let id = cache_id(provider, model);
    let mut fields = cache_fields(batch, &id)?;
    // Enough is known: the row is left alone from here on.
    let enough = if field == "named" { 1 } else { CACHE_EVIDENCE };
    let count = tokens(fields.get(field)).unwrap_or(0);
    if count >= enough {
        return Ok(());
    }
    fields.insert("provider".into(), JsonValue::String(provider.to_owned()));
    fields.insert("model".into(), JsonValue::String(model.to_owned()));
    fields.insert(field.into(), number(count + 1));
    batch.put(CACHE, &id, Some(fields));
    Ok(())
}

/// Keep what a check found: whether the provider names cached input.
pub fn learn_cache(
    store: &dyn StorePort,
    provider: &str,
    model: &str,
    named: bool,
) -> Result<(), WeftonError> {
    let used = Used {
        input: CACHEABLE_INPUT,
        cache_read: named.then_some(0),
        ..Used::default()
    };
    transact(store, |batch| {
        for _ in 0..CACHE_EVIDENCE {
            learn_in(batch, provider, model, &used)?;
        }
        Ok(())
    })
}

/// What a provider that names no cached input means for the turns of a route.
/// `None` when nothing would stop them.
pub fn no_cache_text(route: &Route, provider: &str, model: &str) -> Option<(String, String)> {
    let limit = route.turn.tokens()?;
    let name = &route.name;
    let raise = raise_command(name, "turn-tokens", limit);
    Some((
        format!(
            "{provider}/{model}: this provider does not report cached input: every step counts in full. An ordinary coding turn counts about 3000000 tokens there; the turn limit of route {name} is {limit}. Raise it: {raise}"
        ),
        format!(
            "{provider}/{model}：此供應商不回報快取輸入：每一步都全額計算。一般的程式回合在此約計 3000000 token；路由 {name} 的每回合上限為 {limit}。調高：{raise}"
        ),
    ))
}

/// The first entry of a route whose provider names no cached input, in words.
pub fn no_cache_of(
    store: &dyn StorePort,
    route: &Route,
) -> Result<Option<(String, String)>, WeftonError> {
    for (provider, model) in &route.entries {
        if !free_model(provider, model) && cache_reported(store, provider, model)? == Some(false) {
            return Ok(no_cache_text(route, provider, model));
        }
    }
    Ok(None)
}

/// The refusal while a route waits, in the shape of every other spent quota.
pub fn wait_error(name: &str, until: u64, spent: &[String]) -> WeftonError {
    let at = local_text(until);
    let names = spent.join(", ");
    let first = spent.first().map_or(name, String::as_str);
    let raise =
        wefton_foundation::next_command::PrintedCommand::wefton(&["api-route", "route-limits"])
            .flag("route", first)
            .flag_raw("day-tokens", "<n|off>")
            .flag_raw("actor", "<you>");
    held(
        name,
        Some(until.saturating_mul(1_000)),
        format!(
            "route {name} waits: the limit set in wefton ({names}) is used up for today. It goes on by itself at {at}, or as soon as a limit is raised: {raise}"
        ),
        format!(
            "路由 {name} 等待中：wefton 所設的今日上限已用完（{names}）。{at} 會自動繼續，或在調高上限後立即繼續：{raise}"
        ),
    )
}

/// The refusal of an agent whose turn ended at the turn limit.
pub fn stop_error(stop: &TurnStop) -> WeftonError {
    let raise = raise_command(&stop.route, "turn-tokens", stop.limit);
    let TurnStop {
        agent,
        route,
        limit,
        ..
    } = stop;
    let mut error = held(
        route,
        None,
        format!(
            "{agent} stopped at the turn limit of route {route} set in wefton ({limit} tokens). Its work and conversation stay; it goes on by itself once the limit is raised: {raise}"
        ),
        format!(
            "{agent} 已達 wefton 所設路由 {route} 的每回合上限（{limit} token）。成果與對話都保留；調高上限後會自動繼續：{raise}"
        ),
    );
    let episode = format!("{agent}:{limit}:{}", stop.at);
    error
        .details
        .insert("episode".into(), JsonValue::String(episode));
    error
}

fn held(route: &str, until_ms: Option<u64>, en: String, zh: String) -> WeftonError {
    let string = |value: &str| JsonValue::String(value.to_owned());
    let mut details: BTreeMap<String, JsonValue> = [
        ("reason".to_string(), string("runtime_quota_held")),
        ("pool".to_string(), string(RUNTIME)),
        ("quota_group".to_string(), string(route)),
        ("window".to_string(), string("api-route")),
    ]
    .into();
    if let Some(until) = until_ms {
        details.insert("next_eligible_ms".into(), number(until));
        details.insert("reset_at_ms".into(), number(until));
    }
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("{en} / {zh}"),
        details,
    }
}
