//! The person-only values of a stored project record: one list, one compare.
//!
//! The gate stands at the write, not at the words: every store function
//! that writes these values compares the merged old and new records and
//! demands a `Person` (minted only by `admit_person` in
//! `wefton-cli`) when one differs. Set, changed, or cleared, by
//! whatever spelling, nesting, file, batch, restore, or patch: the
//! comparison sees the merged result, so no spelling slips past it.
//! Entrance checks may stay for a better sentence; they are not the wall.

use wefton_foundation::core_error::JsonValue;

/// Dotted paths below `policy.limits` that only a person may change.
/// One list: every writer compares against exactly these.
pub const PERSON_ONLY_LIMIT_PATHS: &[&[&str]] = &[
    &["usage", "extra_spend_cents"],
    &["usage", "block_on_exhausted"],
    &["routing", "allow_api_key_models"],
];

fn path(value: &JsonValue, keys: &[&str]) -> Option<JsonValue> {
    let mut current = value;
    for key in keys {
        match current {
            JsonValue::Object(map) => current = map.get(*key)?,
            _ => return None,
        }
    }
    Some(current.clone())
}

/// The first person-only path whose value differs between the merged
/// old and new limits, as a dotted name (`usage.extra_spend_cents`).
/// `None` means no person-only value changed: set, changed, and
/// cleared all count as changed; two missing values count as equal.
#[must_use]
pub fn person_only_limit_changed(previous: &JsonValue, next: &JsonValue) -> Option<String> {
    PERSON_ONLY_LIMIT_PATHS
        .iter()
        .find(|keys| path(previous, keys) != path(next, keys))
        .map(|keys| keys.join("."))
}

/// Whether a raw limits patch *mentions* a person-only path at any
/// nesting (for the entrance's better sentence only). The store
/// rechecks the merged result; this is not the wall.
#[must_use]
pub fn patch_mentions_person_only(patch: &JsonValue) -> bool {
    fn mentions(value: &JsonValue, trail: &mut Vec<String>) -> bool {
        match value {
            JsonValue::Object(map) => map.iter().any(|(key, child)| {
                trail.push(key.clone());
                let hit = PERSON_ONLY_LIMIT_PATHS.iter().any(|keys| {
                    trail.len() <= keys.len()
                        && keys[..trail.len()]
                            .iter()
                            .zip(trail.iter())
                            .all(|(want, got)| want == got)
                        && (trail.len() == keys.len() || matches!(child, JsonValue::Null))
                }) || mentions(child, trail);
                trail.pop();
                hit
            }),
            _ => false,
        }
    }
    // A top-level `null` section (e.g. `usage=null`) clears everything
    // below it, so it mentions every path under that section.
    if let JsonValue::Object(map) = patch {
        for keys in PERSON_ONLY_LIMIT_PATHS {
            if let Some(first) = keys.first()
                && matches!(map.get(*first), Some(JsonValue::Null))
            {
                return true;
            }
        }
    }
    mentions(patch, &mut Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn obj(entries: &[(&str, JsonValue)]) -> JsonValue {
        JsonValue::Object(
            entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    fn num(value: u64) -> JsonValue {
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))
    }

    fn spend(value: Option<u64>) -> JsonValue {
        match value {
            Some(cents) => obj(&[("usage", obj(&[("extra_spend_cents", num(cents))]))]),
            None => obj(&[]),
        }
    }

    #[test]
    fn merged_compare_catches_set_change_and_clear() {
        let empty = spend(None);
        let set = spend(Some(99999));
        let changed = spend(Some(1));
        assert_eq!(
            person_only_limit_changed(&empty, &set).as_deref(),
            Some("usage.extra_spend_cents")
        );
        assert_eq!(
            person_only_limit_changed(&set, &changed).as_deref(),
            Some("usage.extra_spend_cents")
        );
        assert_eq!(
            person_only_limit_changed(&set, &empty).as_deref(),
            Some("usage.extra_spend_cents")
        );
        assert_eq!(person_only_limit_changed(&empty, &empty), None);
        assert_eq!(person_only_limit_changed(&set, &set.clone()), None);
    }

    #[test]
    fn merged_compare_ignores_siblings() {
        let before = obj(&[("usage", obj(&[("check_minutes", num(30))]))]);
        let after = obj(&[
            ("usage", obj(&[("check_minutes", num(15))])),
            ("runner", obj(&[("maxConcurrent", num(4))])),
        ]);
        assert_eq!(person_only_limit_changed(&before, &after), None);
    }

    #[test]
    fn patch_mention_sees_nesting_and_clear() {
        assert!(patch_mentions_person_only(&spend(Some(99999))));
        assert!(patch_mentions_person_only(&obj(&[(
            "usage",
            JsonValue::Null
        )])));
        assert!(patch_mentions_person_only(&obj(&[(
            "usage",
            obj(&[("extra_spend_cents", JsonValue::Null)])
        )])));
        assert!(!patch_mentions_person_only(&obj(&[(
            "usage",
            obj(&[("check_minutes", num(15))])
        )])));
        assert!(!patch_mentions_person_only(&obj(&[(
            "runner",
            JsonValue::Null
        )])));
    }
}
