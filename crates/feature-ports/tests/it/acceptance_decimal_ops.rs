use wefton_feature_ports::model_choice::*;

fn d(text: &str) -> Decimal {
    decimal(text).expect("valid decimal test input")
}

#[test]
fn e4_2_text_keeps_input_spelling() {
    let value = d("-0001.5000");
    assert_eq!(decimal_text(&value), "-0001.5000");
}

#[test]
fn e4_2_eq_ignores_trailing_zeros_and_negative_zero() {
    assert_eq!(d("1.0"), d("1"));
    assert_eq!(d("-0"), d("0"));
}

#[test]
fn e4_2_ord_is_numeric_not_text() {
    assert!(d("9.5") < d("10"));
    assert!(d("-0.1") < d("0"));
    assert!(d("-2") < d("-1"));
    assert_eq!(d("1.00").cmp(&d("1")), std::cmp::Ordering::Equal);
}

#[test]
fn e4_2_to_f64_nearest() {
    assert_eq!(decimal_to_f64(&d("0.5")), 0.5);
    assert_eq!(decimal_to_f64(&d("-0")), 0.0);
    assert_eq!(decimal_to_f64(&d("0.1")), 0.1f64);
}

#[test]
fn e4_2_decimal_precision_boundaries() {
    assert_eq!(
        decimal_text(&d("999999999999999999999999")),
        "999999999999999999999999"
    );
    assert!(decimal("9999999999999999999999999").is_err());
}

#[test]
fn e4_2_ord_zero_is_below_a_positive_fraction() {
    assert!(d("0") < d("0.5"));
    assert!(d("-0.5") < d("0"));
    assert!(d("0.5") > d("0"));
}
