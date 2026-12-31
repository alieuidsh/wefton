use crate::core_error::{JsonNumber, JsonValue};
use crate::name_bounds::is_js_space as space;
use std::collections::BTreeMap;

mod patterns;
mod writer;
use patterns::patterns;
pub use writer::{RedactingWriter, eprint_line, print_line, scrub_args, scrub_bytes};

const MASK: &str = "***";
const PENDING_MAX: usize = 4096;
const KEYED_WORDS: &str = "authorization api_key api-key apikey access_key access-key accesskey \
    secret_key secret-key secretkey secret token password passwd pwd passphrase credentials \
    credential cookie dsn private_key private-key privatekey";
const AUDIT_WORDS: &str = "secret token password passwd passphrase pwd api_key api-key apikey \
    credential private_key private-key privatekey authorization auth cookie access_key \
    access-key accesskey dsn connection_string connection-string connectionstring";

fn words(list: &'static str) -> impl Iterator<Item = &'static str> {
    list.split(' ')
}

#[derive(Clone, PartialEq, Eq)]
pub struct HeldValueRegistry {
    values: Vec<String>,
}

impl std::fmt::Debug for HeldValueRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldValueRegistry")
            .field("values", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone)]
pub struct RedactionStream {
    raw: String,
    before: Option<char>,
    pending: String,
    skip: usize,
    hold: Option<Hold>,
}

impl std::fmt::Debug for RedactionStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedactionStream")
            .field("raw", &format_args!("<redacted>"))
            .field("before", &format_args!("<redacted>"))
            .field("pending", &format_args!("<redacted>"))
            .field("skip", &self.skip)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
enum Hold {
    Quote(char),
    Run(fn(char) -> bool),
}

type Ext = Option<fn(char) -> bool>;

struct Hit {
    pass: u8,
    start: usize,
    end: usize,
    ext: Ext,
}

#[derive(Clone, Copy)]
enum Open {
    Key,
    Quote(usize, char),
    Bearer(usize),
    Url(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RedactionDestination {
    Log,
    Audit,
    Ui,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RedactedEvent {
    value: crate::core_error::JsonValue,
}

#[inline]
fn is_word_char(d: char) -> bool {
    d.is_ascii_alphanumeric() || d == '_'
}

#[inline]
fn boundary(c: &[char], p: usize) -> bool {
    (p > 0 && is_word_char(c[p - 1])) != (p < c.len() && is_word_char(c[p]))
}

fn run_end(c: &[char], mut i: usize, class: impl Fn(char) -> bool) -> usize {
    while i < c.len() && class(c[i]) {
        i += 1;
    }
    i
}

#[inline]
fn has_at(c: &[char], i: usize, lit: &str, fold: bool) -> bool {
    for (k, a) in lit.chars().enumerate() {
        let hit = match c.get(i + k) {
            Some(&b) if fold => a.eq_ignore_ascii_case(&b),
            Some(&b) => a == b,
            None => false,
        };
        if !hit {
            return false;
        }
    }
    true
}

fn run_ends(c: &[char], class: impl Fn(char) -> bool) -> Vec<usize> {
    let mut ends = vec![c.len(); c.len() + 1];
    let mut next = c.len();
    for (i, &d) in c.iter().enumerate().rev() {
        if !class(d) {
            next = i;
        }
        ends[i] = next;
    }
    ends
}

fn next_holds(c: &[char], q: char) -> Vec<usize> {
    let mut next = vec![c.len(); c.len() + 1];
    let mut at = c.len();
    for (i, &d) in c.iter().enumerate().rev() {
        if d == q {
            at = i;
        }
        next[i] = at;
    }
    next
}

#[inline]
fn end_at(ends: &[usize], i: usize) -> usize {
    if i < ends.len() { ends[i] } else { i }
}

fn covered(hits: &[Hit], n: usize, pass: u8) -> Vec<bool> {
    let mut diff = vec![0i32; n + 1];
    for h in hits.iter().filter(|h| h.pass <= pass) {
        if h.start + 1 < h.end {
            diff[h.start + 1] += 1;
            diff[h.end.min(n)] -= 1;
        }
    }
    let mut out = vec![false; n];
    let mut cur = 0i32;
    for (i, slot) in out.iter_mut().enumerate() {
        cur += diff[i];
        *slot = cur > 0;
    }
    out
}

fn scheme_class(x: char) -> bool {
    x.is_ascii_alphanumeric() || "+.-".contains(x)
}

fn user_class(x: char) -> bool {
    !space(x) && !"/:@".contains(x)
}

fn pass_class(x: char) -> bool {
    !space(x) && !"/@".contains(x)
}

#[inline]
fn word_at(c: &[char], i: usize, w: &str) -> bool {
    let b = w.as_bytes();
    if i + b.len() > c.len() {
        return false;
    }
    let mut k = 0;
    while k < b.len() {
        if !c[i + k].eq_ignore_ascii_case(&(b[k] as char)) {
            return false;
        }
        k += 1;
    }
    true
}

#[inline]
fn keyed_word_len(c: &[char], i: usize) -> Option<usize> {
    let group: &[&str] = match c.get(i)?.to_ascii_lowercase() {
        'a' => match c.get(i + 1).map(|d| d.to_ascii_lowercase()) {
            Some('u') => &["authorization"],
            Some('p') => &["api_key", "api-key", "apikey"],
            Some('c') => &["access_key", "access-key", "accesskey"],
            _ => return None,
        },
        's' => &["secret_key", "secret-key", "secretkey", "secret"],
        't' => &["token"],
        'p' => match c.get(i + 1).map(|d| d.to_ascii_lowercase()) {
            Some('a') => &["password", "passwd", "passphrase"],
            Some('w') => &["pwd"],
            Some('r') => &["private_key", "private-key", "privatekey"],
            _ => return None,
        },
        'c' => match c.get(i + 1).map(|d| d.to_ascii_lowercase()) {
            Some('r') => &["credentials", "credential"],
            Some('o') => &["cookie"],
            _ => return None,
        },
        'd' => &["dsn"],
        _ => return None,
    };
    group.iter().find(|w| word_at(c, i, w)).map(|w| w.len())
}

pub(crate) fn replace_all(
    text: &str,
    matcher: impl Fn(&[char], usize) -> Option<(usize, String)>,
) -> String {
    let c: Vec<char> = text.chars().collect();
    let (mut out, mut i) = (String::with_capacity(text.len()), 0);
    while i < c.len() {
        match matcher(&c, i) {
            Some((end, replacement)) if end > i => {
                out.push_str(&replacement);
                i = end;
            }
            _ => {
                out.push(c[i]);
                i += 1;
            }
        }
    }
    out
}

fn bearer_char(x: char) -> bool {
    x.is_ascii_alphanumeric() || "._~+/=-".contains(x)
}

fn bare_char(x: char) -> bool {
    !space(x) && !",;&}\"'".contains(x)
}

fn bearer_at(c: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(c, i) || !has_at(c, i, "bearer", true) {
        return None;
    }

    let ws = run_end(c, i + 6, space);
    let end = run_end(c, ws, bearer_char);
    (ws > i + 6 && end > ws).then(|| (end, "Bearer ***".to_string()))
}

fn url_char(x: char) -> bool {
    !space(x) && x != '/' && x != '@'
}

fn userinfo_at(
    c: &[char],
    i: usize,
    sc: &[usize],
    us: &[usize],
    pw: &[usize],
) -> Option<(usize, String)> {
    if !boundary(c, i) || !c[i].is_ascii_alphabetic() {
        return None;
    }
    let scheme = end_at(sc, i + 1);
    if !has_at(c, scheme, "://", false) {
        return None;
    }
    let user = end_at(us, scheme + 3);
    let pass = end_at(pw, user + 1);
    let ok = user > scheme + 3
        && c.get(user) == Some(&':')
        && pass > user + 1
        && c.get(pass) == Some(&'@');
    ok.then(|| {
        (
            pass + 1,
            format!("{}***@", c[i..scheme + 3].iter().collect::<String>()),
        )
    })
}

fn key_prefix_at(c: &[char], i: usize) -> Option<usize> {
    let mut k = i + keyed_word_len(c, i)?;
    if matches!(c.get(k), Some('"' | '\'')) {
        k += 1;
    }
    k = run_end(c, k, space);
    matches!(c.get(k), Some(':' | '=')).then(|| run_end(c, k + 1, space))
}

/// Secrets known only at run time (turn tokens, keys taken from the
/// environment). Every scrub in this process masks them.
static REMEMBERED: std::sync::Mutex<Vec<(String, bool, usize)>> = std::sync::Mutex::new(Vec::new());

/// Shorter values would mask ordinary words.
const REMEMBER_MIN: usize = 8;
const MAX_REMEMBERED: usize = 16384;

/// Keep known values until their owner can prove they are no longer valid.
/// Refuse new work rather than evicting a value that may still be in use.
pub fn remember_secret(value: &str) {
    let mut values = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
    if value.len() < REMEMBER_MIN {
        return;
    }
    if let Some(entry) = values.iter_mut().find(|entry| entry.0 == value) {
        entry.1 = true;
    } else {
        assert!(values.len() < MAX_REMEMBERED, "redaction registry is full");
        values.push((value.to_owned(), true, 0));
    }
}

/// A scoped registration remains active until every owner drops its guard.
pub struct ScopedSecret(String);

pub fn remember_scoped_secret(value: &str) -> Option<ScopedSecret> {
    if value.len() < REMEMBER_MIN {
        return None;
    }
    let mut values = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = values.iter_mut().find(|entry| entry.0 == value) {
        entry.2 += 1;
    } else {
        assert!(values.len() < MAX_REMEMBERED, "redaction registry is full");
        values.push((value.to_owned(), false, 1));
    }
    Some(ScopedSecret(value.to_owned()))
}

impl Drop for ScopedSecret {
    fn drop(&mut self) {
        let mut values = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = values.iter().position(|entry| entry.0 == self.0) {
            values[index].2 -= 1;
            if !values[index].1 && values[index].2 == 0 {
                values.swap_remove(index);
            }
        }
    }
}

#[test]
fn scoped_secrets_last_until_all_owners_end() {
    let value = "scoped-secret-fixture-31579";
    let first = remember_scoped_secret(value).unwrap();
    let second = remember_scoped_secret(value).unwrap();
    drop(first);
    assert_eq!(scrub_secrets(value, &held_value_registry()), "***");
    drop(second);
    assert_eq!(scrub_secrets(value, &held_value_registry()), value);
}

fn held_values(held: &HeldValueRegistry) -> Vec<Vec<char>> {
    let remembered = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
    let mut values: Vec<Vec<char>> = held
        .values
        .iter()
        .chain(remembered.iter().map(|entry| &entry.0))
        .filter(|v| !v.is_empty())
        .map(|v| v.chars().collect())
        .collect();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    values
}

pub fn held_value_registry() -> crate::redact::HeldValueRegistry {
    HeldValueRegistry { values: Vec::new() }
}

pub fn register_held_value(registry: &mut crate::redact::HeldValueRegistry, value: &str) -> usize {
    registry.values.push(value.to_string());
    registry.values.len() - 1
}

pub fn unregister_held_value(registry: &mut crate::redact::HeldValueRegistry, registration: usize) {
    if let Some(slot) = registry.values.get_mut(registration) {
        slot.clear();
    }
}

pub fn is_credential_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    key != "tokensBefore" && key != "tokensAfter" && words(AUDIT_WORDS).any(|w| lower.contains(w))
}

fn is_log_credential_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    words(KEYED_WORDS).any(|w| {
        lower
            .strip_suffix(w)
            .is_some_and(|head| head.is_empty() || head.ends_with(['_', '-']))
    })
}

pub fn scrub_secrets(text: &str, held: &crate::redact::HeldValueRegistry) -> String {
    let held = scrub_held(text, &held_values(held));
    patterns(&held.chars().collect::<Vec<char>>()).0
}

fn scrub_held(text: &str, values: &[Vec<char>]) -> String {
    replace_all(text, |c, i| {
        let v = values.iter().find(|v| c[i..].starts_with(v))?;
        Some((i + v.len(), MASK.to_string()))
    })
}

pub(crate) fn replace_registered_held(text: &str, held: &HeldValueRegistry, mask: &str) -> String {
    let values = held_values(held);
    if values.is_empty() {
        return text.to_string();
    }
    replace_all(text, |c, i| {
        let v = values.iter().find(|v| c[i..].starts_with(v))?;
        Some((i + v.len(), mask.to_string()))
    })
}

#[derive(Clone, Copy)]
enum KeyRule {
    Audit,
    Log,
}

fn masks_key(rule: KeyRule, key: &str, value: &JsonValue) -> bool {
    match rule {
        KeyRule::Log => is_log_credential_key(key),
        KeyRule::Audit => {
            let prompt_metric = key == "promptEstimatedTokens"
                && match value {
                    JsonValue::Number(JsonNumber::Signed(n)) => *n >= 0,
                    JsonValue::Number(JsonNumber::Unsigned(_)) => true,
                    JsonValue::Number(JsonNumber::Float(f)) => f.is_finite() && *f >= 0.0,
                    _ => false,
                };
            is_credential_key(key) && !prompt_metric
        }
    }
}

enum Frame<'a> {
    List(std::slice::Iter<'a, JsonValue>, Vec<JsonValue>),
    Map(
        std::collections::btree_map::Iter<'a, String, JsonValue>,
        BTreeMap<String, JsonValue>,
        Option<String>,
    ),
}

fn mask_value(root: Frame<'_>, rule: KeyRule, held: &HeldValueRegistry) -> JsonValue {
    let mut stack = vec![root];
    let mut ready: Option<JsonValue> = None;
    loop {
        if let Some(value) = ready.take() {
            match stack.last_mut() {
                None => return value,
                Some(Frame::List(_, out)) => out.push(value),
                Some(Frame::Map(_, out, key)) => {
                    if let Some(key) = key.take() {
                        out.insert(key, value);
                    }
                }
            }
        }
        let child = match stack.last_mut() {
            None => return JsonValue::Null,
            Some(Frame::List(items, _)) => items.next(),
            Some(Frame::Map(entries, _, slot)) => match entries.next() {
                Some((key, value)) if masks_key(rule, key, value) => {
                    *slot = Some(key.clone());
                    ready = Some(JsonValue::String(MASK.to_string()));
                    continue;
                }
                Some((key, value)) => {
                    *slot = Some(key.clone());
                    Some(value)
                }
                None => None,
            },
        };
        match child {
            Some(JsonValue::Array(items)) => stack.push(Frame::List(items.iter(), Vec::new())),
            Some(JsonValue::Object(map)) => {
                stack.push(Frame::Map(map.iter(), BTreeMap::new(), None))
            }
            Some(JsonValue::String(text)) => {
                ready = Some(JsonValue::String(scrub_secrets(text, held)))
            }
            Some(other) => ready = Some(other.clone()),
            None => {
                ready = match stack.pop() {
                    Some(Frame::List(_, out)) => Some(JsonValue::Array(out)),
                    Some(Frame::Map(_, out, _)) => Some(JsonValue::Object(out)),
                    None => None,
                };
            }
        }
    }
}

fn mask_root(value: &JsonValue, rule: KeyRule, held: &HeldValueRegistry) -> JsonValue {
    match value {
        JsonValue::Array(items) => mask_value(Frame::List(items.iter(), Vec::new()), rule, held),
        JsonValue::Object(map) => {
            mask_value(Frame::Map(map.iter(), BTreeMap::new(), None), rule, held)
        }
        JsonValue::String(text) => JsonValue::String(scrub_secrets(text, held)),
        other => other.clone(),
    }
}

pub(crate) fn redact_details(
    details: &BTreeMap<String, JsonValue>,
    held: &HeldValueRegistry,
) -> BTreeMap<String, JsonValue> {
    match mask_value(
        Frame::Map(details.iter(), BTreeMap::new(), None),
        KeyRule::Audit,
        held,
    ) {
        JsonValue::Object(map) => map,
        _ => BTreeMap::new(),
    }
}

pub fn scrub_log_event(
    value: &crate::core_error::JsonValue,
    held: &crate::redact::HeldValueRegistry,
) -> crate::core_error::JsonValue {
    mask_root(value, KeyRule::Log, held)
}

/// A path for an error message: held secrets hidden, control characters
/// escaped, kept to one line of at most 512 characters. Same shape as the
/// refusal paths in `wefton_state_ports::filesystem` so either can be shown.
pub fn scrub_path_for_error(path: &std::path::Path) -> String {
    let held = held_value_registry();
    let raw = path.to_string_lossy();
    let scrubbed = scrub_secrets(&raw, &held);
    if scrubbed != raw {
        return "[path hidden / 路徑已隱藏]".to_string();
    }
    let mut single_line = String::new();
    for ch in scrubbed.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            single_line.extend(ch.escape_debug());
        } else {
            single_line.push(ch);
        }
    }
    if single_line.chars().count() > 512 {
        let tail: Vec<_> = single_line.chars().rev().take(511).collect();
        format!("…{}", tail.into_iter().rev().collect::<String>())
    } else {
        single_line
    }
}

pub fn redaction_stream() -> crate::redact::RedactionStream {
    RedactionStream {
        raw: String::new(),
        before: None,
        pending: String::new(),
        skip: 0,
        hold: None,
    }
}

fn run_end_back(c: &[char], mut k: usize, class: impl Fn(char) -> bool) -> usize {
    while k > 0 && class(c[k - 1]) {
        k -= 1;
    }
    k
}

fn text(c: &[char]) -> String {
    c.iter().collect()
}

fn held_cut(c: &[char], values: &[Vec<char>], floor: usize, ok: impl Fn(usize) -> bool) -> usize {
    let mut i = 0;
    while i < c.len() {
        let rest = &c[i..];
        let open = values
            .iter()
            .any(|v| v.len() > rest.len() && v.starts_with(rest));
        if open && i >= floor && ok(i) {
            return i;
        }
        i += values
            .iter()
            .find(|v| rest.starts_with(v))
            .map_or(1, Vec::len);
    }
    c.len()
}

fn key_before(c: &[char], i: usize) -> Option<usize> {
    let sep = run_end_back(c, i, space).checked_sub(1)?;
    let mut k = run_end_back(c, sep, space);
    if !matches!(c[sep], ':' | '=') {
        return None;
    }
    if k > 0 && matches!(c[k - 1], '"' | '\'') {
        k -= 1;
    }
    let w = words(KEYED_WORDS).find(|w| k >= w.len() && has_at(c, k - w.len(), w, true))?;
    Some(k - w.len()).filter(|j| key_prefix_at(c, *j) == Some(i))
}

fn open_at(
    c: &[char],
    i: usize,
    sc: &[usize],
    url: &[usize],
    dq: &[usize],
    sq: &[usize],
) -> Option<Open> {
    let n = c.len();
    if let Some(wlen) = keyed_word_len(c, i) {
        let mut k = i + wlen;
        if matches!(c.get(k), Some('"' | '\'')) {
            k += 1;
        }

        let s = run_end(c, k, space);
        if matches!(c.get(s), Some(':' | '=')) {
            let v = run_end(c, s + 1, space);
            return match c.get(v) {
                None => Some(Open::Key),
                Some(&q)
                    if matches!(q, '"' | '\'')
                        && (if q == '"' { dq[v + 1] } else { sq[v + 1] }) == n =>
                {
                    Some(Open::Quote(v, q))
                }
                _ => None,
            };
        }
        if s == n {
            return Some(Open::Key);
        }
    }
    let bearer = boundary(c, i) && has_at(c, i, "bearer", true);
    if bearer && n > i + 6 && run_end(c, i + 6, space) == n {
        return Some(Open::Bearer(i));
    }
    let scheme = end_at(sc, i + 1);
    let is_url = boundary(c, i) && c[i].is_ascii_alphabetic() && has_at(c, scheme, "://", false);
    (is_url && end_at(url, scheme + 3) == n).then_some(Open::Url(scheme + 3))
}

fn opens<'a>(c: &'a [char], hits: &'a [Hit]) -> impl Iterator<Item = (usize, Open)> + 'a {
    let sc = run_ends(c, scheme_class);
    let url = run_ends(c, url_char);
    let dq = next_holds(c, '"');
    let sq = next_holds(c, '\'');
    let cov = if hits.is_empty() {
        let blank = vec![false; c.len()];
        [blank.clone(), blank.clone(), blank]
    } else {
        [
            covered(hits, c.len(), 1),
            covered(hits, c.len(), 2),
            covered(hits, c.len(), 3),
        ]
    };
    (0..c.len()).filter_map(move |i| {
        let open = open_at(c, i, &sc, &url, &dq, &sq)?;
        let (pass, start) = match open {
            Open::Bearer(_) => (1, key_before(c, i).filter(|j| !cov[2][*j]).unwrap_or(i)),
            Open::Url(_) => (2, i),
            _ => (3, i),
        };
        (!cov[pass as usize - 1][i]).then_some((start, open))
    })
}

fn tail_start(c: &[char], hits: &[Hit], open: Option<(usize, Open)>) -> usize {
    let run = c.iter().rposition(|x| space(*x)).map_or(0, |p| p + 1);
    let mut start = open.map_or(run, |(s, _)| s.min(run));
    while let Some(h) = hits.iter().find(|h| h.start < start && start < h.end) {
        start = h.start;
    }
    start
}

fn compress(c: &[char]) -> String {
    let lead = c.iter().enumerate();
    lead.filter(|(k, x)| !space(**x) || *k == 0 || !space(c[k - 1]))
        .map(|(_, x)| if space(*x) { ' ' } else { *x })
        .collect()
}

fn release_hold(stream: &mut RedactionStream) {
    let Some(hold) = stream.hold else { return };
    let rest = match hold {
        Hold::Quote(q) => stream.pending.find(q).map(|k| k + q.len_utf8()),
        Hold::Run(class) => stream.pending.find(|x| !class(x)),
    };
    match rest {
        Some(k) => {
            stream.pending = stream.pending[k..].to_string();
            stream.hold = None;
        }
        None => stream.pending.clear(),
    }
}

impl RedactionStream {
    fn emit(&mut self, out: String, rest: String, skip: usize, hold: Option<Hold>) -> String {
        let out = out.chars().skip(self.skip).collect();
        (self.pending, self.skip, self.hold) = (rest, skip, hold);
        out
    }
}

fn emit_patterns(stream: &mut RedactionStream, limit: usize) -> String {
    release_hold(stream);
    let c: Vec<char> = stream.pending.chars().collect();
    let n = c.len();
    let (whole, hits) = patterns(&c);
    let open = opens(&c, &hits).next();
    let render = |k: usize| patterns(&c[..k]).0;
    let mut cut = n.saturating_sub(limit);
    loop {
        let hit = hits
            .iter()
            .filter(|h| h.start < cut && cut < h.end)
            .min_by_key(|h| h.start);
        let first = open.filter(|(s, _)| *s < cut && hit.is_none_or(|h| *s <= h.start));
        match (first, hit) {
            (Some((s, Open::Key)), _) => {
                let lead = compress(&c[s..]);
                let skip = lead.chars().count();
                return stream.emit(render(s) + &text(&c[s..]), lead, skip, None);
            }
            (Some((s, Open::Quote(v, q))), _) => {
                let out = render(s) + &text(&c[s..v]) + MASK;
                return stream.emit(out, String::new(), 0, Some(Hold::Quote(q)));
            }
            (Some((s, Open::Bearer(i))), _) => {
                let s = if i + 7 - s > limit { i } else { s };
                let skip = stream.skip.saturating_sub(s);
                return stream.emit(render(s), text(&c[s..i + 6]) + " ", skip, None);
            }
            (Some((s, Open::Url(end))), _) if cut > end => {
                let out = render(s) + &text(&c[s..end]) + MASK;
                return stream.emit(out, String::new(), 0, Some(Hold::Run(url_char)));
            }
            (None, Some(h)) if h.end < n => cut = h.end,
            (None, Some(_)) => match hits.iter().rev().find_map(|h| h.ext) {
                Some(class) => return stream.emit(whole, String::new(), 0, Some(Hold::Run(class))),
                None => cut = n,
            },
            _ => break,
        }
    }
    let keep = tail_start(&c, &hits, open).max(cut);
    let (skip, hold) = (stream.skip.saturating_sub(keep), stream.hold);
    stream.emit(render(keep), text(&c[keep..]), skip, hold)
}

pub fn scrub_secret_chunk(
    stream: &mut crate::redact::RedactionStream,
    chunk: &str,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    let values = held_values(held);
    stream.raw.push_str(chunk);
    let a: Vec<char> = stream.raw.chars().collect();
    let p = held_cut(&a, &values, a.len().saturating_sub(PENDING_MAX), |_| true);
    if p > 0 {
        stream.before = Some(a[p - 1]);
    }
    stream.raw = text(&a[p..]);
    stream
        .pending
        .push_str(&scrub_held(&text(&a[..p]), &values));
    emit_patterns(stream, PENDING_MAX - (a.len() - p))
}

pub fn finish_secret_redaction(
    stream: crate::redact::RedactionStream,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    let mut stream = stream;
    let values = held_values(held);
    let a: Vec<char> = stream.raw.chars().collect();
    let before = |p: usize| {
        if p == 0 {
            stream.before
        } else {
            Some(a[p - 1])
        }
    };
    let p = held_cut(&a, &values, 0, |p| {
        before(p).is_none_or(|b| !b.is_alphanumeric())
    });
    let mut rest = text(&a[..p]);
    if p < a.len() {
        rest.push_str(MASK);
    }
    stream.pending.push_str(&scrub_held(&rest, &values));
    release_hold(&mut stream);
    let mut c: Vec<char> = stream.pending.chars().collect();
    let hits = patterns(&c).1;
    let quote = opens(&c, &hits).find_map(|(_, open)| match open {
        Open::Quote(v, _) => Some(v),
        _ => None,
    });
    if let Some(v) = quote {
        c.truncate(v);
        c.extend(MASK.chars());
    }
    patterns(&c).0.chars().skip(stream.skip).collect()
}

pub fn redact_for_sink(
    destination: crate::redact::RedactionDestination,
    value: &crate::core_error::JsonValue,
    held: &crate::redact::HeldValueRegistry,
) -> crate::redact::RedactedEvent {
    let rule = match destination {
        RedactionDestination::Log => KeyRule::Log,
        RedactionDestination::Audit | RedactionDestination::Ui | RedactionDestination::Error => {
            KeyRule::Audit
        }
    };
    RedactedEvent {
        value: mask_root(value, rule, held),
    }
}

pub fn redacted_event_value(event: &crate::redact::RedactedEvent) -> &crate::core_error::JsonValue {
    &event.value
}
