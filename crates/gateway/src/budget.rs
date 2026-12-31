//! Token limits of one launch, built by construction.
//!
//! The request that goes out is built new from typed fields (one struct
//! per format below): everything the agent sent that is not on the
//! format's allowed list is refused by name, the output limit is one
//! number written into the one field the upstream format has, `n` is 1
//! or refused, streams always ask for their usage, and only function
//! tools go out.
//!
//! One attempt (one provider, one sending) is one reservation: an
//! [`AttemptReservation`] made in the handler after the caller is known,
//! travelling with the answer to the place that reads its last byte,
//! whatever its content type says. Nobody chooses how the attempt ends:
//! every site records the facts it saw ([`AttemptReservation::sent`],
//! `status`, `answer_bytes`, `usage`, `complete`), and one pure function
//! ([`settle`]) decides the charge from those facts alone, once, in
//! `Drop` or at an explicit `finish`. A cancelled request is a normal
//! end with the facts it has. A free entry has no reservation of cost
//! and never touches a paid one's. Every attempt is opened and settled in
//! the host's [`Books`], which hold the limits as they stand at that moment.
//!
//! A refusal because of a limit is one thing: 403 `token_limit_reached`
//! naming which limit, its number and the command that raises it. The
//! handler decides it once, at the end of the entry loop, and only then
//! marks the budget refused: [`TurnBudget::mark_refused`].

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};

use crate::config::ApiFormat;

/// The refusal's stable code. It is not a fault to retry.
pub const LIMIT_REACHED: &str = "token_limit_reached";
/// Output ceiling taken for a request that names none.
pub const DEFAULT_OUTPUT: u64 = 8192;
/// The most output one request can reserve, whatever number it names.
const MAX_ASKED: u64 = 1 << 32;

/// The host's durable account of what turns use. It is asked anew for every
/// attempt, so a limit that was lowered or raised counts from the next
/// request on, and it keeps every open attempt until its end is booked.
pub trait Books: Send + Sync {
    /// Reserve tokens for one attempt under the limits as they stand now.
    fn open(&self, ask: &Ask<'_>) -> Result<Grant, NotAdmitted>;
    /// Book the end of an attempt [`Books::open`] admitted.
    fn settle(&self, ended: &Ended<'_>);
    /// The turn got no answer because this account had too little left.
    fn refused(&self, _limit: &AdmitFail) {}
}

/// What one attempt asks for.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    /// Counts the attempts of one launch.
    pub attempt: u64,
    pub provider: &'a str,
    pub model: &'a str,
    /// The input estimate; less than this and one token more is no use.
    pub input: u64,
    /// The input estimate and the whole output the request may have.
    pub want: u64,
    /// What the turn holds and has used already.
    pub taken: u64,
    /// It costs nothing: no limit applies.
    pub free: bool,
}

/// What an attempt may spend, and the day it is booked on: one that ends
/// after midnight still corrects the day that took it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    pub limited: bool,
    pub tokens: u64,
    pub day: u64,
}

/// Why an attempt may not be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAdmitted {
    Limit(AdmitFail),
    /// The account could not be read or written: nothing goes out uncounted.
    NoBooks,
}

/// One ended attempt for the books.
#[derive(Debug, Clone, Copy)]
pub struct Ended<'a> {
    pub attempt: u64,
    pub provider: &'a str,
    pub model: &'a str,
    /// The day of its [`Grant`].
    pub day: u64,
    pub reserved: u64,
    /// The tokens of the reservation that stay counted.
    pub keep: u64,
    /// What it used, request by request count included.
    pub sums: Totals,
    /// Tokens of an entry that costs nothing: shown, never counted.
    pub free: u64,
    /// The provider's usage report came whole.
    pub reported: bool,
}

/// What the requests of one launch used, as the answers reported it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub requests: u64,
    /// Input that was not read from a cache.
    pub input: u64,
    pub output: u64,
    /// `None` until a provider names the figure: unknown is never 0.
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    /// Tokens counted from an estimate (a whole answer that reported
    /// nothing, the missing fields of a partial report, or a reservation
    /// kept because nobody saw the end); they are part of
    /// `input`/`output` and also named here.
    pub estimated: u64,
    /// The cost the providers themselves reported, in billionths of their
    /// unit; `None` when none did.
    pub cost: Option<u64>,
}

impl Totals {
    /// The tokens that count toward a limit: everything but cached reads.
    pub fn counted(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_write.unwrap_or(0))
    }

    fn add(&mut self, charge: &Charge) {
        self.requests += u64::from(charge.served);
        self.input = self.input.saturating_add(charge.input);
        self.output = self.output.saturating_add(charge.output);
        self.cache_read = known_sum(self.cache_read, charge.cache_read);
        self.cache_write = known_sum(self.cache_write, charge.cache_write);
        self.estimated = self.estimated.saturating_add(charge.estimated);
        self.cost = known_sum(self.cost, charge.cost);
    }
}

fn known_sum(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.saturating_add(right)),
        (left, right) => left.or(right),
    }
}

/// What one ended attempt adds to the books.
#[derive(Default)]
struct Charge {
    input: u64,
    output: u64,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    estimated: u64,
    cost: Option<u64>,
    served: bool,
}

/// What one (provider, model) entry served in this launch on one day.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProviderTotals {
    pub day: u64,
    pub sums: Totals,
}

#[derive(Clone)]
struct Open {
    reserved: u64,
    input_est: u64,
    provider: String,
    model: String,
    free: bool,
    day: u64,
}

#[derive(Default)]
struct Account {
    taken: u64,
    open: HashMap<u64, Open>,
    totals: Totals,
    providers: Vec<((String, String), ProviderTotals)>,
    refused: Option<AdmitFail>,
    busy: Option<RouteBusy>,
    /// An answer went to the program: it may have acted on it.
    answered: bool,
    /// Entries whose last rate limit came with a time.
    timed: HashSet<(String, String)>,
    /// What each entry last failed with in this turn, in English and in
    /// Traditional Chinese.
    failures: HashMap<(String, String), (String, String)>,
}

/// The last request found no entry to serve it, and at least one only waits
/// for its rate limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteBusy {
    /// Seconds until the first entry whose provider named a time.
    pub named: Option<u64>,
    /// An entry waits whose provider named none.
    pub unnamed: bool,
    /// What the other entries failed with; empty when all of them wait.
    pub others: String,
    /// The same, in Traditional Chinese, for the leader's own line.
    pub others_zh: String,
}

fn provider_slot<'a>(
    providers: &'a mut Vec<((String, String), ProviderTotals)>,
    provider: &str,
    model: &str,
    day: u64,
) -> &'a mut ProviderTotals {
    let found = providers
        .iter()
        .position(|(key, served)| key.0 == provider && key.1 == model && served.day == day);
    let index = match found {
        Some(index) => index,
        None => {
            providers.push((
                (provider.to_owned(), model.to_owned()),
                ProviderTotals {
                    day,
                    ..ProviderTotals::default()
                },
            ));
            providers.len() - 1
        }
    };
    &mut providers[index].1
}

/// Why an attempt could not be reserved: which limit, and its number.
/// The handler keeps one per refused candidate and answers once, at the
/// end of the entry loop, naming the command that raises it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitFail {
    /// The turn's own limit would be crossed.
    Turn { limit: u64 },
    /// The route's day limit would be crossed.
    RouteDay { limit: u64 },
    /// Only this provider's day is spent: try the next entry.
    ProviderDay { provider: String, limit: u64 },
}

pub struct TurnBudget {
    books: Arc<dyn Books>,
    account: Mutex<Account>,
    next_id: AtomicU64,
    pub(crate) retry_busy: bool,
    /// (provider, model) pairs that cost nothing: no limit applies.
    free: Vec<(String, String)>,
}

impl std::fmt::Debug for TurnBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnBudget")
            .field("totals", &self.totals())
            .finish_non_exhaustive()
    }
}

impl TurnBudget {
    pub fn on(books: Arc<dyn Books>) -> Self {
        Self {
            books,
            account: Mutex::default(),
            next_id: AtomicU64::new(1),
            retry_busy: true,
            free: Vec::new(),
        }
    }

    /// A diagnostic probe has a fixed request count and no agent waiting
    /// for the rest of a turn.
    pub fn without_busy_retries(mut self) -> Self {
        self.retry_busy = false;
        self
    }

    pub fn with_free(mut self, free: Vec<(String, String)>) -> Self {
        self.free = free;
        self
    }

    pub(crate) fn is_free(&self, provider: &str, model: &str) -> bool {
        self.free
            .iter()
            .any(|(free_provider, free_model)| free_provider == provider && free_model == model)
    }

    fn account(&self) -> std::sync::MutexGuard<'_, Account> {
        self.account.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn totals(&self) -> Totals {
        self.account().totals
    }

    pub fn provider_totals(&self) -> Vec<((String, String), ProviderTotals)> {
        self.account().providers.clone()
    }

    /// The limit that ended the turn, when one did.
    pub fn limit_reached(&self) -> Option<AdmitFail> {
        self.account().refused.clone()
    }

    /// The last request ended because the route is busy.
    pub fn busy(&self) -> Option<RouteBusy> {
        self.account().busy.clone()
    }

    /// Whether the program got an answer in this turn. From then on the turn may
    /// have had an effect, and must not be run again from its start.
    pub fn answered(&self) -> bool {
        self.account().answered
    }

    pub(crate) fn set_answered(&self) {
        self.account().answered = true;
    }

    pub(crate) fn set_busy(&self, busy: Option<RouteBusy>) {
        self.account().busy = busy;
    }

    /// An entry was refused by its rate limit, with or without a time.
    pub(crate) fn rate_limited(&self, provider: &str, model: &str, timed: bool) {
        let entry = (provider.to_owned(), model.to_owned());
        let mut account = self.account();
        if timed {
            account.timed.insert(entry);
        } else {
            account.timed.remove(&entry);
        }
    }

    pub(crate) fn entry_failed(
        &self,
        provider: &str,
        model: &str,
        words: String,
        words_zh: String,
    ) {
        let entry = (provider.to_owned(), model.to_owned());
        self.account().failures.insert(entry, (words, words_zh));
    }

    /// Empty when the entry did not fail in this turn.
    pub(crate) fn last_failure(&self, provider: &str, model: &str) -> String {
        let entry = (provider.to_owned(), model.to_owned());
        let account = self.account();
        account
            .failures
            .get(&entry)
            .map(|(words, _)| words.clone())
            .unwrap_or_default()
    }

    /// The same in Traditional Chinese. Empty when the entry did not fail
    /// in this turn.
    pub(crate) fn last_failure_zh(&self, provider: &str, model: &str) -> String {
        let entry = (provider.to_owned(), model.to_owned());
        let account = self.account();
        account
            .failures
            .get(&entry)
            .map(|(_, words_zh)| words_zh.clone())
            .unwrap_or_default()
    }

    /// How long the entries in `waits` wait, in seconds.
    pub(crate) fn busy_route(
        &self,
        waits: &[(&str, &str, u64)],
        others: &str,
        others_zh: &str,
    ) -> RouteBusy {
        let account = self.account();
        let mut busy = RouteBusy {
            named: None,
            unnamed: false,
            others: others.to_owned(),
            others_zh: others_zh.to_owned(),
        };
        for (provider, model, secs) in waits {
            let entry = ((*provider).to_owned(), (*model).to_owned());
            if account.timed.contains(&entry) {
                busy.named = Some(busy.named.map_or(*secs, |first| first.min(*secs)));
            } else {
                busy.unnamed = true;
            }
        }
        busy
    }

    /// Attempts whose end is not settled yet.
    pub fn open_attempts(&self) -> usize {
        self.account().open.len()
    }

    /// The answer to the agent is the limit refusal: record it. Called
    /// once, at the end of the entry loop, never on the way: a served
    /// request, even past a skipped entry, is nothing reached. Every day
    /// that had too little left learns it, so the next turn waits instead
    /// of being refused again.
    pub(crate) fn mark_refused(&self, answer: &AdmitFail, fails: &[&AdmitFail]) {
        for fail in fails {
            self.books.refused(fail);
        }
        self.account().refused = Some(answer.clone());
    }

    /// Reserve one attempt on `provider`/`model`. On success returns the
    /// reservation (which settles from its recorded facts when dropped)
    /// and the output tokens this attempt may spend. A refusal names
    /// the limit but records nothing: the handler decides at the end of
    /// the loop whether the answer is a refusal.
    pub fn begin_attempt(
        self: &Arc<Self>,
        provider: &str,
        model: &str,
        input: u64,
        asked: u64,
        free: bool,
    ) -> Result<(AttemptReservation, u64, bool), NotAdmitted> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        // The account stays locked while the books answer: two requests of
        // one turn never see the same tokens left.
        let mut account = self.account();
        let grant = self.books.open(&Ask {
            attempt: id,
            provider,
            model,
            input,
            want: input.saturating_add(asked.min(MAX_ASKED)),
            taken: account.taken,
            free,
        })?;
        let reserved = if free { 0 } else { grant.tokens };
        account.taken = account.taken.saturating_add(reserved);
        account.open.insert(
            id,
            Open {
                reserved,
                input_est: input,
                provider: provider.to_owned(),
                model: model.to_owned(),
                free,
                day: grant.day,
            },
        );
        drop(account);
        let allowed = if free {
            asked
        } else {
            reserved.saturating_sub(input)
        };
        Ok((
            AttemptReservation::new(self.clone(), id, free, input, reserved),
            allowed,
            grant.limited,
        ))
    }

    /// Apply one settled end. The only caller is the reservation's single
    /// settle. The attempt counts as open until the books have it, so who
    /// waits for the last one reads them whole.
    fn close(&self, id: u64, end: AttemptEnd) {
        let Some(open) = self.account().open.get(&id).cloned() else {
            return;
        };
        let charge = charge_of(&end, &open);
        let mut sums = Totals::default();
        sums.add(&charge);
        let (keep, free) = if open.free {
            (0, sums.counted())
        } else {
            (sums.counted(), 0)
        };
        self.books.settle(&Ended {
            attempt: id,
            provider: &open.provider,
            model: &open.model,
            day: open.day,
            reserved: open.reserved,
            keep,
            sums,
            free,
            // A report that was cut may lack a figure the whole one names.
            reported: matches!(end, AttemptEnd::Reported { served: true, .. }),
        });
        let mut account = self.account();
        account.open.remove(&id);
        account.taken = account
            .taken
            .saturating_sub(open.reserved)
            .saturating_add(keep);
        account.totals.add(&charge);
        if charge.served {
            // The turn goes on: a limit it met before was lifted.
            account.refused = None;
        }
        // Per-entry totals name entries that served or kept tokens: a close
        // that writes no books leaves no entry behind.
        if charge.served || charge.input > 0 || charge.output > 0 || charge.cost.is_some() {
            provider_slot(
                &mut account.providers,
                &open.provider,
                &open.model,
                open.day,
            )
            .sums
            .add(&charge);
        }
    }
}

/// The books of one end. A reservation that stays is booked too, as an
/// estimate, so what the days count is always the sum of the turns.
fn charge_of(end: &AttemptEnd, open: &Open) -> Charge {
    match *end {
        AttemptEnd::Reported {
            input,
            output,
            cache_read,
            cache_write,
            estimated,
            cost,
            served,
        } => Charge {
            input,
            output,
            cache_read,
            cache_write,
            estimated,
            cost,
            served,
        },
        AttemptEnd::Estimated {
            input,
            output,
            served,
        } => Charge {
            input,
            output,
            estimated: input.saturating_add(output),
            served,
            ..Charge::default()
        },
        AttemptEnd::Refused | AttemptEnd::NotSent => Charge::default(),
        AttemptEnd::Failed => {
            let kept = open.input_est.min(open.reserved);
            Charge {
                input: kept,
                estimated: kept,
                ..Charge::default()
            }
        }
        AttemptEnd::Cut => {
            let input = open.input_est.min(open.reserved);
            Charge {
                input,
                output: open.reserved - input,
                estimated: open.reserved,
                ..Charge::default()
            }
        }
    }
}

/// A usage report the provider sent for one attempt: every field it
/// named. A field it did not name is `None`: never a zero, always its
/// estimate (a cache-only or cost-only report still charges the input and
/// output estimates).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportedUsage {
    /// Input without what was read from a cache.
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    /// The request's cost in the provider's own words, in billionths.
    pub cost: Option<u64>,
}

impl ReportedUsage {
    /// True when the report names at least one number. A report naming
    /// no number at all is not a report: settle looks past it.
    pub fn any(&self) -> bool {
        self.input.is_some()
            || self.output.is_some()
            || self.cache_read.is_some()
            || self.cache_write.is_some()
            || self.cost.is_some()
    }

    /// Fold another sighting in: every number named wins.
    fn merge(&mut self, other: ReportedUsage) {
        if other.input.is_some() {
            self.input = other.input;
        }
        if other.output.is_some() {
            self.output = other.output;
        }
        if other.cache_read.is_some() {
            self.cache_read = other.cache_read;
        }
        if other.cache_write.is_some() {
            self.cache_write = other.cache_write;
        }
        if other.cost.is_some() {
            self.cost = other.cost;
        }
    }
}

/// What happened on one attempt, recorded as it happens. The input
/// estimate and the reservation are facts of the admission, set when
/// the reservation is made; every other field starts empty and is only
/// ever filled in by its recorder below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AttemptFacts {
    /// The request went out. Recorded before sending, so a send cut by
    /// a gone client still counts as sent: it was lost, not unsent.
    sent: bool,
    /// The provider's answer status, when its headers arrived.
    status: Option<u16>,
    /// Every byte of the provider's body, also of one we cannot read.
    answer_bytes: u64,
    /// Every usage report seen, whatever the size of the body.
    usage: ReportedUsage,
    /// The body ended properly (for a stream: with its terminal event).
    complete: bool,
    /// The body could be turned into a client answer: false for invalid
    /// JSON on a translated attempt, an untranslatable body, or an
    /// error event in a stream.
    readable: bool,
    /// This attempt's answer was handed to the client.
    served: bool,
    /// The input estimate the reservation was admitted with.
    input_est: u64,
    /// The whole reservation taken for this attempt.
    reserved: u64,
}

/// How one attempt ended: the closed list, one enum, no default.
/// Private to this module: the only producer is [`settle`], the only
/// consumer is [`TurnBudget::close`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttemptEnd {
    /// The provider reported numbers for this attempt: charge them. A
    /// missing input or output counts as its estimate, never as zero;
    /// `estimated` is the estimated part of the charge.
    Reported {
        input: u64,
        output: u64,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
        estimated: u64,
        cost: Option<u64>,
        served: bool,
    },
    /// A whole 2xx answer that reported nothing: count what was really
    /// sent and received, all of it marked estimated.
    Estimated {
        input: u64,
        output: u64,
        served: bool,
    },
    /// The provider refused without usage (a complete 3xx or 4xx):
    /// costs nothing, the reservation goes back.
    Refused,
    /// The attempt was never sent: nothing.
    NotSent,
    /// The provider answered, whole, that it failed: the input estimate
    /// stays, the output part goes back.
    Failed,
    /// No whole answer came back, or a 2xx one that cannot be read: what the
    /// provider did and bills is not known, so the whole reservation stays.
    Cut,
}

/// The one decision: facts in, charge out. Pure: no locks, no I/O, and
/// the same answer whether it runs in `finish` or in `Drop`. First
/// match wins:
/// a. usage with any number in it is charged. In a whole answer an input or
///    output it does not name is an estimate. Without a whole answer each part
///    is the larger of what was reserved and what was reported, all of it
///    marked estimated;
/// b. not sent is nothing;
/// c. sent and no whole answer (lost before any status, a timeout, a client
///    that left, any body that was cut) keeps the whole reservation;
/// d. a whole 2xx answer is the estimate from the bytes received; one that
///    cannot be read keeps the whole reservation;
/// e. a whole 3xx or 4xx is nothing;
/// f. a whole answer with any other status keeps the input estimate.
fn settle(facts: &AttemptFacts) -> AttemptEnd {
    let answered = facts.status.is_some() || facts.answer_bytes > 0;
    let whole = facts.complete && answered;
    if facts.usage.any() {
        let seen = &facts.usage;
        if !whole {
            // The report may be only the first part of one: neither it nor
            // the reservation alone bounds what the provider bills.
            let kept = facts.input_est.min(facts.reserved);
            let input = seen.input.unwrap_or(0).max(kept);
            let output = seen.output.unwrap_or(0).max(facts.reserved - kept);
            return AttemptEnd::Reported {
                input,
                output,
                cache_read: seen.cache_read,
                cache_write: seen.cache_write,
                estimated: input
                    .saturating_add(output)
                    .saturating_add(seen.cache_write.unwrap_or(0)),
                cost: seen.cost,
                served: facts.served,
            };
        }
        let output_est = facts.answer_bytes / 3;
        return AttemptEnd::Reported {
            input: seen.input.unwrap_or(facts.input_est),
            output: seen.output.unwrap_or(output_est),
            cache_read: seen.cache_read,
            cache_write: seen.cache_write,
            estimated: seen
                .input
                .map_or(facts.input_est, |_| 0)
                .saturating_add(seen.output.map_or(output_est, |_| 0)),
            cost: seen.cost,
            served: facts.served,
        };
    }
    if !facts.sent {
        return AttemptEnd::NotSent;
    }
    if !whole {
        return AttemptEnd::Cut;
    }
    match facts.status {
        None | Some(200..=299) if facts.readable => AttemptEnd::Estimated {
            input: facts.input_est,
            output: facts.answer_bytes / 3,
            served: facts.served,
        },
        None | Some(200..=299) => AttemptEnd::Cut,
        Some(300..=499) => AttemptEnd::Refused,
        Some(_) => AttemptEnd::Failed,
    }
}

/// One attempt's reservation. It records facts as they happen and
/// settles exactly once, from those facts: the first of
/// [`AttemptReservation::finish`] and `Drop` wins. Routes never choose
/// an end and never call `finish`: they record facts and drop.
pub struct AttemptReservation {
    budget: Arc<TurnBudget>,
    id: u64,
    free: bool,
    facts: Mutex<AttemptFacts>,
    done: AtomicBool,
}

impl AttemptReservation {
    fn new(budget: Arc<TurnBudget>, id: u64, free: bool, input_est: u64, reserved: u64) -> Self {
        Self {
            budget,
            id,
            free,
            facts: Mutex::new(AttemptFacts {
                sent: false,
                status: None,
                answer_bytes: 0,
                usage: ReportedUsage::default(),
                complete: false,
                readable: true,
                served: false,
                input_est,
                reserved,
            }),
            done: AtomicBool::new(false),
        }
    }

    fn claim(&self) -> bool {
        !self.done.swap(true, Ordering::SeqCst)
    }

    fn facts(&self) -> std::sync::MutexGuard<'_, AttemptFacts> {
        self.facts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The request went out: call before sending.
    pub fn sent(&self) {
        self.facts().sent = true;
    }

    /// The send never went out after all (the connection failed): take
    /// the send back, so the settle finds nothing.
    pub fn unsent(&self) {
        self.facts().sent = false;
    }

    /// The provider's answer status arrived.
    pub fn status(&self, status: u16) {
        self.facts().status = Some(status);
    }

    /// `n` more bytes of the provider's body arrived. Every byte
    /// counts, also of a body we cannot read.
    pub fn answer_bytes(&self, n: u64) {
        let mut facts = self.facts();
        facts.answer_bytes = facts.answer_bytes.saturating_add(n);
    }

    /// A usage report was seen, whatever the size of the body: also on
    /// an answer that is refused or cannot be translated afterwards.
    pub fn usage(&self, usage: ReportedUsage) {
        self.facts().usage.merge(usage);
    }

    /// The body ended properly (for a stream: with its terminal event).
    pub fn complete(&self) {
        self.facts().complete = true;
    }

    /// The body cannot be turned into a client answer: invalid JSON on
    /// a translated attempt, an untranslatable body, an error event.
    pub fn unreadable(&self) {
        self.facts().readable = false;
    }

    /// This attempt's answer was handed to the client.
    pub fn served(&self) {
        self.facts().served = true;
    }

    /// Settle now, from the facts so far. Runs once together with
    /// `Drop`: whoever claims first settles, the other does nothing.
    pub fn finish(&self) {
        if !self.claim() {
            return;
        }
        let end = settle(&self.facts());
        self.budget.close(self.id, end);
    }

    pub fn is_free(&self) -> bool {
        self.free
    }
}

impl Drop for AttemptReservation {
    fn drop(&mut self) {
        // A cancelled request is a normal end with the facts it has:
        // settle once, and never assert.
        if !self.claim() {
            return;
        }
        let end = settle(&self.facts());
        self.budget.close(self.id, end);
    }
}

fn refusal(status: StatusCode, code: &str, message: &str) -> Response {
    let body = serde_json::json!({"error": {"message": message, "type": code, "code": code}});
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// The endpoints a launch with a limit may use at all: the three counted
/// POST formats and the model list. Everything else is closed.
const COUNTED: [&str; 3] = ["/v1/chat/completions", "/v1/messages", "/v1/responses"];

fn counted_path(path: &str) -> bool {
    COUNTED.contains(&path)
}

/// Close every other endpoint while a limit is on. This guard reserves
/// nothing and reads the current launch's budget on every request, so
/// it always runs after who-are-you, where-from, size and how-many.
pub(crate) async fn guard(
    State(app_state): State<Arc<crate::state::AppState>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if app_state.request_log.budget.get().is_none() {
        return next.run(request).await;
    }
    let open = (request.method() == Method::GET && request.uri().path() == "/v1/models")
        || (request.method() == Method::POST && counted_path(request.uri().path()));
    if open {
        return next.run(request).await;
    }
    refusal(
        StatusCode::FORBIDDEN,
        "endpoint_not_counted",
        "this endpoint is not available under a token limit / 有用量上限時不提供此端點",
    )
}

// ---- Typed requests: one struct per format, built new by us ----

const OUTPUT_ALIASES: [&str; 3] = ["max_completion_tokens", "max_output_tokens", "max_tokens"];

/// Fields a chat-completions request may carry (the CLI's and pi's own
/// requests included). Anything else is refused by name.
const CHAT_FIELDS: &[&str] = &[
    "model",
    "messages",
    "temperature",
    "top_p",
    "frequency_penalty",
    "presence_penalty",
    "stop",
    "stream",
    "stream_options",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "response_format",
    "seed",
    "user",
    "store",
    "metadata",
    "reasoning_effort",
    "verbosity",
    "logprobs",
    "top_logprobs",
    "logit_bias",
    "max_tokens",
    "max_completion_tokens",
    "max_output_tokens",
    "n",
];
/// Fields a messages request may carry.
const MESSAGES_FIELDS: &[&str] = &[
    "model",
    "messages",
    "system",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "stream",
    "tools",
    "tool_choice",
    "metadata",
    "thinking",
    "max_tokens",
    "max_completion_tokens",
    "max_output_tokens",
];
/// Fields a responses request may carry.
const RESPONSES_FIELDS: &[&str] = &[
    "model",
    "input",
    "instructions",
    "temperature",
    "top_p",
    "stream",
    "stream_options",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "reasoning",
    "text",
    "metadata",
    "store",
    "previous_response_id",
    "conversation",
    "truncation",
    "user",
    "safety_identifier",
    "prompt_cache_key",
    "include",
    "max_output_tokens",
    "max_tokens",
    "max_completion_tokens",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Chat,
    Messages,
    Responses,
}

impl RequestKind {
    pub fn of_path(path: &str) -> Option<Self> {
        match path {
            "chat/completions" => Some(Self::Chat),
            "messages" => Some(Self::Messages),
            "responses" => Some(Self::Responses),
            _ => None,
        }
    }
    fn allowed(self) -> &'static [&'static str] {
        match self {
            Self::Chat => CHAT_FIELDS,
            Self::Messages => MESSAGES_FIELDS,
            Self::Responses => RESPONSES_FIELDS,
        }
    }
}

/// A request built new by us from typed fields: only allowed fields are
/// kept, the output limit is one number, and tools are function-only.
#[derive(Debug, Clone)]
pub struct TypedRequest {
    pub kind: RequestKind,
    pub fields: Map<String, Value>,
    pub output_limit: Option<u64>,
    pub stream: bool,
}

fn bilingual(en: &str, zh: &str) -> String {
    format!("{en} / {zh}")
}

impl TypedRequest {
    /// Parse the agent's body into our own struct. Returns a bilingual
    /// refusal naming the offending field or tool type.
    pub fn parse(kind: RequestKind, payload: &Value) -> Result<Self, String> {
        let Some(obj) = payload.as_object() else {
            return Err(bilingual(
                "request body must be a JSON object",
                "要求本文必須是 JSON 物件",
            ));
        };
        let allowed = kind.allowed();
        for key in obj.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(bilingual(
                    &format!("request field not allowed: {key}"),
                    &format!("不允許的要求欄位：{key}"),
                ));
            }
        }
        let mut output_limit: Option<u64> = None;
        for field in OUTPUT_ALIASES {
            if let Some(value) = obj.get(field) {
                match value.as_u64() {
                    Some(0) => {
                        return Err(bilingual(
                            &format!("request field must be at least 1: {field}"),
                            &format!("要求欄位必須至少為 1：{field}"),
                        ))
                    }
                    Some(v) => output_limit = Some(output_limit.map_or(v, |s: u64| s.min(v))),
                    None => {
                        return Err(bilingual(
                            &format!("request field must be a whole number: {field}"),
                            &format!("要求欄位必須是整數：{field}"),
                        ))
                    }
                }
            }
        }
        if let Some(n) = obj.get("n") {
            if n.as_u64() != Some(1) {
                return Err(bilingual(
                    "request field must be 1: n",
                    "要求欄位必須是 1：n",
                ));
            }
        }
        if let Some(tools) = obj.get("tools") {
            let Some(tools) = tools.as_array() else {
                return Err(bilingual("tools must be an array", "tools 必須是陣列"));
            };
            for tool in tools {
                let kind_ok = match kind {
                    RequestKind::Chat | RequestKind::Responses => {
                        tool.get("type").and_then(|v| v.as_str()) == Some("function")
                    }
                    RequestKind::Messages => match tool.get("type") {
                        None => tool.get("name").is_some(),
                        Some(v) => v.as_str() == Some("custom"),
                    },
                };
                if !kind_ok {
                    let name = tool
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(missing)");
                    return Err(bilingual(
                        &format!("tool type not allowed (function tools only): {name}"),
                        &format!("不允許的工具類型（僅允許 function 工具）：{name}"),
                    ));
                }
            }
        }
        let stream = match obj.get("stream") {
            None => false,
            Some(v) => v.as_bool().ok_or_else(|| {
                bilingual(
                    "request field must be true or false: stream",
                    "要求欄位必須是 true 或 false：stream",
                )
            })?,
        };
        let mut fields = obj.clone();
        for field in OUTPUT_ALIASES {
            fields.remove(field);
        }
        fields.remove("n");
        Ok(Self {
            kind,
            fields,
            output_limit,
            stream,
        })
    }

    /// The client-shaped body (allowed fields, target model, no output
    /// field): translation and the final build both start from this.
    pub fn client_value(&self, target_model: &str) -> Value {
        let mut fields = self.fields.clone();
        fields.insert("model".to_owned(), Value::String(target_model.to_owned()));
        Value::Object(fields)
    }

    /// Write the one output number into the one field the upstream
    /// format has, removing every alias, and make a chat stream ask for
    /// its usage. Used on the final outbound body, translated or not.
    pub fn set_output(
        body: &mut Value,
        upstream: ApiFormat,
        upstream_path: &str,
        limit: Option<u64>,
        stream: bool,
    ) {
        let Some(obj) = body.as_object_mut() else {
            return;
        };
        for field in OUTPUT_ALIASES {
            obj.remove(field);
        }
        if let Some(limit) = limit {
            let field = match (upstream, upstream_path) {
                (ApiFormat::Anthropic, _) => "max_tokens",
                (_, "responses") => "max_output_tokens",
                _ => "max_tokens",
            };
            obj.insert(field.to_owned(), Value::from(limit));
        }
        if stream && upstream == ApiFormat::Openai && upstream_path == "chat/completions" {
            obj.insert(
                "stream_options".to_owned(),
                serde_json::json!({"include_usage": true}),
            );
        }
    }
}

/// Books for tests: a turn limit and day ledgers in memory.
#[cfg(test)]
pub trait DayLedger: Send + Sync {
    /// Take up to `want` tokens; less than `need` left takes nothing and is 0.
    fn take(&self, need: u64, want: u64) -> u64;
    /// Correct an earlier take by the difference to the real count.
    fn correct(&self, delta: i64);
    fn limit(&self) -> Option<u64>;
}

#[cfg(test)]
struct LedgerBooks {
    turn: u64,
    day: Arc<dyn DayLedger>,
    providers: HashMap<String, Arc<dyn DayLedger>>,
}

#[cfg(test)]
impl Books for LedgerBooks {
    fn open(&self, ask: &Ask<'_>) -> Result<Grant, NotAdmitted> {
        if ask.free {
            return Ok(Grant {
                tokens: 0,
                day: 0,
                limited: false,
            });
        }
        let need = ask.input + 1;
        let want = ask.want.min(self.turn.saturating_sub(ask.taken));
        if want < need {
            return Err(NotAdmitted::Limit(AdmitFail::Turn { limit: self.turn }));
        }
        let mut got = self.day.take(need, want);
        if got < need {
            let limit = self.day.limit().unwrap_or(u64::MAX);
            return Err(NotAdmitted::Limit(AdmitFail::RouteDay { limit }));
        }
        if let Some(day) = self.providers.get(ask.provider) {
            let provider_got = day.take(need, got);
            self.day
                .correct(-i64::try_from(got - provider_got).unwrap());
            if provider_got < need {
                return Err(NotAdmitted::Limit(AdmitFail::ProviderDay {
                    provider: ask.provider.to_owned(),
                    limit: day.limit().unwrap_or(u64::MAX),
                }));
            }
            got = provider_got;
        }
        Ok(Grant {
            tokens: got,
            day: 0,
            limited: self.turn != u64::MAX
                || self.day.limit().is_some()
                || self
                    .providers
                    .get(ask.provider)
                    .is_some_and(|day| day.limit().is_some()),
        })
    }

    fn settle(&self, ended: &Ended<'_>) {
        let signed = |tokens: u64| i64::try_from(tokens).unwrap();
        let delta = signed(ended.keep) - signed(ended.reserved);
        self.day.correct(delta);
        if let Some(day) = self.providers.get(ended.provider) {
            day.correct(delta);
        }
    }
}

#[cfg(test)]
impl TurnBudget {
    pub fn new(turn: u64, day: Arc<dyn DayLedger>) -> Self {
        Self::new_with_provider_days(turn, day, HashMap::new())
    }

    pub fn new_with_provider_days(
        turn: u64,
        day: Arc<dyn DayLedger>,
        providers: HashMap<String, Arc<dyn DayLedger>>,
    ) -> Self {
        Self::on(Arc::new(LedgerBooks {
            turn,
            day,
            providers,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Outside this file nothing may name the closed list: every call
    /// site records facts, only `settle` decides.
    #[test]
    fn guard_attempt_end_is_private_to_budget() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut dirs = vec![root];
        let mut hits = Vec::new();
        while let Some(dir) = dirs.pop() {
            let mut entries: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .collect();
            entries.sort_by_key(|entry| entry.path());
            for entry in entries {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_some_and(|ext| ext == "rs")
                    && path.file_name().is_some_and(|name| name != "budget.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for (index, line) in text.lines().enumerate() {
                        if line.contains("AttemptEnd") {
                            hits.push(format!("{}:{}: {}", path.display(), index + 1, line.trim()));
                        }
                    }
                }
            }
        }
        assert!(
            hits.is_empty(),
            "the closed list is named outside budget.rs:\n{}",
            hits.join("\n")
        );
    }

    fn base() -> AttemptFacts {
        AttemptFacts {
            sent: true,
            status: None,
            answer_bytes: 0,
            usage: ReportedUsage::default(),
            complete: false,
            readable: true,
            served: false,
            input_est: 30,
            reserved: 500,
        }
    }

    fn usage(input: Option<u64>, output: Option<u64>) -> ReportedUsage {
        ReportedUsage {
            input,
            output,
            cache_read: None,
            cache_write: None,
            cost: None,
        }
    }

    /// The full settle table: every row states its rule.
    #[test]
    fn settle_table_states_its_rule_on_every_row() {
        struct Row {
            rule: &'static str,
            facts: AttemptFacts,
            end: AttemptEnd,
        }
        let full = ReportedUsage {
            input: Some(500),
            output: Some(400),
            cache_read: None,
            cache_write: None,
            cost: None,
        };
        let rows = [
            // (a) usage with any number in it is charged.
            Row {
                rule: "a: full usage on a served 200",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: full,
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 400,
                    cache_read: None,
                    cache_write: None,
                    estimated: 0,
                    cost: None,
                    served: true,
                },
            },
            Row {
                rule: "a: full usage on a failed 500 is still charged",
                facts: AttemptFacts {
                    status: Some(500),
                    answer_bytes: 60,
                    usage: full,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 400,
                    cache_read: None,
                    cache_write: None,
                    estimated: 0,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: cache-only report charges both estimates",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: ReportedUsage {
                        input: None,
                        output: None,
                        cache_read: Some(100),
                        cache_write: None,
                        cost: None,
                    },
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 30,
                    output: 30,
                    cache_read: Some(100),
                    cache_write: None,
                    estimated: 60,
                    cost: None,
                    served: true,
                },
            },
            Row {
                rule: "a: Anthropic cache-only usage leaves input and output Unknown",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: ReportedUsage {
                        input: None,
                        output: None,
                        cache_read: Some(1),
                        cache_write: None,
                        cost: None,
                    },
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 30,
                    output: 30,
                    cache_read: Some(1),
                    cache_write: None,
                    estimated: 60,
                    cost: None,
                    served: true,
                },
            },
            Row {
                rule: "a: input-only report charges the output estimate",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: usage(Some(70), None),
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 70,
                    output: 30,
                    cache_read: None,
                    cache_write: None,
                    estimated: 30,
                    cost: None,
                    served: true,
                },
            },
            Row {
                rule: "a: output-only report charges the input estimate",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: usage(None, Some(11)),
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 30,
                    output: 11,
                    cache_read: None,
                    cache_write: None,
                    estimated: 30,
                    cost: None,
                    served: true,
                },
            },
            Row {
                rule: "a: usage wins over unreadable",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: full,
                    complete: true,
                    readable: false,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 400,
                    cache_read: None,
                    cache_write: None,
                    estimated: 0,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: a cut answer keeps the larger of each part",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: full,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 470,
                    cache_read: None,
                    cache_write: None,
                    estimated: 970,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: a report before the cut is no whole answer",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: full,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 470,
                    cache_read: None,
                    cache_write: None,
                    estimated: 970,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: usage recovered from an oversized event counts",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 1_048_700,
                    usage: usage(Some(7), Some(42)),
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 7,
                    output: 42,
                    cache_read: None,
                    cache_write: None,
                    estimated: 0,
                    cost: None,
                    served: true,
                },
            },
            Row {
                rule: "a: usage wins over a complete 429",
                facts: AttemptFacts {
                    status: Some(429),
                    answer_bytes: 60,
                    usage: full,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 400,
                    cache_read: None,
                    cache_write: None,
                    estimated: 0,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: usage wins over a complete 307",
                facts: AttemptFacts {
                    status: Some(307),
                    answer_bytes: 60,
                    usage: full,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 400,
                    cache_read: None,
                    cache_write: None,
                    estimated: 0,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: first match wins even over not sent",
                facts: AttemptFacts {
                    sent: false,
                    usage: full,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 500,
                    output: 470,
                    cache_read: None,
                    cache_write: None,
                    estimated: 970,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: a larger reported input counts, the output stays reserved",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: usage(Some(70), None),
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 70,
                    output: 470,
                    cache_read: None,
                    cache_write: None,
                    estimated: 540,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: a partial output report, then a cut",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: usage(Some(7), Some(12)),
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 30,
                    output: 470,
                    cache_read: None,
                    cache_write: None,
                    estimated: 500,
                    cost: None,
                    served: false,
                },
            },
            Row {
                rule: "a: a cut answer that reports more than was reserved",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: ReportedUsage {
                        cache_write: Some(5),
                        cost: Some(9),
                        ..usage(Some(40), Some(600))
                    },
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 40,
                    output: 600,
                    cache_read: None,
                    cache_write: Some(5),
                    estimated: 645,
                    cost: Some(9),
                    served: false,
                },
            },
            Row {
                rule: "a: the cost alone counts, the tokens are estimates",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: ReportedUsage {
                        cost: Some(500_000_000),
                        ..ReportedUsage::default()
                    },
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Reported {
                    input: 30,
                    output: 30,
                    cache_read: None,
                    cache_write: None,
                    estimated: 60,
                    cost: Some(500_000_000),
                    served: true,
                },
            },
            // A report naming no number is not a report: the settle
            // looks past it to the structural facts.
            Row {
                rule: "c: all-None usage on a complete 200 is an estimate",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    usage: ReportedUsage::default(),
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Estimated {
                    input: 30,
                    output: 30,
                    served: true,
                },
            },
            // (b) not sent is nothing.
            Row {
                rule: "b: never sent",
                facts: AttemptFacts {
                    sent: false,
                    ..base()
                },
                end: AttemptEnd::NotSent,
            },
            Row {
                rule: "b: first match wins over a stray status",
                facts: AttemptFacts {
                    sent: false,
                    status: Some(200),
                    ..base()
                },
                end: AttemptEnd::NotSent,
            },
            // (c) a 2xx answer: complete and readable is the estimate.
            Row {
                rule: "c: complete readable 200 served",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Estimated {
                    input: 30,
                    output: 30,
                    served: true,
                },
            },
            Row {
                rule: "c: complete readable 200 not served counts no request",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 0,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Estimated {
                    input: 30,
                    output: 0,
                    served: false,
                },
            },
            Row {
                rule: "c: every 2xx status counts alike",
                facts: AttemptFacts {
                    status: Some(299),
                    answer_bytes: 90,
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Estimated {
                    input: 30,
                    output: 30,
                    served: true,
                },
            },
            Row {
                rule: "c: bytes with no status yet are a 2xx body",
                facts: AttemptFacts {
                    status: None,
                    answer_bytes: 90,
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Estimated {
                    input: 30,
                    output: 30,
                    served: true,
                },
            },
            Row {
                rule: "c: the estimate divides the bytes received by three",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 100_000,
                    complete: true,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Estimated {
                    input: 30,
                    output: 33_333,
                    served: true,
                },
            },
            // (c) not complete, or complete but not readable: the whole
            // reservation stays.
            Row {
                rule: "c-cut: 200 cut in the middle",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-cut: 200 with no byte and no complete",
                facts: AttemptFacts {
                    status: Some(200),
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-unreadable: complete 200 that cannot be read",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    complete: true,
                    readable: false,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-unreadable: same-format 200 `x` keeps the whole reservation",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 1,
                    complete: true,
                    readable: false,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-unreadable: empty 200 body or stream keeps the whole reservation",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 0,
                    complete: true,
                    readable: false,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-cut: neither complete nor readable",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    readable: false,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-cut: bytes with no status and no complete",
                facts: AttemptFacts {
                    status: None,
                    answer_bytes: 90,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "c-cut: a served flag without a whole answer serves nothing",
                facts: AttemptFacts {
                    status: Some(200),
                    answer_bytes: 90,
                    served: true,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            // (d) a complete 3xx or 4xx is nothing.
            Row {
                rule: "d: complete 400",
                facts: AttemptFacts {
                    status: Some(400),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Refused,
            },
            Row {
                rule: "d: complete 404",
                facts: AttemptFacts {
                    status: Some(404),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Refused,
            },
            Row {
                rule: "d: complete 429",
                facts: AttemptFacts {
                    status: Some(429),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Refused,
            },
            Row {
                rule: "d: complete 307",
                facts: AttemptFacts {
                    status: Some(307),
                    answer_bytes: 0,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Refused,
            },
            Row {
                rule: "d: complete 399",
                facts: AttemptFacts {
                    status: Some(399),
                    answer_bytes: 0,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Refused,
            },
            Row {
                rule: "d: readability is irrelevant to a refusal",
                facts: AttemptFacts {
                    status: Some(400),
                    answer_bytes: 60,
                    complete: true,
                    readable: false,
                    ..base()
                },
                end: AttemptEnd::Refused,
            },
            // The same but cut: the whole reservation stays.
            Row {
                rule: "d-cut: 400 with a read error",
                facts: AttemptFacts {
                    status: Some(400),
                    answer_bytes: 0,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "d-cut: 429 cut keeps the whole reservation",
                facts: AttemptFacts {
                    status: Some(429),
                    answer_bytes: 60,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "d-cut: 307 cut keeps the whole reservation",
                facts: AttemptFacts {
                    status: Some(307),
                    answer_bytes: 0,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "d-cut: bytes do not matter to a cut refusal",
                facts: AttemptFacts {
                    status: Some(403),
                    answer_bytes: 600,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            // A whole 5xx or a status outside every class: the input
            // estimate stays. Cut, or lost before any status: all of it.
            Row {
                rule: "e: complete 500",
                facts: AttemptFacts {
                    status: Some(500),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Failed,
            },
            Row {
                rule: "e: cut 503",
                facts: AttemptFacts {
                    status: Some(503),
                    answer_bytes: 60,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "e: lost before any status",
                facts: AttemptFacts {
                    status: None,
                    answer_bytes: 0,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "e: complete but no status and no bytes is still lost",
                facts: AttemptFacts {
                    status: None,
                    answer_bytes: 0,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Cut,
            },
            Row {
                rule: "e: status below every class",
                facts: AttemptFacts {
                    status: Some(99),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Failed,
            },
            Row {
                rule: "e: interim status",
                facts: AttemptFacts {
                    status: Some(150),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Failed,
            },
            Row {
                rule: "e: status above every class",
                facts: AttemptFacts {
                    status: Some(600),
                    answer_bytes: 60,
                    complete: true,
                    ..base()
                },
                end: AttemptEnd::Failed,
            },
        ];
        assert!(!rows.is_empty());
        for row in &rows {
            assert_eq!(settle(&row.facts), row.end, "rule {}", row.rule);
        }
    }

    #[test]
    fn usage_merge_keeps_every_number_named() {
        let mut seen = ReportedUsage::default();
        assert!(!seen.any());
        seen.merge(usage(Some(7), None));
        seen.merge(usage(None, Some(42)));
        assert!(seen.any());
        assert_eq!(seen.input, Some(7));
        assert_eq!(seen.output, Some(42));
        // A later sighting of the same field wins.
        seen.merge(usage(Some(9), None));
        assert_eq!(seen.input, Some(9));
    }

    #[test]
    fn finish_and_drop_settle_exactly_once() {
        struct Open;
        impl DayLedger for Open {
            fn take(&self, _need: u64, want: u64) -> u64 {
                want
            }
            fn correct(&self, _delta: i64) {}
            fn limit(&self) -> Option<u64> {
                Some(u64::MAX)
            }
        }
        let budget = Arc::new(TurnBudget::new(100_000, Arc::new(Open)));
        let (attempt, _, _) = budget.begin_attempt("p0", "m", 60, 40, false).unwrap();
        attempt.sent();
        attempt.status(200);
        attempt.answer_bytes(90);
        attempt.complete();
        attempt.served();
        attempt.finish();
        attempt.finish();
        drop(attempt);
        let totals = budget.totals();
        assert_eq!(totals.requests, 1);
        assert_eq!((totals.input, totals.output), (60, 30));
    }
}
