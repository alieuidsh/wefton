//! ACCEPTANCE:
use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue as J};
use wefton_usage::status_tokens::{TokenCapability as C, token_capability};

fn object(entries: Vec<(&str, J)>) -> J {
    J::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.into(), v))
            .collect::<BTreeMap<_, _>>(),
    )
}
fn transport(driver: &str, output: J) -> J {
    object(vec![
        ("driver", J::String(driver.into())),
        ("output", output),
    ])
}
fn output(value: J) -> J {
    object(vec![("usage_field", value)])
}

#[test]
fn todo_usage_1_b_token_capability_reports() {
    for value in [
        object(vec![("driver", J::String("native-rpc".into()))]),
        transport("native-rpc", output(J::Bool(false))),
    ] {
        assert_eq!(token_capability(&value), C::Reports);
    }
}
#[test]
fn todo_usage_1_b_token_capability_when_runtime_reports() {
    for value in [
        J::String("usage".into()),
        J::Bool(true),
        J::Number(JsonNumber::Signed(1)),
        J::Array(vec![]),
        object(vec![]),
    ] {
        assert_eq!(
            token_capability(&transport("structured-cli", output(value))),
            C::WhenRuntimeReports
        );
    }
}
#[test]
fn todo_usage_1_b_token_capability_not_reported() {
    let mut values = vec![
        transport(
            "structured-cli",
            object(vec![("format", J::String("events".into()))]),
        ),
        transport("structured-cli", J::Null),
        object(vec![("driver", J::String("structured-cli".into()))]),
        transport("acp", J::Null),
        object(vec![]),
        transport("Native-rpc", J::Null),
        J::Null,
        J::Bool(true),
        J::Array(vec![]),
    ];
    for value in [
        J::Null,
        J::Bool(false),
        J::Number(JsonNumber::Signed(0)),
        J::Number(JsonNumber::Float(f64::NAN)),
        J::String(String::new()),
    ] {
        values.push(transport("structured-cli", output(value)));
    }
    for value in values {
        assert_eq!(token_capability(&value), C::NotReportedByTransport);
    }
}
