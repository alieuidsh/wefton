use std::{
    collections::BTreeMap,
    time::{Duration, UNIX_EPOCH},
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_host_state::agent_tokens::*;
use wefton_state_ports::credentials::AgentTokenClaims;

fn err(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_owned(),
        details: BTreeMap::new(),
    }
}
fn at(seconds: u64) -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}
fn key() -> Vec<u8> {
    (0..32).collect()
}

const GOLDEN: &str = "v1.eyJzdWIiOiJhZ2VudCIsInBpZCI6InByb2plY3QiLCJpYXQiOjE3MDAwMDAwMDAsImV4cCI6MTcwMDAwMzYwMH0.ElFbpaQHMXIvm-loUcvridQ8CTClboRZ8kZx-0jQO18";
fn claims() -> AgentTokenClaims {
    AgentTokenClaims {
        agent_id: "agent".into(),
        project_id: "project".into(),
    }
}
#[test]
fn golden_round_trip_expiry_and_tampering() {
    let token = issue_agent_token(&key(), "agent", "project", 3600, at(1_700_000_000))
        .expect("issue agent token");
    assert_eq!(token, GOLDEN);
    assert_eq!(
        verify_agent_token(&key(), &token, at(1_700_000_000)),
        Ok(claims())
    );
    assert_eq!(
        verify_agent_token(&key(), GOLDEN, at(1_700_003_599)),
        Ok(claims())
    );
    assert_eq!(
        verify_agent_token(&key(), &token, at(1_700_003_600)),
        Err(err(ErrorCode::Forbidden, "agent token rejected: expired"))
    );
    let changed = format!("{}A", &token[..token.len() - 1]);
    assert_eq!(
        verify_agent_token(&key(), &changed, at(1_700_000_000)),
        Err(err(
            ErrorCode::Forbidden,
            "agent token rejected: bad signature"
        ))
    );
}
#[test]
fn malformed_and_ttl_limits() {
    for token in ["", "v1", "v2.a.b", "v1.a.b.extra"] {
        assert_eq!(
            verify_agent_token(&key(), token, at(0)),
            Err(err(ErrorCode::Forbidden, "agent token rejected: malformed"))
        );
    }
    for ttl in [0, 86401] {
        assert_eq!(
            issue_agent_token(&key(), "agent", "project", ttl, at(0)),
            Err(err(
                ErrorCode::InvalidInput,
                "ttlSeconds must be an integer from 1 to 86400"
            ))
        );
    }
    assert_eq!(
        (default_ttl_seconds(), min_ttl_seconds(), max_ttl_seconds()),
        (3600, 1, 86400)
    );
}
#[cfg(unix)]
#[test]
fn real_key_create_load_and_missing_directory() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).expect("generate temporary directory suffix");
    let root = std::env::temp_dir().join(format!(
        "c5-token-{}-{}",
        std::process::id(),
        random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    ));
    let missing = root.join("missing");
    let mut warnings = Vec::new();
    let owner = host_agent_tokens(&missing);
    assert!(!root.exists());
    assert_eq!(
        load_or_create_secret(&missing, &mut |s| warnings.push(s.to_owned())),
        Err(err(
            ErrorCode::NotFound,
            &format!("data directory not found: {}", missing.display())
        ))
    );
    assert!(!root.exists());
    assert_eq!(
        format!("{owner:?}"),
        "HostAgentTokens { _data_dir: <redacted> }"
    );
    fs::create_dir(&root).expect("create temporary data directory");
    let first = load_or_create_secret(&root, &mut |s| warnings.push(s.to_owned()))
        .expect("load or create secret key");
    assert_eq!(first.len(), 32);
    let path = root.join("secret.key");
    assert_eq!(
        fs::metadata(&path)
            .expect("read secret key metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(fs::read(&path).expect("read secret key file"), first);
    assert_eq!(
        load_or_create_secret(&root, &mut |s| warnings.push(s.to_owned()))
            .expect("load or create secret key"),
        first
    );
    assert_eq!(fs::read(&path).expect("read secret key file"), first);
    assert_eq!(warnings, Vec::<String>::new());
    fs::remove_dir_all(root).expect("remove temporary data directory");
}

#[test]
fn javascript_number_and_signature_decoding() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    let token = |exp: &str| {
        let payload = format!(r#"{{"sub":"agent","pid":"project","exp":{exp}}}"#);
        let head = format!("v1.{}", URL_SAFE_NO_PAD.encode(payload));
        let mut mac = Hmac::<Sha256>::new_from_slice(&key()).expect("construct HMAC");
        mac.update(head.as_bytes());
        format!(
            "{head}.{}",
            URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
        )
    };
    let integral = token("1700003600.0");
    assert_eq!(
        verify_agent_token(&key(), &integral, at(1_700_000_000)),
        Ok(claims())
    );
    assert_eq!(
        verify_agent_token(&key(), &format!("{integral}="), at(1_700_000_000)),
        Ok(claims())
    );
    assert_eq!(
        verify_agent_token(&key(), &token("1700003600.5"), at(1_700_000_000)),
        Err(err(ErrorCode::Forbidden, "agent token rejected: malformed"))
    );
}
