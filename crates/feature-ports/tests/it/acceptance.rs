use wefton_feature_ports::model_choice::{SelectionSource, decimal};
use wefton_foundation::core_error::ErrorCode;

fn refused(text: &str) -> bool {
    matches!(decimal(text), Err(e) if matches!(e.code, ErrorCode::InvalidInput))
}

fn accepted(text: &str) -> bool {
    matches!(decimal(text), Ok(_built))
}

#[test]
fn s16d_decimal_accepts_zero() {
    assert!(matches!(decimal("0"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_plain_integer() {
    assert!(matches!(decimal("110"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_negative_integer() {
    assert!(matches!(decimal("-10"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_negative_fraction() {
    assert!(matches!(decimal("-0.01"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_two_place_fraction() {
    assert!(matches!(decimal("100.01"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_six_place_money() {
    assert!(matches!(decimal("3.500000"), Ok(_built)));
    assert!(matches!(decimal("3.150000"), Ok(_built)));
    assert!(matches!(decimal("3.850000"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_large_integer() {
    assert!(matches!(decimal("1000000"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_nine_fraction_digits() {
    assert!(matches!(decimal("0.123456789"), Ok(_built)));
}

#[test]
fn s16d_decimal_rejects_ten_fraction_digits() {
    assert!(accepted("0.123456789"));
    assert!(refused("0.1234567891"));
}

#[test]
fn s16d_decimal_accepts_24_significant_digits() {
    assert!(matches!(decimal("123456789012345.123456789"), Ok(_built)));
}

#[test]
fn s16d_decimal_rejects_25_significant_digits() {
    assert!(accepted("123456789012345.123456789"));
    assert!(refused("1234567890123456.123456789"));
}

#[test]
fn s16d_decimal_accepts_24_digit_integer() {
    assert!(matches!(decimal("123456789012345678901234"), Ok(_built)));
}

#[test]
fn s16d_decimal_rejects_25_digit_integer() {
    assert!(accepted("123456789012345678901234"));
    assert!(refused("1234567890123456789012345"));
}

#[test]
fn s16d_decimal_rejects_nan() {
    assert!(accepted("1"));
    assert!(refused("NaN"));
}

#[test]
fn s16d_decimal_rejects_infinity() {
    assert!(accepted("1"));
    assert!(refused("Infinity"));
    assert!(refused("-Infinity"));
}

#[test]
fn s16d_decimal_rejects_empty_text() {
    assert!(accepted("1"));
    assert!(refused(""));
}

#[test]
fn s16d_decimal_rejects_non_numeric_text() {
    assert!(accepted("12"));
    assert!(refused("12abc"));
}

#[test]
fn s16d_decimal_rejects_two_decimal_points() {
    assert!(accepted("1.2"));
    assert!(refused("1.2.3"));
}

#[test]
fn s16d_decimal_rejects_10000_digit_run() {
    let run = "9".repeat(10000);
    assert!(refused(&run));
}

#[test]
fn e24_selection_source_has_eleven_variants() {
    fn position(source: &SelectionSource) -> u8 {
        match source {
            SelectionSource::HumanDispatch => 0,
            SelectionSource::HumanTask => 1,
            SelectionSource::LeaderExplicit => 2,
            SelectionSource::Tuned => 3,
            SelectionSource::TaskMap => 4,
            SelectionSource::Legacy => 5,
            SelectionSource::RetainedF3 => 6,
            SelectionSource::ProductRetained => 7,
            SelectionSource::UntieredFallback => 8,
            SelectionSource::Reconstructed => 9,
            SelectionSource::SpawnRecorded => 10,
        }
    }
    assert_eq!(position(&SelectionSource::HumanDispatch), 0);
    assert_eq!(position(&SelectionSource::HumanTask), 1);
    assert_eq!(position(&SelectionSource::LeaderExplicit), 2);
    assert_eq!(position(&SelectionSource::Tuned), 3);
    assert_eq!(position(&SelectionSource::TaskMap), 4);
    assert_eq!(position(&SelectionSource::Legacy), 5);
    assert_eq!(position(&SelectionSource::RetainedF3), 6);
    assert_eq!(position(&SelectionSource::ProductRetained), 7);
    assert_eq!(position(&SelectionSource::UntieredFallback), 8);
    assert_eq!(position(&SelectionSource::Reconstructed), 9);
    assert_eq!(position(&SelectionSource::SpawnRecorded), 10);
}

#[test]
fn s16d_decimal_accepts_leading_zero_forms() {
    assert!(matches!(decimal("007"), Ok(_built)));
    assert!(matches!(decimal("00.5"), Ok(_built)));
    assert!(matches!(decimal("-0"), Ok(_built)));
}

#[test]
fn s16d_decimal_trailing_zeros_count_toward_nine() {
    assert!(accepted("1.000000000"));
    assert!(refused("1.0000000000"));
}

#[test]
fn s16d_decimal_rejects_exponent() {
    assert!(accepted("15"));
    assert!(refused("1e5"));
    assert!(refused("1E5"));
}

#[test]
fn s16d_decimal_rejects_leading_plus() {
    assert!(accepted("1"));
    assert!(refused("+1"));
}

#[test]
fn s16d_decimal_rejects_bare_point_forms() {
    assert!(accepted("0.5"));
    assert!(accepted("5"));
    assert!(refused(".5"));
    assert!(refused("5."));
}

#[test]
fn s16d_decimal_rejects_spaces() {
    assert!(accepted("1"));
    assert!(refused(" 1"));
    assert!(refused("1 "));
    assert!(refused("1 0"));
    assert!(refused("   "));
}

#[test]
fn s16d_decimal_accepts_eight_fraction_digits() {
    assert!(matches!(decimal("0.12345678"), Ok(_built)));
}

#[test]
fn s16d_decimal_accepts_23_significant_digits() {
    assert!(matches!(decimal("12345678901234.123456789"), Ok(_built)));
}

#[test]
fn s16d_decimal_rejects_non_ascii_digits() {
    assert!(accepted("12"));
    assert!(refused("\u{ff11}\u{ff12}"));
    assert!(refused("\u{0661}\u{0662}"));
}

#[test]
fn s16d_decimal_rejects_lone_sign_and_point() {
    assert!(accepted("-1"));
    assert!(refused("-"));
    assert!(refused("."));
    assert!(refused("-."));
    assert!(refused("--1"));
}

#[test]
fn s16d_decimal_leading_zeros_are_not_significant() {
    assert!(accepted("0.000000001"));
    assert!(accepted("0000000000000000000000000001"));
}
