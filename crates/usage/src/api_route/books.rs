//! The accounts of API-key routes: what every request reserves and what its
//! end books. One transaction holds the day of the route, the day of the
//! provider, the turn's own row and the open attempt, and it checks the
//! limits as they stand at that moment. Whatever ends early, by a crash too,
//! leaves its attempt open in the turn's row; [`settle_dead`] books it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::BuildHasher;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::local_time::local_day;
use wefton_state_ports::store::{AuditedChange, InsertRecord, ReadRow, StorePort, StoredRecord};

use super::{CACHE, DAYS, Limit, Limits, day_id, limits_of, number, text, tokens};

/// One row per running turn, with its open attempts and what it used by day.
pub const TURNS: &str = "api-route-turns";
/// How long the row of a turn that never got a record of its own is kept.
const KEEP_DAYS: u64 = 100;
/// Tries of one transaction while others change the same rows.
const TRIES: u32 = 200;

type Fields = BTreeMap<String, JsonValue>;

/// Where a reader takes its rows from.
pub(super) trait Rows {
    fn row(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError>;
}

impl Rows for dyn StorePort + '_ {
    fn row(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.get(collection, id)
    }
}

#[derive(Default)]
struct Touched {
    /// The version each row had when it was read.
    read: BTreeMap<(String, String), Option<u64>>,
    /// `None` deletes the row.
    write: BTreeMap<(String, String), Option<Fields>>,
}

/// Reads and writes that become one transaction, or none.
pub(super) struct Batch<'a> {
    store: &'a dyn StorePort,
    touched: RefCell<Touched>,
}

impl Rows for Batch<'_> {
    fn row(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let key = (collection.to_owned(), id.to_owned());
        let written = self.touched.borrow().write.get(&key).cloned();
        if let Some(fields) = written {
            return Ok(fields.map(|fields| StoredRecord {
                id: id.to_owned(),
                version: 0,
                fields,
            }));
        }
        let row = self.store.get(collection, id)?;
        let version = row.as_ref().map(|row| row.version);
        self.touched.borrow_mut().read.entry(key).or_insert(version);
        Ok(row)
    }
}

impl Batch<'_> {
    pub(super) fn fields(&self, collection: &str, id: &str) -> Result<Fields, WeftonError> {
        Ok(self
            .row(collection, id)?
            .map(|row| row.fields)
            .unwrap_or_default())
    }

    /// Write a row that was read before.
    pub(super) fn put(&self, collection: &str, id: &str, fields: Option<Fields>) {
        self.touched
            .borrow_mut()
            .write
            .insert((collection.to_owned(), id.to_owned()), fields);
    }

    fn commit(self) -> Result<(), WeftonError> {
        let Touched { mut read, write } = self.touched.into_inner();
        let changes: Vec<AuditedChange> = write
            .into_iter()
            .filter_map(|((collection, id), fields)| {
                let version = read.remove(&(collection.clone(), id.clone())).flatten();
                match (version, fields) {
                    (Some(version), Some(fields)) => Some(AuditedChange::Replace {
                        collection,
                        record: StoredRecord {
                            id,
                            version,
                            fields,
                        },
                    }),
                    (None, Some(fields)) => Some(AuditedChange::Insert {
                        collection,
                        record: InsertRecord { id, fields },
                    }),
                    (Some(version), None) => Some(AuditedChange::Delete {
                        collection,
                        id,
                        version,
                    }),
                    (None, None) => None,
                }
            })
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        let read: Vec<ReadRow> = read
            .into_iter()
            .map(|((collection, id), version)| ReadRow {
                collection,
                id,
                version,
            })
            .collect();
        self.store.commit_batch_reading(&read, &changes)?;
        Ok(())
    }
}

/// Run `step` on fresh rows until nothing it read or wrote changed meanwhile.
pub(super) fn transact<T>(
    store: &dyn StorePort,
    mut step: impl FnMut(&Batch<'_>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let mut tried = 0;
    loop {
        let batch = Batch {
            store,
            touched: RefCell::default(),
        };
        let value = step(&batch)?;
        match batch.commit() {
            Ok(()) => return Ok(value),
            Err(error) if error.code == ErrorCode::Conflict && tried < TRIES => {
                tried += 1;
                // Uneven steps, so that two that met do not meet again.
                let uneven = std::collections::hash_map::RandomState::new().hash_one(tried);
                let wait = 1 + uneven % 11;
                std::thread::sleep(std::time::Duration::from_millis(wait));
            }
            Err(error) => return Err(error),
        }
    }
}

/// The process whose relay runs a turn: its number, and what tells it from a
/// later process with the same number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runner {
    pub pid: u32,
    pub started: String,
}

/// One turn's row, by its id.
#[derive(Debug, Clone)]
pub struct Book {
    pub id: String,
    pub route: String,
    pub runner: Runner,
    /// Limits given by the caller instead of the stored ones.
    pub fixed: Option<Limits>,
}

/// What an attempt asks for.
#[derive(Debug, Clone, Copy)]
pub struct Reserve<'a> {
    pub attempt: u64,
    pub provider: &'a str,
    pub model: &'a str,
    pub input: u64,
    pub want: u64,
    /// What the turn holds and has used already.
    pub taken: u64,
    pub free: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reserved {
    pub limited: bool,
    pub tokens: u64,
    pub day: u64,
}

/// The limit that leaves too little for an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spent {
    Turn(u64),
    RouteDay(u64),
    ProviderDay(u64),
}

/// How much of `want` a limit still allows.
fn within(limit: Limit, used: u64, want: u64) -> u64 {
    limit
        .tokens()
        .map_or(want, |limit| want.min(limit.saturating_sub(used)))
}

fn used_of(fields: &Fields) -> u64 {
    // A row without a count is new; a count that cannot be read stops the
    // route instead of freeing it.
    fields
        .get("used")
        .map_or(0, |used| tokens(Some(used)).unwrap_or(u64::MAX))
}

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn object(value: Option<&JsonValue>) -> Fields {
    match value {
        Some(JsonValue::Object(fields)) => fields.clone(),
        _ => Fields::new(),
    }
}

fn names(value: Option<&JsonValue>) -> Vec<String> {
    match value {
        Some(JsonValue::Array(names)) => names
            .iter()
            .filter_map(|name| match name {
                JsonValue::String(name) => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Reserve one attempt under the limits as they stand now. The attempt stays
/// open in the turn's row until [`settle`] or [`settle_dead`] books its end.
pub fn reserve(
    store: &dyn StorePort,
    book: &Book,
    ask: &Reserve<'_>,
    now: u64,
) -> Result<Result<Reserved, Spent>, WeftonError> {
    let day = local_day(now);
    transact(store, |batch| {
        let limits = match book.fixed {
            Some(limits) => limits,
            None => limits_of(batch, &book.route)?,
        };
        let mut got = 0;
        let mut limited = !ask.free && (limits.turn != Limit::Off || limits.day != Limit::Off);
        let mut accounts = vec![book.route.clone()];
        if !limits.single && ask.provider != book.route {
            accounts.push(ask.provider.to_owned());
        }
        if !ask.free {
            let need = ask.input.saturating_add(1);
            got = within(limits.turn, ask.taken, ask.want);
            if got < need {
                return Ok(Err(Spent::Turn(limits.turn.tokens().unwrap_or(u64::MAX))));
            }
            for (at, name) in accounts.iter().enumerate() {
                let limit = match (at, book.fixed) {
                    (0, _) => limits.day,
                    (_, Some(_)) => Limit::Off,
                    (_, None) => super::provider_day_of(batch, name)?,
                };
                limited |= limit != Limit::Off;
                got = within(
                    limit,
                    used_of(&batch.fields(DAYS, &day_id(name, day))?),
                    got,
                );
                if got < need {
                    let limit = limit.tokens().unwrap_or(u64::MAX);
                    return Ok(Err(if at == 0 {
                        Spent::RouteDay(limit)
                    } else {
                        Spent::ProviderDay(limit)
                    }));
                }
            }
            for name in &accounts {
                let id = day_id(name, day);
                let mut fields = batch.fields(DAYS, &id)?;
                let used = used_of(&fields).saturating_add(got);
                fields.insert("used".into(), number(used));
                batch.put(DAYS, &id, Some(fields));
            }
        }
        let mut turn = batch.fields(TURNS, &book.id)?;
        if turn.is_empty() {
            turn = new_turn(book, now);
        }
        let mut open = object(turn.get("open"));
        open.insert(
            ask.attempt.to_string(),
            JsonValue::Object(
                [
                    ("provider".to_string(), string(ask.provider)),
                    ("model".to_string(), string(ask.model)),
                    ("day".to_string(), number(day)),
                    ("reserved".to_string(), number(got)),
                    ("input".to_string(), number(ask.input)),
                    (
                        "accounts".to_string(),
                        JsonValue::Array(accounts.iter().map(|name| string(name)).collect()),
                    ),
                ]
                .into(),
            ),
        );
        turn.insert("open".into(), JsonValue::Object(open));
        batch.put(TURNS, &book.id, Some(turn));
        Ok(Ok(Reserved {
            tokens: got,
            day,
            limited,
        }))
    })
}

fn new_turn(book: &Book, now: u64) -> Fields {
    [
        ("route".to_string(), string(&book.route)),
        ("pid".to_string(), number(book.runner.pid.into())),
        ("started".to_string(), string(&book.runner.started)),
        ("at".to_string(), number(now)),
    ]
    .into()
}

/// What an ended attempt used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    /// The tokens that count toward the limits.
    pub counted: u64,
    pub requests: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub estimated: u64,
    pub free: u64,
    pub cost: Option<u64>,
    /// The provider sent a usage report.
    pub reported: bool,
}

/// Add to a count; a figure nobody named stays absent.
fn add(fields: &mut Fields, name: &str, more: Option<u64>) {
    if let Some(more) = more {
        let before = tokens(fields.get(name)).unwrap_or(0);
        fields.insert(name.into(), number(before.saturating_add(more)));
    }
}

fn field_text(fields: &Fields, name: &str) -> String {
    match fields.get(name) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

fn some(tokens: u64) -> Option<u64> {
    (tokens > 0).then_some(tokens)
}

/// Book the end of one attempt. An attempt that is not open any more was
/// booked already: nothing happens a second time.
pub fn settle(
    store: &dyn StorePort,
    book: &str,
    attempt: u64,
    used: &Used,
) -> Result<(), WeftonError> {
    transact(store, |batch| {
        let mut turn = batch.fields(TURNS, book)?;
        settle_in(batch, &mut turn, &attempt.to_string(), Some(used))?;
        if !turn.is_empty() {
            batch.put(TURNS, book, Some(turn));
        }
        Ok(())
    })
}

/// `used` is `None` when nobody saw the end: the whole reservation counts.
fn settle_in(
    batch: &Batch<'_>,
    turn: &mut Fields,
    attempt: &str,
    used: Option<&Used>,
) -> Result<(), WeftonError> {
    let mut open = object(turn.get("open"));
    let Some(JsonValue::Object(was)) = open.remove(attempt) else {
        return Ok(());
    };
    turn.insert("open".into(), JsonValue::Object(open));
    let reserved = tokens(was.get("reserved")).unwrap_or(0);
    let input = tokens(was.get("input")).unwrap_or(0).min(reserved);
    let unseen = Used {
        counted: reserved,
        input,
        output: reserved - input,
        estimated: reserved,
        ..Used::default()
    };
    let used = used.unwrap_or(&unseen);
    let day = tokens(was.get("day")).unwrap_or(0);
    for name in names(was.get("accounts")) {
        let id = day_id(&name, day);
        let mut fields = batch.fields(DAYS, &id)?;
        let before = used_of(&fields);
        if before != u64::MAX {
            let now = before.saturating_sub(reserved).saturating_add(used.counted);
            fields.insert("used".into(), number(now));
        }
        add(&mut fields, "cached", used.cache_read.and_then(some));
        if used.free == 0 {
            add(&mut fields, "estimated", some(used.estimated));
        }
        add(&mut fields, "free", some(used.free));
        add(&mut fields, "cost", used.cost);
        // Who crossed the line is kept with the account itself: whatever
        // happens to this process, a later round still tells its leader.
        let teller = super::Teller {
            project: field_text(turn, "project"),
            agent: field_text(turn, "agent"),
        };
        if !teller.project.is_empty() {
            let limit = limits_of(batch, &name)?.day;
            super::mark_crossed(&mut fields, limit, &teller);
        }
        batch.put(DAYS, &id, Some(fields));
    }
    let (Some(JsonValue::String(provider)), Some(JsonValue::String(model))) =
        (was.get("provider"), was.get("model"))
    else {
        return Ok(());
    };
    if *used != Used::default() {
        let mut lines = match turn.remove("used") {
            Some(JsonValue::Array(lines)) => lines,
            _ => Vec::new(),
        };
        let at = lines.iter().position(|line| {
            matches!(line, JsonValue::Object(line)
                if line.get("provider") == Some(&string(provider))
                    && line.get("model") == Some(&string(model))
                    && tokens(line.get("day")) == Some(day))
        });
        let mut line = match at.map(|at| lines.remove(at)) {
            Some(JsonValue::Object(line)) => line,
            _ => [
                ("provider".to_string(), string(provider)),
                ("model".to_string(), string(model)),
                ("day".to_string(), number(day)),
            ]
            .into(),
        };
        for (name, more) in [
            ("requests", Some(used.requests)),
            ("tokensIn", Some(used.input)),
            ("tokensOut", Some(used.output)),
            ("tokensCacheRead", used.cache_read),
            ("tokensCacheWrite", used.cache_write),
            ("tokensEstimated", Some(used.estimated)),
            ("cost", used.cost),
        ] {
            add(&mut line, name, more);
        }
        lines.insert(at.unwrap_or(lines.len()), JsonValue::Object(line));
        turn.insert("used".into(), JsonValue::Array(lines));
    }
    if used.reported {
        super::learn_in(batch, provider, model, used)?;
    }
    Ok(())
}

/// Retries can share the same message. Only the host turn id identifies
/// which receipt can replace these numbers.
pub fn name_turn(
    store: &dyn StorePort,
    book: &Book,
    project: &str,
    agent: &str,
    turn_id: &str,
    messages: &[String],
    now: u64,
) -> Result<(), WeftonError> {
    transact(store, |batch| {
        let mut turn = batch.fields(TURNS, &book.id)?;
        if turn.is_empty() {
            turn = new_turn(book, now);
        }
        turn.insert("project".into(), string(project));
        turn.insert("agent".into(), string(agent));
        turn.insert("turnId".into(), string(turn_id));
        turn.insert(
            "messages".into(),
            JsonValue::Array(messages.iter().map(|id| string(id)).collect()),
        );
        batch.put(TURNS, &book.id, Some(turn));
        Ok(())
    })
}

fn turn_rows(
    store: &dyn StorePort,
    max_matches: usize,
    keep: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    match store.list_bounded(TURNS, keep, max_matches, crate::scorecard::MAX_TURN_SCANNED)? {
        Bounded::Complete(rows) => Ok(rows),
        Bounded::Exceeded { .. } => Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "Too many unsettled API turns / 尚未結算的 API 回合過多".into(),
            details: Default::default(),
        }),
    }
}

/// The turn's own record has the numbers now: its row here goes. One with an
/// open attempt stays until that is booked.
pub fn recorded(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    turn_id: &str,
) -> Result<(), WeftonError> {
    for row in turn_rows(store, crate::scorecard::MAX_TURN_SCANNED, &|row| {
        text(row, "project") == project
            && text(row, "agent") == agent
            && text(row, "turnId") == turn_id
    })? {
        drop_settled(store, &row.id)?;
    }
    Ok(())
}

/// Take away a turn's row unless an attempt is still open in it.
pub fn drop_settled(store: &dyn StorePort, book: &str) -> Result<(), WeftonError> {
    transact(store, |batch| {
        let turn = batch.fields(TURNS, book)?;
        if object(turn.get("open")).is_empty() {
            batch.put(TURNS, book, None);
        }
        Ok(())
    })
}

/// Book every attempt whose process is gone: nobody saw its end, so its whole
/// reservation counts, as an estimate, on its day and in its turn. `alive`
/// says whether the process with this number is still the same one.
pub fn settle_dead(
    store: &dyn StorePort,
    alive: &dyn Fn(&Runner) -> bool,
    now: u64,
) -> Result<(), WeftonError> {
    let old = now.saturating_sub(KEEP_DAYS * 86_400);
    for row in turn_rows(store, crate::scorecard::MAX_TURN_SCANNED, &|_| true)? {
        let open = !object(row.fields.get("open")).is_empty();
        let named = !text(&row, "project").is_empty();
        let stale = tokens(row.fields.get("at")).unwrap_or(0) < old;
        if !open && named && !stale {
            continue;
        }
        let runner = Runner {
            pid: tokens(row.fields.get("pid"))
                .and_then(|pid| u32::try_from(pid).ok())
                .unwrap_or(0),
            started: text(&row, "started").to_owned(),
        };
        if alive(&runner) {
            continue;
        }
        transact(store, |batch| {
            let mut turn = batch.fields(TURNS, &row.id)?;
            for attempt in object(turn.get("open")).keys() {
                settle_in(batch, &mut turn, attempt, None)?;
            }
            // A turn nobody can look up has nothing left to say.
            let kept = (named && !stale && !turn.is_empty()).then_some(turn);
            batch.put(TURNS, &row.id, kept);
            Ok(())
        })?;
    }
    Ok(())
}

/// A turn whose numbers are still only here: it runs, or its process ended
/// before the turn was recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct UnrecordedTurn {
    pub turn_id: String,
    pub agent: String,
    pub route: String,
    pub messages: Vec<String>,
    /// Lines in the shape a turn's record has them.
    pub used: Vec<JsonValue>,
}

pub fn unrecorded(
    store: &dyn StorePort,
    project: &str,
) -> Result<Vec<UnrecordedTurn>, WeftonError> {
    let rows = turn_rows(store, crate::scorecard::MAX_TURN_ROWS, &|row| {
        text(row, "project") == project
    })?;
    Ok(rows
        .into_iter()
        .map(|row| UnrecordedTurn {
            turn_id: text(&row, "turnId").to_owned(),
            agent: text(&row, "agent").to_owned(),
            route: text(&row, "route").to_owned(),
            messages: names(row.fields.get("messages")),
            used: match row.fields.get("used") {
                Some(JsonValue::Array(lines)) => lines.clone(),
                _ => Vec::new(),
            },
        })
        .collect())
}

/// The row that keeps what a provider's answers showed for one model.
pub(super) fn cache_id(provider: &str, model: &str) -> String {
    let model = wefton_foundation::sha256_hex(model.as_bytes());
    format!("{provider}.{}", &model[..16])
}

pub(super) fn cache_fields(rows: &(impl Rows + ?Sized), id: &str) -> Result<Fields, WeftonError> {
    Ok(rows
        .row(CACHE, id)?
        .map(|row| row.fields)
        .unwrap_or_default())
}
