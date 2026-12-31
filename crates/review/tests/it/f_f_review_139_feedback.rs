//! ACCEPTANCE:
//! ACCEPTANCE:

use wefton_review::review::feedback::rule_dedup_key;

#[test]
fn rule_dedup_key_wires_feedback_rules_in_first_release() {
    let scoped = ["scope".to_owned()];
    let key = rule_dedup_key("project", &scoped, "cause", "finding").unwrap();
    assert!(!key.is_empty());
    assert_eq!(
        key,
        rule_dedup_key("project", &scoped, "cause", "finding").unwrap()
    );
    let reverse = vec!["scope".to_owned()];
    assert_eq!(
        key,
        rule_dedup_key("project", &reverse, "cause", "finding").unwrap()
    );
    assert_ne!(
        rule_dedup_key("project", &scoped, "cause", "finding").unwrap(),
        rule_dedup_key("project", &[], "class", "finding").unwrap()
    );
}
