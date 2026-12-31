#![allow(clippy::result_large_err)]
use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::runtime_secret_env::SecretEnvSpec;
use wefton_foundation::core_error::ErrorCode;

const VALID_REF: &str = "WEFTON_SAVED_API_0123456789ABCDEF0123456789ABCDEF";

#[test]
fn rt3_parse_ok() {
    let spec = SecretEnvSpec::parse(
        &[("OPENROUTER_API_KEY", VALID_REF)],
        &ChildEnvironment::new(),
    )
    .unwrap_or_else(|error| panic!("parse ok: {error:?}"));
    assert_eq!(spec.len(), 1);
    assert!(!spec.is_empty());
    assert_eq!(spec.entries().len(), 1);
    assert_eq!(spec.entries()[0].env_name(), "OPENROUTER_API_KEY");
    assert_eq!(spec.entries()[0].reference(), VALID_REF);
    assert_eq!(
        format!("{:?}", spec.entries()[0]),
        "SecretEnvRef { env_name: \"OPENROUTER_API_KEY\", reference: <redacted> }",
    );
}

#[rustfmt::skip]
#[test]
fn rt3_parse_refuses() {
    let existing: ChildEnvironment = [("CODEX_HOME".to_string(), "/auth".to_string())].into_iter().collect();
    let overlong = "A".repeat(65);
    let cases: Vec<(Vec<(String, String)>, &str)> = vec![
        (vec![("openrouter_api_key".to_string(), VALID_REF.to_string())], "lowercase name"),
        (vec![("PATH".to_string(), VALID_REF.to_string())], "PATH"),
        (vec![("HOME".to_string(), VALID_REF.to_string())], "HOME"),
        (vec![("LD_PRELOAD".to_string(), VALID_REF.to_string())], "LD_PRELOAD"),
        (vec![("LD_LIBRARY_PATH".to_string(), VALID_REF.to_string())], "LD_ prefix"),
        (vec![("BWRAP_FOO".to_string(), VALID_REF.to_string())], "BWRAP_ prefix"),
        (vec![("BWRAP".to_string(), VALID_REF.to_string())], "bare BWRAP"),
        (vec![("BWRAPFOO".to_string(), VALID_REF.to_string())], "BWRAP without underscore"),
        (vec![("A".to_string(), VALID_REF.to_string()), ("A".to_string(), VALID_REF.to_string())], "duplicate name"),
        (vec![("CODEX_HOME".to_string(), VALID_REF.to_string())], "existing runtime name"),
        (vec![("OPENROUTER_API_KEY".to_string(), "not-a-ref".to_string())], "bad ref text"),
        (vec![("OPENROUTER_API_KEY".to_string(), "WEFTON_SAVED_API_short".to_string())], "short ref"),
        (vec![("OPENROUTER_API_KEY".to_string(), "WEFTON_SAVED_API_0123456789abcdef0123456789abcdef".to_string())], "lowercase hex"),
        (vec![("OPENROUTER_API_KEY".to_string(), String::new())], "empty ref"),
        (vec![(overlong.clone(), VALID_REF.to_string())], "65-char name"),
        (vec![(String::new(), VALID_REF.to_string())], "empty name"),
        (vec![("9LIVES".to_string(), VALID_REF.to_string())], "leading digit"),
    ];
    assert!(!cases.is_empty());
    for (pairs, what) in &cases {
        let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(name, reference)| (name.as_str(), reference.as_str())).collect();
        let error = SecretEnvSpec::parse(&borrowed, &existing).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "case {what}");
        let debug = format!("{error:?}");
        for (_, reference) in pairs {
            if !reference.is_empty() {
                assert!(!debug.contains(reference.as_str()), "case {what}: ref input leaked");
            }
        }
    }
    let empty = SecretEnvSpec::parse(&[], &existing).unwrap_or_else(|error| panic!("empty: {error:?}"));
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
}
