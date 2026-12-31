//! Every text a person can meet has a Traditional Chinese entry, the two
//! languages use the same placeholders, and no entry is left over.
//!
//! A broken table always fails. A text without an entry and an entry without
//! a text are listed only, unless `WEFTON_TEXT_STRICT=1`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write as _;
use std::path::Path;

use serde::de::{Deserialize, Deserializer, Error, MapAccess, Visitor};

#[path = "text_collect.rs"]
mod text_collect;

/// Texts only programs read, or that are not messages: template to reason.
const ALLOW: &str = include_str!("data/text_table_allow.json");

#[test]
fn catalogue_messages_unchanged_by_redaction() {
    let held = wefton_foundation::redact::held_value_registry();
    let mut changed = Vec::new();
    for source in wefton_cli::text_table::TABLES {
        for (language, entries) in
            serde_json::from_str::<BTreeMap<String, BTreeMap<String, String>>>(source).unwrap()
        {
            for (key, value) in entries {
                let clean = wefton_foundation::redact::scrub_secrets(&value, &held);
                if clean != value {
                    changed.push(format!("{language}/{key}"));
                }
            }
        }
    }
    changed.sort();
    assert_eq!(
        changed,
        [
            "en/-#an_npm_block_row_needs",
            "en/gateway_config_secret#gateway_config_secret_gateway_config",
            "zh-TW/-#an_npm_block_row_needs",
        ],
        "catalogue messages changed by redaction"
    );
}

/// A JSON object that refuses a repeated key instead of keeping the last one.
struct Unique<V>(BTreeMap<String, V>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for Unique<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Keys<V>(std::marker::PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for Keys<V> {
            type Value = Unique<V>;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique<V>, A::Error> {
                let mut out = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, V>()? {
                    if out.insert(key.clone(), value).is_some() {
                        return Err(A::Error::custom(format!("repeated key {key:?}")));
                    }
                }
                Ok(Unique(out))
            }
        }
        deserializer.deserialize_map(Keys(std::marker::PhantomData))
    }
}

fn table(text: &str) -> Result<[BTreeMap<String, String>; 2], String> {
    let Unique(mut languages) =
        serde_json::from_str::<Unique<Unique<String>>>(text).map_err(|error| error.to_string())?;
    let mut take = |name: &str| {
        languages
            .remove(name)
            .map(|Unique(entries)| entries)
            .ok_or_else(|| format!("no {name} section"))
    };
    Ok([take("en")?, take("zh-TW")?])
}

#[test]
fn a_repeated_key_or_a_missing_language_breaks_a_table() {
    assert!(table(r#"{"en":{"a":"x"},"zh-TW":{"a":"y"}}"#).is_ok());
    assert!(table(r#"{"en":{"a":"x","a":"z"},"zh-TW":{"a":"y"}}"#).is_err());
    assert!(table(r#"{"en":{},"en":{},"zh-TW":{}}"#).is_err());
    assert!(table(r#"{"en":{}}"#).is_err());
}

fn placeholders(template: &str) -> BTreeSet<&str> {
    template
        .split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name))
        .filter(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        .collect()
}

#[test]
fn text_table_covers_the_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sources = text_collect::collect(&root).expect("read the sources");
    let allow: BTreeMap<String, String> = serde_json::from_str(ALLOW).expect("allow list");
    let mut english = BTreeSet::new();
    let mut problems = Vec::new();
    // Gaps between the sources and the tables: listed, failing only when strict.
    let mut gaps = Vec::new();
    for (number, text) in wefton_cli::text_table::TABLES.iter().enumerate() {
        let [en, zh] = &table(text).unwrap_or_else(|error| panic!("table {number}: {error}"));
        for key in en.keys().chain(zh.keys()).collect::<BTreeSet<_>>() {
            let (Some(e), Some(z)) = (en.get(key), zh.get(key)) else {
                problems.push(format!("one language only: {key}"));
                continue;
            };
            if !z.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
                problems.push(format!("no Chinese: {key}"));
            }
            if placeholders(e) != placeholders(z) {
                problems.push(format!("placeholders differ: {key}"));
            }
            english.insert(e.clone());
        }
    }
    // A text built from two literals or in a tuple is not collected as a
    // text, but it must still be written somewhere in the sources.
    let [incoming, _] = table(include_str!(
        "../../../../assets/locales/text/incoming.json"
    ))
    .expect("incoming");
    let early: BTreeSet<&String> = incoming.values().collect();
    for entry in &english {
        if !sources.literals.contains(entry) && !early.contains(entry) {
            gaps.push(format!("entry not used: {entry:?}"));
        }
    }
    for found in &sources.texts {
        if !english.contains(&found.template) && !allow.contains_key(&found.template) {
            gaps.push(format!(
                "no Chinese for {:?} ({}:{}, reason {}); add it to assets/locales/text",
                found.template,
                found.file,
                found.line,
                found.reason.as_deref().unwrap_or("-"),
            ));
        }
    }
    if std::env::var("WEFTON_TEXT_STRICT").is_ok_and(|value| value == "1") {
        problems.append(&mut gaps);
    } else if !gaps.is_empty() {
        // Written directly, so the list also shows when the test passes.
        let _ = writeln!(
            std::io::stderr(),
            "text table: {} gaps (WEFTON_TEXT_STRICT=1 fails on them):\n{}",
            gaps.len(),
            gaps.join("\n")
        );
    }
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
