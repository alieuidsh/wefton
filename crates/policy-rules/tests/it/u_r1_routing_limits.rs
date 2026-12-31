use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_policy_rules::policy_limits::validate_limits;

fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}
fn number(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}
fn setting(section: &str, entries: Vec<(&str, JsonValue)>) -> JsonValue {
    object(vec![(section, object(entries))])
}
fn accepted(input: &JsonValue) -> bool {
    validate_limits(input).is_ok_and(|v| v == *input)
}
fn rejected(input: &JsonValue, key: &str, message: &str) -> bool {
    let Err(error) = validate_limits(input) else {
        return false;
    };
    error.code == ErrorCode::InvalidInput
        && error.details.get("reason") == Some(&JsonValue::String("limits_invalid".to_string()))
        && error.details.get("key") == Some(&JsonValue::String(key.to_string()))
        && error.message == message
}
fn class_map() -> JsonValue {
    object(vec![
        (
            "A",
            object(vec![
                ("author", string("high")),
                ("reviewer", string("top")),
            ]),
        ),
        (
            "B",
            object(vec![
                ("author", string("mid")),
                ("reviewer", string("high")),
            ]),
        ),
        (
            "C",
            object(vec![("author", string("low")), ("reviewer", string("mid"))]),
        ),
        (
            "D",
            object(vec![("author", string("low")), ("reviewer", string("mid"))]),
        ),
    ])
}
fn string(s: &str) -> JsonValue {
    JsonValue::String(s.to_string())
}
fn class_setting(map: JsonValue) -> JsonValue {
    setting("routing", vec![("class_map", map)])
}
fn changed_class(class: &str, key: &str, value: Option<JsonValue>) -> JsonValue {
    let JsonValue::Object(mut classes) = class_map() else {
        unreachable!()
    };
    let Some(JsonValue::Object(entry)) = classes.get_mut(class) else {
        unreachable!()
    };
    if let Some(value) = value {
        entry.insert(key.to_string(), value);
    } else {
        entry.remove(key);
    }
    class_setting(JsonValue::Object(classes))
}

#[test]
fn routing_accepted_cases() {
    for (name, section, key, lo, hi, mid) in [
        (
            "routing_reviewer_min_tier_gap_accepted",
            "routing",
            "reviewer_min_tier_gap",
            1,
            1,
            1,
        ),
        (
            "routing_handback_after_accepted",
            "routing",
            "handback_after",
            2,
            5,
            2,
        ),
        (
            "routing_research_max_calls_accepted",
            "routing",
            "research_max_calls",
            1,
            50,
            10,
        ),
        (
            "routing_research_timeout_seconds_accepted",
            "routing",
            "research_timeout_seconds",
            10,
            600,
            120,
        ),
        (
            "routing_tier_verify_windows_accepted",
            "routing",
            "tier_verify_windows",
            1,
            10,
            2,
        ),
        (
            "catalog_sync_interval_hours_accepted",
            "catalog",
            "sync_interval_hours",
            1,
            168,
            12,
        ),
        (
            "probe_reprobe_margin_percent_accepted",
            "probe",
            "reprobe_margin_percent",
            1,
            90,
            25,
        ),
        ("tune_window_accepted", "tune", "window", 3, 50, 6),
        (
            "tune_demote_threshold_accepted",
            "tune",
            "demote_threshold",
            1,
            6,
            2,
        ),
        (
            "tune_restore_after_clean_pairs_accepted",
            "tune",
            "restore_after_clean_pairs",
            1,
            50,
            6,
        ),
    ] {
        let _case_name = crate::CaseName(name);
        for n in [lo, hi, mid] {
            let input = setting(section, vec![(key, number(n))]);
            assert!(accepted(&input), "accepted for case {name}: {n}");
        }
    }
}

#[test]
fn routing_refused_cases() {
    for (name, section, key, bad_lo, bad_hi, dotted, message) in [
        (
            "routing_reviewer_min_tier_gap_refused",
            "routing",
            "reviewer_min_tier_gap",
            number(0),
            number(2),
            "routing.reviewer_min_tier_gap",
            "policy.limits.routing.reviewer_min_tier_gap must be a whole number from 1 to 1",
        ),
        (
            "routing_handback_after_refused",
            "routing",
            "handback_after",
            number(1),
            number(6),
            "routing.handback_after",
            "policy.limits.routing.handback_after must be a whole number from 2 to 5",
        ),
        (
            "routing_research_max_calls_refused",
            "routing",
            "research_max_calls",
            number(0),
            number(51),
            "routing.research_max_calls",
            "policy.limits.routing.research_max_calls must be a whole number from 1 to 50",
        ),
        (
            "routing_research_timeout_seconds_refused",
            "routing",
            "research_timeout_seconds",
            number(9),
            number(601),
            "routing.research_timeout_seconds",
            "policy.limits.routing.research_timeout_seconds must be a whole number from 10 to 600",
        ),
        (
            "routing_tier_verify_windows_refused",
            "routing",
            "tier_verify_windows",
            number(0),
            number(11),
            "routing.tier_verify_windows",
            "policy.limits.routing.tier_verify_windows must be a whole number from 1 to 10",
        ),
        (
            "catalog_sync_interval_hours_refused",
            "catalog",
            "sync_interval_hours",
            number(0),
            number(169),
            "catalog.sync_interval_hours",
            "policy.limits.catalog.sync_interval_hours must be a whole number from 1 to 168",
        ),
        (
            "probe_reprobe_margin_percent_refused",
            "probe",
            "reprobe_margin_percent",
            number(0),
            number(91),
            "probe.reprobe_margin_percent",
            "policy.limits.probe.reprobe_margin_percent must be a whole number from 1 to 90",
        ),
        (
            "tune_window_refused",
            "tune",
            "window",
            number(2),
            number(51),
            "tune.window",
            "policy.limits.tune.window must be a whole number from 3 to 50",
        ),
        (
            "tune_demote_threshold_refused",
            "tune",
            "demote_threshold",
            number(0),
            number(7),
            "tune.demote_threshold",
            "policy.limits.tune.demote_threshold must be a whole number from 1 to 6",
        ),
        (
            "tune_restore_after_clean_pairs_refused",
            "tune",
            "restore_after_clean_pairs",
            number(0),
            number(51),
            "tune.restore_after_clean_pairs",
            "policy.limits.tune.restore_after_clean_pairs must be a whole number from 1 to 50",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let bad = vec![
            bad_lo,
            bad_hi,
            number(-1),
            string("1"),
            JsonValue::Number(JsonNumber::Float(1.5)),
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            JsonValue::Bool(true),
            JsonValue::Null,
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            number(i64::MIN),
        ];
        for value in bad {
            let input = setting(section, vec![(key, value)]);
            assert!(
                rejected(&input, dotted, message),
                "rejected for case {name}"
            );
        }
    }
}

#[test]
fn tune_worker_pass_percent_accepted() {
    for n in [1, 100, 90] {
        let input = setting(
            "tune",
            vec![
                ("worker_pass_percent", number(n)),
                ("worker_fail_percent", number(100)),
            ],
        );
        assert!(accepted(&input), "tune_worker_pass_percent accepted: {n}");
    }
}

#[test]
fn tune_worker_pass_percent_refused() {
    let bad = vec![
        number(0),
        number(101),
        number(-1),
        string("1"),
        JsonValue::Number(JsonNumber::Float(1.5)),
        JsonValue::Number(JsonNumber::Float(f64::NAN)),
        JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
        JsonValue::Bool(true),
        JsonValue::Null,
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        number(i64::MIN),
    ];
    for value in bad {
        let input = setting(
            "tune",
            vec![
                ("worker_pass_percent", value),
                ("worker_fail_percent", number(100)),
            ],
        );
        assert!(rejected(
            &input,
            "tune.worker_pass_percent",
            "policy.limits.tune.worker_pass_percent must be a whole number from 1 to 100",
        ));
    }
}

#[test]
fn tune_worker_fail_percent_accepted() {
    for n in [1, 100, 50] {
        let input = setting(
            "tune",
            vec![
                ("worker_fail_percent", number(n)),
                ("worker_pass_percent", number(100)),
            ],
        );
        assert!(accepted(&input), "tune_worker_fail_percent accepted: {n}");
    }
}

#[test]
fn tune_worker_fail_percent_refused() {
    let bad = vec![
        number(0),
        number(101),
        number(-1),
        string("1"),
        JsonValue::Number(JsonNumber::Float(1.5)),
        JsonValue::Number(JsonNumber::Float(f64::NAN)),
        JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
        JsonValue::Bool(true),
        JsonValue::Null,
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        number(i64::MIN),
    ];
    for value in bad {
        let input = setting(
            "tune",
            vec![
                ("worker_fail_percent", value),
                ("worker_pass_percent", number(100)),
            ],
        );
        assert!(rejected(
            &input,
            "tune.worker_fail_percent",
            "policy.limits.tune.worker_fail_percent must be a whole number from 1 to 100",
        ));
    }
}

#[test]
fn routing_bool_accepted_cases() {
    for (name, section, key) in [
        ("routing_auto_accepted", "routing", "auto"),
        (
            "routing_allow_api_key_models_accepted",
            "routing",
            "allow_api_key_models",
        ),
        (
            "routing_research_enabled_accepted",
            "routing",
            "research_enabled",
        ),
        ("catalog_auto_sync_accepted", "catalog", "auto_sync"),
        ("probe_auto_reprobe_accepted", "probe", "auto_reprobe"),
    ] {
        let _case_name = crate::CaseName(name);
        for value in [true, false] {
            let input = setting(section, vec![(key, JsonValue::Bool(value))]);
            assert!(accepted(&input), "boolean unchanged for case {name}");
        }
    }
}

#[test]
fn routing_bool_refused_cases() {
    for (name, section, key, dotted, message) in [
        (
            "routing_auto_refused",
            "routing",
            "auto",
            "routing.auto",
            "policy.limits.routing.auto must be true or false",
        ),
        (
            "routing_allow_api_key_models_refused",
            "routing",
            "allow_api_key_models",
            "routing.allow_api_key_models",
            "policy.limits.routing.allow_api_key_models must be true or false",
        ),
        (
            "routing_research_enabled_refused",
            "routing",
            "research_enabled",
            "routing.research_enabled",
            "policy.limits.routing.research_enabled must be true or false",
        ),
        (
            "catalog_auto_sync_refused",
            "catalog",
            "auto_sync",
            "catalog.auto_sync",
            "policy.limits.catalog.auto_sync must be true or false",
        ),
        (
            "probe_auto_reprobe_refused",
            "probe",
            "auto_reprobe",
            "probe.auto_reprobe",
            "policy.limits.probe.auto_reprobe must be true or false",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        for value in [
            number(1),
            JsonValue::Number(JsonNumber::Float(1.5)),
            string("true"),
            JsonValue::Null,
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            number(i64::MIN),
        ] {
            let input = setting(section, vec![(key, value)]);
            assert!(
                rejected(&input, dotted, message),
                "rejected for case {name}"
            );
        }
    }
}

#[test]
fn empty_and_absent() {
    let empty = object(vec![]);
    assert!(accepted(&empty), "absent sections stay absent");
    for section in ["routing", "catalog", "probe", "tune"] {
        let input = setting(section, vec![]);
        assert!(accepted(&input), "empty section unchanged");
    }
}

#[test]
fn section_unknown() {
    for section in ["routing", "catalog", "probe", "tune"] {
        let input = setting(section, vec![("nope", number(1))]);
        assert!(rejected(
            &input,
            &format!("{section}.nope"),
            &format!("policy.limits.{section}.nope is not a known setting"),
        ));
    }
}

#[test]
fn section_not_object() {
    for section in ["routing", "catalog", "probe", "tune"] {
        let input = object(vec![(section, number(1))]);
        assert!(rejected(
            &input,
            section,
            &format!("policy.limits.{section} must be an object")
        ));
    }
}

#[test]
fn joint_accepted() {
    for entries in [
        vec![
            ("worker_pass_percent", number(51)),
            ("worker_fail_percent", number(50)),
        ],
        vec![("worker_fail_percent", number(11))],
        vec![("worker_pass_percent", number(51))],
    ] {
        assert!(
            accepted(&setting("tune", entries)),
            "joint boundary accepted"
        );
    }
}

#[test]
fn joint_refused() {
    for (entries, key) in [
        (
            vec![
                ("worker_pass_percent", number(50)),
                ("worker_fail_percent", number(50)),
            ],
            "worker_pass_percent",
        ),
        (
            vec![("worker_fail_percent", number(10))],
            "worker_fail_percent",
        ),
        (
            vec![("worker_pass_percent", number(50))],
            "worker_pass_percent",
        ),
    ] {
        let path = format!("tune.{key}");
        assert!(rejected(
            &setting("tune", entries),
            &path,
            &format!(
                concat!(
                    "policy.limits.{} must make worker pass and fail percentages ",
                    "sum to more than 100"
                ),
                path,
            ),
        ));
    }
}

#[test]
fn demote_supplied_window() {
    let input = setting(
        "tune",
        vec![("window", number(9)), ("demote_threshold", number(9))],
    );
    assert!(accepted(&input), "threshold equals window");
}

#[test]
fn demote_above_window() {
    let input = setting(
        "tune",
        vec![("window", number(9)), ("demote_threshold", number(10))],
    );
    assert!(rejected(
        &input,
        "tune.demote_threshold",
        "policy.limits.tune.demote_threshold must be a whole number from 1 to 9",
    ));
}

#[test]
fn class_default() {
    assert!(
        accepted(&class_setting(class_map())),
        "default class map unchanged"
    );
}

#[test]
fn class_faults() {
    let mut missing = match class_map() {
        JsonValue::Object(m) => m,
        _ => unreachable!(),
    };
    missing.remove("A");
    let mut extra = match class_map() {
        JsonValue::Object(m) => m,
        _ => unreachable!(),
    };
    extra.insert("E".to_string(), number(1));
    let mut wrong = match class_map() {
        JsonValue::Object(m) => m,
        _ => unreachable!(),
    };
    wrong.insert("A".to_string(), number(1));
    let cases = vec![
        (
            class_setting(number(1)),
            "routing.class_map",
            "must be an object",
        ),
        (
            class_setting(JsonValue::Object(missing)),
            "routing.class_map.A",
            "is required",
        ),
        (
            class_setting(JsonValue::Object(extra)),
            "routing.class_map.E",
            "is not a known setting",
        ),
        (
            class_setting(JsonValue::Object(wrong)),
            "routing.class_map.A",
            "must be an object",
        ),
        (
            changed_class("A", "other", Some(number(1))),
            "routing.class_map.A.other",
            "is not a known setting",
        ),
        (
            changed_class("A", "author", None),
            "routing.class_map.A.author",
            "must be one of low, mid, high, top",
        ),
        (
            changed_class("A", "reviewer", None),
            "routing.class_map.A.reviewer",
            "must be one of low, mid, high, top",
        ),
        (
            changed_class("A", "author", Some(number(1))),
            "routing.class_map.A.author",
            "must be one of low, mid, high, top",
        ),
        (
            changed_class("A", "author", Some(string("unknown"))),
            "routing.class_map.A.author",
            "must be one of low, mid, high, top",
        ),
        (
            changed_class("A", "reviewer", Some(number(1))),
            "routing.class_map.A.reviewer",
            "must be one of low, mid, high, top",
        ),
        (
            changed_class("A", "reviewer", Some(string("unknown"))),
            "routing.class_map.A.reviewer",
            "must be one of low, mid, high, top",
        ),
        (
            changed_class("A", "reviewer", Some(string("high"))),
            "routing.class_map.A.reviewer",
            "must be exactly one tier above author",
        ),
        (
            changed_class("C", "reviewer", Some(string("high"))),
            "routing.class_map.C.reviewer",
            "must be exactly one tier above author",
        ),
        (
            changed_class("A", "author", Some(string("top"))),
            "routing.class_map.A.reviewer",
            "must be exactly one tier above author",
        ),
    ];
    for (input, key, what) in cases {
        assert!(
            rejected(&input, key, &format!("policy.limits.{key} {what}")),
            "{key}"
        );
    }
}

#[test]
fn pins_array() {
    for items in [vec![], vec![number(1), JsonValue::Null]] {
        let input = setting("routing", vec![("pins", JsonValue::Array(items))]);
        assert!(accepted(&input), "array unchanged");
    }
}

#[test]
fn pins_object() {
    let input = setting("routing", vec![("pins", object(vec![]))]);
    assert!(rejected(
        &input,
        "routing.pins",
        "policy.limits.routing.pins must be an array"
    ));
}

#[test]
fn old_retention_error() {
    let input = object(vec![
        ("routing", object(vec![])),
        ("retention", object(vec![("auto", number(1))])),
    ]);
    let error = validate_limits(&input).expect_err("invalid retention");
    assert!(
        error.code == ErrorCode::InvalidInput
            && error.details.get("reason") == Some(&string("retention_invalid"))
            && error.details.get("key") == Some(&string("auto"))
            && error.message == "policy.limits.retention.auto must be true or false"
    );
}

#[test]
fn full_document() {
    let input = object(vec![
        (
            "routing",
            object(vec![
                ("auto", JsonValue::Bool(true)),
                ("class_map", class_map()),
                ("pins", JsonValue::Array(vec![])),
            ]),
        ),
        ("catalog", object(vec![("sync_interval_hours", number(12))])),
        (
            "probe",
            object(vec![("reprobe_margin_percent", number(25))]),
        ),
        (
            "tune",
            object(vec![("window", number(6)), ("demote_threshold", number(2))]),
        ),
    ]);
    assert!(accepted(&input), "full document unchanged");
}
