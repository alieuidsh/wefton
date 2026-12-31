//! Transactional projection of the project's verdict ledger.
use crate::review::ledger::{Finding, LedgerEvent, ReviewPurpose, decode_ledger_event};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use wefton_agents::selfopt::trigger::{CLASSES, Window};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort, StoredRecord};

const STATS: &str = "optimizer-stats";
const FIRST: &str = "optimizer-first";
const ORDER: &str = "optimizer-order";
const FEED: &str = "optimizer-feed";
const VERDICTS: &str = "quality-events";
pub(crate) const MARK: &str = "optimizerCounted";
const RECENT: usize = 40;
const PAGE: usize = 500;

#[derive(Deserialize, Serialize)]
pub struct Stats {
    generation: String,
    scan: Option<String>,
    total: u64,
    recent: [Vec<Sample>; 2],
    counts: BTreeMap<String, BTreeMap<String, Counts>>,
}

#[derive(Default, Deserialize, Serialize)]
struct Counts {
    reviews: u64,
    passes: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct Sample {
    order: String,
    task: String,
    spec: bool,
    pass: bool,
    causes: Vec<String>,
}

struct First {
    source: FirstRef,
    sample: Sample,
    participants: Vec<(String, String)>,
}

#[derive(Deserialize, Serialize)]
struct FirstRef {
    verdict: String,
    // Old verdicts do not carry the settlement-time subject.
    legacy: Option<Subject>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Subject {
    spec: bool,
    participants: Vec<(String, String)>,
}

#[derive(Deserialize, Serialize)]
struct Mark {
    generation: String,
    subject: Option<Subject>,
}

struct PendingFirst {
    row: Option<StoredRecord>,
    old: Option<First>,
    new: First,
}

impl Stats {
    pub fn ready(&self) -> bool {
        self.scan.is_none()
    }

    pub fn position(&self) -> (&str, u64) {
        (&self.generation, self.total)
    }

    pub fn window(&self, spec: bool) -> Window {
        let mut window = Window::default();
        if self.ready() {
            for sample in &self.recent[usize::from(spec)] {
                window.add(&sample.task, sample.pass, &sample.causes);
            }
        }
        window
    }

    fn add_counts(&mut self, first: &First) {
        for (role, model) in &first.participants {
            let c = self
                .counts
                .entry(role.clone())
                .or_default()
                .entry(model.clone())
                .or_default();
            c.reviews += 1;
            c.passes += u64::from(first.sample.pass);
        }
    }

    fn remove_counts(&mut self, first: &First) -> Option<()> {
        for (role, model) in &first.participants {
            let models = self.counts.get_mut(role)?;
            let c = models.get_mut(model)?;
            c.reviews = c.reviews.checked_sub(1)?;
            c.passes = c.passes.checked_sub(u64::from(first.sample.pass))?;
            if c.reviews == 0 {
                models.remove(model);
            }
            if models.is_empty() {
                self.counts.remove(role);
            }
        }
        Some(())
    }
}

pub fn blocking_causes(findings: &[Finding]) -> Vec<String> {
    findings
        .iter()
        .filter(|f| f.severity == "blocking")
        .map(|f| {
            for gate in ["compile", "lint", "test", "precheck", "fmt"] {
                if f.quote
                    .lines()
                    .any(|l| l == format!("class: {gate}") || l.starts_with(&format!("{gate}:")))
                {
                    return gate.to_owned();
                }
            }
            f.root_cause_class.clone()
        })
        .collect()
}

fn string<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(s)) => Some(s),
        _ => None,
    }
}

fn decode<T: DeserializeOwned>(row: &StoredRecord) -> Option<T> {
    serde_json::from_str(string(row, "payload")?).ok()
}

fn check(payload: &str) -> String {
    format!("1:{}", wefton_foundation::sha256_hex(payload.as_bytes()))
}

fn checked(row: &StoredRecord) -> Option<Stats> {
    let payload = string(row, "payload")?;
    if string(row, "check") != Some(check(payload).as_str()) {
        return None;
    }
    decode(row)
}

pub fn read(store: &dyn StorePort, project: &str) -> Result<Option<Stats>, WeftonError> {
    Ok(store.get(STATS, project)?.as_ref().and_then(checked))
}

fn encode<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("serializable optimizer stats")
}

fn put(
    collection: &str,
    id: &str,
    old: Option<&StoredRecord>,
    fields: BTreeMap<String, JsonValue>,
) -> AuditedChange {
    if let Some(row) = old {
        AuditedChange::Replace {
            collection: collection.into(),
            record: StoredRecord {
                id: id.into(),
                version: row.version,
                fields,
            },
        }
    } else {
        AuditedChange::Insert {
            collection: collection.into(),
            record: InsertRecord {
                id: id.into(),
                fields,
            },
        }
    }
}

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "invalid optimizer verdict index".into(),
        details: Default::default(),
    }
}

struct Update<'a> {
    store: &'a dyn StorePort,
    project: &'a str,
    row: Option<StoredRecord>,
    stats: Stats,
    changes: Vec<AuditedChange>,
    firsts: BTreeMap<String, PendingFirst>,
}

impl<'a> Update<'a> {
    fn open(store: &'a dyn StorePort, project: &'a str) -> Result<Self, WeftonError> {
        use wefton_foundation::core_ids::{new_id, opaque_id_text};
        let row = store.get(STATS, project)?;
        let stats = match row.as_ref().and_then(checked) {
            Some(stats) => stats,
            None => Stats {
                generation: opaque_id_text(&new_id("count")?).into(),
                scan: Some(String::new()),
                total: 0,
                recent: Default::default(),
                counts: BTreeMap::new(),
            },
        };
        Ok(Self {
            store,
            project,
            row,
            stats,
            changes: Vec::new(),
            firsts: BTreeMap::new(),
        })
    }

    fn subject(&self, event: &LedgerEvent) -> Result<Option<Subject>, WeftonError> {
        let Some(task) = event.task_id.as_deref().filter(|_| eligible(event)) else {
            return Ok(None);
        };
        let Some(row) = self.store.get("tasks", task)? else {
            return Ok(None);
        };
        let spec = string(&row, "unitType").or_else(|| string(&row, "taskClass")) == Some("spec");
        let mut participants = Vec::new();
        for identity in [&event.author.identity, &event.reviewer.identity] {
            if let Some(agent) = self.store.get("agents", identity)?
                && let (Some(role), Some(model)) =
                    (string(&agent, "role"), string(&agent, "modelId"))
            {
                participants.push((role.to_owned(), model.to_owned()));
            }
        }
        Ok(Some(Subject { spec, participants }))
    }

    fn count(
        &mut self,
        id: &str,
        event: LedgerEvent,
        subject: Option<Subject>,
        legacy: bool,
    ) -> Result<(), WeftonError> {
        self.stats.total += 1;
        let Some(task) = event.task_id.as_deref().filter(|_| eligible(&event)) else {
            return Ok(());
        };
        // Configured scopes consume eligible verdicts in bounded commit order.
        self.changes.push(put(
            FEED,
            &feed_key(&self.stats.generation, self.stats.total),
            None,
            [("verdict".into(), JsonValue::String(id.into()))].into(),
        ));
        let Some(subject) = subject else {
            return Ok(());
        };
        let first_key = format!("{}:{task}", self.stats.generation);
        let source = FirstRef {
            verdict: id.into(),
            legacy: legacy.then(|| subject.clone()),
        };
        let new = First::from_event(source, subject, &event, task);
        if let Some(pending) = self.firsts.get_mut(task) {
            if pending.new.sample.order < new.sample.order {
                pending.new = new;
            }
            return Ok(());
        }
        let row = self.store.get(FIRST, &first_key)?;
        let old: Option<First> = row
            .as_ref()
            .map(|r| read_first(self.store, r))
            .transpose()?;
        if old
            .as_ref()
            .is_none_or(|first| first.sample.order < new.sample.order)
        {
            self.firsts
                .insert(task.into(), PendingFirst { row, old, new });
        }

        Ok(())
    }

    fn finish(mut self, refresh: bool) -> Result<(Stats, Vec<AuditedChange>), WeftonError> {
        let stale = || {
            wefton_state_ports::store::ReadRow {
                collection: STATS.into(),
                id: self.project.into(),
                version: self.row.as_ref().map(|row| row.version),
            }
            .changed()
        };
        let mut refill = [refresh; 2];
        for (
            task,
            PendingFirst {
                row,
                old,
                new: first,
            },
        ) in &self.firsts
        {
            if let Some(old) = old {
                self.stats.remove_counts(old).ok_or_else(stale)?;
                let unit = usize::from(old.sample.spec);
                let window = &mut self.stats.recent[unit];
                let size = window.len();
                window.retain(|sample| &sample.task != task);
                refill[unit] |= window.len() != size;
                let order_id = order_key(&self.stats.generation, &old.sample);
                let order = self.store.get(ORDER, &order_id)?.ok_or_else(stale)?;
                self.changes.push(AuditedChange::Delete {
                    collection: ORDER.into(),
                    id: order_id,
                    version: order.version,
                });
            }
            self.stats.add_counts(first);
            self.changes.push(put(
                FIRST,
                &format!("{}:{task}", self.stats.generation),
                row.as_ref(),
                [("payload".into(), JsonValue::String(encode(&first.source)))].into(),
            ));
            self.changes.push(put(
                ORDER,
                &order_key(&self.stats.generation, &first.sample),
                None,
                [("task".into(), JsonValue::String(task.clone()))].into(),
            ));
        }
        if self.stats.ready() {
            for (unit, refill) in refill.into_iter().enumerate() {
                let window = &mut self.stats.recent[unit];
                if refill {
                    window.clear();
                    let prefix = format!("{}:{unit}:", self.stats.generation);
                    // At most 40 previously ranked members of a ready window
                    // can be displaced by a normal write. The final backfill
                    // refresh runs after the last page was already committed.
                    for row in self.store.list_page(ORDER, &prefix, RECENT * 2)? {
                        if !row.id.starts_with(&prefix) {
                            break;
                        }
                        let task = string(&row, "task").ok_or_else(invalid)?;
                        if !self.firsts.contains_key(task) {
                            let first = self
                                .store
                                .get(FIRST, &format!("{}:{task}", self.stats.generation))?
                                .ok_or_else(invalid)?;
                            window.push(read_first(self.store, &first)?.sample);
                        }
                    }
                }
                window.extend(
                    self.firsts
                        .values()
                        .map(|pending| &pending.new.sample)
                        .filter(|sample| usize::from(sample.spec) == unit)
                        .cloned(),
                );
                window.sort_by(|a, b| a.order.cmp(&b.order));
                window.truncate(RECENT);
            }
        }
        let payload = encode(&self.stats);
        let check = check(&payload);
        self.changes.push(put(
            STATS,
            self.project,
            self.row.as_ref(),
            [
                ("payload".into(), JsonValue::String(payload)),
                ("check".into(), JsonValue::String(check)),
            ]
            .into(),
        ));
        Ok((self.stats, self.changes))
    }
}

impl First {
    fn from_event(source: FirstRef, subject: Subject, event: &LedgerEvent, task: &str) -> Self {
        let date = event
            .date
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let order = format!(
            "{:020}:{:010}:{}",
            u64::MAX - date.as_secs(),
            u32::MAX - date.subsec_nanos(),
            source.verdict
        );
        let mut causes = [false; CLASSES.len()];
        for cause in blocking_causes(&event.findings) {
            let index = match cause.as_str() {
                "compile" | "lint" | "test" | "precheck" | "fmt" => CLASSES.len() - 1,
                name => CLASSES
                    .iter()
                    .position(|class| *class == name)
                    .unwrap_or(CLASSES.len() - 2),
            };
            causes[index] = true;
        }
        Self {
            source,
            sample: Sample {
                order,
                task: task.into(),
                spec: subject.spec,
                pass: event.verdict == Verdict::Pass,
                causes: CLASSES
                    .into_iter()
                    .zip(causes)
                    .filter(|(_, set)| *set)
                    .map(|(class, _)| class.into())
                    .collect(),
            },
            participants: subject.participants,
        }
    }
}

fn mark(row: &StoredRecord) -> Option<Mark> {
    serde_json::from_str(string(row, MARK)?).ok()
}

/// The author precedes the reviewer in the settlement snapshot. If only one
/// participant was recorded, the snapshot cannot say which one it was.
pub fn recorded_author_choice(row: &StoredRecord) -> Option<(String, String)> {
    let mut participants = mark(row)?.subject?.participants.into_iter();
    if participants.len() != 2 {
        return None;
    }
    participants.next()
}

fn read_first(store: &dyn StorePort, row: &StoredRecord) -> Result<First, WeftonError> {
    let source: FirstRef = decode(row).ok_or_else(invalid)?;
    let verdict = store.get(VERDICTS, &source.verdict)?.ok_or_else(invalid)?;
    let subject = source
        .legacy
        .clone()
        .or_else(|| mark(&verdict)?.subject)
        .ok_or_else(invalid)?;
    let event = decode_ledger_event(&verdict)?;
    let task = event.task_id.as_deref().ok_or_else(invalid)?;
    Ok(First::from_event(source, subject, &event, task))
}

fn eligible(event: &LedgerEvent) -> bool {
    event.round == 0 && event.audit_of.is_none() && event.purpose == ReviewPurpose::Production
}

fn order_key(generation: &str, sample: &Sample) -> String {
    format!("{generation}:{}:{}", usize::from(sample.spec), sample.order)
}

fn feed_key(generation: &str, position: u64) -> String {
    format!("{generation}:{position:020}")
}

/// Stage the projection beside a new immutable verdict and its audit.
pub(crate) fn record(
    store: &dyn StorePort,
    project: &str,
    verdict: &mut InsertRecord,
) -> Result<Vec<AuditedChange>, WeftonError> {
    let mut update = Update::open(store, project)?;
    if update.row.is_none() && store.list_page(VERDICTS, "", 1)?.is_empty() {
        update.stats.scan = None;
    }
    let event = decode_ledger_event(&StoredRecord {
        id: verdict.id.clone(),
        version: 1,
        fields: verdict.fields.clone(),
    })?;
    let mark = Mark {
        generation: update.stats.generation.clone(),
        subject: update.subject(&event)?,
    };
    verdict
        .fields
        .insert(MARK.into(), JsonValue::String(encode(&mark)));
    update.count(&verdict.id, event, mark.subject, false)?;
    Ok(update.finish(false)?.1)
}

/// One keyset page on one snapshot. The cursor and its changes publish
/// together. A verdict committed during the scan is already marked for this
/// generation, including when its ID sorts before the cursor.
pub fn rebuild(
    store: &dyn StorePort,
    project: &str,
    clock: &dyn ClockPort,
) -> Result<Stats, WeftonError> {
    // Bare: the rebuild stages stats rows only, no chain row.
    wefton_state_ports::store::project_command_once_no_retry(store, project, false, &[], || {
        let mut update = Update::open(store, project)?;
        let Some(after) = update.stats.scan.as_deref() else {
            if update.row.as_ref().and_then(checked).is_some() {
                return Ok(update.stats);
            }
            let (stats, changes) = update.finish(false)?;
            store.commit_batch(&changes)?;
            return Ok(stats);
        };
        let page = store.list_page(VERDICTS, after, PAGE)?;
        let refresh = page.is_empty();
        if refresh {
            update.stats.scan = None;
        }
        // A future-dated imported verdict must not displace real reviews.
        let now = clock.now();
        let elapsed = clock.elapsed_origin();
        for row in page {
            if string(&row, "event_type") == Some("verdict") {
                let mark = mark(&row);
                if mark
                    .as_ref()
                    .is_none_or(|mark| mark.generation != update.stats.generation)
                {
                    let event = decode_ledger_event(&row)?;
                    if event.project_id == project && event.date <= now {
                        let legacy = mark.is_none();
                        let subject = match mark {
                            Some(mark) => mark.subject,
                            None => update.subject(&event)?,
                        };
                        update.count(&row.id, event, subject, legacy)?;
                    }
                }
            }
            update.stats.scan = Some(row.id);
            if elapsed() >= std::time::Duration::from_millis(100) {
                break;
            }
        }
        let (stats, changes) = update.finish(refresh)?;
        store.commit_batch(&changes)?;
        Ok(stats)
    })
}

/// Bounded catch-up for a configured scope. An idle round needs no feed read.
pub fn since(
    store: &dyn StorePort,
    stats: &Stats,
    position: u64,
) -> Result<(u64, Vec<LedgerEvent>), WeftonError> {
    if position >= stats.total {
        return Ok((stats.total, Vec::new()));
    }
    let prefix = format!("{}:", stats.generation);
    let mut found = Vec::new();
    let mut next = position;
    for row in store.list_page(FEED, &feed_key(&stats.generation, position), RECENT)? {
        let Some(seq) = row.id.strip_prefix(&prefix) else {
            break;
        };
        let sequence = seq.parse().map_err(|_| invalid())?;
        if sequence > stats.total {
            break;
        }
        let id = string(&row, "verdict").ok_or_else(invalid)?;
        let event = store.get(VERDICTS, id)?.ok_or_else(invalid)?;
        next = sequence;
        found.push(decode_ledger_event(&event)?);
    }
    if found.len() < RECENT {
        next = stats.total;
    }
    found.sort_by_key(|event| event.date);
    Ok((next, found))
}
