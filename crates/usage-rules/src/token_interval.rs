use std::collections::{BTreeMap, BTreeSet};
use wefton_contracts::usage_records::{
    TokenCompleteness, TokenContribution, TokenCounters, TokenCoverageReason, TokenCursor,
    TokenInterval, TokenIntervalCoverage,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::server_depth::max_json_depth;

pub fn select_interval(
    snapshot: &wefton_contracts::usage_records::TokenSnapshot,
    previous_cursor: Option<&wefton_contracts::usage_records::TokenCursor>,
) -> wefton_contracts::usage_records::TokenInterval {
    let unknown = |reason: &str, previous: Option<&TokenCursor>| TokenInterval {
        previous_cursor: previous.cloned(),
        high_water_cursor: snapshot.current_cursor.clone(),
        coverage: TokenIntervalCoverage::Unknown,
        reasons: vec![reason.to_string()],
    };
    let Some(current) = &snapshot.current_cursor else {
        return unknown("source_cursor_unavailable", previous_cursor);
    };
    let identity_missing = |cursor: &TokenCursor| cursor.source_identity.is_empty();
    if identity_missing(current) {
        return unknown("source_identity_unavailable", previous_cursor);
    }
    let earliest = snapshot.earliest_retained_cursor.as_ref();
    let same_source = |cursor: &TokenCursor| {
        !identity_missing(cursor) && cursor.source_identity == current.source_identity
    };
    let (lower, coverage, mut reasons) = match previous_cursor {
        None => match earliest {
            None => return unknown("retained_boundary_unavailable", None),
            Some(first) if !same_source(first) => return unknown("source_identity_changed", None),
            Some(first) if first.sequence > current.sequence => {
                return unknown("cursor_regressed", None);
            }
            Some(first) => (
                first,
                TokenIntervalCoverage::Unavailable,
                vec!["earlier_coverage_unavailable".to_string()],
            ),
        },
        Some(previous) if !same_source(previous) => {
            return unknown("source_identity_changed", Some(previous));
        }
        Some(previous) if earliest.is_some_and(|first| previous.sequence < first.sequence) => {
            return unknown("retention_gap", Some(previous));
        }
        Some(previous) if previous.sequence > current.sequence => {
            return unknown("cursor_regressed", Some(previous));
        }
        Some(previous) => (previous, snapshot.coverage.clone(), Vec::new()),
    };
    let coverage = match snapshot.coverage {
        TokenIntervalCoverage::Unknown => TokenIntervalCoverage::Unknown,
        _ => coverage,
    };
    reasons.extend(snapshot.reasons.iter().cloned());
    if matches!(coverage, TokenIntervalCoverage::Unknown) && reasons.is_empty() {
        reasons.push("source_coverage_unknown".to_string());
    }
    TokenInterval {
        previous_cursor: Some(lower.clone()),
        high_water_cursor: Some(current.clone()),
        coverage,
        reasons,
    }
}

pub fn interval_contributions(
    snapshot: &wefton_contracts::usage_records::TokenSnapshot,
    interval: &wefton_contracts::usage_records::TokenInterval,
) -> Vec<wefton_contracts::usage_records::TokenContribution> {
    let Some(high) = &interval.high_water_cursor else {
        return Vec::new();
    };
    let lower = interval
        .previous_cursor
        .as_ref()
        .map(|cursor| cursor.sequence);
    let mut ordered: Vec<&TokenContribution> = snapshot.contributions.iter().collect();
    ordered.sort_by_key(|contribution| contribution.cursor.sequence);
    let mut seen = BTreeSet::new();
    ordered
        .into_iter()
        .filter(|contribution| seen.insert(contribution.contribution_id.as_str()))
        .filter(|contribution| {
            let cursor = &contribution.cursor;
            cursor.source_identity == high.source_identity
                && cursor.sequence <= high.sequence
                && lower.is_none_or(|lower| cursor.sequence > lower)
        })
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenGroup {
    pub runtime: String,
    pub agent: Option<String>,
    pub turns: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub total: Option<u64>,
    pub known_subtotal: u64,
    pub unknown_turns: u64,
    pub models: Vec<String>,
    pub coverage: Vec<wefton_contracts::usage_records::TokenCoverageReason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSummary {
    pub lower_cursor: Option<wefton_contracts::usage_records::TokenCursor>,
    pub upper_cursor: Option<wefton_contracts::usage_records::TokenCursor>,
    pub coverage: wefton_contracts::usage_records::TokenIntervalCoverage,
    pub groups: Vec<crate::token_interval::TokenGroup>,
}

pub fn aggregate_tokens(
    interval: &wefton_contracts::usage_records::TokenInterval,
    contributions: &[wefton_contracts::usage_records::TokenContribution],
) -> crate::token_interval::TokenSummary {
    let mut groups: BTreeMap<(&str, &str), Vec<&TokenContribution>> = BTreeMap::new();
    for contribution in contributions {
        groups
            .entry((&contribution.runtime_id, &contribution.agent_id))
            .or_default()
            .push(contribution);
    }
    let groups = groups
        .into_iter()
        .map(|((runtime, agent), members)| {
            let turns: BTreeSet<&str> = members
                .iter()
                .map(|member| member.turn_id.as_str())
                .collect();
            let unknown: BTreeSet<&str> = members
                .iter()
                .filter(|member| effective_total(member).is_none())
                .map(|member| member.turn_id.as_str())
                .collect();
            let mut models: Vec<String> = Vec::new();
            let mut coverage: Vec<TokenCoverageReason> = Vec::new();
            for member in &members {
                if let Some(model) = member
                    .model_id
                    .as_ref()
                    .filter(|model| !models.contains(model))
                {
                    models.push(model.clone());
                }
                for reason in coverage_of(member) {
                    if !coverage.iter().any(|known| same_reason(known, &reason)) {
                        coverage.push(reason);
                    }
                }
            }
            TokenGroup {
                runtime: runtime.to_string(),
                agent: Some(agent.to_string()).filter(|agent| !agent.is_empty()),
                turns: turns.len() as u64,
                input: sum(&members, |member| member.counters.input_count),
                output: sum(&members, |member| member.counters.output_count),
                total: sum(&members, effective_total),
                known_subtotal: members
                    .iter()
                    .filter_map(effective_total)
                    .fold(0, u64::saturating_add),
                unknown_turns: unknown.len() as u64,
                models,
                coverage,
            }
        })
        .collect();
    TokenSummary {
        lower_cursor: interval.previous_cursor.clone(),
        upper_cursor: interval.high_water_cursor.clone(),
        coverage: interval.coverage.clone(),
        groups,
    }
}

pub fn interval_totals(
    contributions: &[wefton_contracts::usage_records::TokenContribution],
) -> wefton_contracts::usage_records::TokenCounters {
    let members: Vec<&TokenContribution> = contributions.iter().collect();
    TokenCounters {
        input_count: sum(&members, |member| member.counters.input_count),
        output_count: sum(&members, |member| member.counters.output_count),
        cache_read_count: sum(&members, |member| member.counters.cache_read_count),
        cache_write_count: sum(&members, |member| member.counters.cache_write_count),
        total_count: sum(&members, effective_total),
    }
}

pub fn interval_completeness(
    contributions: &[wefton_contracts::usage_records::TokenContribution],
) -> wefton_contracts::usage_records::TokenCompleteness {
    let mut coverage_reasons: Vec<TokenCoverageReason> = Vec::new();
    let mut other_reasons: Vec<String> = Vec::new();
    for contribution in contributions {
        for reason in coverage_of(contribution) {
            if !coverage_reasons
                .iter()
                .any(|known| same_reason(known, &reason))
            {
                coverage_reasons.push(reason);
            }
        }
        for reason in &contribution.completeness.other_reasons {
            if !other_reasons.contains(reason) {
                other_reasons.push(reason.clone());
            }
        }
    }
    let first_schema = contributions
        .first()
        .and_then(|first| first.completeness.cache_schema.clone());
    TokenCompleteness {
        total_unknown: contributions
            .iter()
            .any(|contribution| effective_total(&contribution).is_none()),
        components_complete: contributions.iter().all(|contribution| {
            let counters = &contribution.counters;
            contribution.completeness.components_complete
                && counters.input_count.is_some()
                && counters.output_count.is_some()
        }),
        coverage_reasons,
        other_reasons,
        cache_schema: first_schema.filter(|schema| {
            contributions
                .iter()
                .all(|other| other.completeness.cache_schema.as_ref() == Some(schema))
        }),
    }
}

fn effective_total(contribution: &&TokenContribution) -> Option<u64> {
    if contribution.completeness.total_unknown {
        return None;
    }
    contribution
        .counters
        .total_count
        .or(contribution.reported_total)
}

fn sum(
    members: &[&TokenContribution],
    field: impl Fn(&&TokenContribution) -> Option<u64>,
) -> Option<u64> {
    members
        .iter()
        .try_fold(0u64, |total, member| total.checked_add(field(member)?))
}

fn coverage_of(contribution: &TokenContribution) -> Vec<TokenCoverageReason> {
    let mut reasons: Vec<TokenCoverageReason> = contribution.completeness.coverage_reasons.to_vec();
    let counters = &contribution.counters;
    let counted = [
        counters.input_count,
        counters.output_count,
        counters.cache_read_count,
        counters.cache_write_count,
        counters.total_count,
        contribution.reported_total,
    ];
    if counted.iter().all(Option::is_none)
        && !reasons
            .iter()
            .any(|reason| same_reason(reason, &TokenCoverageReason::CounterUnknown))
    {
        reasons.push(TokenCoverageReason::CounterUnknown);
    }
    reasons
}

fn same_reason(left: &TokenCoverageReason, right: &TokenCoverageReason) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

pub(crate) fn answer_lines(text: &str) -> impl Iterator<Item = BTreeMap<String, JsonValue>> + '_ {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| match parse_json(line) {
            Some(JsonValue::Object(map)) => Some(map),
            _ => None,
        })
}

pub(crate) fn object_at<'a>(
    map: &'a BTreeMap<String, JsonValue>,
    path: &[&str],
) -> Option<&'a BTreeMap<String, JsonValue>> {
    path.iter()
        .try_fold(map, |inner, key| match inner.get(*key) {
            Some(JsonValue::Object(next)) => Some(next),
            _ => None,
        })
}

pub(crate) fn is_id_two(value: Option<&JsonValue>) -> bool {
    finite(value) == Some(2.0)
}

pub(crate) fn text_of(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn number_of(number: &JsonNumber) -> f64 {
    match *number {
        JsonNumber::Signed(value) => value as f64,
        JsonNumber::Unsigned(value) => value as f64,
        JsonNumber::Float(value) => value,
    }
}

pub(crate) fn finite(value: Option<&JsonValue>) -> Option<f64> {
    match value {
        Some(JsonValue::Number(number)) => {
            Some(number_of(number)).filter(|value| value.is_finite())
        }
        _ => None,
    }
}

pub(crate) fn js_number(value: Option<&JsonValue>) -> Option<f64> {
    let number = match value? {
        JsonValue::Null => 0.0,
        JsonValue::Bool(flag) => f64::from(u8::from(*flag)),
        JsonValue::Number(number) => number_of(number),
        JsonValue::String(text) if text.trim().is_empty() => 0.0,
        JsonValue::String(text) => text.trim().parse().ok()?,
        JsonValue::Array(_) | JsonValue::Object(_) => return None,
    };
    Some(number).filter(|number| number.is_finite())
}

pub(crate) fn parse_json(text: &str) -> Option<JsonValue> {
    let mut reader = JsonReader {
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = reader.value(0)?;
    reader.blank();
    (reader.at == reader.bytes.len()).then_some(value)
}

struct JsonReader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl JsonReader<'_> {
    fn blank(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.blank();
        let found = self.bytes.get(self.at) == Some(&byte);
        self.at += usize::from(found);
        found
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        self.blank();
        let first = *self.bytes.get(self.at)?;
        if matches!(first, b'{' | b'[') && depth >= max_json_depth() {
            return None;
        }
        match first {
            b'{' => {
                self.at += 1;
                let mut map = BTreeMap::new();
                if self.eat(b'}') {
                    return Some(JsonValue::Object(map));
                }
                loop {
                    self.blank();
                    let key = self.string()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    map.insert(key, self.value(depth + 1)?);
                    if self.eat(b'}') {
                        return Some(JsonValue::Object(map));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(b']') {
                    return Some(JsonValue::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.eat(b']') {
                        return Some(JsonValue::Array(items));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'"' => self.string().map(JsonValue::String),
            b't' => self.word("true", JsonValue::Bool(true)),
            b'f' => self.word("false", JsonValue::Bool(false)),
            b'n' => self.word("null", JsonValue::Null),
            _ => self.number(),
        }
    }

    fn word(&mut self, word: &str, value: JsonValue) -> Option<JsonValue> {
        let found = self.bytes[self.at..].starts_with(word.as_bytes());
        self.at += word.len();
        found.then_some(value)
    }

    fn digits(&mut self) -> bool {
        let from = self.at;
        while self.bytes.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        self.at > from
    }

    fn number(&mut self) -> Option<JsonValue> {
        let start = self.at;
        self.at += usize::from(self.bytes.get(self.at) == Some(&b'-'));
        let int_start = self.at;
        if !self.digits() || (self.bytes[int_start] == b'0' && self.at - int_start > 1) {
            return None;
        }
        let mut integer = true;
        if self.bytes.get(self.at) == Some(&b'.') {
            self.at += 1;
            integer = false;
            if !self.digits() {
                return None;
            }
        }
        if matches!(self.bytes.get(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            integer = false;
            self.at += usize::from(matches!(self.bytes.get(self.at), Some(b'+' | b'-')));
            if !self.digits() {
                return None;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.at]).ok()?;
        let _ = integer;
        let number = JsonNumber::parse_json_token(text)?;
        Some(JsonValue::Number(number))
    }

    fn hex4(&mut self) -> Option<u32> {
        let part = self.bytes.get(self.at..self.at + 4)?;
        self.at += 4;
        part.iter().try_fold(0u32, |acc, byte| {
            char::from(*byte).to_digit(16).map(|digit| acc * 16 + digit)
        })
    }

    fn string(&mut self) -> Option<String> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return None;
        }
        self.at += 1;
        let mut out = String::new();
        let mut start = self.at;
        loop {
            let byte = *self.bytes.get(self.at)?;
            if byte == b'"' || byte == b'\\' {
                out.push_str(std::str::from_utf8(&self.bytes[start..self.at]).ok()?);
            }
            match byte {
                b'"' => {
                    self.at += 1;
                    return Some(out);
                }
                b'\\' => {
                    let escape = *self.bytes.get(self.at + 1)?;
                    self.at += 2;
                    out.push(match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode()?,
                        _ => return None,
                    });
                    start = self.at;
                }
                0..=0x1f => return None,
                _ => self.at += 1,
            }
        }
    }

    fn unicode(&mut self) -> Option<char> {
        let high = self.hex4()?;
        if (0xD800..0xDC00).contains(&high) && self.bytes[self.at..].starts_with(b"\\u") {
            let mark = self.at;
            self.at += 2;
            let low = self.hex4()?;
            if (0xDC00..0xE000).contains(&low) {
                return char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00));
            }
            self.at = mark;
        }
        Some(char::from_u32(high).unwrap_or('\u{FFFD}'))
    }
}
