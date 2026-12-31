use super::{Check, JsonValue, Map, Outcome, bad, obj, unknown};

#[derive(Clone, Copy)]
enum DefaultValue {
    Flag(bool),
    Integer(i64, i64, i64),
    ClassMap(&'static [(&'static str, &'static str, &'static str)]),
    Pins,
}

const DEFAULTS: &[(&str, &str, DefaultValue)] = &[
    ("routing", "auto", DefaultValue::Flag(true)),
    ("routing", "allow_api_key_models", DefaultValue::Flag(false)),
    (
        "routing",
        "class_map",
        DefaultValue::ClassMap(&[
            ("A", "high", "top"),
            ("B", "mid", "high"),
            ("C", "low", "mid"),
            ("D", "low", "mid"),
        ]),
    ),
    (
        "routing",
        "reviewer_min_tier_gap",
        DefaultValue::Integer(1, 1, 1),
    ),
    ("routing", "handback_after", DefaultValue::Integer(2, 2, 5)),
    ("routing", "research_enabled", DefaultValue::Flag(true)),
    (
        "routing",
        "research_max_calls",
        DefaultValue::Integer(10, 1, 50),
    ),
    (
        "routing",
        "research_timeout_seconds",
        DefaultValue::Integer(120, 10, 600),
    ),
    (
        "routing",
        "tier_verify_windows",
        DefaultValue::Integer(2, 1, 10),
    ),
    ("routing", "pins", DefaultValue::Pins),
    ("catalog", "auto_sync", DefaultValue::Flag(true)),
    (
        "catalog",
        "sync_interval_hours",
        DefaultValue::Integer(12, 1, 168),
    ),
    ("probe", "auto_reprobe", DefaultValue::Flag(true)),
    (
        "probe",
        "reprobe_margin_percent",
        DefaultValue::Integer(25, 1, 90),
    ),
    ("tune", "window", DefaultValue::Integer(6, 3, 50)),
    (
        "tune",
        "worker_pass_percent",
        DefaultValue::Integer(90, 1, 100),
    ),
    (
        "tune",
        "worker_fail_percent",
        DefaultValue::Integer(50, 1, 100),
    ),
    ("tune", "demote_threshold", DefaultValue::Integer(2, 1, 50)),
    (
        "tune",
        "restore_after_clean_pairs",
        DefaultValue::Integer(6, 1, 50),
    ),
    ("embedding", "gpu_opt_in", DefaultValue::Integer(0, 0, 1)),
    (
        "embedding",
        "idle_minutes",
        DefaultValue::Integer(30, 1, 1440),
    ),
    (
        "embedding",
        "request_timeout_ms",
        DefaultValue::Integer(5000, 100, 60000),
    ),
];

fn err(key: &str, what: &str) -> super::WeftonError {
    bad(
        &format!("policy.limits.{key} {what}"),
        "limits_invalid",
        &[("key", key)],
    )
}

fn integer(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Number(number) => number.as_i64(),
        _ => None,
    }
}

fn effective(map: &Map, key: &str) -> i64 {
    let default = DEFAULTS.iter().find_map(|(section, name, value)| {
        if *section == "tune"
            && *name == key
            && let DefaultValue::Integer(n, _, _) = value
        {
            return Some(*n);
        }
        None
    });
    map.get(key).and_then(integer).or(default).unwrap_or(0)
}

pub(super) fn validate(section: &str, value: &JsonValue) -> Outcome {
    let map = obj(value).ok_or_else(|| err(section, "must be an object"))?;
    let keys: Vec<&str> = DEFAULTS
        .iter()
        .filter_map(|(s, key, _)| (*s == section).then_some(*key))
        .collect();
    if let Some(key) = unknown(map, &keys) {
        return Err(err(&format!("{section}.{key}"), "is not a known setting"));
    }
    for (_, key, default) in DEFAULTS.iter().filter(|(s, _, _)| *s == section) {
        let Some(value) = map.get(*key) else {
            continue;
        };
        let path = format!("{section}.{key}");
        match default {
            DefaultValue::Flag(default) => {
                let _ = default;
                if !matches!(value, JsonValue::Bool(_)) {
                    return Err(err(&path, "must be true or false"));
                }
            }
            DefaultValue::Integer(_, lo, hi) => {
                let hi = if *key == "demote_threshold" {
                    effective(map, "window")
                } else {
                    *hi
                };
                if !integer(value).is_some_and(|n| (*lo..=hi).contains(&n)) {
                    return Err(err(
                        &path,
                        &format!("must be a whole number from {lo} to {hi}"),
                    ));
                }
            }
            DefaultValue::ClassMap(default) => {
                let _ = default;
                class_map(value)?;
            }
            DefaultValue::Pins => {
                if !matches!(value, JsonValue::Array(_)) {
                    return Err(err(&path, "must be an array"));
                }
            }
        }
    }
    if section == "tune"
        && effective(map, "worker_pass_percent") + effective(map, "worker_fail_percent") <= 100
    {
        let key = if map.contains_key("worker_pass_percent") {
            "worker_pass_percent"
        } else {
            "worker_fail_percent"
        };
        return Err(err(
            &format!("tune.{key}"),
            "must make worker pass and fail percentages sum to more than 100",
        ));
    }
    Ok(value.clone())
}

fn class_map(value: &JsonValue) -> Check {
    let path = "routing.class_map";
    let map = obj(value).ok_or_else(|| err(path, "must be an object"))?;
    let classes = ["A", "B", "C", "D"];
    if let Some(key) = unknown(map, &classes) {
        return Err(err(&format!("{path}.{key}"), "is not a known setting"));
    }
    for class in classes {
        let class_path = format!("{path}.{class}");
        let entry = map
            .get(class)
            .ok_or_else(|| err(&class_path, "is required"))?;
        let entry = obj(entry).ok_or_else(|| err(&class_path, "must be an object"))?;
        if let Some(key) = unknown(entry, &["author", "reviewer"]) {
            return Err(err(
                &format!("{class_path}.{key}"),
                "is not a known setting",
            ));
        }
        let tier = |key: &str| {
            let value = entry.get(key);
            let tiers = ["low", "mid", "high", "top"];
            let found = match value {
                Some(JsonValue::String(s)) => tiers.iter().position(|tier| *tier == s.as_str()),
                _ => None,
            };
            found.ok_or_else(|| {
                err(
                    &format!("{class_path}.{key}"),
                    "must be one of low, mid, high, top",
                )
            })
        };
        let author = tier("author")?;
        let reviewer = tier("reviewer")?;
        if reviewer != author + 1 {
            return Err(err(
                &format!("{class_path}.reviewer"),
                "must be exactly one tier above author",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{JsonValue, Map};
    use super::{DEFAULTS, DefaultValue};
    use wefton_foundation::core_error::JsonNumber;

    fn num(value: i64) -> JsonValue {
        JsonValue::Number(JsonNumber::Signed(value))
    }

    fn section(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
        JsonValue::Object(
            pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect::<Map>(),
        )
    }

    fn limits_with(embedding: JsonValue) -> JsonValue {
        JsonValue::Object(Map::from([("embedding".to_string(), embedding)]))
    }

    fn default_row(name: &str) -> DefaultValue {
        DEFAULTS
            .iter()
            .find_map(|(section, key, value)| {
                (*section == "embedding" && *key == name).then_some(*value)
            })
            .expect("the embedding default row must exist")
    }

    fn embedding_defaults() -> JsonValue {
        section(vec![
            ("gpu_opt_in", num(0)),
            ("idle_minutes", num(30)),
            ("request_timeout_ms", num(5000)),
        ])
    }

    #[test]
    fn embedding_limit_defaults_and_ranges() {
        assert!(matches!(
            default_row("gpu_opt_in"),
            DefaultValue::Integer(0, 0, 1)
        ));
        assert!(matches!(
            default_row("idle_minutes"),
            DefaultValue::Integer(30, 1, 1440)
        ));
        assert!(matches!(
            default_row("request_timeout_ms"),
            DefaultValue::Integer(5000, 100, 60000)
        ));
        let accepted = crate::policy_limits::validate_limits(&limits_with(section(vec![])))
            .expect("empty embedding limits must be accepted");
        assert_eq!(accepted, limits_with(section(vec![])));
        let accepted = crate::policy_limits::validate_limits(&limits_with(embedding_defaults()))
            .expect("default embedding limits must be accepted");
        assert_eq!(accepted, limits_with(embedding_defaults()));
        for rejected in [
            section(vec![("gpu_opt_in", num(2))]),
            section(vec![("idle_minutes", num(0))]),
            section(vec![("idle_minutes", num(1441))]),
            section(vec![("request_timeout_ms", num(99))]),
            section(vec![("request_timeout_ms", num(60001))]),
            section(vec![("idle_minutes", JsonValue::Bool(true))]),
            section(vec![("idle_minutes", JsonValue::String("30".to_string()))]),
        ] {
            assert!(
                crate::policy_limits::validate_limits(&limits_with(rejected)).is_err(),
                "an out-of-range embedding value must be rejected"
            );
        }
    }

    #[test]
    fn unknown_embedding_key_rejected() {
        let error =
            crate::policy_limits::validate_limits(&limits_with(section(vec![("bogus", num(1))])))
                .expect_err("an unknown embedding key must be rejected");
        assert_eq!(error.code, super::super::ErrorCode::InvalidInput);
        assert!(
            crate::policy_limits::validate_limits(&JsonValue::Object(Map::from([(
                "bogus".to_string(),
                section(vec![])
            )])))
            .is_err(),
            "an unknown top-level key must still be rejected"
        );
    }
}
