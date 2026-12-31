use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub(super) fn json_field_string(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match map.get(key)? {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

pub(super) fn json_get_string(value: &JsonValue, key: &str) -> Option<String> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    json_field_string(map, key)
}

pub(super) fn json_get_bool(value: &JsonValue, key: &str) -> Option<bool> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    match map.get(key)? {
        JsonValue::Bool(b) => Some(*b),
        _ => None,
    }
}

pub(super) fn json_finite_u64(value: &JsonValue, key: &str) -> Option<u64> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    let n = json_field_finite_f64(map, key)?;
    if n.fract() != 0.0 {
        return None;
    }
    Some(n as u64)
}

pub(super) fn json_finite_f64(value: &JsonValue, key: &str) -> Option<f64> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    json_field_finite_f64(map, key)
}

pub(super) fn json_field_finite_f64(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<f64> {
    let n = match map.get(key)? {
        JsonValue::Number(n) => json_num_f64(n)?,
        _ => return None,
    };
    (n.is_finite() && n >= 0.0).then_some(n)
}

pub(super) fn json_num_f64(n: &JsonNumber) -> Option<f64> {
    match n {
        JsonNumber::Signed(v) => Some(*v as f64),
        JsonNumber::Unsigned(v) => Some(*v as f64),
        JsonNumber::Float(v) => Some(*v),
    }
}

pub(super) fn json_num_u64(n: &JsonNumber) -> Option<u64> {
    match n {
        JsonNumber::Unsigned(v) => Some(*v),
        JsonNumber::Signed(v) if *v >= 0 => Some(*v as u64),
        _ => None,
    }
}

pub(super) fn json_parse_time(value: &JsonValue, key: &str) -> Option<SystemTime> {
    json_get_string(value, key)
        .as_deref()
        .and_then(parse_iso_time)
}

pub(crate) fn parse_iso_time(text: &str) -> Option<SystemTime> {
    if text.len() < 19 {
        return None;
    }
    let y: i32 = text.get(0..4)?.parse().ok()?;
    let m: i32 = text.get(5..7)?.parse().ok()?;
    let d: i32 = text.get(8..10)?.parse().ok()?;
    let hh: i32 = text.get(11..13)?.parse().ok()?;
    let mm: i32 = text.get(14..16)?.parse().ok()?;
    let ss: i32 = text.get(17..19)?.parse().ok()?;
    if y < 1970
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&hh)
        || !(0..=59).contains(&mm)
        || !(0..=59).contains(&ss)
    {
        return None;
    }
    let mut days: i64 = 0;
    for year in 1970..y {
        days += if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
            366
        } else {
            365
        };
    }
    let md = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for month in 1..m {
        let mut mdays = md[(month - 1) as usize];
        if month == 2 && ((y % 4 == 0 && y % 100 != 0) || y % 400 == 0) {
            mdays += 1;
        }
        days += mdays as i64;
    }
    days += (d - 1) as i64;
    let secs = days * 86_400 + hh as i64 * 3600 + mm as i64 * 60 + ss as i64;
    UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(secs).ok()?))
}

pub(crate) fn parse_json_value(text: &str) -> Result<JsonValue, ()> {
    let bytes = text.as_bytes();
    let (value, end) = parse_json_at(bytes, 0, 0)?;
    if skip_ws(bytes, end) != bytes.len() {
        return Err(());
    }
    Ok(value)
}

fn parse_json_at(bytes: &[u8], start: usize, depth: usize) -> Result<(JsonValue, usize), ()> {
    if depth > 32 {
        return Err(());
    }
    let i = skip_ws(bytes, start);
    if i >= bytes.len() {
        return Err(());
    }
    match bytes[i] {
        b'n' if bytes.get(i..i + 4) == Some(b"null") => {
            Ok((JsonValue::Null, skip_ws(bytes, i + 4)))
        }
        b't' if bytes.get(i..i + 4) == Some(b"true") => {
            Ok((JsonValue::Bool(true), skip_ws(bytes, i + 4)))
        }
        b'f' if bytes.get(i..i + 5) == Some(b"false") => {
            Ok((JsonValue::Bool(false), skip_ws(bytes, i + 5)))
        }
        b'"' => parse_string(bytes, i + 1),
        b'{' => parse_object(bytes, i + 1, depth + 1),
        b'[' => parse_array(bytes, i + 1, depth + 1),
        b'-' | b'0'..=b'9' => parse_number(bytes, i),
        _ => Err(()),
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_string(bytes: &[u8], start: usize) -> Result<(JsonValue, usize), ()> {
    let mut out = String::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Ok((JsonValue::String(out), skip_ws(bytes, i + 1))),
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return Err(());
                }
                let ch = match bytes[i] {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    _ => return Err(()),
                };
                out.push(ch);
            }
            b => out.push(b as char),
        }
        i += 1;
    }
    Err(())
}

fn parse_number(bytes: &[u8], start: usize) -> Result<(JsonValue, usize), ()> {
    let mut i = start;
    while i < bytes.len()
        && (bytes[i] == b'-'
            || bytes[i].is_ascii_digit()
            || bytes[i] == b'.'
            || bytes[i] == b'e'
            || bytes[i] == b'E'
            || bytes[i] == b'+')
    {
        i += 1;
    }
    let slice = std::str::from_utf8(&bytes[start..i]).map_err(|_| ())?;
    let number = JsonNumber::parse_json_token(slice).ok_or(())?;
    Ok((JsonValue::Number(number), skip_ws(bytes, i)))
}

fn parse_array(bytes: &[u8], start: usize, depth: usize) -> Result<(JsonValue, usize), ()> {
    let mut items = Vec::new();
    let mut i = skip_ws(bytes, start);
    if bytes.get(i) == Some(&b']') {
        return Ok((JsonValue::Array(items), skip_ws(bytes, i + 1)));
    }
    loop {
        let (item, next) = parse_json_at(bytes, i, depth)?;
        items.push(item);
        i = skip_ws(bytes, next);
        match bytes.get(i) {
            Some(b',') => i = skip_ws(bytes, i + 1),
            Some(b']') => return Ok((JsonValue::Array(items), skip_ws(bytes, i + 1))),
            _ => return Err(()),
        }
    }
}

fn parse_object(bytes: &[u8], start: usize, depth: usize) -> Result<(JsonValue, usize), ()> {
    let mut map = BTreeMap::new();
    let mut i = skip_ws(bytes, start);
    if bytes.get(i) == Some(&b'}') {
        return Ok((JsonValue::Object(map), skip_ws(bytes, i + 1)));
    }
    loop {
        let (key_val, next) = parse_json_at(bytes, i, depth)?;
        let JsonValue::String(key) = key_val else {
            return Err(());
        };
        let i2 = skip_ws(bytes, next);
        if bytes.get(i2) != Some(&b':') {
            return Err(());
        }
        let (val, next2) = parse_json_at(bytes, skip_ws(bytes, i2 + 1), depth)?;
        map.insert(key, val);
        i = skip_ws(bytes, next2);
        match bytes.get(i) {
            Some(b',') => i = skip_ws(bytes, i + 1),
            Some(b'}') => return Ok((JsonValue::Object(map), skip_ws(bytes, i + 1))),
            _ => return Err(()),
        }
    }
}
