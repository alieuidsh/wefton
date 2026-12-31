use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDirEntryKind {
    File,
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDirEntryClass {
    Restore,
    Skip,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirEntry {
    pub name: String,
    pub kind: crate::core_data_dir_state::DataDirEntryKind,
    pub entry_class: crate::core_data_dir_state::DataDirEntryClass,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirStateTable {
    pub entries: Vec<crate::core_data_dir_state::DataDirEntry>,
    pub transient_patterns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirClassification {
    pub entry: Option<crate::core_data_dir_state::DataDirEntry>,
    pub transient: bool,
}

pub fn load_data_dir_state(
    config: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::core_data_dir_state::DataDirStateTable, wefton_foundation::core_error::WeftonError>
{
    let Some(root) = object_of(config) else {
        return Err(refuse("data-dir-state: config.entries must be an object"));
    };
    let Some(JsonValue::Object(listed)) = root.get("entries") else {
        return Err(refuse("data-dir-state: config.entries must be an object"));
    };
    let mut entries = Vec::new();
    for (name, value) in listed {
        if !plain_name(name) {
            return Err(refuse(&format!(
                "data-dir-state: entry name \"{name}\" is not a plain name"
            )));
        }
        let fields = object_of(value);
        let kind = match fields.and_then(|f| text_of(f, "kind")) {
            Some("file") => crate::core_data_dir_state::DataDirEntryKind::File,
            Some("dir") => crate::core_data_dir_state::DataDirEntryKind::Dir,
            _ => {
                return Err(refuse(&format!(
                    "data-dir-state: {name} needs kind file or dir"
                )));
            }
        };
        let class = match fields.and_then(|f| text_of(f, "class")) {
            Some("restore") => crate::core_data_dir_state::DataDirEntryClass::Restore,
            Some("skip") => crate::core_data_dir_state::DataDirEntryClass::Skip,
            Some("never") => crate::core_data_dir_state::DataDirEntryClass::Never,
            _ => {
                return Err(refuse(&format!(
                    "data-dir-state: {name} needs class restore, skip or never"
                )));
            }
        };
        let reason = match fields.and_then(|f| text_of(f, "reason")) {
            Some(text) if !text.trim().is_empty() => text.to_string(),
            _ => return Err(refuse(&format!("data-dir-state: {name} needs a reason"))),
        };
        entries.push(crate::core_data_dir_state::DataDirEntry {
            name: name.clone(),
            kind,
            entry_class: class,
            reason,
        });
    }
    let patterns = match root
        .get("transient")
        .and_then(object_of)
        .and_then(|t| t.get("patterns"))
    {
        Some(JsonValue::Array(list)) if !list.is_empty() => list,
        _ => {
            return Err(refuse(
                "data-dir-state: transient.patterns must be a non-empty array",
            ));
        }
    };
    let mut transient_patterns = Vec::new();
    for item in patterns {
        match item {
            JsonValue::String(source) if parse_pattern(source).is_some() => {
                transient_patterns.push(source.clone());
            }
            JsonValue::String(source) => {
                return Err(refuse(&format!(
                    "data-dir-state: transient pattern \"{source}\" is not supported"
                )));
            }
            _ => {
                return Err(refuse(
                    "data-dir-state: transient.patterns must hold strings only",
                ));
            }
        }
    }
    Ok(crate::core_data_dir_state::DataDirStateTable {
        entries,
        transient_patterns,
    })
}

pub fn classify_data_dir_entry(
    table: &crate::core_data_dir_state::DataDirStateTable,
    name: &str,
) -> crate::core_data_dir_state::DataDirClassification {
    crate::core_data_dir_state::DataDirClassification {
        entry: table
            .entries
            .iter()
            .find(|e| e.name == name)
            .map(copy_entry),
        transient: is_transient_name(table, name),
    }
}

pub fn is_transient_name(
    table: &crate::core_data_dir_state::DataDirStateTable,
    name: &str,
) -> bool {
    table
        .transient_patterns
        .iter()
        .any(|source| parse_pattern(source).is_some_and(|p| p.matches(name)))
}

pub fn restore_entries(
    table: &crate::core_data_dir_state::DataDirStateTable,
) -> Vec<crate::core_data_dir_state::DataDirEntry> {
    table
        .entries
        .iter()
        .filter(|e| {
            matches!(
                e.entry_class,
                crate::core_data_dir_state::DataDirEntryClass::Restore
            )
        })
        .map(copy_entry)
        .collect()
}

pub fn backup_name_allowed(
    table: &crate::core_data_dir_state::DataDirStateTable,
    name: &str,
) -> bool {
    use crate::core_data_dir_state::{DataDirEntryClass, DataDirEntryKind};
    if name.is_empty() {
        return false;
    }
    let segments: Vec<&str> = name.split('/').collect();
    if segments.len() == 1 && is_audit_segment(name) {
        return true;
    }
    if !segments.iter().all(|s| plain_name(s))
        || segments.iter().any(|s| is_transient_name(table, s))
    {
        return false;
    }
    let head = segments.first().copied().unwrap_or("");
    let Some(entry) = table.entries.iter().find(|e| e.name == head) else {
        return false;
    };
    if !matches!(entry.entry_class, DataDirEntryClass::Restore) {
        return false;
    }
    match (segments.len(), &entry.kind) {
        (1, DataDirEntryKind::File) => true,
        (1, DataDirEntryKind::Dir) => false,
        (_, DataDirEntryKind::Dir) => true,
        (_, DataDirEntryKind::File) => false,
    }
}

pub fn unclassified_names(
    table: &crate::core_data_dir_state::DataDirStateTable,
    names: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = names
        .iter()
        .filter(|n| table.entries.iter().all(|e| e.name != **n))
        .filter(|n| !is_audit_segment(n) && !is_transient_name(table, n))
        .cloned()
        .collect();
    out.sort();
    out
}

fn refuse(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &Default::default(),
        &held_value_registry(),
    )
}

fn copy_entry(
    e: &crate::core_data_dir_state::DataDirEntry,
) -> crate::core_data_dir_state::DataDirEntry {
    use crate::core_data_dir_state::{DataDirEntryClass as C, DataDirEntryKind as K};
    crate::core_data_dir_state::DataDirEntry {
        name: e.name.clone(),
        kind: match e.kind {
            K::File => K::File,
            K::Dir => K::Dir,
        },
        entry_class: match e.entry_class {
            C::Restore => C::Restore,
            C::Skip => C::Skip,
            C::Never => C::Never,
        },
        reason: e.reason.clone(),
    }
}

fn object_of(value: &JsonValue) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn text_of<'a>(
    map: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match map.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_audit_segment(name: &str) -> bool {
    name.strip_prefix("audit-")
        .and_then(|rest| rest.strip_suffix(".jsonl"))
        .and_then(|middle| middle.split_once('-'))
        .is_some_and(|(a, b)| {
            [a, b]
                .iter()
                .all(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
        })
}

enum Atom {
    Literal(char),
    Any,
    Set(Vec<(char, char)>),
}

struct Piece {
    atom: Atom,
    min: usize,
    max: usize,
}

struct Pattern {
    start: bool,
    end: bool,
    pieces: Vec<Piece>,
}

fn parse_pattern(source: &str) -> Option<Pattern> {
    let chars: Vec<char> = source.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let start = chars.first() == Some(&'^');
    let mut i = usize::from(start);
    let mut end = false;
    let mut pieces = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        let atom = match c {
            '$' if i + 1 == chars.len() => {
                end = true;
                break;
            }
            '^' | '$' | '*' | '+' | '?' | '(' | ')' | '|' | '{' | '}' => return None,
            '\\' => {
                let escaped = *chars.get(i + 1)?;
                if !escaped.is_ascii_punctuation() {
                    return None;
                }
                i += 1;
                Atom::Literal(escaped)
            }
            '.' => Atom::Any,
            '[' => {
                let (ranges, next) = parse_set(&chars, i + 1)?;
                i = next - 1;
                Atom::Set(ranges)
            }
            _ => Atom::Literal(c),
        };
        i += 1;
        let (min, max) = match chars.get(i) {
            Some('?') => (0, 1),
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            _ => (1, 1),
        };
        if max != 1 || min != 1 {
            i += 1;
        }
        pieces.push(Piece { atom, min, max });
    }
    Some(Pattern { start, end, pieces })
}

fn parse_set(chars: &[char], from: usize) -> Option<(Vec<(char, char)>, usize)> {
    if chars.get(from) == Some(&'^') {
        return None;
    }
    let mut ranges = Vec::new();
    let mut i = from;
    loop {
        let c = *chars.get(i)?;
        if c == ']' {
            return if ranges.is_empty() {
                None
            } else {
                Some((ranges, i + 1))
            };
        }
        if c == '\\' {
            return None;
        }
        if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(|&d| d != ']') {
            let last = chars[i + 2];
            if last < c {
                return None;
            }
            ranges.push((c, last));
            i += 3;
        } else {
            ranges.push((c, c));
            i += 1;
        }
    }
}

impl Pattern {
    fn matches(&self, name: &str) -> bool {
        let text: Vec<char> = name.chars().collect();
        let last = if self.start { 0 } else { text.len() };
        (0..=last).any(|at| self.match_from(&text, 0, at))
    }

    fn match_from(&self, text: &[char], piece: usize, at: usize) -> bool {
        let Some(current) = self.pieces.get(piece) else {
            return !self.end || at == text.len();
        };
        let mut run = 0;
        while run < current.max && at + run < text.len() && atom_hits(&current.atom, text[at + run])
        {
            run += 1;
        }
        (current.min..=run)
            .rev()
            .any(|n| self.match_from(text, piece + 1, at + n))
    }
}

fn atom_hits(atom: &Atom, c: char) -> bool {
    match atom {
        Atom::Literal(literal) => *literal == c,
        Atom::Any => true,
        Atom::Set(ranges) => ranges.iter().any(|(low, high)| *low <= c && c <= *high),
    }
}
