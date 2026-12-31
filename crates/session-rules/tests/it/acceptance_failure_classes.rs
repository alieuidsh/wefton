use wefton_contracts::vendor_fault::{VendorFault, VendorWords};
use wefton_session_rules::runtime_failure::{FailureClass, classify_fault};
use wefton_session_rules::turn_retry::is_deterministic_launch_error;

#[test]
fn failure_text_without_a_vendor_class_is_unknown() {
    for text in [
        "HTTP 429 Too Many Requests",
        "Rate limit exceeded, try again later",
        "testclient.RateLimitError: quota exceeded",
        "error: PROMOTION_MODEL_LIMIT_REACHED for this model",
        "the model is overloaded",
        "HTTP 503 Service Unavailable",
        "status 529",
        "500 Internal Server Error",
        "502 Bad Gateway",
        "testclient.AuthenticationError: invalid api key",
        "HTTP 401 Unauthorized",
        "model not found: no-such-model",
        "HTTP 404 Not Found",
        "testclient.BadRequestError: LLM Provider NOT provided. You passed model=test-provider/test-model",
        "the command tool(s) required approval that headless mode cannot prompt for, so they were auto-denied. Settings allow-rules do not apply.",
        "jetski: no output produced - a tool required the \"command\" permission that headless mode cannot prompt for, so it was auto-denied. ...",
        "bash: /work/x: Permission denied",
        "",
        "the reply was fine",
        "job 14290 finished",
        "code=4011",
        "Error: container name \"wefton-x\" is already in use by container abc",
        "container name \u{201c}wefton-x\u{201d} is already in use",
        "headless mode cannot prompt for tools; HTTP 401",
        "400 bad request; also HTTP 429",
        "HTTP 401 Unauthorized then 503",
        "HTTP 400: The selected model requires a newer version of Codex. Please upgrade to the latest app or CLI and try again.",
        "error: usage limit reached",
        "Usage Limit Reached",
        "requires a newer version of Codex. Please upgrade to the latest app or CLI and try again. usage limit reached",
        "HTTP 429. Retry-After: 7",
        "The model requires a newer version of Codex. Please upgrade to the latest app or CLI and try again.",
        "BOOM 429 Too Many Requests",
        "exit_code",
        "   ",
        "0",
        "429 429",
        "错誤 429 Too Many Requests",
        "thinking level not offered",
        "model not available for the auth method",
        "The selected model is not available for the auth method in use",
        "ACP authentication error",
        "Unknown model: fixture",
    ] {
        let fault = VendorFault {
            class: None,
            words: VendorWords::from_vendor_channel(text, &[]),
        };
        assert_eq!(
            classify_fault(&fault).class,
            FailureClass::Unknown,
            "{text}"
        );
    }
}

#[test]
fn s03_enoent_is_deterministic() {
    assert!(is_deterministic_launch_error("ENOENT"));
}

#[test]
fn s03_enametoolong_is_deterministic() {
    assert!(is_deterministic_launch_error("ENAMETOOLONG"));
}

#[test]
fn s03_transient_code_is_not_deterministic() {
    assert!(!is_deterministic_launch_error("ETIMEDOUT"));
}

#[test]
fn edge_deterministic_empty_blank_zero_false() {
    assert!(!is_deterministic_launch_error(""));
    assert!(!is_deterministic_launch_error(" "));
    assert!(!is_deterministic_launch_error("0"));
}

#[test]
fn edge_deterministic_non_ascii_false() {
    assert!(!is_deterministic_launch_error(
        "\u{ff25}\u{ff2e}\u{ff2f}\u{ff25}\u{ff2e}\u{ff34}"
    ));
}

#[test]
fn edge_deterministic_repeated_false() {
    assert!(!is_deterministic_launch_error("ENOENTENOENT"));
}
