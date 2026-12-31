use super::{Fields, Finding, FindingFault, Grader, get_opt_u64, json_opt_u64, json_string};
use wefton_foundation::core_error::JsonValue;
use wefton_review_rules::review_directives::{Verdict, directive_lines_of};

const FAIL_KEYS: [&str; 6] = [
    "primary_class",
    "side",
    "evidence",
    "rule",
    "diagnosis",
    "filled_by",
];

const FAIL_RECORD_CLASSES: [&str; 12] = [
    "test-weak",
    "edge-case",
    "doc-mismatch",
    "process",
    "spec-gap",
    "brief-gap",
    "scope/authz",
    "budget",
    "reviewer-error",
    "stale-base",
    "map",
    "other",
];
const REVIEWER_SIDES: [&str; 8] = [
    "worker_model",
    "brief",
    "harness",
    "environment",
    "vendor_policy",
    "both",
    "none",
    "unknown",
];

fn reviewer_failure(summary: &str) -> Option<(&'static str, &'static str, String)> {
    let lines = directive_lines_of(summary);
    let mut lines = lines.iter().filter_map(|line| {
        line.trim_start()
            .strip_prefix("FAILREC")
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    });
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let (class, rest) = line.strip_prefix(" class=")?.split_once(" side=")?;
    let (side, evidence) = rest.split_once(" evidence=")?;
    let class = FAIL_RECORD_CLASSES
        .into_iter()
        .find(|candidate| *candidate == class)?;
    let side = REVIEWER_SIDES
        .into_iter()
        .find(|candidate| *candidate == side)?;
    let (reference, quote) = evidence
        .trim()
        .split_once(' ')
        .unwrap_or((evidence.trim(), ""));
    let quote = quote.trim();
    let held = wefton_foundation::redact::held_value_registry();
    let evidence = if quote.is_empty() {
        let (prefix, id) = reference.split_once(['_', '-', ':'])?;
        if !matches!(prefix, "audit" | "evt" | "event")
            || id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        wefton_foundation::redact::scrub_secrets(reference, &held)
    } else {
        let (file, line) = reference.rsplit_once(':')?;
        if file.is_empty()
            || line.parse::<u64>().ok().filter(|line| *line > 0).is_none()
            || quote.len() > 200
            || reference.chars().any(char::is_whitespace)
        {
            return None;
        }
        let quote = wefton_foundation::redact::scrub_secrets(quote, &held);
        format!(
            "{} {}",
            wefton_foundation::redact::scrub_secrets(reference, &held),
            &quote[..quote.floor_char_boundary(200)]
        )
    };
    Some((
        if side == "unknown" { "other" } else { class },
        side,
        evidence,
    ))
}

pub(crate) fn failure(
    class: &str,
    side: &str,
    evidence: JsonValue,
    diagnosis: &str,
    filled_by: &str,
) -> Fields {
    FAIL_KEYS
        .into_iter()
        .zip([
            json_string(class),
            json_string(side),
            evidence,
            json_string("earliest-unrecovered"),
            json_string(diagnosis),
            json_string(filled_by),
        ])
        .map(|(key, value)| (key.into(), value))
        .collect()
}

fn unknown(filled_by: &str) -> Fields {
    failure(
        "other",
        "unknown",
        JsonValue::Null,
        "UNCONFIRMED",
        filled_by,
    )
}

pub(crate) fn read(fields: &Fields, verdict: &Verdict) -> Fields {
    if verdict == &Verdict::Pass {
        return fields
            .get("pass_receipt")
            .map_or_else(Fields::new, |receipt| {
                Fields::from([("pass_receipt".into(), receipt.clone())])
            });
    }
    if !FAIL_KEYS.iter().all(|key| fields.contains_key(*key)) {
        return unknown("code");
    }
    FAIL_KEYS
        .into_iter()
        .map(|key| (key.to_owned(), fields[key].clone()))
        .collect()
}

fn side_of(fault: &FindingFault) -> &'static str {
    match fault {
        FindingFault::Worker => "worker_model",
        FindingFault::Brief => "brief",
        FindingFault::Both => "both",
        FindingFault::None => "none",
        FindingFault::Unknown => "unknown",
    }
}

pub(crate) fn build(
    review: &crate::review_record::StoredReview,
    findings: &[Finding],
    grader: &Grader,
    task_id: Option<&str>,
    round: u32,
    cell: Option<(&str, &str, &str)>,
    task: Option<&Fields>,
) -> Fields {
    if review.verdict == Verdict::Fail {
        if let Some(task) = task
            && let Some(JsonValue::Object(runner)) = task.get("runnerFailure")
            && get_opt_u64(runner, "reportRevision").ok().flatten() == Some(review.report_revision)
            && let Some(JsonValue::Object(cause)) = runner.get("cause")
        {
            return read(cause, &Verdict::Fail);
        }
        if grader == &Grader::Code {
            if review.checks.iter().any(|check| check.exit_code != 0) {
                let evidence = format!(
                    "{}:{} `check returned a nonzero exit code`",
                    file!(),
                    line!()
                );
                return failure(
                    "process",
                    "worker_model",
                    json_string(&evidence),
                    "confirmed",
                    "code",
                );
            }
            if let Some(finding) = findings.first() {
                let evidence = format!("{} {}", finding.location, finding.quote);
                let line = format!(
                    "FAILREC class={} side={} evidence={evidence}",
                    finding.root_cause_class,
                    side_of(&finding.fault)
                );
                if let Some((class, side, evidence)) = reviewer_failure(&line) {
                    return failure(class, side, json_string(&evidence), "confirmed", "code");
                }
            }
            return unknown("code");
        }
        return review
            .summary
            .as_deref()
            .and_then(reviewer_failure)
            .map_or_else(
                || unknown("reviewer"),
                |(class, side, evidence)| {
                    failure(class, side, json_string(&evidence), "reported", "reviewer")
                },
            );
    }

    let cell = cell.map_or(JsonValue::Null, |(runtime, model, effort)| {
        json_string(&format!("{runtime}|{model}|{effort}"))
    });
    let mut receipt: Fields = [
        "tier",
        "unit_type",
        "tokens_in",
        "tokens_out",
        "cost_units",
        "wall_s",
        "tool_calls_by_kind",
        "skills_loaded",
        "detector_hits",
        "audit_result",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), JsonValue::Null))
    .collect();
    if let Some(JsonValue::String(tier)) = task.and_then(|task| task.get("tier")) {
        receipt.insert("tier".into(), json_string(tier));
    }
    let task_round = task_id.map(|_| u64::from(round));
    let task_id = task_id.map_or(JsonValue::Null, json_string);
    receipt.extend([
        ("task_id".into(), task_id),
        ("cell".into(), cell),
        (
            "rounds_to_pass".into(),
            json_opt_u64(task_round.map(|round| round + 1)),
        ),
        ("rework_count".into(), json_opt_u64(task_round)),
        ("reviewer_catch".into(), json_string("unconfirmed")),
    ]);
    Fields::from([("pass_receipt".into(), JsonValue::Object(receipt))])
}
