use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{JsonNumber, JsonValue};

use super::{
    RoutingSourceKind, ShippedRoutingEnvelope, ShippedRoutingPrice, ShippedRoutingRecord,
    ShippedRoutingTable, ShippedRoutingTier,
};

const INVALID_RUNTIME: &str = "invalid_manifest_runtime";
const INVALID_TABLE: &str = "invalid_table_shape";
const VERSION: &str = "unsupported_version";
const RECORDS: &str = "invalid_records";
const RECORD_SHAPE: &str = "invalid_record_shape";
const RECORD_KEY: &str = "unknown_record_key";
const IDENTITY: &str = "invalid_identity";
const DUPLICATE: &str = "duplicate_identity";
const MISMATCH: &str = "runtime_mismatch";
const ENVELOPE_SHAPE: &str = "invalid_envelope_shape";
const ENVELOPE_KEY: &str = "unknown_envelope_key";
const TIER: &str = "invalid_tier";
const PRICE: &str = "invalid_price";
const SOURCE_KIND: &str = "invalid_source_kind";
const SOURCE_REF: &str = "invalid_source_ref";
const DATE: &str = "invalid_date";
const VERIFIED: &str = "invalid_verified";
const CURRENCY: &str = "invalid_currency";

type Object = BTreeMap<String, JsonValue>;

fn object(value: &JsonValue) -> Option<&Object> {
    match value {
        JsonValue::Object(v) => Some(v),
        _ => None,
    }
}

fn string(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(v)) => Some(v),
        _ => None,
    }
}

fn valid_identity(s: &str, runtime: bool) -> bool {
    !s.is_empty()
        && s.trim() == s
        && !s.chars().any(char::is_control)
        && (!runtime || !s.contains('/'))
}

fn pair(row: &JsonValue) -> Option<(&str, &str)> {
    let row = object(row)?;
    let runtime = string(row.get("runtime_key"))?;
    let model = string(row.get("canonical_model_id"))?;
    if valid_identity(runtime, true) && valid_identity(model, false) {
        Some((runtime, model))
    } else {
        None
    }
}

fn runtime_id(s: &str) -> bool {
    let mut parts = s.split('.');
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None)
        if valid(a) && valid(b))
}

pub(super) fn decode(manifest: &JsonValue) -> ShippedRoutingTable {
    let invalid = |reason: &str| ShippedRoutingTable::Invalid {
        reason: reason.to_owned(),
    };
    let Some(root) = object(manifest) else {
        return invalid(INVALID_RUNTIME);
    };
    let Some(table) = root.get("model_routing") else {
        return ShippedRoutingTable::Missing;
    };
    let Some(table) = object(table) else {
        return invalid(INVALID_TABLE);
    };
    if table.len() != 2 || !table.contains_key("version") || !table.contains_key("records") {
        return invalid(INVALID_TABLE);
    }
    if !matches!(
        table.get("version"),
        Some(JsonValue::Number(
            JsonNumber::Signed(1) | JsonNumber::Unsigned(1)
        ))
    ) {
        return invalid(VERSION);
    }
    let Some(JsonValue::Array(records)) = table.get("records") else {
        return invalid(RECORDS);
    };
    let id = root
        .get("metadata")
        .and_then(object)
        .and_then(|metadata| string(metadata.get("id")));
    let Some(id) = id.filter(|id| runtime_id(id)) else {
        return invalid(INVALID_RUNTIME);
    };
    if string(root.get("kind")) != Some("AgentRuntimePlugin") {
        return invalid(INVALID_RUNTIME);
    }
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for row in records {
        if let Some(identity) = pair(row)
            && !seen.insert(identity)
        {
            duplicates.insert(identity);
        }
    }
    ShippedRoutingTable::Records(
        records
            .iter()
            .map(|row| {
                if pair(row).is_some_and(|identity| duplicates.contains(&identity)) {
                    Err(DUPLICATE.to_owned())
                } else {
                    record(row, id).map_err(str::to_owned)
                }
            })
            .collect(),
    )
}

fn record(value: &JsonValue, runtime_id: &str) -> Result<ShippedRoutingRecord, &'static str> {
    let row = object(value).ok_or(RECORD_SHAPE)?;
    let required = [
        "runtime_key",
        "canonical_model_id",
        "tier",
        "input_price",
        "output_price",
    ];
    if row
        .keys()
        .any(|key| !required.contains(&key.as_str()) && key != "currency")
    {
        return Err(RECORD_KEY);
    }
    if required.iter().any(|key| !row.contains_key(*key)) {
        return Err(RECORD_SHAPE);
    }
    let (runtime, model) = pair(value).ok_or(IDENTITY)?;
    if runtime != runtime_id {
        return Err(MISMATCH);
    }
    let tier = envelope(&row["tier"], tier)?;
    let input_price = envelope(&row["input_price"], price)?;
    let output_price = envelope(&row["output_price"], price)?;
    let currency = match row.get("currency") {
        Some(JsonValue::String(value)) if currency_code(value) => Some(value.clone()),
        Some(_) => return Err(CURRENCY),
        None => None,
    };
    if currency.is_none()
        && (matches!(input_price.value, ShippedRoutingPrice::Amount(_))
            || matches!(output_price.value, ShippedRoutingPrice::Amount(_)))
    {
        return Err(CURRENCY);
    }
    Ok(ShippedRoutingRecord {
        runtime_key: runtime.to_owned(),
        canonical_model_id: model.to_owned(),
        tier,
        input_price,
        output_price,
        currency,
    })
}

fn tier(value: &JsonValue) -> Result<ShippedRoutingTier, &'static str> {
    match value {
        JsonValue::String(v) => match v.as_str() {
            "top" => Ok(ShippedRoutingTier::Top),
            "high" => Ok(ShippedRoutingTier::High),
            "mid" => Ok(ShippedRoutingTier::Mid),
            "low" => Ok(ShippedRoutingTier::Low),
            _ => Err(TIER),
        },
        _ => Err(TIER),
    }
}

fn price(value: &JsonValue) -> Result<ShippedRoutingPrice, &'static str> {
    match value {
        JsonValue::Number(n @ JsonNumber::Signed(0..))
        | JsonValue::Number(n @ JsonNumber::Unsigned(_)) => Ok(ShippedRoutingPrice::Amount(*n)),
        JsonValue::Number(n @ JsonNumber::Float(v)) if v.is_finite() && *v >= 0.0 => {
            Ok(ShippedRoutingPrice::Amount(*n))
        }
        JsonValue::String(v) if v == "not applicable" => Ok(ShippedRoutingPrice::NotApplicable),
        _ => Err(PRICE),
    }
}

fn envelope<T>(
    value: &JsonValue,
    decode_value: fn(&JsonValue) -> Result<T, &'static str>,
) -> Result<ShippedRoutingEnvelope<T>, &'static str> {
    let obj = object(value).ok_or(ENVELOPE_SHAPE)?;
    let keys = ["value", "source_kind", "source_ref", "date", "verified"];
    if obj.keys().any(|key| !keys.contains(&key.as_str())) {
        return Err(ENVELOPE_KEY);
    }
    if keys.iter().any(|key| !obj.contains_key(*key)) {
        return Err(ENVELOPE_SHAPE);
    }
    let value = decode_value(&obj["value"])?;
    if string(obj.get("source_kind")) != Some("shipped") {
        return Err(SOURCE_KIND);
    }
    let source_ref = string(obj.get("source_ref"))
        .filter(|s| https_url(s))
        .ok_or(SOURCE_REF)?;
    let date = string(obj.get("date"))
        .filter(|s| date_valid(s))
        .ok_or(DATE)?;
    let Some(JsonValue::Bool(verified)) = obj.get("verified") else {
        return Err(VERIFIED);
    };
    Ok(ShippedRoutingEnvelope {
        value,
        source_kind: RoutingSourceKind::Shipped,
        source_ref: source_ref.to_owned(),
        date: date.to_owned(),
        verified: *verified,
    })
}

fn currency_code(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())
}

fn https_url(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("https://") else {
        return false;
    };
    if !rest.is_ascii() || rest.bytes().any(|b| b <= b' ' || b == 127 || b == b'\\') {
        return false;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let dns_name = host.strip_suffix('.').unwrap_or(host);
    if dns_name.is_empty()
        || dns_name.len() > 253
        || dns_name.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return false;
    }
    if let Some(port) = port {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if !matches!(port.parse::<u16>(), Ok(1..=65535)) {
            return false;
        }
    }
    let bytes = &rest.as_bytes()[authority_end..];
    let mut i = 0;
    let mut fragment = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return false;
            }
            i += 3;
            continue;
        }
        if b == b'#' {
            if fragment {
                return false;
            }
            fragment = true;
        } else if !(b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/?".contains(&b)) {
            return false;
        }
        i += 1;
    }
    true
}

fn date_valid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return false;
    }
    let number = |start: usize, end: usize| -> Option<u32> {
        let digits = &b[start..end];
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        digits.iter().try_fold(0_u32, |n, digit| {
            n.checked_mul(10)?.checked_add(u32::from(*digit - b'0'))
        })
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0, 4),
        number(5, 7),
        number(8, 10),
        number(11, 13),
        number(14, 16),
        number(17, 19),
    ) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    if day == 0 || day > days || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let mut i = 19;
    if b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i == b.len() {
            return false;
        }
    }
    match b[i] {
        b'Z' => i + 1 == b.len(),
        b'+' | b'-' if i + 6 == b.len() && b[i + 3] == b':' => {
            matches!(
                (number(i + 1, i + 3), number(i + 4, i + 6)),
                (Some(0..=23), Some(0..=59))
            )
        }
        _ => false,
    }
}
