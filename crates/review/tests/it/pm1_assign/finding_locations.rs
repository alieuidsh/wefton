use super::*;

// Record through the same coordinator as `wefton review record`, with the
// request snapshot that a later review carries.
#[test]
fn later_review_counts_readable_locations_and_repeat_ids() {
    let too_long = format!("{}:80", "a".repeat(128 * 1024));
    for (location, extra, follow_up) in [
        ("src/a.rs :80", "", false),
        ("/work/./src/a.rs:80", "", false),
        ("src/other.rs:1", " | REPEAT: R1-1.", false),
        ("src/a.rs:not-a-line", "", false),
        ("src/a.rs:99999999999999999999", "", false),
        (too_long.as_str(), "", false),
        ("src/a.rs:230", "", true),
    ] {
        let fx = fixture(Some("off"), &[("rev-x", "openai")]);
        let assigned = assign(&fx, LEAD, "rev-x", false).expect("assign");
        let reviewer = assigned_to(&assigned);
        let JsonValue::String(request) = field(&task(&fx), "reviewRequestMessageId") else {
            panic!("missing review request");
        };
        fx.ports
            .store
            .update("messages", &request, None, &mut |row| {
                let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                    panic!("missing request body");
                };
                body.insert(
                    "converge".into(),
                    obj(vec![
                        ("round", JsonValue::Number(JsonNumber::Unsigned(2))),
                        ("rule", s("serious")),
                        ("earlier", JsonValue::Array(vec![s("R1-1")])),
                        (
                            "changed",
                            obj(vec![(
                                "src/a.rs",
                                JsonValue::Array(vec![JsonValue::Array(vec![
                                    JsonValue::Number(JsonNumber::Unsigned(80)),
                                    JsonValue::Number(JsonNumber::Unsigned(80)),
                                ])]),
                            )]),
                        ),
                        ("taskChanged", obj(vec![])),
                    ]),
                );
                Ok(Some(row.clone()))
            })
            .expect("set later review request");
        let finding = format!(
            "Finding: {location} | must | IMPACT: wrong-result | REPRO: run | RESULT: failed{extra}"
        );
        verdict(&fx, &reviewer, "FAIL", &finding).expect("record finding");
        assert_eq!(field(&task(&fx), "state"), s("IN_PROGRESS"), "{finding}");
        let notice = fx
            .ports
            .store
            .get("messages", &format!("review-followups:{request}"))
            .unwrap();
        assert_eq!(notice.is_some(), follow_up, "{finding}");
    }
}
