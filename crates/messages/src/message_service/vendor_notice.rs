//! One notice to the leader when one vendor becomes several, or the other way.
//! 可用廠商由一家變多家（或相反）時，通知負責人一次。

use std::collections::{BTreeMap, BTreeSet};

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{JsonValue, WeftonError};

use super::MessageServiceFacade;

const FIELD: &str = "vendorsSeen";

fn words(value: Option<&JsonValue>) -> BTreeSet<String> {
    match value {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn text_of(vendors: &BTreeSet<String>, mode: &str, project: &str) -> (String, String) {
    let list = vendors.iter().cloned().collect::<Vec<_>>().join(", ");
    let (now_en, now_zh, advice) = if vendors.len() > 1 {
        (
            "several vendors can work now",
            "現在有多家廠商可用",
            "standard",
        )
    } else {
        (
            "only one vendor can work now",
            "現在只有一家廠商可用",
            "t3-only",
        )
    };
    let command = wefton_foundation::next_command::PrintedCommand::wefton(&[
        "settings",
        "set",
        "review.mode",
        advice,
    ])
    .flag("project", project);
    (
        format!(
            "{now_en} ({list}). The review mode in force is {mode} (not changed). Talk with the person about it again; the advice now is {advice}. Change it with `{command}`"
        ),
        format!(
            "{now_zh}（{list}）。現行審查模式為 {mode}（沒有變動）。請再和使用者討論；目前建議 {advice}。以 `{command}` 變更"
        ),
    )
}

/// A vendor counts once one of its runtimes was seen able to work. A vendor
/// signed out while its runtime stays admitted still changes what can work
/// now, so the leader hears the fall to one (and the return); a sign-in
/// that was never finished never counts.
pub(super) fn note(
    service: &MessageServiceFacade,
    project: &str,
    from: &str,
    admitted: &[String],
    working: &[String],
) -> Result<(), WeftonError> {
    let state = service._query.global_state();
    let Some(record) = state.store().get("projects", project)? else {
        return Ok(());
    };
    let stored = record.fields.get(FIELD);
    let before = words(stored);
    // What can work now is the working set itself: a previously seen
    // vendor that stays admitted but signs out leaves it, so the 1-to-N
    // and N-to-1 transitions fire on sign-out too, not only on admission.
    let now: BTreeSet<String> = working
        .iter()
        .filter(|vendor| admitted.contains(vendor))
        .cloned()
        .collect();
    if now.is_empty() || now == before {
        return Ok(());
    }
    let list = JsonValue::Array(now.iter().cloned().map(JsonValue::String).collect());
    let keep = |list: &JsonValue| -> Result<(), WeftonError> {
        state
            .store()
            .update("projects", project, None, &mut |row| {
                row.fields.insert(FIELD.into(), list.clone());
                Ok(Some(row.clone()))
            })?;
        Ok(())
    };
    let changed = !before.is_empty() && (before.len() > 1) != (now.len() > 1);
    if !changed {
        // No notice to send: the new observation is kept at once.
        keep(&list)?;
        return Ok(());
    }
    // The leader hears the 1-to-N and N-to-1 transitions once. The stored
    // observation is kept only after the notice went out: a notice that
    // cannot go out now (no leader yet, the sender is the leader, or the
    // send fails) leaves the old observation behind, so the next event
    // tries again and the leader that comes still hears it.
    let project_store = state.project_store(project)?;
    let Some(leader) = project_store
        .list("agents", &|row| {
            matches!(row.fields.get("projectId"), Some(JsonValue::String(id)) if id == project)
                && matches!(row.fields.get("role"), Some(JsonValue::String(role)) if role == "leader")
                && !matches!(row.fields.get("status"), Some(JsonValue::String(s)) if s == "RETIRED")
        })?
        .into_iter()
        .map(|row| row.id)
        .next()
    else {
        return Ok(());
    };
    if leader == from {
        return Ok(());
    }
    let policy = record
        .fields
        .get("policy")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let mode = wefton_mods::effective_review(&policy).mode;
    let (en, zh) = text_of(&now, &mode, project);
    let key = format!("vendors:{project}:{}:{}", record.version, now.len());
    if service
        .send(&EnvelopeInput {
            project_id: project.into(),
            from: from.into(),
            to: leader,
            message_type: MessageType::Info,
            body: BTreeMap::from([("text".into(), JsonValue::String(format!("{en} / {zh}")))]),
            idempotency_key: key.clone(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: Some(key),
            context_policy: None,
        })
        .is_err()
    {
        return Ok(());
    }
    keep(&list)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn vendor_notice_project_round_trips_through_shell() {
        let vendors = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
        let project = "-p; $(printf injected >&2) 'x'";
        let (en, zh) = text_of(&vendors, "standard", project);
        for text in [en, zh] {
            let command = text.split('`').nth(1).unwrap();
            let script = format!("wefton() {{ printf '%s\\n' \"$@\"; }}\n{command}");
            let output = wefton_testkit::command_from("sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            assert!(output.status.success());
            assert!(output.stderr.is_empty());
            let argv: Vec<String> = String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_owned)
                .collect();
            assert_eq!(
                argv,
                [
                    "settings".to_owned(),
                    "set".to_owned(),
                    "review.mode".to_owned(),
                    "standard".to_owned(),
                    format!("--project={project}"),
                ]
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn vendor_notice_newline_project_runs_with_the_true_value() {
        let vendors = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
        let project = "-p; $(printf injected >&2) 'x'\nnext";
        let (en, zh) = text_of(&vendors, "standard", project);
        for text in [en, zh] {
            let command = text.split('`').nth(1).unwrap();
            assert!(!command.contains('\n'), "{text}");
            assert!(command.contains("$(printf"), "{text}");
            let script = format!("wefton() {{ printf '%s\\0' \"$@\"; }}\n{command}");
            let output = wefton_testkit::command_from("sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            assert!(output.status.success(), "{text}");
            assert!(output.stderr.is_empty(), "{text}");
            let mut argv: Vec<&[u8]> = output.stdout.split(|byte| *byte == 0).collect();
            assert_eq!(argv.pop(), Some([].as_slice()));
            let expected = [
                "settings".to_owned(),
                "set".to_owned(),
                "review.mode".to_owned(),
                "standard".to_owned(),
                format!("--project={project}"),
            ];
            assert_eq!(
                argv,
                expected
                    .iter()
                    .map(|word| word.as_bytes())
                    .collect::<Vec<_>>(),
                "{text}"
            );
        }
    }

    #[test]
    fn vendor_notice_quotes_project_in_both_languages() {
        let vendors = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
        let (en, zh) = text_of(&vendors, "standard", "-p; touch injected");
        for text in [en, zh] {
            assert!(text.contains("--project='-p; touch injected'"), "{text}");
        }
    }
}
