use super::reviewer_write_notice;
#[test]
fn implicit_review_write_noticed_once() {
    for (review, write, expected) in [(true, false, 1), (true, true, 0), (false, false, 0)] {
        let mut out = Vec::new();
        reviewer_write_notice(review, write, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), expected);
        if expected == 1 {
            assert!(text.contains("write access") && text.contains("審查員"));
        }
    }
}
