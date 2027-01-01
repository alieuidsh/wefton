//! What a signed list says to wefton itself, and what this wefton could not
//! read in it.
//!
//! The parser of a release is the limit of everything that can ever be said
//! to the people who installed it. So a list may carry words that a release
//! does not know yet: the part that uses them is left out as a whole and
//! named in [`Skipped`], and the rest of the list is used.
//!
//! | In the list | What happens | Why it weakens nothing |
//! |---|---|---|
//! | unknown key at the top, in a block, version row, platform row or `client` | ignored | the known keys are still checked in full; a row that must not be read without the new key uses a new `admission` word |
//! | two rows of one version and platform, one with an unknown key | that row is dropped | the row that is fully understood stays, with its own hashes |
//! | block with an unknown `vendor_evidence_kind` | block dropped, its `min_version` still counts | nothing is admitted from it, and no minimum goes down |
//! | version row with an unknown `admission` | row dropped | nothing is admitted from it |
//! | policy with an unknown `evidence` or an unknown key at any level | policy dropped | a policy only widens what is admitted; a compiled one stays |
//! | `client` part that is malformed, too long or not printable | part dropped | it is only shown, never acted on |
//! | deny row with an unknown key | list refused | a ban must never be missed |
//! | signature, key, dates, sequence, size, `schema`, a malformed known field, two fully known rows for one platform, a changed compiled policy | list refused | the last good list stays in use |

use super::document::utc_seconds;
use serde_json::Value;

pub const MAX_NOTES: usize = 32;
pub const MAX_NOTE_CHARS: usize = 300;

/// One part of a signed list that this wefton is too old to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub runtime_id: String,
    pub version: Option<String>,
    /// Set for a dropped block only: its minimum stays in force.
    pub min_version: Option<String>,
    /// For developers. It quotes the list and is not shown to people.
    pub detail: String,
}

impl Skipped {
    /// A short name that is safe to print.
    pub fn name(&self) -> String {
        let clean = |text: &str| -> String {
            text.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
                .take(64)
                .collect()
        };
        std::iter::once(self.runtime_id.as_str())
            .chain(self.version.as_deref())
            .map(clean)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The optional top-level `client` block. It is advice to people: nothing is
/// blocked, admitted or installed because of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientBlock {
    pub latest: Option<String>,
    pub min: Option<String>,
    pub notes: Vec<ClientNote>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientNote {
    pub runtime_id: String,
    pub since: Option<String>,
    pub en: String,
    pub zh: String,
}

/// A plain `x.y.z`: no pre-release, no build text.
fn release(value: &Value) -> Option<String> {
    let text = value.as_str().filter(|text| text.len() <= 32)?;
    let version = semver::Version::parse(text).ok()?;
    (version.pre.is_empty() && version.build.is_empty()).then(|| text.to_owned())
}

fn printable(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
    };
    (!text.is_empty() && text.chars().count() <= MAX_NOTE_CHARS && !text.chars().any(hidden))
        .then(|| text.to_owned())
}

fn note(value: &Value) -> Option<ClientNote> {
    let runtime_id = value.get("runtime_id")?.as_str()?;
    let plain = |c: u8| c.is_ascii_alphanumeric() || b"._-".contains(&c);
    if runtime_id.is_empty() || runtime_id.len() > 64 || !runtime_id.bytes().all(plain) {
        return None;
    }
    let since = match value.get("since") {
        None | Some(Value::Null) => None,
        Some(since) => {
            let day = since.as_str()?;
            utc_seconds(&format!("{day}T00:00:00Z"))?;
            Some(day.to_owned())
        }
    };
    Some(ClientNote {
        runtime_id: runtime_id.to_owned(),
        since,
        en: printable(value.get("en")?)?,
        zh: printable(value.get("zh")?)?,
    })
}

/// Read what can be read. Each part that cannot is named once in `skipped`.
pub(super) fn parse_client(value: &Value, skipped: &mut Vec<Skipped>) -> Option<ClientBlock> {
    let mut leave_out = |part: &str| {
        skipped.push(Skipped {
            runtime_id: part.to_owned(),
            version: None,
            min_version: None,
            detail: format!("{part}: not understood"),
        });
    };
    let Some(map) = value.as_object() else {
        leave_out("client");
        return None;
    };
    let mut version = |key: &str| {
        let value = map.get(key).filter(|value| !value.is_null())?;
        let read = release(value);
        if read.is_none() {
            leave_out(&format!("client.{key}"));
        }
        read
    };
    let (latest, min) = (version("latest"), version("min"));
    let mut notes = Vec::new();
    match map.get("notes") {
        None | Some(Value::Null) => {}
        Some(Value::Array(list)) => {
            notes = list.iter().take(MAX_NOTES).filter_map(note).collect();
            if notes.len() != list.len() {
                leave_out("client.notes");
            }
        }
        Some(_) => leave_out("client.notes"),
    }
    Some(ClientBlock { latest, min, notes })
}
