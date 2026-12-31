//! Render host receipts for this commit. A policy, a worker claim and a
//! trial on the base say nothing about which commands actually started.
use std::collections::BTreeMap;
use wefton_feature_ports::required_checks::{self as checks, number, object, string};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{StorePort, StoredRecord};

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
            for row in rows(task, "checks") {
                if let Some(cmd) = command(row)
                    && !self.ran.contains(&cmd)
                {
                    self.ran.push(cmd);
                    if let Some(name) = string(row, "name") {
                        self.project_checks.push(name.to_owned());
                    }
                }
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
            format!("nothing was run{review}")
        } else {
            "nothing was run and nobody reviewed it".into()
        };
        wefton_contracts::outside_text::OutsideText::new(&message).plain_for_person(
            &wefton_foundation::redact::held_value_registry(),
            wefton_contracts::outside_text::PersonStyle::OneLine,
            4096,
        )
    }
}

pub(crate) fn task(task: &StoredRecord) -> String {
    let mut summary = Summary::default();
    let tip = string(&task.fields, "tip").unwrap_or_default();
    summary.report(&task.fields, tip);
    summary.line(tip)
}

/// Gate receipts identify checks by name on the stacked commit. A skipped
/// check has no attempts. Do not attribute runs on member tips to a merge.
pub(crate) fn promotion(store: &dyn StorePort, batch: &str, tip: &str) -> String {
    use wefton_review::integration_queue::{BATCHES, batch_id};
    let Ok(Some(batch)) = store.get(BATCHES, &batch_id(batch)) else {
        return "check evidence unavailable".into();
    };
    let mut summary = Summary::default();
    if let Some(JsonValue::Array(members)) = batch.fields.get("members") {
        for member in members.iter().take(64) {
            let JsonValue::String(id) = member else {
                continue;
            };
            let Ok(Some(task)) = store.get("tasks", id) else {
                return "check evidence unavailable".into();
            };
            summary.report(&task.fields, tip);
        }
    }
    for row in rows(&batch.fields, "checks") {
        if string(row, "tip") == Some(tip)
            && let Some(name) = string(row, "id")
            && !summary.project_checks.iter().any(|seen| seen == name)
            && rows(row, "evidence").any(|run| run.get("complete") == Some(&JsonValue::Bool(true)))
        {
            summary.ran.push(format!("project check {name}"));
        }
    }
    summary.line(tip)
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
        assert_eq!(render(&fields), "nothing was run; reviewed by alice");
        if let Some(JsonValue::Array(reviews)) = fields.get_mut("reviews")
            && let JsonValue::Object(row) = &mut reviews[0]
        {
            row.insert("entrySource".into(), JsonValue::String("host".into()));
        }
        assert_eq!(
            render(&fields),
            "nothing was run; reviewed by alice (manual entry on host)"
        );
        fields.insert("reportRevision".into(), JsonValue::Null);
        assert_eq!(render(&fields), "nothing was run and nobody reviewed it");
    }
}
