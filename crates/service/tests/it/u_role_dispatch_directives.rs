use wefton_policy_rules::rbac::AgentRole;
use wefton_service::dispatch_directives::{
    DispatchDirective as D, dispatch_decision_of, dispatch_directives_of, dispatch_lines_permitted,
};

const LINE: &str = "DISPATCH t1: seat a; tier T1; review sampled; reviewer any";
#[test]
fn dispatch_lines_parse_all_three_shapes() {
    assert_eq!(
        dispatch_directives_of(LINE),
        vec![D::Dispatch {
            task_id: "t1".into(),
            seat: "a".into(),
            tier: "T1".into(),
            review: "sampled".into(),
            reviewer: "any".into(),
            skills: Vec::new(),
            context: None
        }]
    );
    assert_eq!(
        dispatch_directives_of("RETURN t1: fix brief"),
        vec![D::Return {
            task_id: "t1".into(),
            reasons: "fix brief".into()
        }]
    );
    assert_eq!(
        dispatch_directives_of("SEATS_NEEDED t1: engineer x2, reviewer x1"),
        vec![D::SeatsNeeded {
            task_id: "t1".into(),
            seats: vec![("engineer".into(), 2), ("reviewer".into(), 1)],
            tier: None,
        }]
    );
    assert_eq!(
        dispatch_directives_of("SEATS_NEEDED t1: worker x2, reviewer x1; tier T2"),
        vec![D::SeatsNeeded {
            task_id: "t1".into(),
            seats: vec![("worker".into(), 2), ("reviewer".into(), 1)],
            tier: Some("T2".into()),
        }]
    );
    assert_eq!(
        dispatch_directives_of("SEATS_NEEDED: worker x1; tier T3"),
        vec![D::SeatsNeeded {
            task_id: "".into(),
            seats: vec![("worker".into(), 1)],
            tier: Some("T3".into()),
        }]
    );
}
#[test]
fn dispatch_lines_parse_context_after_optional_skills() {
    use wefton_contracts::dispatch_directives::DispatchContext;
    for (suffix, want) in [
        ("; context continue", Some(DispatchContext::Continue)),
        (
            "; skills s1; context compact",
            Some(DispatchContext::Compact),
        ),
        ("; context new", Some(DispatchContext::New)),
        ("; context faster", None),
    ] {
        assert!(matches!(
            dispatch_decision_of(&format!("{LINE}{suffix}")),
            Ok(D::Dispatch { context, .. }) if context == want
        ));
    }
    assert!(dispatch_decision_of(&format!("{LINE}; context new; context compact")).is_err());
}

#[test]
fn dispatch_lines_inert_in_fences_and_quotes() {
    let lines = format!("{LINE}\nRETURN t1: reason\nSEATS_NEEDED t1: worker x1");
    assert!(dispatch_directives_of(&format!("```\n{lines}\n```")).is_empty());
    assert!(
        dispatch_directives_of(
            &lines
                .lines()
                .map(|s| format!("> {s}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
        .is_empty()
    );
}
#[test]
fn dispatch_lines_malformed_reasons() {
    for (line, reason) in [
        (
            "DISPATCH t1: seat a; tier T4; review sampled; reviewer any",
            "dispatch_tier_invalid",
        ),
        (
            "DISPATCH t1: seat a; tier T1; review maybe; reviewer any",
            "dispatch_review_invalid",
        ),
        (
            "SEATS_NEEDED t1: dispatcher x1",
            "seats_needed_role_invalid",
        ),
        (
            "SEATS_NEEDED t1: worker x1, worker x1",
            "seats_needed_role_invalid",
        ),
        ("SEATS_NEEDED t1: worker x0", "seats_needed_count_invalid"),
        ("SEATS_NEEDED t1: worker x33", "seats_needed_count_invalid"),
        (
            "SEATS_NEEDED t1: worker x1; tier T4",
            "dispatch_tier_invalid",
        ),
        (
            "SEATS_NEEDED t1: worker x1;tier T2",
            "dispatch_shape_invalid",
        ),
        (
            "SEATS_NEEDED t1: worker x1; model foo",
            "dispatch_shape_invalid",
        ),
        (
            "SEATS_NEEDED t1: worker x1; tier T2; extra bar",
            "dispatch_shape_invalid",
        ),
        ("RETURN t1: ", "return_reason_missing"),
        (
            "DISPATCH t1: tier T1; review sampled; reviewer any",
            "dispatch_shape_invalid",
        ),
        (
            "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; extra x",
            "dispatch_shape_invalid",
        ),
        (
            "DISPATCH t1: seat a; tier T1; review sampled; reviewer two words",
            "dispatch_shape_invalid",
        ),
    ] {
        assert_eq!(
            dispatch_directives_of(&format!("text\n{line}")),
            vec![D::Malformed {
                line_index: 1,
                reason: reason.into()
            }]
        );
    }
    assert!(dispatch_directives_of("dispatch t1: seat a").is_empty());
    assert_eq!(
        dispatch_directives_of(&format!("- **DISPATCH**{}", &LINE[8..])),
        dispatch_directives_of(LINE)
    );
}
#[test]
fn dispatch_decision_requires_exactly_one() {
    assert_eq!(
        dispatch_decision_of("nothing"),
        Err("dispatch_line_missing".into())
    );
    assert_eq!(
        dispatch_decision_of(&format!("{LINE}\nRETURN t1: reason")),
        Err("dispatch_line_ambiguous".into())
    );
    assert_eq!(
        dispatch_decision_of(LINE),
        Ok(dispatch_directives_of(LINE).remove(0))
    );
}
#[test]
fn dispatch_skills_parse_with_and_without() {
    let line = "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills s1,s2";
    assert_eq!(
        dispatch_directives_of(line),
        vec![D::Dispatch {
            task_id: "t1".into(),
            seat: "a".into(),
            tier: "T1".into(),
            review: "sampled".into(),
            reviewer: "any".into(),
            skills: vec!["s1".into(), "s2".into()],
            context: None
        }]
    );
    let spaced = "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills s1, s2 ,s3";
    assert!(matches!(
        dispatch_directives_of(spaced).remove(0),
        D::Dispatch { skills, .. } if skills == vec!["s1".to_string(), "s2".to_string(), "s3".to_string()]
    ));
}

#[test]
fn dispatch_skills_nine_ids_refused() {
    let line =
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills a,b,c,d,e,f,g,h,i";
    assert_eq!(
        dispatch_directives_of(line),
        vec![D::Malformed {
            line_index: 0,
            reason: "dispatch_skills_invalid".into()
        }]
    );
    let eight =
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills a,b,c,d,e,f,g,h";
    assert!(matches!(
        dispatch_directives_of(eight).remove(0),
        D::Dispatch { skills, .. } if skills.len() == 8
    ));
}

#[test]
fn dispatch_skills_bad_shape() {
    for line in [
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills ",
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills a,,b",
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills a,",
        "DISPATCH t1: seat a; tier T1; review sampled; reviewer any; skills a b",
    ] {
        assert_eq!(
            dispatch_directives_of(&format!("text\n{line}")),
            vec![D::Malformed {
                line_index: 1,
                reason: "dispatch_skills_invalid".into()
            }],
            "{line}"
        );
    }
}

#[test]
fn only_dispatcher_may_emit_dispatch_lines() {
    assert!(dispatch_lines_permitted(&AgentRole::Dispatcher));
    for role in [
        AgentRole::Leader,
        AgentRole::Worker,
        AgentRole::Reviewer,
        AgentRole::Researcher,
    ] {
        assert!(!dispatch_lines_permitted(&role));
    }
}
