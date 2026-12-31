use super::*;

#[test]
fn preserves_model_runtime_and_efforts() {
    let row = PolicyEntry {
        cli: "runtime.r".into(),
        model: "model.m".into(),
        efforts: vec!["high".into()],
        cli_id: Some("raw-id".into()),
        price: None,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: vec![],
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    };
    assert_eq!(
        project_catalog_entry(&row),
        wefton_feature_ports::models::CatalogEntry {
            id: "model.m".into(),
            runtime: "runtime.r".into(),
            efforts: vec!["high".into()],
            cost_tier: wefton_feature_ports::models::CostTier::Unknown,
        }
    );
}

#[test]
fn codex_preview_projects_visible_additions_and_effort_changes() {
    let old = parse_discovery(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"fixture-old"},{"slug":"fixture-stable"}]}"#,
        "codex",
    )
    .unwrap();
    let existing = diff_catalog(&[], &old).added;
    let new = parse_discovery(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"fixture-old","supported_reasoning_levels":[{"effort":"medium"}]},
        {"slug":"fixture-stable"},{"slug":"fixture-hidden","visibility":"hide"},
        {"slug":"gpt-6.3-astra","display_name":"GPT-6.3-Astra","visibility":"list","supported_reasoning_levels":[{"effort":"high"}]}]}"#,
        "codex",
    ).unwrap();
    let diff = diff_catalog(&existing, &new);
    let applied = apply_diff(&existing, &diff);
    let report = crate::models_sync_exec::catalog_report(7, diff, false);
    assert!(!report.summary.applied);
    assert_eq!(report.revision, 7);
    assert_eq!(report.summary.counts.added, 1);
    assert_eq!(report.summary.counts.updated, 1);
    assert_eq!(report.summary.counts.unchanged, 1);
    assert_eq!(report.updated[0].efforts, ["medium"]);
    let row = &report.added[0];
    assert_eq!(row.runtime, "codex");
    assert_eq!(row.model, "gpt 6.3 astra");
    assert_eq!(row.cli_id.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(row.efforts, ["high"]);
    assert_eq!(applied.len(), 3);
    assert_eq!(diff_catalog(&applied, &new).unchanged.len(), 3);
}

#[test]
fn vanished_models_are_marked_and_rediscovery_clears_the_mark() {
    let old = parse_discovery(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"fixture-stays"},{"slug":"fixture-leaves"}]}"#,
        "codex",
    )
    .unwrap();
    let existing = diff_catalog(&[], &old).added;
    let new = parse_discovery(
        DiscoveryParser::SlugJsonModels,
        r#"{"models":[{"slug":"fixture-stays"}]}"#,
        "codex",
    )
    .unwrap();
    let diff = diff_catalog(&existing, &new);
    assert_eq!(diff.missing.len(), 1);
    let applied = apply_diff(&existing, &diff);
    let left = applied
        .iter()
        .find(|entry| entry.cli_id.as_deref() == Some("fixture-leaves"))
        .unwrap();
    assert_eq!(left.available, Some(false));
    let stays = applied
        .iter()
        .find(|entry| entry.cli_id.as_deref() == Some("fixture-stays"))
        .unwrap();
    assert_eq!(stays.available, None);
    // Seen again: the mark clears instead of sticking.
    let back = diff_catalog(&applied, &old);
    assert!(back.missing.is_empty());
    let applied = apply_diff(&applied, &back);
    let left = applied
        .iter()
        .find(|entry| entry.cli_id.as_deref() == Some("fixture-leaves"))
        .unwrap();
    assert_eq!(left.available, None);
}

fn renamed_entry(cli: &str, model: &str, cli_id: &str) -> DiscoveredEntry {
    DiscoveredEntry {
        cli: cli.into(),
        model: model.into(),
        efforts: vec!["high".into()],
        cli_id: cli_id.into(),
        free: None,
        raw_observations: Vec::new(),
        probed_binary_hash: None,
        probed_sign_in: None,
        levels_source: None,
    }
}

#[test]
fn id_move_makes_no_second_row_with_the_same_id() {
    let old = vec![renamed_entry("codex", "opus", "m-old")];
    let existing = diff_catalog(&[], &old).added;
    let new = vec![renamed_entry("codex", "opus", "m-new")];
    let diff = diff_catalog(&existing, &new);
    assert_eq!(diff.updated.len(), 1);
    assert_eq!(
        diff.updated[0].changed,
        [crate::models_catalog::CatalogChangedField::CliId]
    );
    // No second row is made up for the changed id: the list holds
    // the vendor's ids exactly once.
    assert!(diff.added.is_empty());
    let applied = apply_diff(&existing, &diff);
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].model, "opus");
    assert_eq!(applied[0].cli_id.as_deref(), Some("m-new"));
    assert!(
        applied
            .iter()
            .all(|entry| entry.cli_id.as_deref() != Some("m-old")),
        "the old id keeps no row"
    );
}

#[test]
fn moved_id_returned_under_another_name_stays_a_single_row() {
    let old = vec![renamed_entry("copilot", "new-model", "old-model")];
    let existing = diff_catalog(&[], &old).added;
    // The vendor moved new-model to new-model AND still returns
    // old-model under other-name: one real row carries the old id, and
    // the move must not make a second one.
    let new = vec![
        renamed_entry("copilot", "new-model", "new-model"),
        renamed_entry("copilot", "other-name", "old-model"),
    ];
    let diff = diff_catalog(&existing, &new);
    let applied = apply_diff(&existing, &diff);
    let old_rows: Vec<_> = applied
        .iter()
        .filter(|entry| entry.cli_id.as_deref() == Some("old-model"))
        .collect();
    assert_eq!(old_rows.len(), 1, "{applied:?}");
    assert_eq!(old_rows[0].model, "other-name");
    let new_rows: Vec<_> = applied
        .iter()
        .filter(|entry| entry.cli_id.as_deref() == Some("new-model"))
        .collect();
    assert_eq!(new_rows.len(), 1, "{applied:?}");
}

#[test]
fn renamed_row_goes_missing_with_its_name() {
    let old = vec![renamed_entry("codex", "opus", "m-old")];
    let existing = diff_catalog(&[], &old).added;
    let renamed = vec![renamed_entry("codex", "opus", "m-new")];
    let diff = diff_catalog(&existing, &renamed);
    let applied = apply_diff(&existing, &diff);
    let gone = vec![renamed_entry("codex", "other", "m-other")];
    let next = diff_catalog(&applied, &gone);
    assert_eq!(next.missing.len(), 1);
    let applied = apply_diff(&applied, &next);
    let entry = applied
        .iter()
        .find(|entry| entry.cli_id.as_deref() == Some("m-new"))
        .unwrap();
    assert_eq!(entry.available, Some(false));
}

#[test]
fn two_moves_one_after_another_leave_one_row() {
    let old = vec![renamed_entry("codex", "opus", "m-old")];
    let existing = diff_catalog(&[], &old).added;
    let renamed = vec![renamed_entry("codex", "opus", "m-new")];
    let applied = apply_diff(&existing, &diff_catalog(&existing, &renamed));
    let newer = vec![renamed_entry("codex", "opus", "m-newer")];
    let diff = diff_catalog(&applied, &newer);
    assert_eq!(diff.updated.len(), 1);
    assert!(diff.added.is_empty());
    let applied = apply_diff(&applied, &diff);
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].cli_id.as_deref(), Some("m-newer"));
}

#[test]
fn review_id_move_with_a_new_binary_keeps_one_row() {
    let mut old = renamed_entry("copilot", "new-model", "old-model");
    old.probed_binary_hash = Some("old-binary".into());
    let existing = diff_catalog(&[], &[old]).added;
    let mut new = renamed_entry("copilot", "new-model", "new-model");
    new.probed_binary_hash = Some("new-binary".into());
    let diff = diff_catalog(&existing, &[new]);
    assert_eq!(diff.updated.len(), 1);
    assert!(diff.added.is_empty());
    let applied = apply_diff(&existing, &diff);
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].probed_binary_hash.as_deref(), Some("new-binary"));
}

/// The whole way for an id change that arrives with a new program
/// version: a seat pinned to the old id turns, the list comes back
/// with the new id and the new stamp, and the old id launches nothing
/// anymore — with no second row and no copied stamps. The turn
/// refusal for this same shape is pinned in the sessions crate
/// (`seat_with_a_withdrawn_id_is_refused_before_anything_is_written`).
#[test]
fn id_change_with_new_stamps_refuses_the_old_id() {
    use wefton_contracts::launch_answer::{CatalogRow, MachineFacts, StartAnswer, StartQuery};
    let rows_of = |catalog: &[wefton_model_rules::model_policy::CatalogEntry]| {
        catalog
            .iter()
            .map(|entry| CatalogRow {
                model: entry.model.clone(),
                cli_id: entry.cli_id.clone(),
                efforts: entry.efforts.clone(),
                namespace: entry.cli.clone(),
            })
            .collect::<Vec<_>>()
    };
    let seat_turn = |rows: &[CatalogRow], model: &str| {
        let query = StartQuery {
            runtime: "github.copilot",
            role: "worker",
            os: "linux",
            model: Some(model),
            effort: None,
            network: None,
            machine: MachineFacts::default(),
            catalog: rows,
            acp: wefton_contracts::acp_live_facts::acp_input_for(
                "linux",
                "github.copilot",
                None,
                rows,
                Some(model),
            ),
            agent: None,
        };
        wefton_contracts::launch_answer::answer(&query)
    };
    // The old list: the seat pins the old id and its turn launches.
    let mut old = renamed_entry("copilot", "new-model", "old-model");
    old.probed_binary_hash = Some("old-binary".into());
    old.probed_sign_in = Some("login-a".into());
    let existing = diff_catalog(&[], &[old]).added;
    let before = rows_of(&existing);
    assert!(
        matches!(seat_turn(&before, "old-model"), StartAnswer::Launch(_)),
        "the seat pinned to the old id must turn before the update"
    );
    // The program is updated and the list comes back with the new id
    // and the new stamp.
    let mut new = renamed_entry("copilot", "new-model", "new-model");
    new.probed_binary_hash = Some("new-binary".into());
    new.probed_sign_in = Some("login-a".into());
    let diff = diff_catalog(&existing, &[new]);
    assert_eq!(diff.updated.len(), 1);
    assert!(
        diff.updated[0]
            .changed
            .contains(&CatalogChangedField::CliId)
    );
    assert!(
        diff.updated[0]
            .changed
            .contains(&CatalogChangedField::ProbedBinary)
    );
    let applied = apply_diff(&existing, &diff);
    // No second row for the old id: the applied list holds exactly the
    // vendor's row, with the new stamp on the new id only.
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].model, "new-model");
    assert_eq!(applied[0].cli_id.as_deref(), Some("new-model"));
    assert_eq!(applied[0].probed_binary_hash.as_deref(), Some("new-binary"));
    // The new id resolves to the renamed row. The old id is refused:
    // no row and no record carries it anymore.
    let after = rows_of(&applied);
    assert!(
        matches!(seat_turn(&after, "new-model"), StartAnswer::Launch(_)),
        "the new id must resolve to the renamed row"
    );
    assert!(
        !matches!(seat_turn(&after, "old-model"), StartAnswer::Launch(_)),
        "the old id launches no row on its own anymore"
    );
}
