//! Selected-account login resolution for runtime failover.
//!
//! The implementation lives in [`wefton_execution_ports::account_login`] (ports
//! layer) so orchestration crates can reach it without depending on this
//! adapter crate. This module re-exports it unchanged, so every existing
//! `wefton_transports::account_login::…` path keeps working.

pub use wefton_execution_ports::account_login::*;

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    fn reason_of(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            _ => panic!("refusal names its reason"),
        }
    }

    #[test]
    fn legacy_path_resolves_to_no_overlay() {
        assert_eq!(
            resolve_account_login_env("openai.codex", &None).unwrap(),
            None
        );
    }

    #[test]
    fn malformed_references_are_refused() {
        for login_ref in [
            String::new(),
            "relative/login".to_string(),
            "with\0nul".to_string(),
            "with\nnewline".to_string(),
        ] {
            let error = resolve_account_login_env("openai.codex", &Some(login_ref)).unwrap_err();
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(reason_of(&error), ACCOUNT_LOGIN_UNKNOWN_REASON);
        }
    }

    #[test]
    fn missing_or_non_directory_paths_are_refused() {
        let missing = std::env::temp_dir().join("wefton-failover-login-definitely-missing");
        let _ = std::fs::remove_dir_all(&missing);
        let error =
            resolve_account_login_env("openai.codex", &Some(missing.to_string_lossy().into()))
                .unwrap_err();
        assert_eq!(reason_of(&error), ACCOUNT_LOGIN_UNKNOWN_REASON);

        let file = std::env::temp_dir().join("wefton-failover-login-is-a-file");
        std::fs::write(&file, b"fixture").unwrap();
        let error = resolve_account_login_env("openai.codex", &Some(file.to_string_lossy().into()))
            .unwrap_err();
        assert_eq!(reason_of(&error), ACCOUNT_LOGIN_UNKNOWN_REASON);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn refusal_message_is_bilingual() {
        let error = resolve_account_login_env("openai.codex", &Some(String::new())).unwrap_err();
        assert!(
            error.message.contains("Unknown runtime account login"),
            "EN text: {}",
            error.message
        );
        assert!(
            error.message.contains("未知的執行環境帳號登入"),
            "zh-TW text: {}",
            error.message
        );
    }

    #[test]
    fn known_login_points_runtime_login_env_at_it() {
        let home = std::env::temp_dir().join("wefton-failover-login-present");
        std::fs::create_dir_all(&home).unwrap();
        let overlay =
            resolve_account_login_env("openai.codex", &Some(home.to_string_lossy().into_owned()))
                .unwrap()
                .expect("known login resolves");
        assert_eq!(
            overlay.get("HOME"),
            Some(&home.to_string_lossy().into_owned())
        );
        assert_eq!(
            overlay.get("CODEX_HOME"),
            Some(&home.join(".codex").to_string_lossy().into_owned())
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn agy_login_points_gemini_home_at_verified_login_dir() {
        let home = std::env::temp_dir().join("wefton-failover-login-agy");
        std::fs::create_dir_all(&home).unwrap();
        let overlay =
            resolve_account_login_env("google.agy", &Some(home.to_string_lossy().into_owned()))
                .unwrap()
                .expect("known login resolves");
        assert_eq!(
            overlay.get("HOME"),
            Some(&home.to_string_lossy().into_owned())
        );
        assert_eq!(
            overlay.get("GEMINI_HOME"),
            Some(
                &home
                    .join(".gemini/antigravity-cli")
                    .to_string_lossy()
                    .into_owned()
            )
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
