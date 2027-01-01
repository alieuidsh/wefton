//! Render host receipts for this commit. A policy, a worker claim and a
//! trial on the base say nothing about which commands actually started.
use std::collections::BTreeMap;
use wefton_contracts::review_wait::{HIDDEN_FACT_KEY, HiddenFact, escape_name};
use wefton_feature_ports::main_ref::promoted_tip_for_report;
use wefton_feature_ports::required_checks::{self as checks, number, object, string};
use wefton_foundation::core_error::JsonValue;
use wefton_foundation::next_command::PrintedCommand;
use wefton_state_ports::store::{StorePort, StoredRecord};

const UNAVAILABLE: &str = "check evidence unavailable";

type Fields = BTreeMap<String, JsonValue>;

fn rows<'a>(fields: &'a Fields, key: &str) -> impl Iterator<Item = &'a Fields> {
    let items = match fields.get(key) {
        Some(JsonValue::Array(items)) => items.as_slice(),
        _ => &[],
    };
    items[items.len().saturating_sub(64)..]
        .iter()
        .filter_map(object)
}

fn command(row: &Fields) -> Option<String> {
    let facts = checks::row_facts(row);
    // A synthetic failure, a skipped target and a refused launch do not
    // count. A script that reported a missing prerequisite did start.
    if string(row, "runId")?.is_empty()
        || (facts.infra_error || facts.spawn_error.is_some())
            && !facts
                .spawn_error
                .as_deref()
                .is_some_and(|s| s.starts_with("exit "))
        || facts.exit_code.is_none() && !facts.timed_out && facts.limit.is_none()
    {
        return None;
    }
    let name = string(row, "name")?;
    let JsonValue::Array(argv) = row.get("argv")? else {
        return None;
    };
    let mut words = Vec::new();
    for arg in argv.iter().take(20) {
        let JsonValue::String(word) = arg else {
            return None;
        };
        words.push(wefton_foundation::next_command::quote(word));
    }
    let mut command = words.join(" ");
    if command.is_empty() {
        return None;
    }
    if !name.starts_with("acceptance.") && name != "test" {
        command = format!("{name} ({command})");
    }
    match checks::check_outcome("", &facts) {
        checks::CheckOutcome::Passed => {}
        checks::CheckOutcome::Failed { code } => command.push_str(&format!(" (exit {code})")),
        _ => command.push_str(" (unfinished)"),
    }
    Some(command)
}

#[derive(Default)]
struct Summary {
    ran: Vec<String>,
    project_checks: Vec<String>,
    reviewers: Vec<String>,
    hidden: Vec<HiddenFact>,
    failed: bool,
}

/// The joined fact of shown rows with whether one of them failed. One
/// function for every surface that renders check rows.
pub(crate) fn hidden_from_rows(rows: &[&Fields]) -> Option<(HiddenFact, bool)> {
    let fact = HiddenFact::join(
        rows.iter()
            .filter_map(|row| row.get(HIDDEN_FACT_KEY).and_then(HiddenFact::from_json)),
    )?;
    if fact.total == 0 {
        return None;
    }
    let failed = rows.iter().any(|row| {
        matches!(
            checks::check_outcome("", &checks::row_facts(row)),
            checks::CheckOutcome::Failed { .. }
        )
    });
    Some((fact, failed))
}

impl Summary {
    fn report(&mut self, task: &Fields, tip: &str) {
        if tip.is_empty() || string(task, "tip") != Some(tip) {
            return;
        }
        if let Some(receipt) = checks::current_evidence(task)
            && string(receipt, checks::acceptance::COMMIT)
                .or_else(|| string(receipt, "checkedCommit"))
                == Some(tip)
        {
            let shown: Vec<_> = rows(task, "checks")
                .filter_map(|row| command(row).map(|cmd| (row, cmd)))
                .collect();
            for (row, cmd) in &shown {
                if !self.ran.contains(cmd) {
                    self.ran.push(cmd.clone());
                    if let Some(name) = string(row, "name") {
                        self.project_checks.push(name.to_owned());
                    }
                }
            }
            let at: Vec<_> = shown.iter().map(|(row, _)| *row).collect();
            if let Some((fact, failed)) = hidden_from_rows(&at) {
                self.hidden.push(fact);
                self.failed |= failed;
            }
        }
        for review in rows(task, "reviews") {
            if number(review, "reportRevision") == Some(checks::revision(task))
                && string(review, "reviewedOid") == Some(tip)
                && let Some(who) = string(review, "reviewerAgentId").filter(|who| !who.is_empty())
            {
                let label = if string(review, "entrySource") == Some("host") {
                    format!("{who} (manual entry on host)")
                } else {
                    who.to_owned()
                };
                if !self.reviewers.contains(&label) {
                    self.reviewers.push(label);
                }
            }
        }
    }

    fn line(&self, tip: &str) -> String {
        let people = self.reviewers.join(", ");
        let review = if people.is_empty() {
            String::new()
        } else {
            format!("; reviewed by {people}")
        };
        let message = if !self.ran.is_empty() {
            format!("ran {} on {tip}{review}", self.ran.join(", "))
        } else if !people.is_empty() {
            format!("nothing was run{review} on {tip}")
        } else {
            "nothing was run and nobody reviewed it".into()
        };
        plain(&message)
    }
}

fn plain(message: &str) -> String {
    wefton_contracts::outside_text::OutsideText::new(message).plain_for_person(
        &wefton_foundation::redact::held_value_registry(),
        wefton_contracts::outside_text::PersonStyle::OneLine,
        4096,
    )
}

/// One sentence after the capped line: the count, the first three names,
/// and where the whole text stands. Nothing when no run hid a file.
fn hidden_sentence(summary: &Summary, id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    let fact = HiddenFact::join(summary.hidden.iter().cloned())?;
    let names: Vec<_> = fact
        .paths
        .iter()
        .take(3)
        .map(|(path, _)| escape_name(path))
        .collect();
    let show = PrintedCommand::wefton(&["task", "show"]).arg(id);
    let failed = if summary.failed {
        " The failure may come from them."
    } else {
        ""
    };
    Some(format!(
        "{} tracked file(s) in these runs read as empty holders ({}); the whole notice stands at `{show}`.{failed}",
        fact.total,
        names.join(", ")
    ))
}

fn with_sentence(line: String, summary: &Summary, id: &str) -> String {
    match hidden_sentence(summary, id) {
        Some(sentence) => format!("{line}. {sentence}"),
        None => line,
    }
}

pub(crate) fn task(task: &StoredRecord) -> String {
    let mut summary = Summary::default();
    let tip = string(&task.fields, "tip").unwrap_or_default();
    summary.report(&task.fields, tip);
    with_sentence(summary.line(tip), &summary, &task.id)
}

/// Show only this task's evidence beside the gate on its published stack.
/// Never include another member's report in a worker's task view.
pub(crate) fn task_view(store: &dyn StorePort, row: &StoredRecord) -> String {
    let Some(id) = string(&row.fields, "integratedBatch") else {
        return task(row);
    };
    let Ok(Some(batch)) = store.get(wefton_review::integration_queue::BATCHES, id) else {
        return format!("{}. Promotion evidence unavailable", task(row));
    };
    let Some(tip) = promoted_tip_for_report(row, &batch) else {
        return task(row);
    };
    let mut summary = Promotion::default();
    summary.member(row, tip);
    summary.finish(store, &batch, tip, Some(&row.id))
}

#[derive(Default)]
pub(crate) struct Promotion {
    landed: Summary,
    sources: Vec<String>,
    notices: Vec<String>,
}

impl Promotion {
    /// The caller has matched the publication binding against this report.
    pub(crate) fn member(&mut self, row: &StoredRecord, tip: &str) {
        let source = string(&row.fields, "tip").unwrap_or_default();
        let mut shown = Summary::default();
        shown.report(&row.fields, source);
        if let Some(notice) = hidden_sentence(&shown, &row.id) {
            self.notices.push(notice);
        }
        if source == tip {
            self.landed.report(&row.fields, tip);
        } else {
            self.sources
                .push(format!("{} at {source}: {}", row.id, shown.line(source)));
        }
    }

    fn resolution(&mut self, row: &StoredRecord, tip: &str, task_view: bool) {
        if task_view {
            // A task view must not disclose the resolution task's paths.
            self.landed.report(&row.fields, tip);
        } else {
            self.member(row, tip);
        }
    }

    pub(crate) fn finish(
        mut self,
        store: &dyn StorePort,
        batch: &StoredRecord,
        tip: &str,
        landed_id: Option<&str>,
    ) -> String {
        // A resolution has its own review on the stack, separate from
        // every member review. A check with no completed attempt is skipped.
        if let Some(id) = string(&batch.fields, "resolutionTask") {
            let Ok(Some(row)) = store.get("tasks", id) else {
                return UNAVAILABLE.into();
            };
            if string(&row.fields, "resolutionBatch") != Some(&batch.id)
                || row.fields.get("projectId") != batch.fields.get("projectId")
                || string(&row.fields, "tip") != Some(tip)
            {
                return UNAVAILABLE.into();
            }
            self.resolution(&row, tip, landed_id.is_some());
        }
        let landed = &mut self.landed;
        for row in rows(&batch.fields, "checks") {
            if string(row, "tip") == Some(tip)
                && let Some(name) = string(row, "id")
                && !landed.project_checks.iter().any(|seen| seen == name)
                && rows(row, "evidence")
                    .any(|run| run.get("complete") == Some(&JsonValue::Bool(true)))
            {
                landed.ran.push(format!("project check {name}"));
            }
        }
        if self.sources.is_empty() {
            return append_notices(landed.line(tip), &self.notices);
        }
        let action = match (batch.fields.get("members"), string(&batch.fields, "base")) {
            (Some(JsonValue::Array(ids)), Some(base)) if ids.len() == 1 => {
                format!("Replayed onto {base} as {tip}")
            }
            _ => format!("Combined in {tip}"),
        };
        let checks = if landed.ran.is_empty() {
            "no checks recorded".into()
        } else {
            format!("ran {} on {tip}", landed.ran.join(", "))
        };
        let review = if landed.reviewers.is_empty() {
            "no review recorded for the landed commit".into()
        } else {
            format!("reviewed by {} on {tip}", landed.reviewers.join(", "))
        };
        let line = plain(&format!(
            "{action}. No separate acceptance rerun recorded. On the landed commit, {checks}, {review}. Before integration: {}",
            self.sources.join(". ")
        ));
        append_notices(line, &self.notices)
    }
}

fn append_notices(mut line: String, notices: &[String]) -> String {
    for notice in notices {
        line.push_str(". ");
        line.push_str(notice);
    }
    line
}

pub(crate) fn promotion(store: &dyn StorePort, batch: &str, tip: &str) -> String {
    use wefton_review::integration_queue::{BATCHES, batch_id};
    let Ok(Some(batch)) = store.get(BATCHES, &batch_id(batch)) else {
        return UNAVAILABLE.into();
    };
    let Some(JsonValue::Array(members)) = batch.fields.get("members") else {
        return UNAVAILABLE.into();
    };
    if members.is_empty() || members.len() > 64 {
        return UNAVAILABLE.into();
    }
    let mut summary = Promotion::default();
    for member in members {
        let JsonValue::String(id) = member else {
            return UNAVAILABLE.into();
        };
        let Ok(Some(row)) = store.get("tasks", id) else {
            return UNAVAILABLE.into();
        };
        if promoted_tip_for_report(&row, &batch) != Some(tip) {
            return UNAVAILABLE.into();
        }
        summary.member(&row, tip);
    }
    // Each source's notice stands after the capped combined line.
    summary.finish(store, &batch, tip, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_current_runs_and_reviewers_are_named() {
        let fields=wefton_storage::st_state_files::parse_json_text(&json!({
            "tip":"now","reportRevision":2,
            "reviews":[{"reviewedOid":"now","reviewerAgentId":"alice","reportRevision":2},{"reviewedOid":"old","reviewerAgentId":"bob","reportRevision":2}],
            "runnerEvidence":{"checkedCommit":"now","reportRevision":2},
            "checks":[{"name":"test","runId":"real","argv":["make","test"],"exitCode":0},
                {"name":"fake","argv":["invented"],"exitCode":0},
                {"name":"skip","argv":["absent"],"runId":"refused","infraError":true}]
        }).to_string()).unwrap();
        let JsonValue::Object(mut fields) = fields else {
            unreachable!()
        };
        let render = |fields: &Fields| {
            let mut summary = Summary::default();
            summary.report(fields, "now");
            summary.line("now")
        };
        assert_eq!(render(&fields), "ran make test on now; reviewed by alice");
        if let Some(JsonValue::Object(evidence)) = fields.get_mut("runnerEvidence") {
            evidence.insert("checkedCommit".into(), JsonValue::String("old".into()));
        }
        assert_eq!(render(&fields), "nothing was run; reviewed by alice on now");
        if let Some(JsonValue::Array(reviews)) = fields.get_mut("reviews")
            && let JsonValue::Object(row) = &mut reviews[0]
        {
            row.insert("entrySource".into(), JsonValue::String("host".into()));
        }
        assert_eq!(
            render(&fields),
            "nothing was run; reviewed by alice (manual entry on host) on now"
        );
        fields.insert("reportRevision".into(), JsonValue::Null);
        assert_eq!(render(&fields), "nothing was run and nobody reviewed it");
    }

    fn hidden_task(id: &str, exit_code: i64) -> StoredRecord {
        use wefton_contracts::review_wait::{HIDDEN_FACT_KEY, HiddenFact, HiddenKind};
        let fact = HiddenFact {
            paths: vec![
                (".env.test".to_string(), HiddenKind::BuiltInRule),
                ("a\nb".to_string(), HiddenKind::BuiltInRule),
            ],
            total: 2,
            own_total: 0,
            builtin_total: 2,
        };
        let fields = wefton_storage::st_state_files::parse_json_text(
            &serde_json::json!({
                "tip": "now", "reportRevision": 2,
                "runnerEvidence": {"checkedCommit": "now", "reportRevision": 2},
                "checks": [{"name": "test", "runId": "real",
                    "argv": ["test", "-e", ".env.test"], "exitCode": exit_code}],
            })
            .to_string(),
        )
        .unwrap();
        let JsonValue::Object(mut fields) = fields else {
            unreachable!()
        };
        if let Some(JsonValue::Array(rows)) = fields.get_mut("checks")
            && let JsonValue::Object(row) = &mut rows[0]
        {
            row.insert(HIDDEN_FACT_KEY.into(), fact.to_json());
        }
        StoredRecord {
            id: id.into(),
            version: 1,
            fields,
        }
    }

    #[test]
    fn hidden_sentence_stands_once_after_the_capped_line() {
        let shown = task(&hidden_task("t-hidden", 0));
        assert!(
            shown.starts_with("ran test -e .env.test on now. "),
            "{shown}"
        );
        assert!(
            shown.contains("2 tracked file(s) in these runs read as empty holders"),
            "{shown}"
        );
        assert!(shown.contains("\".env.test\", \"a\\nb\""), "{shown}");
        assert!(shown.contains("`wefton task show t-hidden`"), "{shown}");
        assert!(!shown.contains("may come from them"), "{shown}");
        assert_eq!(shown.matches("empty holders").count(), 1, "{shown}");
    }

    #[test]
    fn hidden_sentence_names_a_failed_run_and_absent_fact_prints_as_before() {
        let shown = task(&hidden_task("t-red", 3));
        assert!(
            shown.contains("(exit 3) on now. 2 tracked file(s)"),
            "{shown}"
        );
        assert!(shown.contains("The failure may come from them."), "{shown}");
        let mut plain_task = hidden_task("t-plain", 0);
        if let Some(JsonValue::Array(rows)) = plain_task.fields.get_mut("checks")
            && let JsonValue::Object(row) = &mut rows[0]
        {
            row.remove(HIDDEN_FACT_KEY);
        }
        assert_eq!(
            task(&plain_task),
            "ran test -e .env.test on now",
            "no fact: byte for byte as before"
        );
    }

    #[test]
    fn promotion_on_the_source_tip_keeps_the_hidden_notice() {
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: std::path::PathBuf::new(),
                lock_timeout: std::time::Duration::from_secs(1),
                max_cache_bytes: 0,
            });
        let row = hidden_task("t-hidden", 0);
        let mut summary = Promotion::default();
        summary.member(&row, "now");
        let batch = StoredRecord {
            id: "b".into(),
            version: 1,
            fields: BTreeMap::new(),
        };
        let shown = summary.finish(&store, &batch, "now", None);
        assert!(shown.contains("empty holders"), "{shown}");
    }

    #[test]
    fn combined_promotion_keeps_notices_after_the_cap() {
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: std::path::PathBuf::new(),
                lock_timeout: std::time::Duration::from_secs(1),
                max_cache_bytes: 0,
            });
        let mut summary = Promotion::default();
        summary.member(&hidden_task("t-hidden", 0), "new-tip");
        summary.sources.insert(0, "x".repeat(5000));
        let batch = StoredRecord {
            id: "b".into(),
            version: 1,
            fields: BTreeMap::new(),
        };
        let shown = summary.finish(&store, &batch, "new-tip", None);
        assert!(shown.contains("empty holders"), "{shown}");
        assert_eq!(shown.matches("empty holders").count(), 1);
    }

    #[test]
    fn task_view_does_not_name_resolution_task_files() {
        let mut summary = Promotion::default();
        summary.resolution(&hidden_task("resolution", 0), "now", true);
        assert!(summary.notices.is_empty());
        summary.resolution(&hidden_task("resolution", 0), "now", false);
        assert_eq!(summary.notices.len(), 1);
    }
}
