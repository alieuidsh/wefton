use crate::core_error::{ErrorCode, WeftonError};
use crate::name_bounds::is_js_space;
use crate::redact::{
    HeldValueRegistry, finish_secret_redaction, redaction_stream, scrub_secret_chunk,
};
use std::collections::BTreeSet;

const QUERY_MARKER: &str = "[query removed]";
const LINE_TRUNCATED: &str = " [line truncated]";
const LINE_MAX: usize = 65536;
const MASK: &str = "***";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedSigninLogPath {
    path: std::path::PathBuf,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ValidatedSigninAddress {
    url: String,
}

impl std::fmt::Debug for ValidatedSigninAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValidatedSigninAddress")
            .field("_url", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigninQueryRule {
    pub name: String,
    pub pattern: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigninAddressRule {
    pub hosts: Vec<String>,
    pub paths: Vec<String>,
    pub query: Vec<crate::signin_redact::SigninQueryRule>,
    pub query_extra: Vec<crate::signin_redact::SigninQueryRule>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigninRedactionPolicy {
    pub trusted_log_paths: Vec<crate::signin_redact::TrustedSigninLogPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSigninDestination {
    pub input_is_tty: bool,
    pub output_is_tty: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SigninScreenChallenge {
    pub user_code: Option<String>,
    pub address: Option<crate::signin_redact::ValidatedSigninAddress>,
}

impl std::fmt::Debug for SigninScreenChallenge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigninScreenChallenge")
            .field("user_code", &format_args!("<redacted>"))
            .field("address", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SigninRedactionStream {
    pending: String,
    dropping: bool,
}

fn refused(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: Default::default(),
    }
}

fn run_end(c: &[char], mut i: usize, class: impl Fn(char) -> bool) -> usize {
    while i < c.len() && class(c[i]) {
        i += 1;
    }
    i
}

fn word(c: Option<&char>) -> bool {
    c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
}

fn cjk_punct(x: char) -> bool {
    matches!(x, '\u{3000}'..='\u{303F}' | '\u{FE10}'..='\u{FE1F}' | '\u{FE30}'..='\u{FE4F}')
        || matches!(x, '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF20}' | '\u{FF3B}'..='\u{FF40}')
        || matches!(x, '\u{FF5B}'..='\u{FF65}' | '\u{2018}'..='\u{201F}' | '\u{2026}')
}

fn delimiter(x: char) -> bool {
    is_js_space(x) || x.is_whitespace() || cjk_punct(x)
}

fn scheme_char(x: char) -> bool {
    x.is_ascii_alphanumeric() || "+.-".contains(x)
}

fn url_at(c: &[char], i: usize) -> Option<(usize, String, bool)> {
    if !c[i].is_ascii_alphabetic() || (i > 0 && scheme_char(c[i - 1])) {
        return None;
    }
    let s = run_end(c, i + 1, scheme_char);
    if !c[s..].starts_with(&[':', '/', '/']) {
        return None;
    }
    let end = run_end(c, s + 3, |x| !delimiter(x));
    let find = |from: usize, set: &str| (from..end).find(|k| set.contains(c[*k])).unwrap_or(end);
    let auth_end = find(s + 3, "/?#");
    let query = find(auth_end, "?#");
    let authority = &c[s + 3..auth_end];
    let hostport = authority
        .iter()
        .rposition(|x| *x == '@')
        .map_or(authority, |k| &authority[k + 1..]);
    let host = if hostport.first() == Some(&'[') {
        hostport
            .iter()
            .position(|x| *x == ']')
            .map_or(hostport, |k| &hostport[..=k])
    } else {
        hostport
            .iter()
            .position(|x| *x == ':')
            .map_or(hostport, |k| &hostport[..k])
    };
    let kept: String = c[i..s + 3]
        .iter()
        .chain(host)
        .chain(&c[auth_end..query])
        .collect();
    Some((end, kept, query < end))
}

fn code_at(c: &[char], i: usize) -> Option<(usize, String)> {
    let label = i + 4 <= c.len()
        && c[i..i + 4]
            .iter()
            .collect::<String>()
            .eq_ignore_ascii_case("code");
    let prev = i.checked_sub(1).map(|p| c[p]);
    let start_ok =
        prev.is_none_or(|p| !p.is_ascii_alphanumeric() || (c[i] == 'C' && p.is_ascii_lowercase()));
    if !label || !start_ok {
        return None;
    }
    let quote_at = |k: usize| matches!(c.get(k), Some('"' | '\''));
    let mut k = i + 4;
    if c.get(k) == Some(&'\\') && quote_at(k + 1) {
        k += 1;
    }
    if quote_at(k) {
        k += 1;
    }
    k = run_end(c, k, is_js_space);
    if !matches!(c.get(k), Some(':' | '=')) {
        return None;
    }
    let v = run_end(c, k + 1, is_js_space);
    let q = if c.get(v) == Some(&'\\') && quote_at(v + 1) {
        v + 1
    } else {
        v
    };
    let end = if quote_at(q) {
        (q + 1..c.len())
            .find(|e| c[*e] == c[q])
            .map_or(c.len(), |e| e + 1)
    } else {
        let bare = |e: usize| {
            let x = c[e];
            !delimiter(x) && !",;&}\"'".contains(x) && !(x == '\\' && quote_at(e + 1))
        };
        (v..c.len()).find(|e| !bare(*e)).unwrap_or(c.len())
    };
    (end > v).then(|| (end, c[i..v].iter().collect::<String>() + MASK))
}

fn gsk_at(c: &[char], i: usize) -> Option<(usize, String)> {
    let starts =
        c[i..].starts_with(&['g', 's', 'k', '_']) && !word(i.checked_sub(1).and_then(|p| c.get(p)));
    if !starts {
        return None;
    }
    let r = run_end(c, i + 4, |x| {
        x.is_ascii_alphanumeric() || x == '_' || x == '-'
    });
    (i + 20..=r)
        .rev()
        .find(|e| word(c.get(e - 1)) != word(c.get(*e)))
        .map(|e| (e, MASK.to_string()))
}

fn mask_piece(piece: &str, held: &HeldValueRegistry) -> String {
    let mut stream = redaction_stream();
    let mut out = scrub_secret_chunk(&mut stream, piece, held);
    out.push_str(&finish_secret_redaction(stream, held));
    crate::redact::replace_all(&crate::redact::replace_all(&out, code_at), gsk_at)
}

fn redact_line(line: &str, policy: &SigninRedactionPolicy, held: &HeldValueRegistry) -> String {
    let mut trusted: Vec<Vec<char>> = policy
        .trusted_log_paths
        .iter()
        .map(|t| t.path.to_string_lossy().chars().collect::<Vec<char>>())
        .filter(|p| !p.is_empty())
        .collect();
    trusted.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let c: Vec<char> = line.chars().collect();
    let (mut out, mut piece, mut i) = (String::new(), String::new(), 0);
    while i < c.len() {
        if let Some(p) = trusted.iter().find(|p| c[i..].starts_with(p)) {
            out.push_str(&mask_piece(&std::mem::take(&mut piece), held));
            out.extend(p);
            i += p.len();
        } else if let Some((end, kept, cut)) = url_at(&c, i) {
            piece.push_str(&kept);
            if cut {
                out.push_str(&mask_piece(&std::mem::take(&mut piece), held));
                out.push_str(QUERY_MARKER);
            }
            i = end;
        } else {
            piece.push(c[i]);
            i += 1;
        }
    }
    out + &mask_piece(&piece, held)
}

fn line_cut(line: &str) -> usize {
    (0..=LINE_MAX.min(line.len()))
        .rev()
        .find(|k| line.is_char_boundary(*k))
        .unwrap_or(0)
}

fn capped_line(line: &str, policy: &SigninRedactionPolicy, held: &HeldValueRegistry) -> String {
    if line.len() > LINE_MAX {
        redact_line(&line[..line_cut(line)], policy, held) + LINE_TRUNCATED
    } else {
        redact_line(line, policy, held)
    }
}

fn check_log_name(name: &str) -> bool {
    let Some(uuid) = name
        .strip_prefix("check-")
        .and_then(|r| r.strip_suffix(".log"))
    else {
        return false;
    };
    let groups: Vec<&str> = uuid.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.chars().all(|x| x.is_ascii_hexdigit()))
}

impl std::fmt::Debug for SigninRedactionStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigninRedactionStream")
            .field("_pending", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn trusted_signin_log_path(
    path: &std::path::Path,
    trusted_log_root: &std::path::Path,
) -> Result<crate::signin_redact::TrustedSigninLogPath, crate::core_error::WeftonError> {
    let name_ok = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(check_log_name);
    let parent_ok = !trusted_log_root.as_os_str().is_empty()
        && path
            .parent()
            .is_some_and(|p| p.components().eq(trusted_log_root.components()));
    if name_ok && parent_ok {
        Ok(TrustedSigninLogPath {
            path: path.to_path_buf(),
        })
    } else {
        Err(refused(
            "sign-in log path must be a check-<UUID>.log file directly inside the trusted log root",
        ))
    }
}

pub fn trusted_signin_log_path_value(
    path: &crate::signin_redact::TrustedSigninLogPath,
) -> &std::path::Path {
    &path.path
}

enum Re {
    Lit(char),
    Any,
    Class(bool, Vec<(char, char)>),
    Start,
    End,
    Alt(Vec<Vec<Re>>),
    Rep(Box<Re>, usize, Option<usize>),
}

const DIGITS: [(char, char); 1] = [('0', '9')];
const WORDS: [(char, char); 4] = [('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')];
const SPACES: [(char, char); 10] = [
    ('\t', '\r'),
    (' ', ' '),
    ('\u{A0}', '\u{A0}'),
    ('\u{1680}', '\u{1680}'),
    ('\u{2000}', '\u{200A}'),
    ('\u{2028}', '\u{2029}'),
    ('\u{202F}', '\u{202F}'),
    ('\u{205F}', '\u{205F}'),
    ('\u{3000}', '\u{3000}'),
    ('\u{FEFF}', '\u{FEFF}'),
];

struct Parser {
    c: Vec<char>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn next(&mut self) -> Option<char> {
        let x = self.peek()?;
        self.i += 1;
        Some(x)
    }

    fn alternatives(&mut self) -> Option<Vec<Vec<Re>>> {
        let mut alts = vec![self.sequence()?];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.sequence()?);
        }
        Some(alts)
    }

    fn sequence(&mut self) -> Option<Vec<Re>> {
        let mut seq = Vec::new();
        while let Some(x) = self.peek().filter(|x| *x != '|' && *x != ')') {
            self.i += 1;
            let atom = self.atom(x)?;
            seq.push(self.quantified(atom)?);
        }
        Some(seq)
    }

    fn escape_class(x: char) -> Option<(bool, Vec<(char, char)>)> {
        let (negated, ranges): (bool, &[(char, char)]) = match x {
            'd' | 'D' => (x == 'D', &DIGITS),
            'w' | 'W' => (x == 'W', &WORDS),
            's' | 'S' => (x == 'S', &SPACES),
            _ => return None,
        };
        Some((negated, ranges.to_vec()))
    }

    fn atom(&mut self, x: char) -> Option<Re> {
        Some(match x {
            '^' => Re::Start,
            '$' => Re::End,
            '.' => Re::Any,
            '(' => {
                if self.c[self.i..].starts_with(&['?', ':']) {
                    self.i += 2;
                }
                let alts = self.alternatives()?;
                (self.next()? == ')').then_some(Re::Alt(alts))?
            }
            '[' => self.class()?,
            '\\' => {
                let e = self.next()?;
                match Self::escape_class(e) {
                    Some((negated, ranges)) => Re::Class(negated, ranges),
                    None if e.is_ascii_alphanumeric() => return None,
                    None => Re::Lit(e),
                }
            }
            '*' | '+' | '?' | '{' | '}' | ']' => return None,
            other => Re::Lit(other),
        })
    }

    fn class(&mut self) -> Option<Re> {
        let negated = self.peek() == Some('^');
        self.i += usize::from(negated);
        let mut ranges = Vec::new();
        loop {
            let mut lo = self.next()?;
            if lo == ']' {
                return Some(Re::Class(negated, ranges));
            }
            if lo == '\\' {
                lo = self.next()?;
                if let Some((false, set)) = Self::escape_class(lo) {
                    ranges.extend(set);
                    continue;
                }
                if lo.is_ascii_alphanumeric() {
                    return None;
                }
            }
            let range =
                self.peek() == Some('-') && self.c.get(self.i + 1).is_some_and(|y| *y != ']');
            if range {
                self.i += 1;
                let mut hi = self.next()?;
                if hi == '\\' {
                    hi = self.next()?;
                }
                (lo <= hi).then_some(())?;
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
    }

    fn number(&mut self) -> Option<usize> {
        let start = self.i;
        while self.peek().is_some_and(|x| x.is_ascii_digit()) {
            self.i += 1;
        }
        self.c[start..self.i]
            .iter()
            .collect::<String>()
            .parse()
            .ok()
    }

    fn quantified(&mut self, atom: Re) -> Option<Re> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                self.i += 1;
                let min = self.number()?;
                let max = if self.peek() == Some(',') {
                    self.i += 1;
                    if self.peek() == Some('}') {
                        None
                    } else {
                        Some(self.number()?)
                    }
                } else {
                    Some(min)
                };
                (self.peek() == Some('}') && max.is_none_or(|m| m >= min)).then_some(())?;
                (min, max)
            }
            _ => return Some(atom),
        };
        self.i += 1;
        if self.peek() == Some('?') {
            self.i += 1;
        }
        (!matches!(atom, Re::Start | Re::End)).then(|| Re::Rep(Box::new(atom), min, max))
    }
}

fn node_ends(re: &Re, t: &[char], p: usize) -> BTreeSet<usize> {
    let one = |ok: bool| {
        if ok {
            BTreeSet::from([p + 1])
        } else {
            BTreeSet::new()
        }
    };
    match re {
        Re::Lit(x) => one(t.get(p) == Some(x)),
        Re::Any => one(t
            .get(p)
            .is_some_and(|x| !matches!(x, '\n' | '\r' | '\u{2028}' | '\u{2029}'))),
        Re::Class(negated, ranges) => one(t
            .get(p)
            .is_some_and(|x| ranges.iter().any(|(a, b)| a <= x && x <= b) != *negated)),
        Re::Start => [p].into_iter().filter(|_| p == 0).collect(),
        Re::End => [p].into_iter().filter(|_| p == t.len()).collect(),
        Re::Alt(alts) => alts
            .iter()
            .flat_map(|a| seq_ends(a, t, BTreeSet::from([p])))
            .collect(),
        Re::Rep(inner, min, max) => {
            let (mut found, mut frontier, mut n) = (BTreeSet::new(), BTreeSet::from([p]), 0);
            if *min == 0 {
                found.insert(p);
            }
            while max.is_none_or(|m| n < m) && !frontier.is_empty() {
                n += 1;
                let next: BTreeSet<usize> = frontier
                    .iter()
                    .flat_map(|q| node_ends(inner, t, *q))
                    .collect();
                let fixed = next == frontier;
                frontier = next;
                if n >= *min || fixed {
                    found.extend(frontier.iter().copied());
                }
                if fixed {
                    break;
                }
            }
            found
        }
    }
}

fn seq_ends(seq: &[Re], t: &[char], from: BTreeSet<usize>) -> BTreeSet<usize> {
    seq.iter().fold(from, |set, re| {
        set.iter().flat_map(|p| node_ends(re, t, *p)).collect()
    })
}

fn pattern_test(pattern: &str, value: &str) -> bool {
    let mut parser = Parser {
        c: pattern.chars().collect(),
        i: 0,
    };
    let Some(alts) = parser.alternatives().filter(|_| parser.i == parser.c.len()) else {
        return false;
    };
    let root = Re::Alt(alts);
    let t: Vec<char> = value.chars().collect();
    (0..=t.len()).any(|s| !node_ends(&root, &t, s).is_empty())
}

fn query_value_decoded(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (bytes.get(i + 1), bytes.get(i + 2))
            && hi.is_ascii_hexdigit()
            && lo.is_ascii_hexdigit()
        {
            let v = (char::from(*hi).to_digit(16).unwrap_or(0) << 4)
                | char::from(*lo).to_digit(16).unwrap_or(0);
            out.push(char::from(v as u8));
            i += 3;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn split_hostname_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        let after = &authority[end + 1..];
        if after.is_empty() {
            return Some((host, None));
        }
        let port = after.strip_prefix(':')?;
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        return Some((host, Some(port)));
    }
    match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            Some((h, Some(p)))
        }
        _ => Some((authority, None)),
    }
}

fn signin_address_href(url: &str, rule: &SigninAddressRule) -> Option<String> {
    let rest = match url.get(..8) {
        Some(scheme) if scheme.eq_ignore_ascii_case("https://") => &url[8..],
        _ => return None,
    };
    if !url.chars().all(|x| x.is_ascii_graphic()) || rest.contains('#') {
        return None;
    }
    let (before, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = before
        .find('/')
        .map_or((before, "/"), |k| before.split_at(k));
    if authority.contains('@') {
        return None;
    }
    let (hostname, port) = split_hostname_port(authority)?;
    if hostname.is_empty()
        || port.is_some_and(|p| p != "443")
        || !rule.hosts.contains(&hostname.to_ascii_lowercase())
        || !rule.paths.iter().any(|p| p == path)
    {
        return None;
    }
    let pairs: Vec<(&str, &str)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').unwrap_or((p, "")))
        .collect();
    if !pairs.iter().all(|(key, value)| {
        let rule = rule
            .query
            .iter()
            .chain(&rule.query_extra)
            .find(|q| q.name == *key);
        rule.is_some_and(|q| pattern_test(&q.pattern, &query_value_decoded(value)))
            && pairs.iter().filter(|(other, _)| other == key).count() == 1
    }) {
        return None;
    }
    Some(if port == Some("443") {
        if query.is_empty() {
            format!("https://{}{}", hostname.to_ascii_lowercase(), path)
        } else {
            format!(
                "https://{}{}?{}",
                hostname.to_ascii_lowercase(),
                path,
                query
            )
        }
    } else {
        url.to_string()
    })
}

pub fn validate_signin_address(
    url: &str,
    rules: &[crate::signin_redact::SigninAddressRule],
) -> Result<crate::signin_redact::ValidatedSigninAddress, crate::core_error::WeftonError> {
    if let Some(href) = rules.iter().find_map(|rule| signin_address_href(url, rule)) {
        Ok(ValidatedSigninAddress { url: href })
    } else {
        Err(refused(
            "sign-in address is not on the configured allowlist",
        ))
    }
}

pub fn signin_address_text(address: &crate::signin_redact::ValidatedSigninAddress) -> &str {
    &address.url
}

pub fn signin_redact(
    text: &str,
    policy: &crate::signin_redact::SigninRedactionPolicy,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    text.split('\n')
        .map(|line| capped_line(line, policy, held))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn signin_redaction_stream() -> crate::signin_redact::SigninRedactionStream {
    SigninRedactionStream {
        pending: String::new(),
        dropping: false,
    }
}

pub fn signin_redact_chunk(
    stream: &mut crate::signin_redact::SigninRedactionStream,
    chunk: &str,
    policy: &crate::signin_redact::SigninRedactionPolicy,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    let mut out = String::new();
    for (n, piece) in chunk.split('\n').enumerate() {
        if n > 0 {
            if !stream.dropping {
                out.push_str(&redact_line(&stream.pending, policy, held));
            }
            stream.pending.clear();
            stream.dropping = false;
            out.push('\n');
        }
        if stream.dropping {
            continue;
        }
        stream.pending.push_str(piece);
        if stream.pending.len() > LINE_MAX {
            out.push_str(&capped_line(&stream.pending, policy, held));
            stream.pending.clear();
            stream.dropping = true;
        }
    }
    out
}

pub fn finish_signin_redaction(
    stream: crate::signin_redact::SigninRedactionStream,
    policy: &crate::signin_redact::SigninRedactionPolicy,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    if stream.dropping {
        String::new()
    } else {
        redact_line(&stream.pending, policy, held)
    }
}

pub fn signin_challenge_visible(
    destination: &crate::signin_redact::EffectiveSigninDestination,
) -> bool {
    destination.output_is_tty
}

pub fn signin_screen_text(
    text: &str,
    challenge: &crate::signin_redact::SigninScreenChallenge,
    destination: &crate::signin_redact::EffectiveSigninDestination,
    policy: &crate::signin_redact::SigninRedactionPolicy,
    held: &crate::redact::HeldValueRegistry,
) -> String {
    let secrets: Vec<&str> = challenge
        .user_code
        .as_deref()
        .into_iter()
        .chain(challenge.address.as_ref().map(signin_address_text))
        .filter(|s| !s.trim().is_empty())
        .collect();
    let mut longest_first = secrets.clone();
    longest_first.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let raw = longest_first
        .iter()
        .fold(text.to_string(), |t, s| t.replace(s, MASK));
    let mut lines: Vec<String> = vec![signin_redact(&raw, policy, held)];
    lines.retain(|l| !l.is_empty());
    if signin_challenge_visible(destination) {
        lines.extend(secrets.iter().map(|s| s.to_string()));
    }
    lines.join("\n")
}
