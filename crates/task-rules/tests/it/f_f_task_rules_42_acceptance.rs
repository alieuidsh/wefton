//! ACCEPTANCE:
use wefton_foundation::core_error::ErrorCode;
use wefton_task_rules::task_authority::validate_blocked_authority;

#[test]
fn f42_blocked_authority_deferred() {
    for (actor, assignee, creator) in [
        ("human:operator", None, None),
        ("agent:worker", Some("worker"), None),
        ("human:creator", None, Some("human:creator")),
    ] {
        assert!(validate_blocked_authority(actor, assignee, creator).is_ok());
    }
    assert_eq!(
        validate_blocked_authority("model:atlas", None, None)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        validate_blocked_authority("", None, None).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        validate_blocked_authority("agent:other", Some("worker"), None)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
}
