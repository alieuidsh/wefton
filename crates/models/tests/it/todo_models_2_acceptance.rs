//! ACCEPTANCE:
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as J};
use wefton_models::runtime_api_route::{api_route_fix, api_route_not_configured, uses_api_route};

fn object(entries: Vec<(&str, J)>) -> J {
    J::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn manifest(id: &str, flag: Option<J>) -> J {
    let mut metadata = vec![("id", J::String(id.into()))];
    if let Some(flag) = flag {
        metadata.push(("api_route", flag));
    }
    object(vec![("metadata", object(metadata))])
}

#[test]
fn todo_models_2_fix_text() {
    let fix = api_route_fix();
    assert!(fix.contains(
        "wefton api-route set --provider <provider-id> --model <model-id> --actor human:<name>"
    ));
    assert!(fix.contains("human") && fix.contains("configure") && fix.contains("once"));
    assert!(fix.contains("人員") && fix.contains("設定") && fix.contains("一次"));
}

#[test]
fn todo_models_2_not_configured() {
    let error = api_route_not_configured();
    let fix = api_route_fix();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&J::String("api_route_not_configured".into()))
    );
    assert_eq!(error.details.get("fix"), Some(&J::String(fix.clone())));
    assert!(error.message.contains(&fix));
    assert!(error.message.contains("not configured"));
    assert!(error.message.contains("尚未設定"));
}

#[test]
fn todo_models_2_uses_route() {
    let cases = vec![
        (manifest("api.pi", None), true),
        (manifest("api.pi", Some(J::Bool(false))), true),
        (manifest("pi.pi", Some(J::Bool(true))), true),
        (manifest("pi.pi", None), false),
        (manifest("pi.pi", Some(J::Bool(false))), false),
        (manifest("pi.pi", Some(J::String("true".into()))), false),
        (
            manifest("pi.pi", Some(J::Number(JsonNumber::Signed(1)))),
            false,
        ),
        (object(vec![]), false),
        (
            object(vec![
                ("id", J::String("api.pi".into())),
                ("metadata", object(vec![("id", J::String("pi.pi".into()))])),
            ]),
            false,
        ),
        (
            object(vec![
                ("api_route", J::Bool(true)),
                ("metadata", object(vec![("id", J::String("pi.pi".into()))])),
            ]),
            false,
        ),
        (manifest("api", None), false),
    ];
    for (manifest, expected) in cases {
        let before = manifest.clone();
        assert_eq!(uses_api_route(&manifest), expected);
        assert_eq!(manifest, before);
    }
}
