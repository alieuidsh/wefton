use std::collections::BTreeMap;
use std::fmt::Write;
use wefton_contracts::model_ids::SeatPool;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};

const COLLECTION: &str = "runtime-holds";

/// A stored quota reading reached the plan limit. A human can authorize
/// extra use while this hold is visible to other projects.
pub const MEASURED_PLAN_LIMIT: &str = "measured_plan_limit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldKind {
    Quota {
        reset_at: Option<u64>,
    },
    Rate {
        attempt: u32,
        next_eligible: u64,
        retry_after: Option<u64>,
    },
}

/// The key of a runtime hold: a pool (usually the runtime id) plus the
/// quota group within it. The group is mandatory, so a hold for one
/// quota group (for example one model family served by a multi-group
/// runtime) cannot be expressed as, or widened into, a hold on the
/// whole pool. Use `default` for a pool with a single group.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HoldKey {
    pool: String,
    quota_group: String,
}

impl HoldKey {
    pub fn new(pool: &str, quota_group: &str) -> Result<Self, WeftonError> {
        validate_key_part(pool)?;
        validate_key_part(quota_group)?;
        Ok(Self {
            pool: pool.to_owned(),
            quota_group: quota_group.to_owned(),
        })
    }

    /// Key for a turn on `pool` running `model`; the quota group is the
    /// model id, or `default` when no model is named.
    pub fn for_model(pool: &str, model: Option<&str>) -> Result<Self, WeftonError> {
        Self::new(pool, model.filter(|m| !m.is_empty()).unwrap_or("default"))
    }

    pub fn of_seat(store: &dyn StorePort, pool: &SeatPool) -> Result<Self, WeftonError> {
        let catalog = wefton_feature_ports::launch_judge::pool_catalog(
            wefton_state_ports::store::RecordReader::Store(store),
        );
        Self::new(&pool.hold_pool(), &pool.group(&catalog))
    }

    /// Key for a quota refusal that used up `scope`: as wide as the
    /// limit, so only a reading of the same limit frees it.
    pub fn of_quota_seat(
        store: &dyn StorePort,
        pool: &SeatPool,
        scope: wefton_contracts::vendor_fault::QuotaLimit,
    ) -> Result<Self, WeftonError> {
        let catalog = wefton_feature_ports::launch_judge::pool_catalog(
            wefton_state_ports::store::RecordReader::Store(store),
        );
        Self::new(&pool.hold_pool(), &pool.quota_group(&catalog, scope))
    }

    pub fn seat_pool(&self) -> SeatPool {
        SeatPool::from_hold_pool(self.pool(), self.quota_group())
    }

    pub fn pool(&self) -> &str {
        &self.pool
    }

    pub fn quota_group(&self) -> &str {
        &self.quota_group
    }
}

fn validate_key_part(part: &str) -> Result<(), WeftonError> {
    // Catalog labels legitimately contain spaces (and non-ASCII text);
    // the record id already hex-encodes the length-prefixed pool+group
    // (`identity`) and the fields are JSON strings, so no byte needs
    // escaping here. Reject only empty/oversized parts and control or
    // DEL bytes, preserving every pre-existing id byte-for-byte.
    if part.is_empty() || part.len() > 256 || !part.bytes().all(|b| b >= 0x20 && b != 0x7f) {
        return Err(error(
            ErrorCode::InvalidInput,
            "Invalid runtime pool / 無效的執行環境資源池",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeHold {
    pub key: HoldKey,
    pub set_at: u64,
    pub reason: String,
    pub kind: HoldKind,
    pub notice_sent: bool,
}

impl RuntimeHold {
    pub fn pool(&self) -> &str {
        self.key.pool()
    }

    pub fn quota_group(&self) -> &str {
        self.key.quota_group()
    }
}

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn identity(key: &HoldKey) -> Result<String, WeftonError> {
    // The `default` group keeps the legacy pool-only id, so rows written
    // before per-group holds are found (and migrated in place on the
    // next write) instead of being orphaned. Any other group gets a
    // distinct length-prefixed id.
    if key.quota_group() == "default" {
        return Ok(legacy_identity(key.pool()));
    }
    let mut id = String::from("pool-");
    for byte in format!("{}:{}\0{}", key.pool().len(), key.pool(), key.quota_group()).bytes() {
        write!(&mut id, "{byte:02x}").expect("String write");
    }
    Ok(id)
}

fn legacy_identity(pool: &str) -> String {
    let mut id = String::from("pool-");
    for byte in pool.bytes() {
        write!(&mut id, "{byte:02x}").expect("String write");
    }
    id
}

fn number(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}
fn optional(n: Option<u64>) -> JsonValue {
    n.map_or(JsonValue::Null, number)
}
fn fields(hold: &RuntimeHold, active: bool) -> BTreeMap<String, JsonValue> {
    let (class, attempt, next, retry) = match hold.kind {
        HoldKind::Quota { reset_at } => ("quota", 0, reset_at, None),
        HoldKind::Rate {
            attempt,
            next_eligible,
            retry_after,
        } => ("rate", attempt, Some(next_eligible), retry_after),
    };
    BTreeMap::from([
        ("pool".into(), JsonValue::String(hold.key.pool().into())),
        (
            "quota_group".into(),
            JsonValue::String(hold.key.quota_group().into()),
        ),
        ("active".into(), JsonValue::Bool(active)),
        ("class".into(), JsonValue::String(class.into())),
        ("set_at".into(), number(hold.set_at)),
        ("reason".into(), JsonValue::String(hold.reason.clone())),
        ("attempt".into(), number(u64::from(attempt))),
        ("next".into(), optional(next)),
        ("retry_after".into(), optional(retry)),
        ("notice_sent".into(), JsonValue::Bool(hold.notice_sent)),
    ])
}
fn parse(row: &StoredRecord) -> Result<(RuntimeHold, bool), WeftonError> {
    let bad = || {
        error(
            ErrorCode::IntegrityFailure,
            "Invalid runtime hold / 無效的執行環境暫停紀錄",
        )
    };
    let string = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(bad()),
    };
    let boolean = |key: &str| match row.fields.get(key) {
        Some(JsonValue::Bool(b)) => Ok(*b),
        _ => Err(bad()),
    };
    let opt_num = |key: &str| match row.fields.get(key) {
        Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Ok(Some(*n)),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Ok(Some(*n as u64)),
        _ => Err(bad()),
    };
    let pool = string("pool")?;
    // Rows written before per-group holds have no quota_group and a
    // pool-only id; they belong to the `default` group.
    let quota_group = match row.fields.get("quota_group") {
        Some(JsonValue::String(group)) => {
            let key = HoldKey::new(&pool, group).map_err(|_| bad())?;
            if identity(&key).map_err(|_| bad())? != row.id {
                return Err(bad());
            }
            group.clone()
        }
        Some(_) => return Err(bad()),
        None => {
            if legacy_identity(&pool) != row.id {
                return Err(bad());
            }
            "default".to_owned()
        }
    };
    let key = HoldKey::new(&pool, &quota_group).map_err(|_| bad())?;
    let attempt = u32::try_from(opt_num("attempt")?.ok_or_else(bad)?).map_err(|_| bad())?;
    let next = opt_num("next")?;
    let retry_after = opt_num("retry_after")?;
    let kind = match string("class")?.as_str() {
        "quota" if attempt == 0 && retry_after.is_none() => HoldKind::Quota { reset_at: next },
        "rate" => HoldKind::Rate {
            attempt,
            next_eligible: next.ok_or_else(bad)?,
            retry_after,
        },
        _ => return Err(bad()),
    };
    let reason = string("reason")?;
    // Rows of the retired unknown-failure rest are read as no hold.
    let active = boolean("active")? && reason != "unknown_failure";
    Ok((
        RuntimeHold {
            key,
            set_at: opt_num("set_at")?.ok_or_else(bad)?,
            reason,
            kind,
            notice_sent: boolean("notice_sent")?,
        },
        active,
    ))
}
pub fn deadline(hold: &RuntimeHold) -> Option<u64> {
    match hold.kind {
        HoldKind::Quota { reset_at } => reset_at,
        HoldKind::Rate {
            next_eligible,
            retry_after,
            ..
        } => Some(next_eligible.max(retry_after.unwrap_or(0))),
    }
}

fn write_hold(
    store: &dyn StorePort,
    old: Option<&StoredRecord>,
    hold: &RuntimeHold,
    active: bool,
    action: Option<(&str, &str, u64)>,
) -> Result<(), WeftonError> {
    write_turn_hold(store, old, hold, active, action, None)
}

fn write_turn_hold(
    store: &dyn StorePort,
    old: Option<&StoredRecord>,
    hold: &RuntimeHold,
    active: bool,
    action: Option<(&str, &str, u64)>,
    turn: Option<&str>,
) -> Result<(), WeftonError> {
    let mut batch = HoldBatch::default();
    batch.stage(old, hold, active, action, turn)?;
    batch.commit(store)
}

#[derive(Default)]
struct HoldBatch {
    changes: Vec<AuditedChange>,
    obligations: Vec<AuditObligation>,
}

impl HoldBatch {
    fn stage(
        &mut self,
        old: Option<&StoredRecord>,
        hold: &RuntimeHold,
        active: bool,
        action: Option<(&str, &str, u64)>,
        turn: Option<&str>,
    ) -> Result<(), WeftonError> {
        let id = identity(&hold.key)?;
        let mut data = fields(hold, active);
        if let Some(source) = turn
            .map(|id| JsonValue::String(id.into()))
            .or_else(|| old.and_then(|row| row.fields.get("turn_id").cloned()))
        {
            data.insert("turn_id".into(), source);
        }
        let change = match old {
            Some(row) => AuditedChange::Replace {
                collection: COLLECTION.into(),
                record: StoredRecord {
                    id: id.clone(),
                    version: row.version,
                    fields: data.clone(),
                },
            },
            None => AuditedChange::Insert {
                collection: COLLECTION.into(),
                record: InsertRecord {
                    id: id.clone(),
                    fields: data.clone(),
                },
            },
        };
        self.changes.push(change);
        if let Some(action) = action {
            self.event(old, hold, data, action, "")?;
        }
        Ok(())
    }

    fn event(
        &mut self,
        old: Option<&StoredRecord>,
        hold: &RuntimeHold,
        data: BTreeMap<String, JsonValue>,
        (actor, name, time): (&str, &str, u64),
        suffix: &str,
    ) -> Result<(), WeftonError> {
        let id = identity(&hold.key)?;
        let version = old.map_or(1, |r| r.version.saturating_add(1));
        let mut key = String::from("audit.obligation/");
        for byte in format!("runtime-hold-{id}-{version}{suffix}").bytes() {
            write!(&mut key, "{byte:02x}").expect("String write");
        }
        let mut event_data = data;
        event_data.insert("time".into(), number(time));
        event_data.insert("outboxKey".into(), JsonValue::String(key.clone()));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            name,
            &JsonValue::String(hold.key.pool().into()),
            &JsonValue::Null,
            &JsonValue::Object(event_data),
            &wefton_foundation::redact::held_value_registry(),
        )?;
        self.obligations.push(AuditObligation {
            key,
            after_seq: 0,
            event,
        });
        Ok(())
    }

    fn commit(self, store: &dyn StorePort) -> Result<(), WeftonError> {
        if self.obligations.is_empty() {
            store.commit_batch(&self.changes)?;
        } else {
            store.commit_audited_at_head(&self.changes, &self.obligations)?;
        }
        Ok(())
    }
}

pub fn set(
    store: &dyn StorePort,
    hold: RuntimeHold,
    actor: &str,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    set_from_turn(store, hold, actor, None, relay)
}

/// Refuses to reapply the same turn or one superseded by a later hold.
pub fn set_from_turn(
    store: &dyn StorePort,
    hold: RuntimeHold,
    actor: &str,
    turn: Option<&str>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    set_batch(store, vec![hold], actor, turn, None, relay)
}

/// Publish the complete answer and its audit events together. A fresh
/// answer can replace this turn's provisional key in the same transaction.
/// Version checks cover every changed key, including a concurrent clear.
pub fn set_batch(
    store: &dyn StorePort,
    holds: Vec<RuntimeHold>,
    actor: &str,
    turn: Option<&str>,
    provisional: Option<&HoldKey>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    relay()?;
    let mut by_key = BTreeMap::new();
    for hold in holds {
        let entry = by_key
            .entry(hold.key.clone())
            .or_insert_with(|| hold.clone());
        if deadline(&hold) > deadline(entry) {
            *entry = hold;
        }
    }
    let mut batch = HoldBatch::default();
    if let (Some(key), Some(turn), Some(replacement)) = (provisional, turn, by_key.values().next())
        && !by_key.contains_key(key)
        && let Some(row) = store.get(COLLECTION, &identity(key)?)?
        && row.fields.get("turn_id") == Some(&JsonValue::String(turn.into()))
    {
        let (prior, active) = parse(&row)?;
        if active && prior.reason == "quota_provisional" {
            batch.stage(
                Some(&row),
                &prior,
                false,
                Some((actor, "runtime_hold.clear", replacement.set_at)),
                Some(turn),
            )?;
        }
    }
    for mut hold in by_key.into_values() {
        let old = store.get(COLLECTION, &identity(&hold.key)?)?;
        hold.notice_sent = false;
        if let Some(row) = &old {
            let (prior, active) = parse(row)?;
            // A probe can supply a later date without downgrading a
            // refusal to a measured limit that extra spending bypasses.
            if active
                && hold.reason == MEASURED_PLAN_LIMIT
                && matches!(prior.reason.as_str(), "quota" | "quota_provisional")
            {
                hold.reason = "quota".into();
            }
            let dated = deadline(&hold).is_some_and(|end| end > hold.set_at);
            let upgrade = active
                && prior.set_at <= hold.set_at
                && dated
                && matches!(hold.kind, HoldKind::Quota { .. })
                && (prior.reason == "quota_provisional" && hold.reason == "quota"
                    || prior.reason == MEASURED_PLAN_LIMIT
                        && matches!(hold.reason.as_str(), "quota" | "quota_provisional"));
            if !upgrade && already_applied(turn, row, prior.set_at, hold.set_at) {
                continue;
            }
            if active && !upgrade {
                let end = deadline(&prior);
                let expired = end.is_some_and(|d| d <= hold.set_at);
                if expired
                    || matches!(prior.kind, HoldKind::Rate { .. })
                        && matches!(hold.kind, HoldKind::Quota { .. })
                {
                    let action = if expired {
                        "runtime_hold.expire"
                    } else {
                        "runtime_hold.clear"
                    };
                    batch.event(
                        Some(row),
                        &prior,
                        fields(&prior, false),
                        (actor, action, hold.set_at),
                        "-prior",
                    )?;
                } else if matches!(hold.kind, HoldKind::Quota { .. })
                    && hold.reason == prior.reason
                    && end.is_some()
                    && deadline(&hold) > end
                    && hold.reason != "quota_provisional"
                {
                    hold.notice_sent = prior.notice_sent;
                } else {
                    continue;
                }
            }
        }
        hold.reason = wefton_foundation::redact::scrub_secrets(
            &hold.reason,
            &wefton_foundation::redact::held_value_registry(),
        );
        batch.stage(
            old.as_ref(),
            &hold,
            true,
            Some((actor, "runtime_hold.set", hold.set_at)),
            turn,
        )?;
    }
    if batch.changes.is_empty() {
        return Ok(false);
    }
    batch.commit(store)?;
    relay()?;
    Ok(true)
}

/// When the rate hold for `key` ends, if one is (or was) held: `None` means
/// no wait was ever held. An expired hold still answers: its end tells a
/// wait that only just ended from one that ended long ago.
pub(crate) fn rate_hold_end_ms(
    store: &dyn StorePort,
    key: &HoldKey,
) -> Result<Option<u64>, WeftonError> {
    let Some(row) = store.get(COLLECTION, &identity(key)?)? else {
        return Ok(None);
    };
    let (hold, _) = parse(&row)?;
    match hold.kind {
        HoldKind::Rate { .. } => Ok(deadline(&hold)),
        _ => Ok(None),
    }
}

pub fn next_rate_attempt(store: &dyn StorePort, key: &HoldKey) -> Result<u32, WeftonError> {
    let Some(row) = store.get(COLLECTION, &identity(key)?)? else {
        return Ok(1);
    };
    let (hold, _) = parse(&row)?;
    Ok(match hold.kind {
        HoldKind::Rate { attempt, .. } => attempt.saturating_add(1),
        _ => 1,
    })
}

pub fn reset_rate_streak(
    store: &dyn StorePort,
    key: &HoldKey,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    relay()?;
    let Some(row) = store.get(COLLECTION, &identity(key)?)? else {
        return Ok(());
    };
    let (mut hold, active) = parse(&row)?;
    if !active
        && let HoldKind::Rate {
            ref mut attempt, ..
        } = hold.kind
    {
        *attempt = 0;
        write_hold(store, Some(&row), &hold, false, None)?;
    }
    Ok(())
}

pub fn advance_rate(
    store: &dyn StorePort,
    hold: RuntimeHold,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    advance_rate_from_turn(store, hold, None, relay)
}

fn already_applied(turn: Option<&str>, row: &StoredRecord, prior_at: u64, at: u64) -> bool {
    turn.is_some_and(|id| {
        prior_at > at || row.fields.get("turn_id") == Some(&JsonValue::String(id.into()))
    })
}

pub fn advance_rate_from_turn(
    store: &dyn StorePort,
    hold: RuntimeHold,
    turn: Option<&str>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    let HoldKind::Rate {
        attempt,
        next_eligible,
        retry_after,
    } = hold.kind
    else {
        return Err(error(
            ErrorCode::InvalidInput,
            "Expected rate hold / 需要速率暫停紀錄",
        ));
    };
    if let Some(row) = store.get(COLLECTION, &identity(&hold.key)?)? {
        let (prior, _) = parse(&row)?;
        if already_applied(turn, &row, prior.set_at, hold.set_at) {
            return Ok(false);
        }
    }
    if load(store, &hold.key, hold.set_at, relay)?.is_none() {
        return set_from_turn(store, hold, "system", turn, relay);
    }
    let Some(row) = store.get(COLLECTION, &identity(&hold.key)?)? else {
        return set_from_turn(store, hold, "system", turn, relay);
    };
    let (mut prior, active) = parse(&row)?;
    if !active {
        return set_from_turn(store, hold, "system", turn, relay);
    }
    if let HoldKind::Rate {
        attempt: old_attempt,
        next_eligible: old_next,
        retry_after: old_after,
    } = prior.kind
    {
        prior.kind = HoldKind::Rate {
            attempt: old_attempt.max(attempt),
            next_eligible: old_next.max(next_eligible),
            retry_after: match (old_after, retry_after) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
        };
        prior.set_at = hold.set_at;
        write_turn_hold(
            store,
            Some(&row),
            &prior,
            true,
            Some(("system", "runtime_hold.set", hold.set_at)),
            turn,
        )?;
        relay()?;
    }
    Ok(false)
}

pub fn load(
    store: &dyn StorePort,
    key: &HoldKey,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<Option<RuntimeHold>, WeftonError> {
    load_or_clear_day(store, key, now, relay, false)
}

/// A day limit owns only this exact hold, never other groups covered
/// by the seat or a different reason installed since the inventory.
pub(crate) fn load_or_clear_day(
    store: &dyn StorePort,
    key: &HoldKey,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
    clear_day: bool,
) -> Result<Option<RuntimeHold>, WeftonError> {
    relay()?;
    let Some(row) = store.get(COLLECTION, &identity(key)?)? else {
        return Ok(None);
    };
    let (hold, active) = parse(&row)?;
    if !active {
        return Ok(None);
    }
    let action = if deadline(&hold).is_some_and(|d| d <= now) {
        "runtime_hold.expire"
    } else if clear_day && &hold.key == key && crate::api_route::is_day_hold(&hold) {
        "runtime_hold.clear"
    } else {
        return Ok(Some(hold));
    };
    write_hold(
        store,
        Some(&row),
        &hold,
        false,
        Some(("system", action, now)),
    )?;
    relay()?;
    Ok(None)
}

pub fn claim_notice(
    store: &dyn StorePort,
    key: &HoldKey,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    if load(store, key, now, relay)?.is_none() {
        return Ok(false);
    }
    claim_active_notice(store, key)
}

pub fn claim_immediate_notice(
    store: &dyn StorePort,
    key: &HoldKey,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    relay()?;
    claim_active_notice(store, key)
}

fn claim_active_notice(store: &dyn StorePort, key: &HoldKey) -> Result<bool, WeftonError> {
    let Some(row) = store.get(COLLECTION, &identity(key)?)? else {
        return Ok(false);
    };
    let (mut hold, active) = parse(&row)?;
    if !active || hold.notice_sent {
        return Ok(false);
    }
    hold.notice_sent = true;
    write_hold(store, Some(&row), &hold, true, None)?;
    Ok(true)
}

pub fn clear(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    actor: &str,
    authoritative: bool,
    top_authority: bool,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    // Holds clear for the top authority: a person, or a leader the caller
    // already verified against the live lease (this layer sees only the root
    // store, so it cannot verify itself).
    let person = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: None,
    });
    if !authoritative && !top_authority && !person {
        return Err(wefton_policy_rules::lead::leader_required(
            "runtime-hold clear",
            None,
            None,
        ));
    }
    lift(store, pool, now, actor, relay, |hold, active| {
        if authoritative {
            return (active && matches!(hold.kind, HoldKind::Quota { .. })).then_some(true);
        }
        if let HoldKind::Rate {
            ref mut attempt, ..
        } = hold.kind
        {
            let changed = *attempt != 0;
            *attempt = 0;
            if changed && !active {
                return Some(false);
            }
        }
        active.then_some(true)
    })
}

fn lift(
    store: &dyn StorePort,
    pool: &SeatPool,
    now: u64,
    actor: &str,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
    mut change: impl FnMut(&mut RuntimeHold, bool) -> Option<bool>,
) -> Result<bool, WeftonError> {
    relay()?;
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(store),
    );
    let mut cleared = false;
    let groups = pool.group_names(&catalog);
    for pool_name in std::iter::once(pool.hold_pool()).chain(pool.legacy_hold_pool()) {
        for name in &groups {
            // A named Codex seat checks default at admission, but its
            // model reading or explicit clear addresses only that model.
            if pool.runtime() == "openai.codex" && pool.model().is_some() && name == "default" {
                continue;
            }
            let key = HoldKey::new(&pool_name, name)?;
            let Some(row) = store.get(COLLECTION, &identity(&key)?)? else {
                continue;
            };
            let (mut hold, active) = parse(&row)?;
            let Some(clearing) = change(&mut hold, active) else {
                continue;
            };
            let event = clearing.then_some((actor, "runtime_hold.clear", now));
            write_hold(store, Some(&row), &hold, false, event)?;
            cleared |= clearing;
        }
    }
    if cleared {
        relay()?;
    }
    Ok(cleared)
}

/// A measured limit belongs to the plan that reported it. A complete
/// answer replaces even groups that disappeared. Refusals still require
/// the separate release margin, and named accounts have their own keys.
pub(crate) fn reconcile_measured(
    store: &dyn StorePort,
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    now: std::time::SystemTime,
    complete_query: bool,
) -> Result<(), WeftonError> {
    use wefton_contracts::usage_records::{ReadAttemptStatus, ReadingValidity};
    let attempt = &snapshot.health.latest_attempt;
    let runtime = &snapshot.binding.runtime_or_route_id;
    if attempt.status != ReadAttemptStatus::Success
        || !snapshot.applicability_known
        || snapshot.readings.is_empty()
        || snapshot.readings.iter().any(|r| {
            r.observed_at_utc != attempt.observed_at_utc
                || r.quota.runtime_or_route_id != *runtime
                || r.quota.opaque_source_id != snapshot.binding.opaque_source_binding
                || r.remaining_percent
                    .is_none_or(|n| !(0.0..=100.0).contains(&n))
                || r.used_percent.is_none_or(|n| !(0.0..=100.0).contains(&n))
                || crate::read_state::reading_validity(
                    r,
                    &snapshot.health,
                    snapshot.effective_check_minutes,
                    now,
                ) != ReadingValidity::Valid
        })
    {
        return Ok(());
    }
    let observed = attempt
        .observed_at_utc
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(store),
    );
    let mut batch = HoldBatch::default();
    for hold in peek_all(store, observed)? {
        if hold.reason != MEASURED_PLAN_LIMIT
            || hold.pool() != runtime
            || hold.set_at >= observed
            || !matches!(hold.kind, HoldKind::Quota { .. })
        {
            continue;
        }
        let covers = |r: &wefton_contracts::usage_records::QuotaReading| {
            SeatPool::reading_covers_hold(
                runtime,
                r.quota.model_scope.as_deref(),
                &catalog,
                hold.pool(),
                hold.quota_group(),
            )
        };
        if (!complete_query && !snapshot.readings.iter().any(covers))
            || snapshot.last_good_readings.iter().any(|r| {
                covers(r)
                    && (r.remaining_percent.is_none_or(|v| v <= 0.0)
                        || r.used_percent.is_none_or(|v| v >= 100.0))
            })
        {
            continue;
        }
        if let Some(row) = store.get(COLLECTION, &identity(&hold.key)?)?
            && parse(&row)? == (hold.clone(), true)
        {
            batch.stage(
                Some(&row),
                &hold,
                false,
                Some(("system:usage", "runtime_hold.clear", observed)),
                None,
            )?;
        }
    }
    if !batch.changes.is_empty() {
        batch.commit(store)?;
    }
    Ok(())
}

pub fn clear_after_reading(
    store: &dyn StorePort,
    pool: &SeatPool,
    observed_at: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    lift(
        store,
        pool,
        observed_at,
        "system:usage",
        relay,
        |hold, active| {
            (active && matches!(hold.kind, HoldKind::Quota { .. }) && observed_at > hold.set_at)
                .then_some(true)
        },
    )
}

pub fn clear_daily_count(
    store: &dyn StorePort,
    pool: &SeatPool,
    reason: &str,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    lift(store, pool, now, "system", relay, |hold, active| {
        (active && hold.reason == reason && matches!(hold.kind, HoldKind::Quota { .. }))
            .then_some(true)
    })
}

pub fn load_all(
    store: &dyn StorePort,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<Vec<RuntimeHold>, WeftonError> {
    relay()?;
    let holds = peek_all(store, 0)?;
    let mut active = Vec::new();
    for hold in holds {
        if let Some(current) = load(store, &hold.key, now, relay)? {
            active.push(current);
        }
    }
    Ok(active)
}

pub fn peek(
    store: &dyn StorePort,
    key: &HoldKey,
    now: u64,
) -> Result<Option<RuntimeHold>, WeftonError> {
    let Some(row) = store.get(COLLECTION, &identity(key)?)? else {
        return Ok(None);
    };
    let (hold, active) = parse(&row)?;
    if !active || deadline(&hold).is_some_and(|d| d <= now) {
        return Ok(None);
    }
    Ok(Some(hold))
}

pub fn peek_all(store: &dyn StorePort, now: u64) -> Result<Vec<RuntimeHold>, WeftonError> {
    const PAGE: usize = 256;
    let mut holds = Vec::new();
    let mut after = String::new();
    for _ in 0..100 {
        let rows = store.list_page(COLLECTION, &after, PAGE)?;
        let count = rows.len();
        for row in rows {
            after.clone_from(&row.id);
            let (hold, active) = parse(&row)?;
            if active && deadline(&hold).is_none_or(|at| at > now) {
                holds.push(hold);
            }
        }
        if count < PAGE {
            return Ok(holds);
        }
    }
    Err(error(
        ErrorCode::Unsupported,
        "Too many runtime holds to inspect / 執行環境暫停紀錄過多，無法檢查",
    ))
}

/// Whether a runtime has an active hold in the bounded host inventory.
pub fn runtime_is_held(
    store: &dyn StorePort,
    runtime: &str,
    now: u64,
) -> Result<bool, WeftonError> {
    let mut after = String::new();
    for _ in 0..100 {
        let rows = store.list_page(COLLECTION, &after, 256)?;
        if rows.is_empty() {
            return Ok(false);
        }
        let count = rows.len();
        for row in rows {
            after = row.id.clone();
            let (hold, active) = parse(&row)?;
            if active
                && deadline(&hold).is_none_or(|at| at > now)
                && hold.key.seat_pool().runtime() == runtime
            {
                return Ok(true);
            }
        }
        if count < 256 {
            return Ok(false);
        }
    }
    Err(error(
        ErrorCode::Unsupported,
        "Too many runtime holds to inspect / 執行環境暫停紀錄過多，無法檢查",
    ))
}
