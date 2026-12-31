use super::*;
use wefton_usage::vendor_accounts::{self, VendorAccount};

fn daily_count(h: &PaceHarness, turns: u64) {
    h.set_usage_policy(JsonValue::Object(
        [("fallbackTurnsPerDay".into(), num(turns))].into(),
    ));
}

/// A count used up holds the pool; raising it lets the next round start the
/// same turn, with no other command.
fn raising_the_count_releases_the_hold(accounts: &[&str]) {
    let h = PaceHarness::new("cap");
    register(&h, "openai.codex", "exit 1");
    for (order, label) in accounts.iter().enumerate() {
        let login = h.dir.path().join(label);
        std::fs::create_dir_all(login.join(".codex")).unwrap();
        vendor_accounts::register(
            h.set.state_inputs().unwrap().state.store(),
            &VendorAccount {
                vendor: "openai.codex".into(),
                label: (*label).into(),
                login_ref: login.to_string_lossy().into_owned(),
                order: order as u64,
            },
            &mut || Ok(()),
        )
        .unwrap();
    }
    daily_count(&h, 1);
    // One turn for every account there is, and one where there is none.
    for turn in 0..accounts.len().max(1) {
        h.queue_message(&format!("counted-{turn}"), "work");
        h.run_session_once(Some(60_000))
            .unwrap_or_else(|error| panic!("turn {turn}: {error:?}"));
    }
    h.queue_message("over-the-count", "work");
    for _ in 0..2 {
        let error = h
            .run_session_once(Some(60_000))
            .expect_err("the count is used up");
        assert_eq!(
            error.details.get("reason"),
            Some(&text("turn_quota_held")),
            "{error:?}"
        );
        assert!(error.message.contains("turns a day"), "{error:?}");
    }
    let before = h.reservations().len();
    daily_count(&h, 10);
    h.run_session_once(Some(60_000))
        .unwrap_or_else(|error| panic!("still held after the count was raised: {error:?}"));
    assert_eq!(h.reservations().len(), before + 1);
}

#[test]
fn raising_the_count_releases_the_hold_without_accounts() {
    raising_the_count_releases_the_hold(&[]);
}

#[test]
fn raising_the_count_releases_the_hold_of_one_account() {
    raising_the_count_releases_the_hold(&["first"]);
}

#[test]
fn raising_the_count_releases_the_hold_of_several_accounts() {
    raising_the_count_releases_the_hold(&["first", "second"]);
}

#[test]
fn an_old_report_of_a_runtime_read_from_its_turns_is_not_called_failed() {
    use wefton_usage_rules::read_parse::{
        normalize_read, parse_source_output, select_family, source_families,
    };
    let h = PaceHarness::new("reported");
    register(&h, "meta.muse", "exit 1");
    status(&h);
    wefton_usage::pacing_compose::wait_for_background_reads();
    let state = h.set.state_inputs().unwrap().state.clone();
    let row_of_muse = state
        .project_store(PROJECT)
        .unwrap()
        .list("usage-read-bindings", &|row| {
            row.fields.get("runtime_or_route_id") == Some(&text("meta.muse"))
        })
        .unwrap()
        .remove(0);
    let Some(JsonValue::String(source)) = row_of_muse.fields.get("opaque_source_binding") else {
        panic!("{row_of_muse:?}");
    };
    let binding = wefton_contracts::usage_records::UsageBinding {
        project_id: PROJECT.into(),
        runtime_or_route_id: "meta.muse".into(),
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
    let family = select_family(&source_families().unwrap(), "meta.muse").unwrap();
    let reset = (h.base_epoch_secs + 86_400) * 1000;
    let output = format!(
        r#"{{"allowance":{{"window":{{"usedPercent":12,"resetsAtMs":{reset}}},"weekly":{{"usedPercent":12,"resetsAtMs":{reset}}}}}}}"#
    );
    let read = normalize_read(
        &binding,
        &["short".into(), "weekly".into()],
        &parse_source_output(&family, &output),
    );
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(state),
        &binding,
        &read,
        SystemTime::now() - Duration::from_secs(7200),
    )
    .unwrap();
    let after = status(&h);
    let weekly = row(&after, "meta.muse", "weekly");
    let hint = weekly["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("last reported by a turn at"), "{after}");
    let reason = weekly["reason"].as_str().unwrap_or_default();
    assert!(
        reason.is_empty() || reason.starts_with("usage_"),
        "{reason}: {after}"
    );
}
