//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_models::runtime_api_route::{resolve_api_manifest, validate_api_route};

#[test]
fn validate_route_refuses() {
    let error = validate_api_route(&JsonValue::Null).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("api_route_not_in_first_release".into()))
    );
}

#[test]
fn resolve_route_refuses() {
    let error = resolve_api_manifest(&JsonValue::Null, None).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("api_route_not_in_first_release".into()))
    );
}
