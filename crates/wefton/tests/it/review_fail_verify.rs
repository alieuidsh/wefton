use crate::p13_reviewoid_acceptance::{Fixture, success};

#[test]
fn fail_verification_displays_verdict_and_reviewed_tip() {
    let fixture = Fixture::new("REPORTED");
    let tip = fixture.tip();
    success(&fixture.assign().output().unwrap());
    success(
        &fixture
            .record("FAIL", &fixture.review_id())
            .output()
            .unwrap(),
    );
    let output = fixture.verify().output().unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(actual["verdict"], "FAIL", "{actual}");
    assert_eq!(actual["reviewed"], tip);
    assert_eq!(actual["state"], "fail");
    assert_eq!(output.status.code(), Some(1));

    let new_tip = fixture.advance(Some("fixed"));
    let stale = fixture.verify().output().unwrap();
    assert_eq!(stale.status.code(), Some(3));
    let actual: serde_json::Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(actual["state"], "stale");
    assert_eq!(actual["verdict"], "FAIL");
    assert_eq!(actual["reviewed"], tip);
    assert_eq!(actual["tip"], new_tip);
}
