use wefton_foundation::core_error::ErrorCode;
use wefton_sessions::session_command::parse_session_command;

fn s(text: &str) -> String {
    text.to_string()
}

#[test]
fn edge_parse_invalid_poll_ms() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("agent-1"),
        s("--poll-ms"),
        s("zz"),
    ];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("invalid --poll-ms"));
    assert!(
        !err.message.contains("zz"),
        "flag value echoed in error message"
    );
    assert!(
        !format!("{err:?}").contains("zz"),
        "flag value echoed in error debug"
    );
}

#[test]
fn poll_ms_decimal_control() {
    let args = vec![s("run"), s("--agent"), s("a"), s("--poll-ms"), s("5")];
    let parsed = parse_session_command(&args).unwrap();
    assert!(
        matches!(parsed, wefton_sessions::session_command::ParsedSessionCommand::Run(opts) if opts.poll_ms == Some(5))
    );
}

#[test]
fn poll_ms_plus_rejected() {
    let args = vec![s("run"), s("--agent"), s("a"), s("--poll-ms"), s("+5")];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "invalid --poll-ms: must be a positive integer",
        "numeric error message"
    );
}

#[test]
fn poll_ms_unicode_rejected() {
    let args = vec![s("run"), s("--agent"), s("a"), s("--poll-ms"), s("５")];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message == "invalid --poll-ms: must be a positive integer",
        "numeric error message"
    );
}

#[test]
fn flag_secret_shaped_value_redacted() {
    let args = vec![
        s("run"),
        s("--agent"),
        s("a"),
        s("--poll-ms"),
        s("__SYNTHETICSECRET__"),
    ];
    let err = parse_session_command(&args).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        err.message.contains("invalid --poll-ms"),
        "refusal names the flag"
    );
    assert!(
        !err.message.contains("__SYNTHETICSECRET__"),
        "flag value echoed in error message"
    );
    assert!(
        !format!("{err:?}").contains("__SYNTHETICSECRET__"),
        "flag value echoed in error debug"
    );
}
