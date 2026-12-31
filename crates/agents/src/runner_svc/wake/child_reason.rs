//! Wake children: which messages may start a reviewer seat, and why a child
//! failed (the child's own `error:` line, bilingual, shown to the sender).
use super::*;

pub(super) type Tail = Arc<std::sync::Mutex<Vec<u8>>>;

const TAIL_BYTES: usize = 4_096;
const REASON_CHARS: usize = 300;
const FINAL_REASON_CHARS: usize = 1_200;

/// A reviewer seat runs only a review: its first message is the seat brief,
/// which no review turn can bind. Only a review request (or the correction of
/// its verdict) starts a reviewer turn.
pub(super) fn starts_reviewer_turn(record: &StoredRecord) -> bool {
    matches!(
        record.fields.get("body"),
        Some(JsonValue::Object(body)) if matches!(
            body.get("kind"),
            Some(JsonValue::String(kind)) if kind == "review_request" || kind == "verdict_correction"
        )
    )
}

pub(super) fn keep_tail(tail: &Tail, chunk: &[u8]) {
    if let Ok(mut bytes) = tail.lock() {
        bytes.extend_from_slice(chunk);
        if bytes.len() > TAIL_BYTES {
            let drop = bytes.len() - TAIL_BYTES;
            bytes.drain(..drop);
        }
    }
}

/// The last `error:` line the child printed.
fn last_error(tail: &Tail) -> Option<String> {
    let bytes = tail.lock().ok()?;
    let text = String::from_utf8_lossy(&bytes);
    text.lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("error:"))
        .map(str::to_owned)
}

/// The CLI appends the reason after the error text, which can contain a file name.
pub(super) fn filesystem_refusal(cause: &str) -> bool {
    let Some((_, suffix)) = cause.trim_end().rsplit_once(" (reason=") else {
        return false;
    };
    suffix
        .strip_suffix(')')
        .and_then(|details| details.split_ascii_whitespace().next())
        == Some("EUNSAFE")
}

/// Whether the project itself stops the turn (a link or folder that a person has to change), so
/// that another try would be refused the same way.
pub(super) fn is_final(tail: &Tail) -> bool {
    last_error(tail).is_some_and(|line| {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '='))
            .filter_map(|word| word.strip_prefix("machine_code="))
            .any(|code| wefton_contracts::project_autorun::FINAL_REFUSALS.contains(&code))
    })
}

/// That line without control characters and without credential-shaped text (the result is
/// copied into the BLOCKER and the waiting record, so it goes through the product's secret
/// scrubber). A final refusal keeps its whole text: it holds the way out in two languages.
pub(super) fn reason_of(tail: &Tail) -> Option<String> {
    let line = last_error(tail)?;
    let most = if is_final(tail) || filesystem_refusal(&line) {
        FINAL_REASON_CHARS
    } else {
        REASON_CHARS
    };
    let cleaned: String = line.chars().filter(|c| !c.is_control()).collect();
    let scrubbed = wefton_foundation::redact::scrub_secrets(
        &cleaned,
        &wefton_foundation::redact::held_value_registry(),
    );
    // Keep the bounded suffix even when localized advice precedes it.
    let capped: String = if let Some((message, suffix)) = scrubbed.rsplit_once(" (reason=") {
        let detail = format!(" (reason={suffix}");
        let keep = most.saturating_sub(detail.chars().count());
        message
            .chars()
            .take(keep)
            .chain(detail.chars())
            .take(most)
            .collect()
    } else {
        scrubbed.chars().take(most).collect()
    };
    let capped = capped.trim();
    (!capped.is_empty()).then(|| capped.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_is_the_last_error_line_only() {
        let tail: Tail = Arc::default();
        keep_tail(
            &tail,
            b"Reviewer sessions launch with write access.\nerror: first\nerror: Turn context is unavailable / \xe5\x9b\x9e\xe5\x90\x88 (reason=retained_spawn_refused)\n",
        );
        assert_eq!(
            reason_of(&tail).as_deref(),
            Some("Turn context is unavailable / 回合 (reason=retained_spawn_refused)")
        );
        let none: Tail = Arc::default();
        keep_tail(&none, b"no failure text here\n");
        assert_eq!(reason_of(&none), None);
    }

    #[test]
    fn a_refusal_that_a_person_has_to_change_is_final_and_keeps_its_words() {
        use wefton_contracts::project_autorun::{FINAL_REFUSALS, refusal_text};
        let link = format!(".claude/{}", "deep/".repeat(20));
        for code in FINAL_REFUSALS {
            let text = refusal_text(code, Some(&link), Some("/data/worktrees/p/w1")).unwrap();
            let tail: Tail = Arc::default();
            let line = format!(
                "error: {text} (reason=retained_spawn_refused machine_code={code} path=\"{link}\")\n"
            );
            keep_tail(&tail, line.as_bytes());
            assert!(is_final(&tail), "{code}");
            assert!(reason_of(&tail).unwrap().contains(&text), "{code}");
        }
        for other in [
            "machine_code=project_autorun_link_x",
            "machine_code=launch_deadline",
        ] {
            let tail: Tail = Arc::default();
            keep_tail(&tail, format!("error: x (reason=y {other})\n").as_bytes());
            assert!(!is_final(&tail), "{other}");
        }
    }

    #[test]
    fn fourstart_long_advice_keeps_machine_code_and_phase() {
        let tail = Tail::default();
        let line = format!(
            "error: {} (reason=retained_spawn_refused machine_code=launch_deadline stage=attach)",
            "長".repeat(500)
        );
        keep_tail(&tail, line.as_bytes());
        let why = reason_of(&tail).unwrap();
        assert!(why.ends_with("machine_code=launch_deadline stage=attach)"));
        assert!(why.chars().count() <= REASON_CHARS);
    }

    #[test]
    fn long_model_repair_advice_keeps_the_hold_reason() {
        let tail = Tail::default();
        let detail = " (reason=model_retirement_hold failure_class=model_not_found)";
        keep_tail(
            &tail,
            format!("error: {}{detail}", "長".repeat(500)).as_bytes(),
        );
        let why = reason_of(&tail).unwrap();
        assert!(why.ends_with(detail));
        assert!(why.chars().count() <= REASON_CHARS);
    }

    #[test]
    fn tail_keeps_only_the_end() {
        let tail: Tail = Arc::default();
        keep_tail(&tail, &vec![b'x'; TAIL_BYTES * 2]);
        keep_tail(&tail, b"\nerror: end\n");
        assert_eq!(tail.lock().unwrap().len(), TAIL_BYTES);
        assert_eq!(reason_of(&tail).as_deref(), Some("end"));
    }

    #[test]
    fn reason_redacts_credential_shaped_text_but_keeps_the_rest() {
        // The synthetic secrets are assembled at runtime so this source never
        // holds a credential-shaped literal; prefix and payload meet in format!.
        let pat_prefix = ["gh", "p_"].concat();
        let pat_payload: String = "A".repeat(24);
        let bearer_payload = "abcdef1234567890";
        let line = format!(
            "error: checkout failed marker-keep-me {}{} Bearer {} api_key=super-secret-value\n",
            pat_prefix, pat_payload, bearer_payload
        );
        let tail: Tail = Arc::default();
        keep_tail(&tail, line.as_bytes());
        let reason = reason_of(&tail).expect("reason");
        let full_pat = format!("{pat_prefix}{pat_payload}");
        for secret in [full_pat.as_str(), bearer_payload, "super-secret-value"] {
            assert!(
                !reason.contains(secret),
                "secret value leaked into the reason: {reason}"
            );
        }
        assert!(
            reason.contains("***"),
            "redaction marker is present: {reason}"
        );
        assert!(
            reason.contains("marker-keep-me"),
            "non-secret part of the reason is kept: {reason}"
        );
        assert!(
            reason.contains("checkout failed"),
            "non-secret part of the reason is kept: {reason}"
        );
    }

    #[test]
    fn reason_stays_capped_and_control_free_after_redaction() {
        let tail: Tail = Arc::default();
        keep_tail(&tail, b"error: ok\x07\x1b[31m marker-cap-me\n");
        let reason = reason_of(&tail).expect("reason");
        assert_eq!(reason, "ok[31m marker-cap-me");
        let long: Tail = Arc::default();
        let mut line = String::from("error:");
        line.push_str(&"y".repeat(REASON_CHARS + 50));
        line.push('\n');
        keep_tail(&long, line.as_bytes());
        let reason = reason_of(&long).expect("reason");
        assert_eq!(reason.chars().count(), REASON_CHARS);
    }

    fn message(kind: &str) -> StoredRecord {
        StoredRecord {
            id: "m".into(),
            version: 1,
            fields: BTreeMap::from([(
                "body".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "kind".to_string(),
                    JsonValue::String(kind.into()),
                )])),
            )]),
        }
    }

    #[test]
    fn only_review_messages_start_a_reviewer_turn() {
        assert!(starts_reviewer_turn(&message("review_request")));
        assert!(starts_reviewer_turn(&message("verdict_correction")));
        assert!(!starts_reviewer_turn(&message("task_assign")));
        let mut bare = message("x");
        bare.fields.insert(
            "body".into(),
            JsonValue::Object(BTreeMap::from([(
                "text".into(),
                JsonValue::String("Reviewer seat. Wait for a review assignment.".into()),
            )])),
        );
        assert!(!starts_reviewer_turn(&bare));
    }
}
