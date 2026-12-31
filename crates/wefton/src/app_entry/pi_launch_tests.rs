use super::*;

fn grant() -> GatewayGrant {
    GatewayGrant {
        base_url: "http://127.0.0.1:4100/v1".into(),
        token: "turn-token-made-up".into(),
        model: "small-model".into(),
    }
}

#[test]
fn the_turn_token_is_only_in_the_private_configuration() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    write_config(
        crate::app_entry::host_probe::test_consent().unwrap(),
        tmp.path(),
        &grant(),
    )
    .unwrap();
    let file = tmp.path().join("models.json");
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(value["providers"]["wefton"]["api"], "openai-completions");
    assert_eq!(value["providers"]["wefton"]["apiKey"], "turn-token-made-up");
    assert_eq!(
        value["providers"]["wefton"]["models"][0]["id"],
        "small-model"
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    assert_eq!(
        value["providers"]["wefton"]["compat"]["supportsStore"],
        false
    );

    let said = format!("{:?}", grant());
    assert!(!said.contains("turn-token-made-up"), "{said}");
}
