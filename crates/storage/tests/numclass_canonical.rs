//! Cross-source equality and canonical representation checks for `JsonNumber`.

use wefton_foundation::core_error::{
    JsonNumber, JsonValue, canonical_body_digest, canonicalize_whole_numbers,
};
use wefton_storage::st_state_files::parse_json_text;

fn number_of(value: JsonValue) -> JsonNumber {
    match value {
        JsonValue::Number(number) => number,
        other => panic!("expected number, got {other:?}"),
    }
}

#[test]
fn canonical_whole_numbers_agree_across_constructors_and_parser() {
    for value in [i64::MIN, -42, -1] {
        let from_ctor = JsonNumber::from_i64(value);
        let from_token = JsonNumber::parse_json_token(&value.to_string()).expect("token");
        let from_json = number_of(parse_json_text(&value.to_string()).expect("json"));
        assert!(
            matches!(from_ctor, JsonNumber::Signed(n) if n == value),
            "expected Signed({value}), got {from_ctor:?}"
        );
        assert!(
            matches!(from_token, JsonNumber::Signed(n) if n == value),
            "expected Signed({value}), got {from_token:?}"
        );
        assert!(
            matches!(from_json, JsonNumber::Signed(n) if n == value),
            "expected Signed({value}), got {from_json:?}"
        );
        assert_eq!(from_ctor.as_i64(), Some(value));
        assert_eq!(from_ctor.as_u64(), None);
    }

    for value in [0i64, 1, 60, i64::MAX] {
        let expected = value as u64;
        let from_i = JsonNumber::from_i64(value);
        let from_u = JsonNumber::from_u64(expected);
        let from_token = JsonNumber::parse_json_token(&value.to_string()).expect("token");
        let from_json = number_of(parse_json_text(&value.to_string()).expect("json"));
        assert!(
            matches!(from_i, JsonNumber::Unsigned(u) if u == expected),
            "expected Unsigned({expected}), got {from_i:?}"
        );
        assert!(
            matches!(from_u, JsonNumber::Unsigned(u) if u == expected),
            "expected Unsigned({expected}), got {from_u:?}"
        );
        assert!(
            matches!(from_token, JsonNumber::Unsigned(u) if u == expected),
            "expected Unsigned({expected}), got {from_token:?}"
        );
        assert!(
            matches!(from_json, JsonNumber::Unsigned(u) if u == expected),
            "expected Unsigned({expected}), got {from_json:?}"
        );
        assert_eq!(from_i.as_u64(), Some(expected));
        assert_eq!(from_i.as_i64(), Some(value));
    }

    for value in [i64::MAX as u64 + 1, u64::MAX - 1, u64::MAX] {
        let from_u = JsonNumber::from_u64(value);
        let from_token = JsonNumber::parse_json_token(&value.to_string()).expect("token");
        let from_json = number_of(parse_json_text(&value.to_string()).expect("json"));
        assert!(
            matches!(from_u, JsonNumber::Unsigned(u) if u == value),
            "expected Unsigned({value}), got {from_u:?}"
        );
        assert!(
            matches!(from_token, JsonNumber::Unsigned(u) if u == value),
            "expected Unsigned({value}), got {from_token:?}"
        );
        assert!(
            matches!(from_json, JsonNumber::Unsigned(u) if u == value),
            "expected Unsigned({value}), got {from_json:?}"
        );
        assert_eq!(from_u.as_u64(), Some(value));
        assert_eq!(from_u.as_i64(), None);
    }

    // Equality holds even against a manually constructed positive Signed fixture.
    assert_eq!(JsonNumber::Signed(0), JsonNumber::Unsigned(0));
    assert_eq!(JsonNumber::Signed(60), JsonNumber::Unsigned(60));
    assert_ne!(JsonNumber::Signed(-1), JsonNumber::Unsigned(u64::MAX));
}

#[test]
fn whole_floats_exponents_negzero_and_overflow_behave_canonically() {
    // `-0` parses directly to canonical Unsigned(0) and produces the exact same
    // canonical_body_digest as older Signed(0).
    let neg_zero_token = JsonNumber::parse_json_token("-0").expect("-0 token");
    let neg_zero_value = parse_json_text("-0").expect("-0 parses");
    assert!(
        matches!(neg_zero_token, JsonNumber::Unsigned(0)),
        "expected Unsigned(0) for -0 token, got {neg_zero_token:?}"
    );
    assert!(
        matches!(neg_zero_value, JsonValue::Number(JsonNumber::Unsigned(0))),
        "expected Unsigned(0) for -0 json, got {neg_zero_value:?}"
    );
    let digest_neg_zero = canonical_body_digest(&neg_zero_value).expect("neg zero digest");
    let digest_signed_zero =
        canonical_body_digest(&JsonValue::Number(JsonNumber::Signed(0))).expect("signed 0 digest");
    let digest_unsigned_zero = canonical_body_digest(&JsonValue::Number(JsonNumber::Unsigned(0)))
        .expect("unsigned 0 digest");
    assert_eq!(digest_neg_zero, digest_signed_zero);
    assert_eq!(digest_neg_zero, digest_unsigned_zero);

    // Whole floats and exponent spellings parse as Float, yet the unified
    // whole-number reader and canonicalizer accept them cleanly.
    for (raw, expected_u64, expected_i64) in [
        ("3.0", Some(3), Some(3)),
        ("1e3", Some(1000), Some(1000)),
        ("-0.0", Some(0), Some(0)),
        ("-5.0", None, Some(-5)),
    ] {
        let parsed = number_of(parse_json_text(raw).expect("parses"));
        assert!(
            matches!(parsed, JsonNumber::Float(_)),
            "{raw} must parse as Float, got {parsed:?}"
        );
        assert_eq!(parsed.as_u64(), expected_u64, "{raw} as_u64");
        assert_eq!(parsed.as_i64(), expected_i64, "{raw} as_i64");
        let canon = parsed.canonical_whole().expect("canonical_whole");
        match expected_i64 {
            Some(v) if v >= 0 => {
                assert!(
                    matches!(canon, JsonNumber::Unsigned(u) if u == v as u64),
                    "{raw} canonical_whole expected Unsigned({v}), got {canon:?}"
                );
            }
            Some(v) => {
                assert!(
                    matches!(canon, JsonNumber::Signed(s) if s == v),
                    "{raw} canonical_whole expected Signed({v}), got {canon:?}"
                );
            }
            None => unreachable!(),
        }
    }

    // Fractions and out-of-precision overflow floats are rejected as whole numbers.
    for raw in ["1.5", "18446744073709551616"] {
        let parsed = number_of(parse_json_text(raw).expect("parses"));
        assert!(
            matches!(parsed, JsonNumber::Float(_)),
            "{raw} must be Float, got {parsed:?}"
        );
        assert_eq!(parsed.as_u64(), None, "{raw} as_u64");
        assert_eq!(parsed.as_i64(), None, "{raw} as_i64");
        assert_eq!(parsed.canonical_whole(), None, "{raw} canonical_whole");
    }

    // Nested tree canonicalization rewrites whole numbers and preserves fractions.
    let tree = JsonValue::Object(
        [
            ("a".to_owned(), JsonValue::Number(JsonNumber::Float(3.0))),
            (
                "b".to_owned(),
                JsonValue::Array(vec![
                    JsonValue::Number(JsonNumber::Float(1e3)),
                    JsonValue::Number(JsonNumber::Float(-0.0)),
                    JsonValue::Number(JsonNumber::Signed(3)),
                    JsonValue::Number(JsonNumber::Float(1.5)),
                ]),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let canon_tree = canonicalize_whole_numbers(&tree);
    let JsonValue::Object(map) = canon_tree else {
        panic!("expected object");
    };
    assert!(matches!(
        map.get("a"),
        Some(JsonValue::Number(JsonNumber::Unsigned(3)))
    ));
    let Some(JsonValue::Array(items)) = map.get("b") else {
        panic!("expected array");
    };
    assert!(matches!(
        items.as_slice(),
        [
            JsonValue::Number(JsonNumber::Unsigned(1000)),
            JsonValue::Number(JsonNumber::Unsigned(0)),
            JsonValue::Number(JsonNumber::Unsigned(3)),
            JsonValue::Number(JsonNumber::Float(f)),
        ] if *f == 1.5
    ));

    // Float remains distinct from integer variants so canonical digest still refuses Float(1.0).
    assert_ne!(JsonNumber::Float(1.0), JsonNumber::Unsigned(1));
    assert_ne!(JsonNumber::Float(1.0), JsonNumber::Signed(1));
    assert!(canonical_body_digest(&JsonValue::Number(JsonNumber::Float(1.0))).is_err());

    // Non-finite overflow floats are refused.
    assert!(JsonNumber::parse_json_token("1e9999").is_none());
    assert!(parse_json_text("1e9999").is_err());
}
