//! A batch with no project check: when one task's work may still pass, and
//! what is written about it.

use super::*;

const NOTE: &str = "replayed onto a newer main, no project check was run after it / \
                    已重放到較新的主分支，之後未執行任何專案檢查";
fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

/// Whether the landed tree holds a file that is neither main's nor the reviewed
/// one: there both changes were put together, and nobody has seen the result.
fn same_files(
    repo: &Repo,
    git: &Git<'_>,
    main: &str,
    reviewed: &str,
    landed: &str,
) -> Option<bool> {
    let changed = |side: &str| -> Option<std::collections::BTreeSet<String>> {
        let out = git.stdout(
            &repo.path,
            &["diff", "--name-only", "--no-renames", side, landed],
        )?;
        Some(out.lines().map(str::to_owned).collect())
    };
    Some(!changed(main)?.is_disjoint(&changed(reviewed)?))
}

/// What lets a batch pass with no project check: it holds one task, nothing
/// had to be resolved, and either no file mixes its change with one of main or
/// the leader (or the user) promotes it on their own word.
/// `None` means a check is needed.
pub(super) fn pass_without_check(
    repo: &Repo,
    git: &Git<'_>,
    batch: &StoredRecord,
    stacked_tip: &str,
    word: Option<(&str, &str)>,
) -> Option<JsonValue> {
    let one = |name: &str| match super::strings_field(batch, name).as_slice() {
        [value] => Some(value.clone()),
        _ => None,
    };
    one("members")?;
    if matches!(batch.fields.get("resolutions"), Some(JsonValue::Object(r)) if !r.is_empty()) {
        return None;
    }
    let (from, reviewed, main) = (
        one("memberBases")?,
        one("reviewedOids")?,
        field(batch, "base")?,
    );
    // Work that already contains main is moved onto nothing: it lands as it
    // was reviewed. A replayed commit is moved by definition: even a main
    // rewound out-of-band cannot make a new tip land "as reviewed".
    let moved = stacked_tip != reviewed
        || (from != main
            && !git.ok(
                &repo.path,
                &["merge-base", "--is-ancestor", main, &reviewed],
            ));
    if word.is_none() && moved && same_files(repo, git, main, &reviewed, stacked_tip) != Some(false)
    {
        return None;
    }
    let mut fields = BTreeMap::from([
        ("tip".to_owned(), text(stacked_tip)),
        ("moved".to_owned(), JsonValue::Bool(moved)),
    ]);
    if let Some((actor, reason)) = word {
        let held = wefton_foundation::redact::held_value_registry();
        let reason = wefton_contracts::outside_text::OutsideText::new(reason).plain_for_person(
            &held,
            wefton_contracts::outside_text::PersonStyle::OneLine,
            480,
        );
        fields.insert("by".to_owned(), text(actor));
        fields.insert("reason".to_owned(), text(&reason));
    }
    Some(JsonValue::Object(fields))
}

/// The task already names the batch. Keep the extra detail for moved
/// work or a leader's exception.
pub(super) fn record_of(batch: &StoredRecord) -> Option<BTreeMap<String, JsonValue>> {
    let Some(JsonValue::Object(record)) = batch.fields.get("unchecked") else {
        return None;
    };
    (record.get("moved") == Some(&JsonValue::Bool(true)) || record.contains_key("by"))
        .then(|| record.clone())
}

/// The sentence a promotion's answer and the leader's notice carry.
pub(crate) fn note_of(batch: &StoredRecord) -> Option<String> {
    use wefton_feature_ports::required_checks::{object, string};
    let record = object(batch.fields.get("unchecked")?)?;
    let skipped = match batch.fields.get("checks") {
        Some(JsonValue::Array(checks)) => checks
            .iter()
            .filter_map(object)
            .filter(|check| string(check, "outcome") == Some("not_run_here"))
            .filter_map(|check| string(check, "id"))
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    };
    let what = if record.get("moved") == Some(&JsonValue::Bool(true)) {
        NOTE
    } else {
        "no project check was run / 未執行任何專案檢查"
    };
    let by = match (record.get("by"), record.get("reason")) {
        (Some(JsonValue::String(by)), Some(JsonValue::String(reason))) => {
            format!(" On the word of {by}: {reason} / 由 {by} 決定：{reason}")
        }
        _ => String::new(),
    };
    if !skipped.is_empty() {
        return Some(format!(
            "Required checks not run here: {skipped}. / 未在此執行的必要檢查：{skipped}。{by}"
        ));
    }
    let hint = wefton_feature_ports::required_checks::set_hint(
        field(batch, "projectId").unwrap_or("<id>"),
    );
    Some(format!("{what}. {hint}{by}"))
}

/// What the promotion says about `batch_name`, for its own answer.
pub(crate) fn note_for(
    state: &dyn StatePorts,
    project: &str,
    batch_name: &str,
) -> Result<Option<String>, WeftonError> {
    let reference = if batch_name.starts_with("refs/") {
        batch_name.to_owned()
    } else {
        format!("refs/heads/integration/{batch_name}")
    };
    Ok(
        wefton_review::integration_queue::load_batch(state, project, &reference)?
            .and_then(|batch| note_of(&batch)),
    )
}
