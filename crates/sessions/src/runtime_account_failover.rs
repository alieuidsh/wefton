//! Ordered vendor account failover for new turns.
//!
//! Several accounts belong to one vendor. When one account is at cap or
//! rate-limited, only NEW turns move to the next account of the SAME vendor
//! with headroom. A running turn is never moved mid-turn: the account chosen
//! at admission is pinned per turn id.
//!
//! One audit record is written per move-over naming both account labels;
//! one leader notice is written per exhaustion naming the earliest reset.
//! Account labels appear in logs; credentials never do. Each account keeps
//! its own login reference used in place.

use std::collections::BTreeMap;
use wefton_contracts::model_ids::SeatPool;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};

/// Pinned account choice for one turn.
pub const SELECTION_COLLECTION: &str = "runtime-failover-selection";
/// One row per move-over, keyed by turn and its prior selection version.
pub const AUDIT_COLLECTION: &str = "runtime-failover-audit";
/// One row per exhaustion episode, keyed by vendor and reset.
pub const NOTICES_COLLECTION: &str = "runtime-failover-notices";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailoverSelection {
    pub vendor: String,
    pub account_label: String,
    pub turn_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FailoverError {
    /// No account pool registered for this vendor; caller falls back to the
    /// legacy single-pool admission. Only a successfully read empty pool (or
    /// an invalid vendor name) maps here; store errors propagate as
    /// [`FailoverError::Store`] so a corrupt or over-limit pool fails closed
    /// instead of silently taking the legacy path.
    NoPool,
    /// Every account is held. The caller delivers the leader notice as a
    /// durable envelope on the product message path (see
    /// [`exhaustion_notice_key`]): the episode row exists exactly once, and
    /// the envelope's idempotency key deduplicates redelivery after a crash
    /// between the send and its confirmation.
    Exhausted { earliest_reset: Option<u64> },
    /// The pool or its holds could not be read. Callers fail the turn with
    /// this error; they must not fall back to legacy admission.
    Store(WeftonError),
}

fn validate_token(value: &str, what: &str) -> Result<(), WeftonError> {
    if value.is_empty() || value.len() > 512 || !value.bytes().all(|b| b >= 0x20 && b != 0x7f) {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("Invalid failover {what} / 無效的容錯移轉{what}"),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("vendor_account_invalid".into()),
            )]),
        });
    }
    Ok(())
}

fn hex_bytes(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for b in text.bytes() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn selection_id(turn_id: &str) -> String {
    format!("selfail-{}", hex_bytes(turn_id))
}

fn audit_id(turn_id: &str, prior_version: Option<u64>) -> String {
    let base = format!("failover-{}", hex_bytes(turn_id));
    match prior_version {
        Some(version) => format!("{base}-{version}"),
        None => base,
    }
}

fn notice_id(vendor: &str, reset: Option<u64>) -> String {
    match reset {
        Some(at) => format!("exhausted-{}-{at}", hex_bytes(vendor)),
        None => format!("exhausted-{}-none", hex_bytes(vendor)),
    }
}

fn number(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

/// Bilingual exhaustion notice naming the earliest reset, with a stable
/// reason code. Credentials never appear here; only the reset instant.
pub fn exhaustion_message(vendor: &str, reset: Option<u64>) -> String {
    let reset_en = reset.map_or("unknown".to_string(), |at| format!("{at} ms"));
    let reset_zh = reset.map_or("未知".to_string(), |at| format!("{at} 毫秒"));
    format!(
        "All accounts for vendor {vendor} are at cap; earliest reset at {reset_en} (reason: runtime_accounts_exhausted) / 廠商 {vendor} 的所有帳號均已達上限；最早將於 {reset_zh} 重設（原因：runtime_accounts_exhausted）"
    )
}

/// Look up the pinned selection for a turn, if any. A running turn keeps its
/// account even when that account hits cap mid-turn.
pub fn get_selection(
    store: &dyn StorePort,
    turn_id: &str,
) -> Result<Option<FailoverSelection>, WeftonError> {
    validate_token(turn_id, "turn")?;
    let id = selection_id(turn_id);
    store
        .get(SELECTION_COLLECTION, &id)?
        .as_ref()
        .map(parse_selection)
        .transpose()
}

fn parse_selection(row: &StoredRecord) -> Result<FailoverSelection, WeftonError> {
    let string = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Invalid failover selection / 無效的容錯移轉選擇".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("vendor_account_invalid".into()),
            )]),
        }),
    };
    Ok(FailoverSelection {
        vendor: string("vendor")?,
        account_label: string("account_label")?,
        turn_id: string("turn_id")?,
    })
}

/// Select the account for a NEW turn, pin it, and record move-over or
/// exhaustion. When the pool has no accounts, returns [`FailoverError::NoPool`]
/// so the caller keeps the legacy single-pool path.
#[allow(clippy::too_many_arguments)]
pub fn admit_new_turn(
    store: &dyn StorePort,
    seat: &SeatPool,
    for_account: impl Fn(&str) -> Result<SeatPool, WeftonError>,
    turn_id: &str,
    actor: &str,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<(wefton_usage::vendor_accounts::VendorAccount, SeatPool), FailoverError> {
    let vendor = seat.runtime();
    validate_token(vendor, "vendor").map_err(|_| FailoverError::NoPool)?;
    validate_token(turn_id, "turn").map_err(|_| FailoverError::NoPool)?;
    let prior = store
        .get(SELECTION_COLLECTION, &selection_id(turn_id))
        .map_err(FailoverError::Store)?;
    let pinned = prior
        .as_ref()
        .map(parse_selection)
        .transpose()
        .map_err(FailoverError::Store)?;
    let pinned_old = pinned
        .as_ref()
        .filter(|pinned| pinned.vendor == vendor)
        .map(|pinned| pinned.account_label.as_str());
    let accounts = wefton_usage::vendor_accounts::ordered(store, vendor).map_err(|error| {
        match error.code {
            ErrorCode::InvalidInput => FailoverError::NoPool,
            _ => FailoverError::Store(error),
        }
    })?;
    if accounts.is_empty() {
        return Err(FailoverError::NoPool);
    }
    let mut first_free = None;
    let mut earliest: Option<u64> = None;
    let (pinned_accounts, others): (Vec<_>, Vec<_>) = accounts
        .iter()
        .partition(|account| Some(account.label.as_str()) == pinned_old);
    for account in pinned_accounts.into_iter().chain(others) {
        let pool = for_account(&account.label).map_err(FailoverError::Store)?;
        let holds = wefton_usage::vendor_accounts::account_holds(store, &pool, now, relay)
            .map_err(FailoverError::Store)?;
        if holds.is_empty() {
            if Some(account.label.as_str()) == pinned_old {
                relay().map_err(FailoverError::Store)?;
                return Ok((account.clone(), pool));
            }
            first_free = Some((account, pool));
            break;
        }
        if let Some(resets) = holds
            .iter()
            .map(wefton_usage::runtime_holds::deadline)
            .collect::<Option<Vec<_>>>()
            && let Some(reset) = resets.into_iter().max()
        {
            earliest = Some(earliest.map_or(reset, |prior| prior.min(reset)));
        }
    }
    let Some((selected, pool)) = first_free else {
        claim_exhaustion_notice(store, vendor, earliest, turn_id, now, relay, held)
            .map_err(FailoverError::Store)?;
        return Err(FailoverError::Exhausted {
            earliest_reset: earliest,
        });
    };
    let from = pinned_old.unwrap_or(&accounts[0].label);
    let prior_version = prior.as_ref().map(|row| row.version);
    let selection = selection_change(prior, vendor, &selected.label, turn_id, now);
    relay().map_err(FailoverError::Store)?;
    if from != selected.label {
        let (audit, obligation) = moveover_audit(
            audit_id(turn_id, prior_version),
            vendor,
            from,
            &selected.label,
            turn_id,
            "at_cap_or_rate_limited",
            now,
            actor,
            held,
        )
        .map_err(FailoverError::Store)?;
        store
            .commit_audited(&[selection, audit], &[obligation])
            .map_err(FailoverError::Store)?;
    } else {
        store
            .commit_batch(&[selection])
            .map_err(FailoverError::Store)?;
    }
    relay().map_err(FailoverError::Store)?;
    Ok((selected.clone(), pool))
}

fn selection_change(
    prior: Option<StoredRecord>,
    vendor: &str,
    label: &str,
    turn_id: &str,
    now: u64,
) -> AuditedChange {
    let collection = SELECTION_COLLECTION.into();
    let fields = BTreeMap::from([
        ("vendor".into(), JsonValue::String(vendor.into())),
        ("account_label".into(), JsonValue::String(label.into())),
        ("turn_id".into(), JsonValue::String(turn_id.into())),
        ("time".into(), number(now)),
    ]);
    match prior {
        Some(mut record) => {
            record.fields.extend(fields);
            AuditedChange::Replace { collection, record }
        }
        None => AuditedChange::Insert {
            collection,
            record: InsertRecord {
                id: selection_id(turn_id),
                fields,
            },
        },
    }
}

/// One audit record per move-over naming both account labels, never
/// credentials. The pin and audit share a batch so a retry can recover both.
#[allow(clippy::too_many_arguments)]
fn moveover_audit(
    id: String,
    vendor: &str,
    from_label: &str,
    to_label: &str,
    turn_id: &str,
    reason: &str,
    now: u64,
    actor: &str,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<(AuditedChange, AuditObligation), WeftonError> {
    let mut outbox = String::from("audit.obligation/");
    for b in format!("runtime-failover-{id}").bytes() {
        outbox.push_str(&format!("{b:02x}"));
    }
    let fields = BTreeMap::from([
        ("vendor".into(), JsonValue::String(vendor.into())),
        ("from_account".into(), JsonValue::String(from_label.into())),
        ("to_account".into(), JsonValue::String(to_label.into())),
        ("turn_id".into(), JsonValue::String(turn_id.into())),
        ("reason".into(), JsonValue::String(reason.into())),
        ("time".into(), number(now)),
        ("outboxKey".into(), JsonValue::String(outbox.clone())),
    ]);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "runtime.failover",
        &JsonValue::String(vendor.into()),
        &JsonValue::String(turn_id.into()),
        &JsonValue::Object(fields.clone()),
        held,
    )?;
    let change = AuditedChange::Insert {
        collection: AUDIT_COLLECTION.into(),
        record: InsertRecord { id, fields },
    };
    let obligation = AuditObligation {
        key: outbox,
        after_seq: 0,
        event,
    };
    Ok((change, obligation))
}

/// Idempotency key for the leader notice of one (vendor, reset) episode.
/// The key is stable for the episode, so the message layer delivers the
/// envelope exactly once even when a crash between the send and its
/// confirmation makes a later exhausted turn send it again.
pub fn exhaustion_notice_key(vendor: &str, earliest_reset: Option<u64>) -> String {
    format!("accounts-exhausted:{}", notice_id(vendor, earliest_reset))
}

/// Envelope body for the exhaustion notice. Episode-stable on purpose: the
/// same key with different content would conflict instead of deduplicating,
/// so no turn id or per-turn value may appear here. Labels and the reset
/// instant only; credentials never do.
pub fn exhaustion_notice_body(
    vendor: &str,
    earliest_reset: Option<u64>,
) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        (
            "kind".into(),
            JsonValue::String("accounts_exhausted".into()),
        ),
        (
            "text".into(),
            JsonValue::String(exhaustion_message(vendor, earliest_reset)),
        ),
        ("vendor".into(), JsonValue::String(vendor.into())),
        (
            "earliest_reset_ms".into(),
            earliest_reset.map_or(JsonValue::Null, number),
        ),
        (
            "reason".into(),
            JsonValue::String("runtime_accounts_exhausted".into()),
        ),
    ])
}

/// Whether the leader notice for one (vendor, reset) episode was delivered.
/// A missing row reads as unconfirmed, so a crash before the claim still
/// delivers on the next exhausted turn.
pub fn notice_confirmed(
    store: &dyn StorePort,
    vendor: &str,
    earliest_reset: Option<u64>,
) -> Result<bool, WeftonError> {
    let id = notice_id(vendor, earliest_reset);
    let row = store.get(NOTICES_COLLECTION, &id)?;
    Ok(matches!(
        row.as_ref().and_then(|row| row.fields.get("notice_sent")),
        Some(JsonValue::Bool(true))
    ))
}

/// Claim the exhaustion notice row for one (vendor, reset) episode. The row
/// exists exactly once however many exhausted turns claim it; concurrent
/// claims converge on the single row. Delivery is a durable envelope sent by
/// the caller whenever the row is unconfirmed (see [`notice_confirmed`]):
/// the envelope's idempotency key ([`exhaustion_notice_key`]) deduplicates a
/// resend after a crash between the send and its confirmation, and delivery
/// itself is confirmed with [`confirm_notice_delivery`].
fn claim_exhaustion_notice(
    store: &dyn StorePort,
    vendor: &str,
    earliest_reset: Option<u64>,
    turn_id: &str,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
    held: &wefton_foundation::redact::HeldValueRegistry,
) -> Result<(), WeftonError> {
    relay()?;
    let id = notice_id(vendor, earliest_reset);
    if store.get(NOTICES_COLLECTION, &id)?.is_some() {
        return Ok(());
    }
    let mut outbox = String::from("audit.obligation/");
    for b in format!("runtime-exhausted-{id}").bytes() {
        outbox.push_str(&format!("{b:02x}"));
    }
    let data = JsonValue::Object(BTreeMap::from([
        ("vendor".into(), JsonValue::String(vendor.into())),
        (
            "earliest_reset".into(),
            earliest_reset.map_or(JsonValue::Null, number),
        ),
        ("turn_id".into(), JsonValue::String(turn_id.into())),
        ("time".into(), number(now)),
        ("notice_sent".into(), JsonValue::Bool(false)),
        ("outboxKey".into(), JsonValue::String(outbox.clone())),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system",
        "runtime.accounts_exhausted",
        &JsonValue::String(vendor.into()),
        &JsonValue::String(turn_id.into()),
        &data,
        held,
    )?;
    let fields = match &data {
        JsonValue::Object(map) => map.clone(),
        _ => BTreeMap::new(),
    };
    let change = AuditedChange::Insert {
        collection: NOTICES_COLLECTION.into(),
        record: InsertRecord {
            id: id.clone(),
            fields: fields.clone(),
        },
    };
    let obligation = wefton_state_ports::store::AuditObligation {
        key: outbox,
        after_seq: 0,
        event,
    };
    match store.commit_audited(&[change], std::slice::from_ref(&obligation)) {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Conflict => return Ok(()),
        Err(error) if error.code == ErrorCode::Unsupported => {
            match store.insert(
                NOTICES_COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields: fields.clone(),
                },
            ) {
                Ok(_) => {}
                Err(inner) if inner.code == ErrorCode::Conflict => return Ok(()),
                Err(inner) => return Err(inner),
            }
        }
        Err(error) => return Err(error),
    }
    relay()?;
    Ok(())
}

/// Confirm that the leader notice for one (vendor, reset) episode was
/// delivered. The confirmation is a version-guarded compare-and-swap from
/// `notice_sent: false` to `true`, so exactly one claimant wins even when two
/// exhausted turns race; the loser learns delivery already happened. A crash
/// between the envelope send and this confirmation leaves the row
/// unconfirmed, so the next exhausted turn sends again with the same
/// idempotency key and the message layer deduplicates it. Returns true when
/// this call performed the confirmation.
pub fn confirm_notice_delivery(
    store: &dyn StorePort,
    vendor: &str,
    earliest_reset: Option<u64>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    relay()?;
    let id = notice_id(vendor, earliest_reset);
    let Some(existing) = store.get(NOTICES_COLLECTION, &id)? else {
        return Ok(false);
    };
    if matches!(
        existing.fields.get("notice_sent"),
        Some(JsonValue::Bool(true))
    ) {
        return Ok(false);
    }
    let version = existing.version;
    let mut updated = existing.clone();
    updated
        .fields
        .insert("notice_sent".into(), JsonValue::Bool(true));
    let replacement = updated.clone();
    match store.update(NOTICES_COLLECTION, &id, Some(version), &mut |row| {
        *row = replacement.clone();
        Ok(None)
    }) {
        Ok(_) => {
            relay()?;
            Ok(true)
        }
        Err(error) if error.code == ErrorCode::Conflict => Ok(false),
        Err(error) => Err(error),
    }
}

/// Build the exhaustion error returned to admission: no turn starts, one
/// notice names the earliest reset, in EN + zh-TW with a stable reason code.
pub fn exhaustion_error(vendor: &str, earliest_reset: Option<u64>) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: exhaustion_message(vendor, earliest_reset),
        details: BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("runtime_accounts_exhausted".into()),
            ),
            ("vendor".into(), JsonValue::String(vendor.into())),
            (
                "earliest_reset_ms".into(),
                earliest_reset.map_or(JsonValue::Null, number),
            ),
            (
                "message_zh_tw".into(),
                JsonValue::String(exhaustion_message(vendor, earliest_reset)),
            ),
        ]),
    }
}
