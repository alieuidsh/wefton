//! Keeps reviewer remarks: `Finding:` rows (and bare `path:line` remarks, as
//! the reviewer instructions promise) in a verdict summary become structured
//! findings, so `review ledger query` shows them instead of 0 findings.

use super::ledger::{Diagnosis, Finding, FindingFault};

const MAX_ROWS: usize = 32;
const MAX_TEXT: usize = 2000;
const MAX_EVIDENCE: usize = 4000;

fn kept(text: &str, cap: usize) -> String {
    let clean = text.trim();
    if clean.len() <= cap {
        return clean.to_string();
    }
    let marker = format!(
        "… [truncated: {} bytes; full text in review summary]",
        clean.len()
    );
    let room = cap.saturating_sub(marker.len());
    let head: String = clean
        .char_indices()
        .take_while(|(index, ch)| *index + ch.len_utf8() <= room)
        .map(|(_, ch)| ch)
        .collect();
    if head.is_empty() {
        return marker.chars().take(cap).collect();
    }
    format!("{head}{marker}")
}

fn clean(text: &str, cap: usize) -> String {
    let kept = kept(text, cap);
    String::from_utf8_lossy(&wefton_foundation::redact::scrub_bytes(kept.as_bytes())).into_owned()
}

fn severity_of(word: &str) -> Option<&'static str> {
    match word.trim().to_ascii_lowercase().as_str() {
        "must" => Some("blocking"),
        "should" | "nice" => Some("non-blocking"),
        _ => None,
    }
}

fn known_class(class: &str) -> bool {
    matches!(
        class.trim().to_ascii_lowercase().as_str(),
        "api_misuse"
            | "concurrency_or_state"
            | "data_validation"
            | "dependency_drift"
            | "design_smell"
            | "doc_or_comment_drift"
            | "error_handling"
            | "i18n_or_copy"
            | "logic_error"
            | "naming"
            | "performance"
            | "security"
            | "testing_gap"
            | "other"
    )
}

fn label_of(segment: &str) -> (&str, &str) {
    let segment = segment.trim();
    let end = segment
        .find(|ch: char| ch == ':' || ch.is_whitespace())
        .unwrap_or(segment.len());
    let (label, rest) = segment.split_at(end);
    (label, rest.trim_start_matches([':', ' ', '\t']))
}

/// Parses one `Finding: <file:line> | <must|should|nice> | ...` row. Rows
/// that do not match the shape are skipped, never an error: the verdict
/// matters more than any single remark.
fn strip_bullet(line: &str) -> &str {
    let trimmed = line.trim_start();
    for bullet in ["- ", "* ", "+ "] {
        if let Some(stripped) = trimmed.strip_prefix(bullet) {
            return stripped.trim_start();
        }
    }
    trimmed
}

fn finding_row(line: &str, reviewer: &str, index: usize) -> Option<Finding> {
    let rest = strip_bullet(line);
    let head = rest.get(.."finding:".len())?;
    if !head.eq_ignore_ascii_case("finding:") {
        return None;
    }
    let mut parts = rest["finding:".len()..].split('|').map(str::trim);
    let location = parts.next().unwrap_or("").trim();
    if location.is_empty() || !location.contains(':') {
        return None;
    }
    let severity = severity_of(parts.next().unwrap_or(""))?;
    let mut what = String::new();
    let mut why = String::new();
    let mut class = String::new();
    let mut unlabeled: Vec<&str> = Vec::new();
    let mut evidence: Vec<String> = Vec::new();
    for segment in parts {
        if segment.is_empty() {
            continue;
        }
        let (label, value) = label_of(segment);
        match label.to_ascii_lowercase().as_str() {
            "what" => what = value.to_string(),
            "why" => why = value.to_string(),
            "root_cause" | "root-cause" => class = value.to_string(),
            "check" | "repro" | "case" | "fix" | "baseline" | "result" | "method" | "refs" => {
                evidence.push(format!("{}: {value}", label.to_ascii_uppercase()));
            }
            _ => unlabeled.push(segment),
        }
    }
    let mut text = match (what.is_empty(), why.is_empty()) {
        (false, false) => format!("{what} — {why}"),
        (false, true) => what,
        (true, false) => why,
        (true, true) => unlabeled.join(" | "),
    };
    if text.trim().is_empty() {
        text = format!("Finding: {location} | {severity}");
    }
    let root_cause_class =
        if class.trim().is_empty() || class.trim().eq_ignore_ascii_case("not verified") {
            "other".to_string()
        } else if known_class(&class) {
            class.trim().to_ascii_lowercase()
        } else {
            evidence.push(format!("class: {}", class.trim()));
            "other".to_string()
        };
    let evidence_text = evidence.join(" | ");
    // Every kept finding needs evidence: without an explicit label the
    // finding text itself is the evidence.
    let evidence_text = if evidence_text.trim().is_empty() {
        text.clone()
    } else {
        evidence_text
    };
    Some(Finding {
        id: format!("finding-{index}"),
        text: clean(&text, MAX_TEXT),
        evidence_ref: clean(&evidence_text, MAX_EVIDENCE),
        dimension: None,
        severity: severity.to_string(),
        root_cause_class,
        fault: FindingFault::Unknown,
        quote: clean(&evidence_text, MAX_EVIDENCE),
        location: clean(location, 512),
        actor: reviewer.to_string(),
        diagnosis: Diagnosis::Reported,
        acceptance: false,
        rule_id: String::new(),
        provenance: Vec::new(),
    })
}

fn path_line_token(word: &str) -> Option<&str> {
    let word = word.trim_matches(|ch: char| {
        ch.is_ascii_punctuation() && ch != ':' && ch != '.' && ch != '/' && ch != '_' && ch != '-'
    });
    let (file, line) = word.rsplit_once(':')?;
    if file.is_empty() || line.is_empty() || !line.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if !file.contains('.') || file.contains("://") || file.starts_with(':') {
        return None;
    }
    if file.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return None;
    }
    Some(word)
}

fn directive_line(line: &str) -> bool {
    let upper = line.trim_start().to_ascii_uppercase();
    upper.starts_with("VERDICT")
        || upper.starts_with("FAILREC")
        || upper.starts_with("TASK_REPORT")
        || upper.starts_with("REVIEW")
        || upper.starts_with("QUESTION")
        || upper.starts_with("CHECK ")
        || upper.starts_with("DONE")
        || upper.starts_with("NOT DONE")
        || upper.starts_with("BLOCKER")
        || upper.starts_with("BLOCKERS:")
        || upper.starts_with("PARTIAL")
}

/// A bare `path:line` remark becomes a finding without a severity, as the
/// reviewer instructions promise. Fences, quotes, directives and `Finding:`
/// rows are not scanned again.
fn bare_remark(line: &str, reviewer: &str, index: usize) -> Option<Finding> {
    let trimmed = line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("```")
        || trimmed.starts_with('>')
        || trimmed.starts_with('|')
        || directive_line(trimmed)
        || strip_bullet(trimmed)
            .get(.."finding:".len())
            .is_some_and(|head| head.eq_ignore_ascii_case("finding:"))
    {
        return None;
    }
    let mut candidate: Option<&str> = None;
    for word in trimmed.split_whitespace() {
        if candidate.is_none() {
            candidate = path_line_token(word);
        }
    }
    let location = candidate?;
    Some(Finding {
        id: format!("finding-{index}"),
        text: clean(trimmed, MAX_TEXT),
        evidence_ref: clean(trimmed, MAX_EVIDENCE),
        dimension: None,
        severity: "non-blocking".to_string(),
        root_cause_class: "other".to_string(),
        fault: FindingFault::Unknown,
        quote: clean(trimmed, MAX_EVIDENCE),
        location: clean(location, 512),
        actor: reviewer.to_string(),
        diagnosis: Diagnosis::Reported,
        acceptance: false,
        rule_id: String::new(),
        provenance: Vec::new(),
    })
}

/// Parses the summary of a verdict into findings. `start` continues the
/// `finding-N` ids after findings from `--findings-file`.
pub fn parse_summary_findings(summary: &str, reviewer: &str, start: usize) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for line in summary.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let index = start + out.len();
        if let Some(finding) = finding_row(line, reviewer, index) {
            out.push(finding);
        } else if let Some(finding) = bare_remark(line, reviewer, index) {
            out.push(finding);
        }
        if out.len() >= MAX_ROWS {
            break;
        }
    }
    out
}

/// Merges findings parsed from the summary after explicit findings, skipping
/// exact duplicates.
pub fn with_summary_findings(
    findings: Vec<Finding>,
    summary: Option<&str>,
    reviewer: &str,
) -> Vec<Finding> {
    let Some(summary) = summary else {
        return findings;
    };
    let mut out = findings;
    let mut seen: std::collections::BTreeSet<(String, String)> = out
        .iter()
        .map(|finding| (finding.location.clone(), finding.text.clone()))
        .collect();
    for parsed in parse_summary_findings(summary, reviewer, out.len() + 1) {
        if seen.insert((parsed.location.clone(), parsed.text.clone())) {
            out.push(parsed);
        }
    }
    out
}

#[cfg(test)]
mod summary_findings_tests {
    use super::*;

    const TRIAL_ROW: &str = "Finding: test_json.py:12 | should | what: tests create temp dirs under project root instead of system temp | why: suite fails in read-only checkouts though code is correct | case: TemporaryDirectory(dir=root) raised PermissionError in this snapshot | fix: use TemporaryDirectory() with no dir | CHECK unittest_work | REPRO run python3 -m unittest -q with project dir read-only | ROOT_CAUSE dir=root in both tests | BASELINE no JSON tests before | RESULT errors=2 in read-only dir, OK in writable copy | METHOD reproduced myself in both layouts | REFS SPEC.md item 5";

    #[test]
    fn trial_should_row_parses() {
        let findings = parse_summary_findings(TRIAL_ROW, "rev1", 1);
        assert_eq!(findings.len(), 1, "one row in: {findings:?}");
        let finding = &findings[0];
        assert_eq!(finding.id, "finding-1");
        assert_eq!(finding.location, "test_json.py:12");
        assert_eq!(finding.severity, "non-blocking");
        assert!(
            finding.text.contains("temp dirs under project root"),
            "what kept: {}",
            finding.text
        );
        assert!(
            finding.text.contains("read-only checkouts"),
            "why kept: {}",
            finding.text
        );
        assert!(
            finding.evidence_ref.contains("CHECK: unittest_work"),
            "check kept: {}",
            finding.evidence_ref
        );
        assert!(
            finding
                .evidence_ref
                .contains("class: dir=root in both tests"),
            "unknown class kept: {}",
            finding.evidence_ref
        );
        assert_eq!(finding.root_cause_class, "other");
        assert_eq!(finding.actor, "rev1");
    }

    #[test]
    fn row_without_evidence_labels_keeps_text_as_evidence() {
        let findings = parse_summary_findings("Finding: b.rs:2 | should | what: new", "rev", 1);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            !findings[0].evidence_ref.trim().is_empty(),
            "evidence defaults to text: {findings:?}"
        );
        assert!(
            !findings[0].quote.trim().is_empty(),
            "quote defaults to text: {findings:?}"
        );
    }

    #[test]
    fn failrec_lines_are_not_remarks() {
        let findings = parse_summary_findings(
            "FAILREC class=other side=unknown evidence=src/lib.rs:1 note",
            "rev",
            1,
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn must_row_is_blocking() {
        let findings = parse_summary_findings(
            "Finding: a.rs:1 | must | what: panic | why: crash",
            "rev",
            1,
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, "blocking");
    }

    #[test]
    fn malformed_rows_are_skipped() {
        let summary = "clean\nFinding: no location here | should | what: x\nFinding: a.rs:1 | maybe | what: x\nFinding: b.rs:2 | should | what: kept";
        let findings = parse_summary_findings(summary, "rev", 1);
        assert_eq!(findings.len(), 1, "only the well-formed row: {findings:?}");
        assert_eq!(findings[0].location, "b.rs:2");
    }

    #[test]
    fn bare_path_line_remark_is_kept_without_severity() {
        let findings = parse_summary_findings(
            "clean overall\nthe helper in util.py:44 looks off",
            "rev",
            1,
        );
        assert_eq!(findings.len(), 1, "bare remark: {findings:?}");
        assert_eq!(findings[0].location, "util.py:44");
        assert_eq!(findings[0].severity, "non-blocking");
    }

    #[test]
    fn fences_quotes_and_directives_are_not_scanned() {
        let summary = "VERDICT PASS t: see a.py:1\n```\nb.py:2\n```\n> c.py:3\nCHECK d";
        let findings = parse_summary_findings(summary, "rev", 1);
        assert!(findings.is_empty(), "nothing scannable: {findings:?}");
    }

    #[test]
    fn first_token_wins_on_multi_token_lines() {
        let findings = parse_summary_findings("dirty e.py:4 f.py:5", "rev", 1);
        assert_eq!(findings.len(), 1, "one finding per line: {findings:?}");
        assert_eq!(findings[0].location, "e.py:4");
    }

    #[test]
    fn kept_truncation_marker_states_total_bytes_and_source() {
        let long = format!("Finding: a.rs:1 | must | what: {}", "中".repeat(1000));
        let findings = parse_summary_findings(&long, "rev", 1);
        assert_eq!(findings.len(), 1);
        assert!(
            findings[0].text.len() <= MAX_TEXT,
            "len={}",
            findings[0].text.len()
        );
        assert!(
            findings[0].text.contains("[truncated:")
                && findings[0].text.contains("full text in review summary"),
            "{}",
            findings[0].text
        );
    }

    #[test]
    fn merge_skips_exact_duplicates() {
        let existing = Finding {
            id: "finding-1".into(),
            text: "t".into(),
            evidence_ref: String::new(),
            dimension: None,
            severity: "blocking".into(),
            root_cause_class: "other".into(),
            fault: FindingFault::Unknown,
            quote: String::new(),
            location: "a.rs:1".into(),
            actor: "rev".into(),
            diagnosis: Diagnosis::Reported,
            acceptance: false,
            rule_id: String::new(),
            provenance: Vec::new(),
        };
        let merged = with_summary_findings(
            vec![existing],
            Some("Finding: b.rs:2 | should | what: new"),
            "rev",
        );
        assert_eq!(merged.len(), 2, "parsed row appended: {merged:?}");
        assert_eq!(merged[1].id, "finding-2");
        assert_eq!(merged[1].location, "b.rs:2");
    }
}
