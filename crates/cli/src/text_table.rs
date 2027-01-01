//! The one place a printed English text gets its Traditional Chinese form.
//!
//! The tables under `assets/locales/text` map a stable reason and variant to
//! an English template and its Chinese template, with the same named
//! placeholders. Raising code stays in English; the print points call
//! [`localize`]. A text without an entry is printed as it is.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::cli_output::Language;

/// The embedded tables, one per area; `incoming.json` holds texts of code that
/// is still on its way, so an entry there may have no text yet.
pub const TABLES: &[&str] = include!(concat!(env!("OUT_DIR"), "/text_sources.rs"));

// One string and byte lengths keep the templates borrowable without
// a pointer (and a loader relocation) for every field.
fn pairs() -> impl Iterator<Item = [&'static str; 3]> {
    const LENGTHS: &[[u32; 3]] = include!(concat!(env!("OUT_DIR"), "/text_lengths.rs"));
    let mut text = include_str!(concat!(env!("OUT_DIR"), "/text_pairs.txt"));
    LENGTHS.iter().map(move |row| {
        row.map(|len| {
            let (part, tail) = text.split_at(len as usize);
            text = tail;
            part
        })
    })
}

enum Piece {
    Fixed(String),
    Slot(String),
}

struct Entry {
    reason: &'static str,
    pieces: Vec<Piece>,
    fixed_len: usize,
    zh: &'static str,
}

#[derive(Default)]
struct Index {
    exact: HashMap<&'static str, &'static str>,
    patterns: Vec<Entry>,
}

/// Split a template at its `{name}` placeholders; other braces are text.
fn pieces(template: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut fixed = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let name = after.find('}').map(|close| &after[..close]).filter(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        fixed.push_str(&rest[..open]);
        match name {
            Some(name) => {
                if !fixed.is_empty() {
                    out.push(Piece::Fixed(std::mem::take(&mut fixed)));
                }
                out.push(Piece::Slot(name.to_owned()));
                rest = &after[name.len() + 1..];
            }
            None => {
                fixed.push('{');
                rest = after;
            }
        }
    }
    fixed.push_str(rest);
    if !fixed.is_empty() {
        out.push(Piece::Fixed(fixed));
    }
    out
}

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut index = Index::default();
        for [reason, english, zh] in pairs() {
            let pieces = pieces(english);
            if pieces.iter().all(|p| matches!(p, Piece::Fixed(_))) {
                index.exact.insert(english, zh);
                continue;
            }
            let fixed_len = pieces
                .iter()
                .map(|p| match p {
                    Piece::Fixed(text) => text.len(),
                    Piece::Slot(_) => 0,
                })
                .sum();
            index.patterns.push(Entry {
                reason,
                pieces,
                fixed_len,
                zh,
            });
        }
        index
    })
}

/// The values of the placeholders when `message` has this shape.
fn capture<'a>(pieces: &'a [Piece], message: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
    let mut values = Vec::new();
    let mut rest = message;
    let mut open: Option<&str> = None;
    for (position, piece) in pieces.iter().enumerate() {
        match piece {
            Piece::Slot(name) => {
                if let Some(previous) = open.replace(name) {
                    values.push((previous, ""));
                }
            }
            Piece::Fixed(text) => match open.take() {
                None => rest = rest.strip_prefix(text.as_str())?,
                Some(name) if position + 1 == pieces.len() => {
                    values.push((name, rest.strip_suffix(text.as_str())?));
                    rest = "";
                }
                Some(name) => {
                    let at = rest.find(text.as_str())?;
                    values.push((name, &rest[..at]));
                    rest = &rest[at + text.len()..];
                }
            },
        }
    }
    match open {
        Some(name) => values.push((name, rest)),
        None if !rest.is_empty() => return None,
        None => {}
    }
    Some(values)
}

fn translate(reason: &str, message: &str) -> Option<String> {
    let index = index();
    if let Some(chinese) = index.exact.get(message) {
        return Some((*chinese).to_owned());
    }
    let (entry, values) = index
        .patterns
        .iter()
        .filter_map(|entry| Some((entry, capture(&entry.pieces, message)?)))
        .max_by_key(|(entry, _)| (entry.fixed_len, entry.reason == reason))?;
    let mut out = String::new();
    for piece in pieces(entry.zh) {
        match piece {
            Piece::Fixed(text) => out.push_str(&text),
            Piece::Slot(slot) => {
                let value = values.iter().find(|(name, _)| *name == slot)?.1;
                // Section and key are identifiers, not wrapped messages.
                let limits_identifier = matches!(
                    entry.pieces.first(),
                    Some(Piece::Fixed(prefix)) if prefix == "policy.limits."
                ) && matches!(slot.as_str(), "section" | "key");
                if limits_identifier {
                    out.push_str(value);
                } else {
                    // A wrapped message that has its own entry is translated too.
                    out.push_str(index.exact.get(value).copied().unwrap_or(value));
                }
            }
        }
    }
    Some(out)
}

/// `message` in the given language. English, a text that already holds
/// Chinese and a text without an entry come back unchanged.
pub fn localize_lang<'a>(lang: Language, reason: &str, message: &'a str) -> Cow<'a, str> {
    let has_chinese = || {
        message
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
    };
    if lang != Language::ZhTw || has_chinese() {
        return Cow::Borrowed(message);
    }
    translate(reason, message).map_or(Cow::Borrowed(message), Cow::Owned)
}

/// [`localize_lang`] in the user's language. `reason` may be empty.
pub fn localize<'a>(reason: &str, message: &'a str) -> Cow<'a, str> {
    localize_lang(crate::ui_text::lang(), reason, message)
}

/// The text of an error in the user's language.
pub fn localize_error(error: &wefton_foundation::core_error::WeftonError) -> Cow<'_, str> {
    let reason = match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.as_str(),
        _ => "",
    };
    localize(reason, &error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_pairs_match_the_source_tables_in_order() {
        use std::collections::BTreeMap;

        let mut rows = pairs();
        for source in TABLES {
            let table: BTreeMap<String, BTreeMap<String, String>> =
                serde_json::from_str(source).unwrap();
            for (key, english) in &table["en"] {
                let reason = key
                    .split_once('#')
                    .map_or(key.as_str(), |(reason, _)| reason);
                assert_eq!(
                    rows.next(),
                    Some([reason, english.as_str(), table["zh-TW"][key].as_str()]),
                    "{key}"
                );
            }
        }
        assert_eq!(rows.next(), None);
    }

    #[test]
    fn known_text_is_translated_and_the_rest_is_left_alone() {
        let zh = |message| localize_lang(Language::ZhTw, "", message).into_owned();
        assert_ne!(zh("invalid options"), "invalid options");
        assert_eq!(zh("no such entry xyzzy"), "no such entry xyzzy");
        assert_eq!(
            zh("already bilingual / 已有中文"),
            "already bilingual / 已有中文"
        );
        assert_eq!(
            localize_lang(Language::En, "", "invalid options"),
            "invalid options"
        );
    }

    #[test]
    fn placeholders_keep_their_values() {
        let shown = localize_lang(Language::ZhTw, "", "flag needs a value: --name-x9");
        assert!(
            shown.contains("name-x9") && !shown.contains("needs"),
            "{shown}"
        );
    }
}
