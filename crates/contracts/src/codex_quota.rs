//! Account rate-limit identity shared by the query reply and the turn notice.
use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;

type Object = BTreeMap<String, JsonValue>;

pub const ACCOUNT_LIMIT: &str = "codex";
const MAX_LIMITS: usize = 32;

pub struct Limit<'a> {
    pub id: &'a str,
    pub fields: &'a Object,
}

impl Limit<'_> {
    /// A side limit can act on a model only when the vendor names that model.
    /// An empty scope is display-only.
    pub fn model_scope(&self) -> Option<String> {
        if self.id == ACCOUNT_LIMIT {
            return None;
        }
        Some(
            model_id(self.id)
                .or_else(|| text(self.fields.get("limitName")).and_then(model_id))
                .unwrap_or_default(),
        )
    }
}

fn text(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

fn model_id(label: &str) -> Option<String> {
    if !identifier(label) {
        return None;
    }
    let model = label.to_ascii_lowercase();
    model
        .strip_prefix("gpt-")
        .and_then(|tail| tail.as_bytes().first())
        .is_some_and(u8::is_ascii_digit)
        .then_some(model)
}

/// The dedicated account slot may omit its ID. In the keyed map the key is
/// the ID, and a conflicting embedded ID makes that entry unusable.
pub fn limits(payload: &JsonValue) -> Vec<Limit<'_>> {
    let JsonValue::Object(payload) = payload else {
        return Vec::new();
    };
    let mut limits = Vec::new();
    if let Some(JsonValue::Object(fields)) = payload.get("rateLimits") {
        match fields.get("limitId") {
            None | Some(JsonValue::Null) => limits.push(Limit {
                id: ACCOUNT_LIMIT,
                fields,
            }),
            Some(JsonValue::String(id)) if identifier(id) => limits.push(Limit { id, fields }),
            _ => {}
        }
    }
    if let Some(JsonValue::Object(map)) = payload.get("rateLimitsByLimitId") {
        // Reserve one place for the account-wide limit even when many
        // alphabetically earlier model-specific limits are present.
        let ordered = map
            .get_key_value(ACCOUNT_LIMIT)
            .into_iter()
            .chain(map.iter().filter(|(id, _)| id.as_str() != ACCOUNT_LIMIT));
        for (id, value) in ordered.take(MAX_LIMITS) {
            let JsonValue::Object(fields) = value else {
                continue;
            };
            let same_id = match fields.get("limitId") {
                None | Some(JsonValue::Null) => true,
                Some(JsonValue::String(inner)) => inner == id,
                _ => false,
            };
            if identifier(id) && same_id && !limits.iter().any(|limit| limit.id == id) {
                limits.push(Limit { id, fields });
            }
        }
    }
    limits
}
