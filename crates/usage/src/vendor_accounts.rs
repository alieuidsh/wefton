//! Ordered multi-account pool per vendor for runtime failover.
//!
//! Several accounts belong to one vendor (the runtime pool id). When one
//! account hits its cap, new turns move to the next account of the same
//! vendor with headroom. Moves never cross vendors.
//!
//! Each account keeps its own login reference used in place; audit records
//! and notices name accounts by label only, never credentials.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

pub use wefton_feature_ports::launch_judge::{ACCOUNTS_COLLECTION, MAX_ACCOUNTS_PER_VENDOR};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorAccount {
    /// Vendor id (the runtime pool id, e.g. the runtime plugin id).
    pub vendor: String,
    /// Human-readable account label, unique per vendor. Only labels appear
    /// in logs, audits and notices.
    pub label: String,
    /// Opaque login reference used in place at dispatch (e.g. the binding
    /// id). Never copied into logs, audits or notices.
    pub login_ref: String,
    /// Order within the vendor pool (lower runs first).
    pub order: u64,
}

fn validate_part(part: &str) -> Result<(), WeftonError> {
    if part.is_empty() || part.len() > 256 || !part.bytes().all(|b| b >= 0x20 && b != 0x7f) {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid vendor account / 無效的廠商帳號".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("vendor_account_invalid".into()),
            )]),
        });
    }
    Ok(())
}

fn validate_login_ref(login_ref: &str) -> Result<(), WeftonError> {
    if login_ref.is_empty()
        || login_ref.len() > 512
        || !login_ref.bytes().all(|b| b >= 0x20 && b != 0x7f)
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid vendor account login / 無效的廠商帳號登入".into(),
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

/// Deterministic record id for one (vendor, label) pair.
pub fn account_id(vendor: &str, label: &str) -> String {
    format!("acct-{}-{}", hex_bytes(vendor), hex_bytes(label))
}

fn fields(account: &VendorAccount) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("vendor".into(), JsonValue::String(account.vendor.clone())),
        ("label".into(), JsonValue::String(account.label.clone())),
        (
            "login_ref".into(),
            JsonValue::String(account.login_ref.clone()),
        ),
        (
            "order".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                account.order,
            )),
        ),
    ])
}

fn parse(row: &StoredRecord) -> Result<VendorAccount, WeftonError> {
    let bad = || WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Invalid vendor account / 無效的廠商帳號".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("vendor_account_invalid".into()),
        )]),
    };
    let string = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(s)) => Ok(s.clone()),
        _ => Err(bad()),
    };
    let order = match row.fields.get("order") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n)))
            if *n >= 0 =>
        {
            *n as u64
        }
        _ => return Err(bad()),
    };
    let vendor = string("vendor")?;
    let label = string("label")?;
    let login_ref = string("login_ref")?;
    validate_part(&vendor).map_err(|_| bad())?;
    validate_part(&label).map_err(|_| bad())?;
    validate_login_ref(&login_ref).map_err(|_| bad())?;
    if account_id(&vendor, &label) != row.id {
        return Err(bad());
    }
    Ok(VendorAccount {
        vendor,
        label,
        login_ref,
        order,
    })
}

/// Register (insert or replace) one account. The login reference is stored
/// but never appears in audit events or logs; audits name labels only.
pub fn register(
    store: &dyn StorePort,
    account: &VendorAccount,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<bool, WeftonError> {
    validate_part(&account.vendor)?;
    validate_part(&account.label)?;
    validate_login_ref(&account.login_ref)?;
    relay()?;
    let id = account_id(&account.vendor, &account.label);
    let data = fields(account);
    match store.get(ACCOUNTS_COLLECTION, &id)? {
        Some(existing) => {
            let prior = parse(&existing)?;
            if prior == *account {
                return Ok(false);
            }
            let version = existing.version;
            store.update(ACCOUNTS_COLLECTION, &id, Some(version), &mut |row| {
                row.fields = data.clone();
                Ok(None)
            })?;
        }
        None => {
            store.insert(
                ACCOUNTS_COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields: data.clone(),
                },
            )?;
        }
    }
    relay()?;
    Ok(true)
}

/// Ordered accounts for one vendor only. Never returns another vendor's
/// accounts. Bounded to [`MAX_ACCOUNTS_PER_VENDOR`] rows.
pub fn ordered(store: &dyn StorePort, vendor: &str) -> Result<Vec<VendorAccount>, WeftonError> {
    validate_part(vendor)?;
    let rows = wefton_feature_ports::launch_judge::vendor_account_rows(store, vendor)?;
    let mut accounts = Vec::with_capacity(rows.len());
    for row in &rows {
        accounts.push(parse(row)?);
    }
    accounts.sort_by(|a, b| a.order.cmp(&b.order).then(a.label.cmp(&b.label)));
    Ok(accounts)
}

/// Per-account runtime-pool name. The pool embeds the escaped account label so
/// holds for one account never block another; the vendor prefix keeps moves
/// within the same vendor. Distinct (vendor, label) pairs always map to
/// distinct pools.
pub fn account_pool(vendor: &str, label: &str) -> Result<String, WeftonError> {
    validate_part(vendor)?;
    validate_part(label)?;
    let pool =
        wefton_contracts::model_ids::SeatPool::new(vendor, Some(label), None, None).hold_pool();
    if pool.len() > 256 {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid vendor account pool / 無效的廠商帳號池".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("vendor_account_invalid".into()),
            )]),
        });
    }
    Ok(pool)
}

/// Raw (pre-escape) pool key for one account, used only by the existing
/// account-key migration when the storage spelling actually differs.
fn legacy_account_pool_key(
    pool: &wefton_contracts::model_ids::SeatPool,
    key: &crate::runtime_holds::HoldKey,
) -> Option<crate::runtime_holds::HoldKey> {
    crate::runtime_holds::HoldKey::new(&pool.legacy_hold_pool()?, key.quota_group()).ok()
}

/// Load the hold for one account, migrating a pre-escape row forward. The new
/// key is read first; when it holds nothing but a legacy raw-`vendor#label`
/// row is still active, that hold is honored and copied under the new key so
/// later reads need no fallback. The legacy row is left in place (inert: all
/// writes go to the new key, all reads prefer it). An ambiguous legacy row is
/// honored by every account that reads it (fail closed); only genuinely old
/// rows match, since new writes never use the raw form.
fn load_account_hold(
    store: &dyn StorePort,
    pool: &wefton_contracts::model_ids::SeatPool,
    label: &str,
    group: &str,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<Option<crate::runtime_holds::RuntimeHold>, WeftonError> {
    let key = crate::runtime_holds::HoldKey::new(&account_pool(pool.runtime(), label)?, group)?;
    if let Some(hold) = crate::runtime_holds::load(store, &key, now, relay)? {
        return Ok(Some(hold));
    }
    let Some(legacy) = legacy_account_pool_key(pool, &key) else {
        return Ok(None);
    };
    let Some(legacy_hold) = crate::runtime_holds::load(store, &legacy, now, relay)? else {
        return Ok(None);
    };
    let mut migrated = legacy_hold.clone();
    migrated.key = key;
    crate::runtime_holds::set(store, migrated, "system", relay)?;
    Ok(Some(legacy_hold))
}

pub fn account_holds(
    store: &dyn StorePort,
    pool: &wefton_contracts::model_ids::SeatPool,
    now: u64,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<Vec<crate::runtime_holds::RuntimeHold>, WeftonError> {
    let Some(label) = pool.account() else {
        return Ok(Vec::new());
    };
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(store),
    );
    let mut holds = Vec::new();
    for group in pool.group_names(&catalog) {
        if let Some(hold) = load_account_hold(store, pool, label, &group, now, relay)? {
            holds.push(hold);
        }
    }
    Ok(holds)
}

#[cfg(test)]
mod pool_key_tests {
    use super::*;

    #[test]
    fn hash_names_map_to_distinct_pools() {
        let left = account_pool("a#b", "c").expect("pool key");
        let right = account_pool("a", "b#c").expect("pool key");
        assert_ne!(left, right, "distinct accounts must not share a hold pool");
    }

    #[test]
    fn escaped_names_do_not_collide_with_raw_names() {
        let escaped = account_pool("a#b", "c").expect("pool");
        assert_eq!(escaped, "a%23b#c");
        let lookalike = account_pool("a%23b", "c").expect("pool");
        assert_eq!(lookalike, "a%2523b#c");
        assert_ne!(escaped, lookalike);
    }

    #[test]
    fn plain_names_keep_stable_pools() {
        assert_eq!(
            account_pool("openai.codex", "acct-1").expect("pool"),
            "openai.codex#acct-1"
        );
    }
}
