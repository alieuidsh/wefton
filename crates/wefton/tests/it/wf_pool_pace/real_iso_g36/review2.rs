use super::*;
use wefton_feature_ports::usage::UsageService;

/// Pacing is off unless a person switches it on; these tests are about a plan
/// that is used up or is not.
fn unpaced(name: &str) -> PaceHarness {
    let h = PaceHarness::new(name);
    let off = JsonValue::Object([("enabled".into(), JsonValue::Bool(false))].into());
    h.set_usage_policy(JsonValue::Object([("pacing".into(), off)].into()));
    h
}

/// One bucket of an Antigravity answer; `rest` is the fields after its window.
fn bucket(group: &str, window: &str, rest: &str) -> String {
    format!(r#"{{"id":"{group}-{window}","window":"{window}",{rest}}}"#)
}

fn left(fraction: &str) -> String {
    format!(r#""remaining_fraction":{fraction},"reset_time":"2099-01-01T00:00:00Z""#)
}

fn group(models: &str, buckets: &[String]) -> String {
    format!(
        r#"{{"name":"x","description":"Models within this group: {models}","buckets":[{}]}}"#,
        buckets.join(",")
    )
}

/// Puts a stand-in in the program's place that answers with these groups, and
/// lets wefton read it.
fn answers(h: &PaceHarness, groups: &[String]) -> serde_json::Value {
    register(
        h,
        "google.agy",
        &format!(
            "cat <<'ANSWER'\n{{\"status\":\"SUCCESS\",\"command\":{{\"name\":\"usage\",\"data\":{{\"groups\":[{}]}}}}}}\nANSWER",
            groups.join(",")
        ),
    );
    status(h)
}

/// Moves the stored reads `secs` into the past, so that the pause after a
/// failed look is over without waiting for it.
fn age_reads(h: &PaceHarness, secs: u64) {
    fn age(value: &mut JsonValue, millis: i64) {
        match value {
            JsonValue::Object(fields) => {
                for (name, inner) in fields.iter_mut() {
                    match inner {
                        JsonValue::Number(at) if name == "observed_ms" => {
                            let then = match *at {
                                JsonNumber::Signed(then) => then,
                                JsonNumber::Unsigned(then) => then as i64,
                                JsonNumber::Float(then) => then as i64,
                            };
                            *at = JsonNumber::from_i64(then - millis);
                        }
                        other => age(other, millis),
                    }
                }
            }
            JsonValue::Array(items) => items.iter_mut().for_each(|item| age(item, millis)),
            _ => {}
        }
    }
    let inputs = h.set.state_inputs().unwrap();
    let store = inputs.state.project_store(PROJECT).unwrap();
    let rows = store.list("usage-read-bindings", &|_| true).unwrap();
    assert!(!rows.is_empty(), "no stored read to age");
    for row in rows {
        store
            .update("usage-read-bindings", &row.id, None, &mut |row| {
                for value in row.fields.values_mut() {
                    age(value, i64::try_from(secs).unwrap() * 1000);
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
}

fn held(h: &PaceHarness, model: &str) -> bool {
    h.set
        .handles()
        .quota_before_turn(
            PROJECT,
            ACTOR,
            &wefton_contracts::model_ids::SeatPool::new("google.agy", None, Some(model), None),
            false,
            SystemTime::now(),
        )
        .unwrap()
        .is_some()
}

pub(super) fn install_grok_transport(h: &mut PaceHarness) {
    let context = GlobalContext {
        data_dir: h.dir.path().to_path_buf(),
        data_source: "wf-pace".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories_with_harness_usage(
        |_| {
            vec![Arc::new(
                crate::harness::ext::ScriptedRouter::observe_launches("xai.grok", || {}),
            )]
        },
        |state, execution, services| {
            let root = state.data_dir.clone();
            let check = move |binding: &wefton_contracts::usage_records::UsageBinding| {
                if binding
                    .statuses
                    .get("executable")
                    .is_some_and(|exe| Path::new(exe).parent() == Some(root.as_path()))
                {
                    None
                } else {
                    Some("usage_source_unverified".to_string())
                }
            };
            wefton_usage::pacing_compose::construct_with_authorization(
                state,
                execution,
                services,
                Some(Arc::new(check)),
            )
        },
    );
    h.set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|error| panic!("compose failed: {:?}", error.cause));
}

const GEMINI: &str = "Gemini Neon, Gemini Carbon, Gemini Helium, Gemini Hydrogen, Orchestrator (Neon), Orchestrator (Carbon)";
const CLAUDE: &str = "Claude Opus 5.5, Claude Sonnet 5.5";

#[test]
fn a_model_belongs_to_the_group_that_names_it_and_to_no_other() {
    let h = unpaced("names");
    answers(
        &h,
        &[
            group("Claude Sonnet 5.5", &[bucket("3p", "weekly", &left("0"))]),
            group(
                "Claude Sonnet 5.5 Turbo",
                &[bucket("tb", "weekly", &left("0.5"))],
            ),
        ],
    );
    assert!(held(&h, "claude-sonnet-5-5"));
    assert!(held(&h, "anthropic/claude-sonnet-5-5"));
    assert!(!held(&h, "claude-sonnet-5-5-turbo"));
}

#[test]
fn extra_spend_alone_does_not_claim_the_plan_is_exhausted() {
    let mut h = unpaced("extra-spend");
    install_grok_transport(&mut h);
    // An explicit `on`: Grok's `unlimited` only means no monthly cap was
    // set and never stops a turn by itself.
    register(
        &h,
        "xai.grok",
        r#"echo '{"payAsYouGo":{"mode":"on","usedCents":125},"plan":"fixture","status":"ok","period":"weekly","usedPercent":2,"resetsAt":"2099-01-01T00:00:00.000Z"}'"#,
    );
    h.set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), text("xai.grok"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    status(&h);
    record_leader(&h);
    h.queue_message("extra-spend", "continue the work");
    let error = h
        .run_session_once(Some(20_000))
        .expect_err("the turn is held");
    assert!(error.message.contains("$1.25"), "{error:?}");
    assert!(!error.message.contains("plan is used up"), "{error:?}");
    assert!(!error.message.contains("方案額度已用盡"), "{error:?}");
}

#[test]
fn the_names_antigravity_lists_are_found_by_id_and_by_display_name() {
    let h = unpaced("real-names");
    answers(
        &h,
        &[
            group(GEMINI, &[bucket("gemini", "weekly", &left("0"))]),
            group(CLAUDE, &[bucket("3p", "weekly", &left("0.5"))]),
        ],
    );
    // The vendor list names High as a level of Gemini Hydrogen; the
    // group list names the family. Without that list the ending stays
    // part of the model name.
    let gemini_catalog = [
        ("gemini-4-neon", "gemini neon", &[] as &[&str]),
        ("gemini-4-carbon", "gemini carbon", &[]),
        ("gemini-4-helium", "gemini helium", &[]),
        (
            "gemini-4-hydrogen",
            "gemini hydrogen",
            &["low", "medium", "high", "xhigh"],
        ),
    ]
    .map(|(id, name, efforts)| {
        JsonValue::Object(
            [
                ("cli".into(), text("agy")),
                ("model".into(), text(name)),
                ("cliId".into(), text(id)),
                (
                    "efforts".into(),
                    JsonValue::Array(efforts.iter().map(|level| text(level)).collect()),
                ),
            ]
            .into(),
        )
    })
    .to_vec();
    h.set
        .state_inputs()
        .unwrap()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            row.fields
                .insert("catalog".into(), JsonValue::Array(gemini_catalog.clone()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    for model in [
        "gemini-4-neon",
        "gemini-4-carbon",
        "gemini-4-helium",
        "gemini-4-hydrogen",
        "gemini-4-hydrogen-high",
    ] {
        assert!(held(&h, model), "{model}");
    }
    for model in ["claude-opus-5-5", "claude-sonnet-5-5", "gpt-oss-20b"] {
        assert!(!held(&h, model), "{model}");
    }
    // The orchestrators are known by the name in the program's own list.
    assert!(!held(&h, "gemini-pro-orchestrator-neon"));
    let catalog = [("neon", "Neon"), ("carbon", "Carbon")]
        .map(|(id, name)| {
            JsonValue::Object(
                [
                    ("cli".into(), text("agy")),
                    (
                        "model".into(),
                        text(&format!("orchestrator ({})", name.to_lowercase())),
                    ),
                    (
                        "cliId".into(),
                        text(&format!("gemini-pro-orchestrator-{id}")),
                    ),
                    ("efforts".into(), JsonValue::Array(vec![])),
                ]
                .into(),
            )
        })
        .to_vec();
    let mut listed = gemini_catalog.clone();
    listed.extend(catalog);
    h.set
        .state_inputs()
        .unwrap()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            row.fields
                .insert("catalog".into(), JsonValue::Array(listed.clone()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(held(&h, "gemini-pro-orchestrator-neon"));
    assert!(held(&h, "gemini-pro-orchestrator-carbon"));
}

#[test]
fn a_whole_answer_takes_the_place_of_the_one_before() {
    let h = unpaced("replace");
    let weekly = |rest: &str| group(CLAUDE, &[bucket("3p", "weekly", rest)]);
    answers(&h, &[weekly(&left("0"))]);
    assert!(held(&h, "claude-opus-5-5"));
    // An answer that is none of one changes nothing.
    register(&h, "google.agy", "echo nonsense");
    status(&h);
    assert!(held(&h, "claude-opus-5-5"), "a failed look retired a row");
    // The next look comes a minute after a failed one.
    age_reads(&h, 61);
    answers(&h, &[weekly(r#""disabled":true,"remaining_fraction":1"#)]);
    wefton_usage::pacing_compose::wait_for_background_reads();
    assert!(
        !held(&h, "claude-opus-5-5"),
        "a disabled window still holds"
    );
}

#[test]
fn a_window_that_no_longer_counts_stops_holding() {
    let h = unpaced("disabled");
    let weekly = |rest: &str| group(CLAUDE, &[bucket("3p", "weekly", rest)]);
    answers(&h, &[weekly(&left("0"))]);
    assert!(held(&h, "claude-opus-5-5"));
    answers(&h, &[weekly(r#""disabled":true,"remaining_fraction":1"#)]);
    assert!(!held(&h, "claude-opus-5-5"));
}

#[test]
fn an_answer_with_a_group_that_cannot_be_read_is_a_failed_reading() {
    let h = unpaced("strict");
    // A needed field unreadable anywhere fails the whole reading with its
    // cause: nothing is stored, nothing counts, nothing holds.
    let s = answers(
        &h,
        &[
            group(
                CLAUDE,
                &[bucket(
                    "3p",
                    "weekly",
                    &format!(r#""disabled":"true",{}"#, left("0")),
                )],
            ),
            group(GEMINI, &[bucket("gemini", "weekly", &left("0"))]),
        ],
    );
    assert!(!held(&h, "claude-opus-5-5"), "{s}");
    assert!(!held(&h, "gemini-4-neon"), "{s}");
    // The next look comes a minute after a failed one.
    age_reads(&h, 61);
    // A later answer that can be read counts every group it names.
    let s = answers(
        &h,
        &[
            group(CLAUDE, &[bucket("3p", "weekly", &left("0"))]),
            group(GEMINI, &[bucket("gemini", "weekly", &left("0"))]),
        ],
    );
    // After a failure the retry runs beside the turn. Wait for publication
    // before asking whether the new reading holds both groups.
    wefton_usage::pacing_compose::wait_for_background_reads();
    assert!(held(&h, "claude-opus-5-5"), "{s}");
    assert!(held(&h, "gemini-4-neon"), "{s}");
}

#[test]
fn a_remainder_that_is_not_nought_neither_holds_nor_shows_as_nought() {
    let h = unpaced("exact");
    answers(
        &h,
        &[group(CLAUDE, &[bucket("3p", "weekly", &left("0.0004"))])],
    );
    assert!(!held(&h, "claude-opus-5-5"));
    let text = wefton_usage_rules::present::digest_rows_text(
        &h.set.handles().usage_status(PROJECT, ACTOR).unwrap(),
        &wefton_usage_rules::present::resolve_display_zone(None, None, None).unwrap(),
    );
    assert!(
        text.contains("used=>99.9%") && text.contains("remaining=<0.1%"),
        "{text}"
    );
    assert!(
        !text.contains("model_family") && !text.contains("Gemini CLI"),
        "{text}"
    );
}

#[test]
fn no_text_from_outside_breaks_a_line_or_drives_the_terminal() {
    let h = unpaced("control");
    answers(
        &h,
        &[group(
            "Claude\\u001b[2J Opus 5.5\\nFORGED",
            &[bucket("3p\\u001b[2J\\nFORGED", "weekly", &left("0"))],
        )],
    );
    let status = h.set.handles().usage_status(PROJECT, ACTOR).unwrap();
    let text = wefton_usage_rules::present::digest_rows_text(
        &status,
        &wefton_usage_rules::present::resolve_display_zone(None, None, None).unwrap(),
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(
        !text
            .lines()
            .any(|line| line.trim_start().starts_with("FORGED")),
        "{text:?}"
    );
}

#[test]
fn the_status_names_an_agent_whose_model_no_group_holds() {
    let h = unpaced("unknown-group");
    h.set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), text("google.agy"));
            row.fields.insert("modelId".into(), text("gpt-oss-20b"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let said = answers(&h, &[group(CLAUDE, &[bucket("3p", "weekly", &left("0"))])]).to_string();
    assert!(
        said.contains("group not known for this model: gpt-oss-20b"),
        "{said}"
    );
}

/// Each case: what the account's last answer said, then what the newest one
/// says, and whether a turn of the group's model is held after both.
/// Takes over 10 s: 21 cases, each with its own project and up to two reads of
/// a stand-in program.
#[test]
fn only_the_newest_whole_answer_holds_by_its_numbers() {
    let weekly = |rest: &str| group(CLAUDE, &[bucket("3p", "weekly", rest)]);
    let other = group(GEMINI, &[bucket("gemini", "weekly", &left("1"))]);
    let disabled = weekly(r#""disabled":true,"remaining_fraction":1"#);
    let newest: [(&str, Option<Vec<String>>); 7] = [
        ("disabled", Some(vec![disabled.clone(), other.clone()])),
        (
            "disabled beside one without identity",
            Some(vec![disabled, "{}".into()]),
        ),
        (
            "unreadable, known by its ids",
            Some(vec![
                weekly(&format!(r#""disabled":"true",{}"#, left("0"))),
                other.clone(),
            ]),
        ),
        (
            "unreadable, without identity",
            Some(vec!["{}".into(), other.clone()]),
        ),
        (
            "malformed and without its ids",
            Some(vec![
                group(CLAUDE, &[r#"{"window":"weekly"}"#.into()]),
                other.clone(),
            ]),
        ),
        ("missing", Some(vec![other.clone()])),
        ("no answer at all", None),
    ];
    let mut wrong = Vec::new();
    for (last, fraction) in [
        ("used up", Some("0")),
        ("plenty", Some("1")),
        ("none", None),
    ] {
        for (at, (name, answer)) in newest.iter().enumerate() {
            let h = unpaced(&format!("t{at}{}", &last[..2]));
            if let Some(fraction) = fraction {
                answers(&h, &[weekly(&left(fraction))]);
                assert_eq!(held(&h, "claude-opus-5-5"), fraction == "0", "{last}");
            }
            match answer {
                Some(groups) => {
                    answers(&h, groups);
                }
                None => {
                    register(&h, "google.agy", "echo nonsense");
                    status(&h);
                }
            }
            // A whole answer that can be read replaces what was known; one
            // that cannot is a failed reading with its cause, and the last
            // goes on until its reset.
            let expected = last == "used up" && !matches!(*name, "disabled" | "missing");
            if held(&h, "claude-opus-5-5") != expected {
                wrong.push(format!("{last} x {name}: expected held={expected}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_name_two_programs_share_is_looked_up_under_the_turns_own() {
    let entry = |cli: &str, name: &str| {
        JsonValue::Object(
            [
                ("cli".into(), text(cli)),
                ("model".into(), text(name)),
                ("cliId".into(), text("shared")),
                ("efforts".into(), JsonValue::Array(vec![])),
            ]
            .into(),
        )
    };
    let theirs = entry("other", "claude opus 5.5");
    let ours = entry("agy", "claude sonnet 5.5");
    for (at, catalog) in [vec![theirs.clone(), ours.clone()], vec![ours, theirs]]
        .into_iter()
        .enumerate()
    {
        for (used_up, expected) in [("Claude Opus 5.5", false), ("Claude Sonnet 5.5", true)] {
            let h = unpaced(&format!("s{at}{expected}"));
            h.set
                .state_inputs()
                .unwrap()
                .state
                .store()
                .update("model-policy", "policy", None, &mut |row| {
                    row.fields
                        .insert("catalog".into(), JsonValue::Array(catalog.clone()));
                    Ok(Some(row.clone()))
                })
                .unwrap();
            let groups: Vec<_> = ["Claude Opus 5.5", "Claude Sonnet 5.5"]
                .iter()
                .enumerate()
                .map(|(pool, name)| {
                    let fraction = if *name == used_up { "0" } else { "1" };
                    group(
                        name,
                        &[bucket(&format!("g{pool}"), "weekly", &left(fraction))],
                    )
                })
                .collect();
            answers(&h, &groups);
            assert_eq!(held(&h, "shared"), expected, "{at} {used_up}");
        }
    }
}

#[test]
fn an_unreadable_answer_keeps_the_last_good_reading_and_its_hold() {
    let h = unpaced("last-known");
    let weekly = |rest: &str| group(CLAUDE, &[bucket("3p", "weekly", rest)]);
    let other = group(GEMINI, &[bucket("gemini", "weekly", &left("1"))]);
    answers(&h, &[weekly(&left("0"))]);
    assert!(held(&h, "claude-opus-5-5"));
    let unreadable = weekly(&format!(r#""disabled":"true",{}"#, left("0")));
    for _ in 0..2 {
        // A failed reading replaces nothing: the last good reading and its
        // hold stand, however often the failure repeats.
        answers(&h, &[unreadable.clone(), other.clone()]);
        assert!(held(&h, "claude-opus-5-5"));
    }
}
