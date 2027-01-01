use super::*;

/// The full answer table: every row states its rule.
#[test]
fn test_answer_loop_table_states_its_rule_on_every_row() {
    use crate::budget::AdmitFail;
    use crate::routes::{answer_loop, CandidateOutcome};
    let now = Instant::now();
    let limit = |provider: &str, fail: AdmitFail| CandidateOutcome::LimitReached {
        provider: provider.to_string(),
        model: "m".to_string(),
        fail,
    };
    let failed = |provider: &str, status: u16, text: &str| CandidateOutcome::Failed {
        provider: provider.to_string(),
        model: "m".to_string(),
        status,
        text: text.to_string(),
        text_zh: text.to_string(),
    };
    let cooling = |provider: &str, secs: u64| CandidateOutcome::Cooling {
        provider: provider.to_string(),
        model: "m".to_string(),
        until: now + Duration::from_secs(secs),
        busy: false,
        after: String::new(),
        after_zh: String::new(),
    };
    let busy = |provider: &str, secs: u64| CandidateOutcome::Busy {
        provider: provider.to_string(),
        model: "m".to_string(),
        status: 429,
        text: "slow down".to_string(),
        text_zh: "slow down".to_string(),
        until: now + Duration::from_secs(secs),
    };
    let held = |provider: &str, secs: u64| CandidateOutcome::Cooling {
        provider: provider.to_string(),
        model: "m".to_string(),
        until: now + Duration::from_secs(secs),
        busy: true,
        after: String::new(),
        after_zh: String::new(),
    };
    let unusable = |provider: &str, reason: &str| CandidateOutcome::NotUsable {
        provider: provider.to_string(),
        model: "m".to_string(),
        reason: reason.to_string(),
    };
    let spent = |provider: &str, status: u16, text: &str| CandidateOutcome::Spent {
        provider: provider.to_string(),
        model: "m".to_string(),
        status,
        text: text.to_string(),
        text_zh: text.to_string(),
    };
    let turn = AdmitFail::Turn { limit: 100 };
    let provider_day = AdmitFail::ProviderDay {
        provider: "p0".to_string(),
        limit: 2000,
    };
    struct Row {
        rule: &'static str,
        outcomes: Vec<CandidateOutcome>,
        refused: bool,
        retry: Option<u64>,
        busy: Option<&'static str>,
        names: &'static [&'static str],
    }
    let rows = [
        Row {
            rule: "empty: no candidate was ever touched",
            outcomes: vec![],
            refused: false,
            retry: None,
            busy: None,
            names: &["No upstream", "was tried"],
        },
        Row {
            rule: "all-limit: one limit is the 403",
            outcomes: vec![limit("p0", turn.clone())],
            refused: true,
            retry: None,
            busy: None,
            names: &["turn's token limit (100)", "turn-tokens"],
        },
        Row {
            rule: "all-limit: every entry out by a provider day",
            outcomes: vec![
                limit("p0", provider_day.clone()),
                limit(
                    "p1",
                    AdmitFail::ProviderDay {
                        provider: "p1".to_string(),
                        limit: 3000,
                    },
                ),
            ],
            refused: true,
            retry: None,
            busy: None,
            names: &["provider p0", "(2000)", "route-limits --route p0", "上限"],
        },
        Row {
            rule: "mixed: a limit beside a failure is a 502",
            outcomes: vec![limit("p0", provider_day.clone()), failed("p1", 500, "boom")],
            refused: false,
            retry: None,
            busy: None,
            names: &[
                "All upstream",
                "p0/m out by limit",
                "p1/m failed with status 500",
                "boom",
            ],
        },
        Row {
            rule: "mixed: an empty failure text is still a failure",
            outcomes: vec![limit("p0", provider_day.clone()), failed("p1", 500, "")],
            refused: false,
            retry: None,
            busy: None,
            names: &["p1/m failed with status 500 and no error text"],
        },
        Row {
            rule: "mixed: a limit beside a cooling entry is a 502 with Retry-After",
            outcomes: vec![limit("p0", provider_day.clone()), cooling("p1", 30)],
            refused: false,
            retry: Some(30),
            busy: None,
            names: &["p0/m out by limit", "p1/m cooling, retry in 30s"],
        },
        Row {
            rule: "cooling: Retry-After is the earliest",
            outcomes: vec![cooling("p0", 30), cooling("p1", 10)],
            refused: false,
            retry: Some(10),
            busy: None,
            names: &["p0/m cooling", "p1/m cooling"],
        },
        Row {
            rule: "cooling: a lone cooling entry is a 502",
            outcomes: vec![cooling("p0", 5)],
            refused: false,
            retry: Some(5),
            busy: None,
            names: &["All upstream", "p0/m cooling, retry in 5s"],
        },
        Row {
            rule: "failed: a lone 307 is a 502",
            outcomes: vec![failed("p0", 307, "")],
            refused: false,
            retry: None,
            busy: None,
            names: &["p0/m failed with status 307"],
        },
        Row {
            rule: "failed: status 0 means no status ever arrived",
            outcomes: vec![failed("p0", 0, "connection refused")],
            refused: false,
            retry: None,
            busy: None,
            names: &["p0/m failed with status 0", "connection refused"],
        },
        Row {
            rule: "not-usable: an unusable candidate is a 502",
            outcomes: vec![unusable(
                "p0",
                "request cannot be translated for it: bad field",
            )],
            refused: false,
            retry: None,
            busy: None,
            names: &["p0/m not usable", "cannot be translated"],
        },
        Row {
            rule: "mixed: every candidate is named with its why",
            outcomes: vec![
                limit("p0", turn.clone()),
                failed("p1", 429, "slow down"),
                cooling("p2", 12),
                unusable("p3", "disabled by operator"),
            ],
            refused: false,
            retry: Some(12),
            busy: None,
            names: &[
                "p0/m out by limit",
                "p1/m failed with status 429: slow down",
                "p2/m cooling, retry in 12s",
                "p3/m not usable: disabled by operator",
            ],
        },
        Row {
            rule: "busy: every entry waits for its rate limit",
            outcomes: vec![busy("p0", 30), held("p1", 12)],
            refused: false,
            retry: Some(12),
            busy: Some(""),
            names: &[
                "p0/m is busy (status 429: slow down), retry in 30s",
                "p1/m cooling",
            ],
        },
        Row {
            rule: "busy: one entry comes back, the others are named beside it",
            outcomes: vec![
                failed("p0", 404, "no such model"),
                limit("p1", turn.clone()),
                busy("p2", 7),
            ],
            refused: false,
            retry: Some(7),
            busy: Some("p0/m failed with status 404: no such model; p1/m out by limit"),
            names: &["p0/m failed with status 404", "p2/m is busy"],
        },
        Row {
            rule: "spent: a spent account ends its entry with its own sentence",
            outcomes: vec![spent("p0", 402, "quota spent")],
            refused: false,
            retry: None,
            busy: None,
            names: &[
                "p0/m account spent (status 402: quota spent)",
                "add credit to the account or store a new key",
                "wefton api-route set --provider p0",
                "then ask again",
            ],
        },
        Row {
            rule: "spent: beside a busy entry it joins the others, never the wait",
            outcomes: vec![spent("p0", 429, "insufficient_quota"), busy("p1", 7)],
            refused: false,
            retry: Some(7),
            busy: Some("p0/m account spent (status 429: insufficient_quota)"),
            names: &["p0/m account spent", "p1/m is busy"],
        },
    ];
    assert!(!rows.is_empty());
    for row in &rows {
        let answer = answer_loop(&row.outcomes, "chat completions", "route", now, None);
        assert_eq!(answer.refused.is_some(), row.refused, "rule {}", row.rule);
        assert_eq!(answer.retry_after_secs, row.retry, "rule {}", row.rule);
        match (answer.busy.as_ref().map(|(en, _)| en.as_str()), row.busy) {
            (None, None) => {}
            (Some(others), Some("")) => assert_eq!(others, "", "rule {}", row.rule),
            (Some(others), Some(wanted)) => {
                assert!(others.starts_with(wanted), "rule {}: {others}", row.rule);
            }
            (seen, wanted) => panic!("rule {}: {seen:?}, not {wanted:?}", row.rule),
        }
        for name in row.names {
            assert!(
                answer.message_en.contains(name),
                "rule {}: {name:?} missing from {:?}",
                row.rule,
                answer.message_en
            );
        }
    }
    // The refusal carries the raising command in both languages.
    let answer = answer_loop(
        &[limit("p0", provider_day.clone())],
        "chat completions",
        "route",
        now,
        None,
    );
    assert!(answer.refused.is_some());
    assert!(
        answer.message_en.contains("token_limit_reached")
            || answer.message_en.contains("limit reached")
    );
    assert!(answer.message_zh.contains("上限"));
    // A mixed answer without limits keeps the plain Chinese refusal.
    let answer = answer_loop(
        &[failed("p0", 503, "down")],
        "chat completions",
        "route",
        now,
        None,
    );
    assert_eq!(answer.message_zh, ALL_UPSTREAMS_FAILED_ZH_TW);
    // A pinned follow-up keeps its lead sentence and still names
    // every candidate; a pinned all-limit refusal stays a 403.
    let answer = answer_loop(
        &[failed("p0", 500, "boom")],
        "responses",
        "route",
        now,
        Some(("resp_1", "p0")),
    );
    assert!(answer.refused.is_none());
    assert!(
        answer.message_en.contains("holds the state for 'resp_1'"),
        "{}",
        answer.message_en
    );
    assert!(
        answer.message_en.contains("Last error (500): boom"),
        "{}",
        answer.message_en
    );
    assert!(
        answer.message_en.contains("p0/m failed with status 500"),
        "{}",
        answer.message_en
    );
    let answer = answer_loop(
        &[limit("p0", turn.clone())],
        "responses",
        "route",
        now,
        Some(("resp_1", "p0")),
    );
    assert!(answer.refused.is_some());
}

/// The wait's `others` come in both languages, each capped: a route with
/// many entries must not grow the turn reason without end.
#[test]
fn test_answer_loop_others_are_bilingual_and_capped() {
    use crate::routes::{answer_loop, CandidateOutcome};
    let now = Instant::now();
    let failed = CandidateOutcome::Failed {
        provider: "p0".to_string(),
        model: "m".to_string(),
        status: 500,
        text: "the provider had an internal server error; ask again later".to_string(),
        text_zh: "供應商發生內部伺服器錯誤；請稍後再試".to_string(),
    };
    let busy = CandidateOutcome::Busy {
        provider: "p1".to_string(),
        model: "m".to_string(),
        status: 429,
        text: "slow".to_string(),
        text_zh: "slow".to_string(),
        until: now + Duration::from_secs(7),
    };
    let answer = answer_loop(
        &[failed.clone(), busy],
        "chat completions",
        "route",
        now,
        None,
    );
    let (others, others_zh) = answer.busy.unwrap();
    assert!(others.contains("p0/m failed with status 500"), "{others}");
    assert!(
        others_zh.contains("p0/m 失敗，狀態 500：供應商發生內部伺服器錯誤"),
        "{others_zh}"
    );
    let many = vec![failed; 100];
    let answer = answer_loop(
        &many
            .iter()
            .cloned()
            .chain([CandidateOutcome::Busy {
                provider: "p9".to_string(),
                model: "m".to_string(),
                status: 429,
                text: String::new(),
                text_zh: String::new(),
                until: now + Duration::from_secs(7),
            }])
            .collect::<Vec<_>>(),
        "chat completions",
        "route",
        now,
        None,
    );
    let (others, others_zh) = answer.busy.unwrap();
    assert!(others.chars().count() <= 2001, "{}", others.len());
    assert!(others_zh.chars().count() <= 2001, "{}", others_zh.len());
    assert!(others.ends_with('…'), "{others}");
    assert!(others_zh.ends_with('…'), "{others_zh}");
}
