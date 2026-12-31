//! ACCEPTANCE:

use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;
use wefton_sign_in::signin_login::project_login_rpc;

#[test]
fn rpc_projection_requires_affirmative_authentication() {
    let spec = JsonValue::Object(BTreeMap::from([
        ("framing".into(), JsonValue::String("ndjson".into())),
        ("method".into(), JsonValue::String("status".into())),
        (
            "path".into(),
            JsonValue::Array(vec![JsonValue::String("authenticated".into())]),
        ),
        ("equals".into(), JsonValue::Bool(true)),
        (
            "absent".into(),
            JsonValue::Array(vec![JsonValue::Bool(false)]),
        ),
    ]));
    let confirmed = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"authenticated\":true}}\n",
    )
    .expect("confirmed result");
    assert_eq!(confirmed.exit_code, 0);
    assert!(confirmed.stdout.contains("\"authenticated\":true"));
    let unknown = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"authenticated\":\"maybe\"}}\n",
    )
    .expect("unknown result");
    assert_eq!(unknown.exit_code, 2);
    assert!(unknown.stdout.contains("\"authenticated\":null"));
}
