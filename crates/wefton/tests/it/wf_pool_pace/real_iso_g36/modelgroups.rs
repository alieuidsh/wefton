use super::*;

/// A group that is used up holds only the turns with a model of that group.
#[test]
fn a_group_of_models_that_is_used_up_holds_only_its_own_turns() {
    use wefton_feature_ports::usage::UsageService;
    use wefton_usage_rules::read_parse::{
        normalize_read, parse_source_output, select_family, source_families,
    };
    let h = PaceHarness::new("groups");
    register(&h, "google.agy", "exit 1");
    status(&h);
    let state = h.set.state_inputs().unwrap().state.clone();
    let saved = state
        .project_store(PROJECT)
        .unwrap()
        .list("usage-read-bindings", &|row| {
            row.fields.get("runtime_or_route_id") == Some(&text("google.agy"))
        })
        .unwrap()
        .remove(0);
    let Some(JsonValue::String(source)) = saved.fields.get("opaque_source_binding") else {
        panic!("{saved:?}");
    };
    let binding = wefton_contracts::usage_records::UsageBinding {
        project_id: PROJECT.into(),
        runtime_or_route_id: "google.agy".into(),
        opaque_source_binding: source.clone(),
        pool_model_associations: vec![],
        selected_at: UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let reset = wefton_usage_rules::present::quota_utc_timestamp(
        SystemTime::now() + Duration::from_secs(86_400),
    );
    let answer = format!(
        r#"{{"status":"SUCCESS","command":{{"data":{{"groups":[{{"name":"Gemini Models","description":"Models within this group: Gemini Neon","buckets":[{{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"{reset}"}}]}},{{"name":"Claude and GPT models","description":"Models within this group: Claude Opus 5.5","buckets":[{{"id":"3p-weekly","window":"weekly","remaining_fraction":0,"reset_time":"{reset}"}}]}}]}}}}}}"#
    );
    let family = select_family(&source_families().unwrap(), "google.agy").unwrap();
    let read = normalize_read(
        &binding,
        &["weekly".into()],
        &parse_source_output(&family, &answer),
    );
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(state),
        &binding,
        &read,
        SystemTime::now(),
    )
    .unwrap();
    let held = |model: &str| {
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
    };
    assert!(held("gemini-4-neon").is_none());
    let hold = held("claude-opus-5-5").expect("its group is used up");
    assert_eq!(hold.pool, "3p");
    // The hold that was saved does not spread to the other group either.
    assert!(held("gemini-4-neon").is_none());
}

/// A person's daily count stands in for the reading of the model's own group,
/// never for another group's.
#[test]
fn the_daily_count_asks_about_the_group_of_the_model() {
    use wefton_feature_ports::usage::UsageService;
    let h = PaceHarness::new("groupcount");
    register(&h, "google.agy", "exit 1");
    status(&h);
    h.set_usage_policy(JsonValue::Object(
        [("fallbackTurnsPerDay".into(), num(1))].into(),
    ));
    let now = SystemTime::now();
    // One answer carries both groups: separate whole answers would replace
    // each other, and an older answer never wins over a newer attempt. The
    // 3p group's reset already passed, so its reading is stale and only its
    // daily count can hold it; the gemini group's reading is current.
    report(
        &h,
        &[
            ("3p", "Claude Opus 5.5", now - Duration::from_secs(3600)),
            ("gemini", "Gemini Neon", now + Duration::from_secs(86_400)),
        ],
        now,
    );
    let state = h.set.state_inputs().unwrap().state.clone();
    for pool in ["3p", "gemini"] {
        state
            .store()
            .insert(
                "budget-pool-turns",
                &InsertRecord {
                    id: format!("counted-{}", &pool[..1]),
                    fields: [
                        ("poolKey".into(), text(&format!("google.agy#{pool}"))),
                        ("runtimePluginId".into(), text("google.agy")),
                        ("state".into(), text("charged")),
                        ("admissionMode".into(), text("fallback")),
                        (
                            "ts".into(),
                            text(&wefton_usage_rules::present::quota_utc_timestamp(now)),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let held = |model: &str| {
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
    };
    let hold = held("claude-opus-5-5").expect("its own reading is expired and its count used up");
    assert_eq!(hold.window, "turns_today");
    assert_eq!(hold.pool, "3p");
    assert!(held("gemini-4-neon").is_none(), "its own reading is good");
}

/// Saves one Antigravity answer with the given groups and resets.
fn report(h: &PaceHarness, groups: &[(&str, &str, SystemTime)], at: SystemTime) {
    use wefton_usage_rules::read_parse::{
        normalize_read, parse_source_output, select_family, source_families,
    };
    let state = h.set.state_inputs().unwrap().state.clone();
    let saved = state
        .project_store(PROJECT)
        .unwrap()
        .list("usage-read-bindings", &|row| {
            row.fields.get("runtime_or_route_id") == Some(&text("google.agy"))
        })
        .unwrap()
        .remove(0);
    let Some(JsonValue::String(source)) = saved.fields.get("opaque_source_binding") else {
        panic!("{saved:?}");
    };
    let binding = wefton_contracts::usage_records::UsageBinding {
        project_id: PROJECT.into(),
        runtime_or_route_id: "google.agy".into(),
        opaque_source_binding: source.clone(),
        pool_model_associations: vec![],
        selected_at: UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let answer_groups = groups
        .iter()
        .map(|(group, model, reset_at)| {
            let reset = wefton_usage_rules::present::quota_utc_timestamp(*reset_at);
            format!(
                r#"{{"name":"{group}","description":"Models within this group: {model}","buckets":[{{"id":"{group}-weekly","window":"weekly","remaining_fraction":0.5,"reset_time":"{reset}"}}]}}"#
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let answer =
        format!(r#"{{"status":"SUCCESS","command":{{"data":{{"groups":[{answer_groups}]}}}}}}"#);
    let family = select_family(&source_families().unwrap(), "google.agy").unwrap();
    let read = normalize_read(
        &binding,
        &["weekly".into()],
        &parse_source_output(&family, &answer),
    );
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(state),
        &binding,
        &read,
        at,
    )
    .unwrap();
}
