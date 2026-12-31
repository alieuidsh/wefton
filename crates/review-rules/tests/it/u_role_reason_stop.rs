use wefton_review_rules::review_directives::{ReviewDirective, Verdict, review_directives_of};
#[test]
fn verdict_reason_stops_at_dispatch_words() {
    for line in [
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any",
        "RETURN t1: reason",
        "SEATS_NEEDED t1: worker x1",
    ] {
        let result = review_directives_of(&format!("VERDICT PASS: good\nEvidence checked\n{line}"));
        assert_eq!(
            result,
            vec![ReviewDirective::Verdict {
                index: "r0".into(),
                verdict: Verdict::Pass,
                task_id: None,
                summary: "good\nEvidence checked".into()
            }]
        );
    }
}
