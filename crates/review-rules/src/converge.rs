//! What blocks a review from the second round on.
//!
//! Round 1 judges everything. From round 2 on, with `blocks_after_first =
//! serious`, a finding sends the work back when it is marked `must` and is
//! about an earlier finding that was not repaired as a class, about code changed
//! since the last review, or its impact is data loss or security in the task’s
//! own change. Such a row names one fixed IMPACT word and carries a proof (REPRO
//! with its RESULT, or a red required check); one that does not is asked for once,
//! and a FAIL never becomes a PASS because a word is missing. The host decides
//! this from the reviewer's `Finding:` rows, never from their prose.

use std::collections::{BTreeMap, BTreeSet};

use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// The impact words a finding may name.
pub const IMPACTS: [&str; 9] = [
    "wrong-result",
    "data-loss",
    "security",
    "crash",
    "hang",
    "does-not-do-the-goal",
    "wait-without-end",
    "refused-right-input",
    "broken-required-check",
];

/// The impacts that block even in code the repair did not touch.
const IMPACTS_ON_UNCHANGED: [&str; 2] = ["data-loss", "security"];

/// A finding within this many lines of a change counts as about that change.
const NEAR_LINES: u32 = 5;
// Leave room for long Unicode paths on Windows without allocating from an
// arbitrarily long location written in a review.
const MAX_LOCATION_BYTES: usize = 128 * 1024;

fn location_parts(location: &str) -> Option<(&str, Option<u32>)> {
    if location.len() > MAX_LOCATION_BYTES {
        return None;
    }
    let location = location.trim().trim_matches('`');
    match location.split_once(':') {
        Some((path, rest)) => {
            let digits: String = rest
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            let line = digits.parse().ok()?;
            (!path.trim().is_empty()).then_some((path.trim(), Some(line)))
        }
        None => (!location.is_empty()).then_some((location, None)),
    }
}

/// The one shape of a finding row: every text a reviewer gets holds these
/// words, and the count reads them (`every_text_shows_the_one_finding_row`).
pub const ROW_SHAPE: &str = "Finding: <file:line> | must|should|nice | IMPACT: <wrong-result|data-loss|security|crash|hang|does-not-do-the-goal|wait-without-end|refused-right-input|broken-required-check> | what: <..> | why: <..> | fix: <..> | REPRO: <..> | RESULT: <..>";

/// What changed since the last review: new-side line ranges by file. A file
/// with no ranges changed as a whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub files: BTreeMap<String, Vec<(u32, u32)>>,
}

impl Changes {
    /// Reads `git diff -U0` output.
    #[must_use]
    pub fn from_diff(diff: &str) -> Changes {
        let mut files: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
        let mut current: Option<String> = None;
        for line in diff.lines() {
            if let Some(rest) = line.strip_prefix("diff --git ") {
                // Also records files with no hunk (binary, mode, rename).
                current = rest.rsplit_once(" b/").map(|(_, path)| path.to_string());
                if let Some(path) = &current {
                    files.entry(path.clone()).or_default();
                }
            } else if let Some(rest) = line.strip_prefix("@@ ") {
                let Some(path) = &current else { continue };
                let Some(new) = rest.split(' ').find_map(|part| part.strip_prefix('+')) else {
                    continue;
                };
                let (start, count) = new.split_once(',').unwrap_or((new, "1"));
                if let (Ok(start), Ok(count)) = (start.parse::<u32>(), count.parse::<u32>()) {
                    let end = start.saturating_add(count.saturating_sub(1));
                    files.entry(path.clone()).or_default().push((start, end));
                }
            }
        }
        Changes { files }
    }

    /// True when `location` (`path` or `path:line`) is in changed code.
    #[must_use]
    pub fn touches(&self, location: &str) -> bool {
        let Some((path, line)) = location_parts(location) else {
            return false;
        };
        let path = path.trim_start_matches("/work/");
        let path = path
            .split('/')
            .filter(|part| *part != ".")
            .collect::<Vec<_>>()
            .join("/");
        let Some(ranges) = self.files.get(&path) else {
            return false;
        };
        match line {
            None => true,
            Some(_) if ranges.is_empty() => true,
            Some(line) => ranges.iter().any(|(start, end)| {
                line >= start.saturating_sub(NEAR_LINES) && line <= end.saturating_add(NEAR_LINES)
            }),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// Ids of the findings of earlier rounds, as listed in the request.
    pub earlier: BTreeSet<String>,
    /// `None` when the host could not tell what changed.
    pub changes: Option<Changes>,
    /// Changes from the task base to the reviewed tip, or unknown.
    pub task_changes: Option<Changes>,
    /// Names of the required checks of the task.
    pub required_checks: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// At least one finding blocks.
    Blocks,
    /// No readable finding, a row the host cannot read, or a `must` row that
    /// lacks a word: asked for once, and a FAIL that comes again stands.
    Unreadable,
    /// Nothing blocks: each row with why it does not.
    FollowUps(Vec<(String, &'static str)>),
}

struct Row<'a> {
    location: &'a str,
    severity: String,
    fields: Vec<&'a str>,
}

fn row_text(line: &str) -> Option<&str> {
    let mut text = line.trim_start();
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = text.strip_prefix(bullet) {
            text = rest.trim_start();
        }
    }
    let text = text.trim_start_matches("**");
    let head = text.get(..8)?;
    head.eq_ignore_ascii_case("finding:")
        .then(|| text[8..].trim_start_matches("**").trim())
}

/// The `Finding:` rows of a verdict reason, as written.
#[must_use]
pub fn finding_rows(summary: &str) -> Vec<&str> {
    summary
        .lines()
        .filter(|line| row_text(line).is_some())
        .map(str::trim)
        .collect()
}

fn parse(line: &str) -> Option<Row<'_>> {
    let mut parts = row_text(line)?.split('|').map(str::trim);
    let location = parts.next()?;
    location_parts(location)?;
    let severity = parts.next()?.to_ascii_lowercase();
    let severity = severity
        .trim_start_matches("severity")
        .trim_start_matches([':', ' '])
        .trim();
    let severity = match severity {
        "must fix" => "must",
        other => other,
    }
    .to_string();
    if location.is_empty() || !matches!(severity.as_str(), "must" | "should" | "nice") {
        return None;
    }
    Some(Row {
        location,
        severity,
        fields: parts.collect(),
    })
}

/// The value of `LABEL: value` or `LABEL value` in a row.
fn value<'a>(row: &Row<'a>, label: &str) -> Option<&'a str> {
    row.fields.iter().find_map(|field| {
        let head = field.get(..label.len())?;
        if !head.eq_ignore_ascii_case(label) {
            return None;
        }
        let rest = &field[label.len()..];
        if !rest.starts_with([':', ' ']) {
            return None;
        }
        let rest = rest.trim_start_matches([':', ' ']).trim();
        (!rest.is_empty() && !rest.eq_ignore_ascii_case("none")).then_some(rest)
    })
}

// A check name is an identity, so match it exactly. A single field may
// also list several names separated by commas or semicolons.
fn names_check(row: &Row<'_>, name: &str) -> bool {
    value(row, "check").is_some_and(|text| {
        text == name
            || text
                .split([',', ';'])
                .any(|part| part.trim().trim_matches('`') == name)
    })
}

fn red_checks(summary: &str) -> BTreeSet<String> {
    crate::review_directives::review_checks_of(summary)
        .into_iter()
        .filter(|check| check.exit_code != 0)
        .map(|check| check.name)
        .collect()
}

/// What one row means for a FAIL of a later round.
enum Weight {
    Blocks,
    /// What the reviewer marked lower, or what lies outside the change.
    FollowUp(&'static str),
    /// It would block, but a word the count needs is not there.
    Missing,
}

/// The impact word of a row, when it is one of the fixed ones.
fn impact_of(row: &Row<'_>) -> Option<String> {
    let word = value(row, "impact")?
        .split_whitespace()
        .next()?
        .trim_matches(['.', ',', '`'])
        .to_ascii_lowercase();
    IMPACTS.contains(&word.as_str()).then_some(word)
}

fn reproduced(row: &Row<'_>) -> bool {
    let evidence = |label| {
        value(row, label).is_some_and(|text| {
            let text = text.trim_matches(['`', ' ', '\t']);
            !matches!(
                text.to_ascii_lowercase().as_str(),
                "n/a" | "na" | "not applicable" | "-"
            )
        })
    };
    evidence("repro") && evidence("result")
}

fn weigh(row: &Row<'_>, context: &Context, red: &BTreeSet<String>) -> Weight {
    if row.severity != "must" {
        return Weight::FollowUp("not marked must");
    }
    let repeated = value(row, "repeat").is_some_and(|ids| {
        ids.split([',', ' ']).any(|id| {
            context
                .earlier
                .contains(id.trim_matches([' ', '.', ',', '`', ';', ')']))
        })
    });
    let changed = context
        .changes
        .as_ref()
        .is_none_or(|changes| changes.touches(row.location));
    let impact = impact_of(row);
    if !repeated && !changed {
        // A row without its impact word may be one of the two that block here.
        if impact
            .as_deref()
            .is_some_and(|word| !IMPACTS_ON_UNCHANGED.contains(&word))
        {
            return Weight::FollowUp("in code unchanged since the last review");
        }
        if context
            .task_changes
            .as_ref()
            .is_some_and(|changes| !changes.touches(row.location))
        {
            return Weight::FollowUp("existing code outside the task");
        }
    }
    let red_required = red
        .iter()
        .any(|name| context.required_checks.contains(name) && names_check(row, name));
    if impact.is_some() && (reproduced(row) || red_required) {
        Weight::Blocks
    } else {
        Weight::Missing
    }
}

/// What the finding rows of a FAIL lack, each with its place: a severity, or
/// for a `must` row its impact word or its proof.
#[must_use]
pub fn missing_words(summary: &str) -> Vec<String> {
    let red = red_checks(summary);
    finding_rows(summary)
        .into_iter()
        .filter_map(|line| {
            let Some(row) = parse(line) else {
                let head: String = line.chars().take(80).collect();
                return Some(format!("`{head}`: no place, or no severity"));
            };
            if row.severity != "must" {
                return None;
            }
            let mut lacks = Vec::new();
            if impact_of(&row).is_none() {
                lacks.push("IMPACT with one of its fixed words");
            }
            if !reproduced(&row) && !red.iter().any(|name| names_check(&row, name)) {
                lacks.push("REPRO with RESULT (or CHECK: <a check that is red>)");
            }
            (!lacks.is_empty()).then(|| format!("{}: no {}", row.location, lacks.join(", no ")))
        })
        .collect()
}

/// Judges the reason of a FAIL of a later round.
#[must_use]
pub fn decide(summary: &str, context: &Context) -> Decision {
    let red = red_checks(summary);
    let lines = finding_rows(summary);
    let mut follow_ups = Vec::new();
    let mut unreadable = lines.is_empty();
    for line in lines {
        match parse(line) {
            Some(row) => match weigh(&row, context, &red) {
                Weight::Blocks => return Decision::Blocks,
                Weight::FollowUp(why) => follow_ups.push((line.to_string(), why)),
                Weight::Missing => unreadable = true,
            },
            None => unreadable = true,
        }
    }
    if unreadable {
        Decision::Unreadable
    } else {
        Decision::FollowUps(follow_ups)
    }
}

fn child<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

fn unsigned(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(value)) => Some(*value),
        JsonValue::Number(JsonNumber::Signed(value)) => u64::try_from(*value).ok(),
        _ => None,
    }
}

fn items(value: Option<&JsonValue>) -> &[JsonValue] {
    match value {
        Some(JsonValue::Array(items)) => items,
        _ => &[],
    }
}

/// The round and the count's inputs, read from the body of a review request
/// of a later round under the `serious` rule; `None` when every finding
/// counts.
#[must_use]
pub fn later_round(body: &JsonValue) -> Option<(u64, Context)> {
    let part = child(body, "converge")?;
    let round = child(part, "round").and_then(unsigned)?;
    if round < 2 || child(part, "rule") != Some(&JsonValue::String("serious".into())) {
        return None;
    }
    let strings = |key: &str| {
        items(child(part, key))
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(value) => Some(value.clone()),
                _ => None,
            })
            .collect()
    };
    let read_changes = |key| match child(part, key) {
        Some(JsonValue::Object(files)) => Some(Changes {
            files: files
                .iter()
                .map(|(path, ranges)| {
                    let ranges = items(Some(ranges))
                        .iter()
                        .filter_map(|range| {
                            let ends = items(Some(range));
                            Some((
                                u32::try_from(unsigned(ends.first()?)?).ok()?,
                                u32::try_from(unsigned(ends.get(1)?)?).ok()?,
                            ))
                        })
                        .collect();
                    (path.clone(), ranges)
                })
                .collect(),
        }),
        _ => None,
    };
    let changes = read_changes("changed");
    let task_changes = read_changes("taskChanged");
    Some((
        round,
        Context {
            earlier: strings("earlier"),
            changes,
            task_changes,
            required_checks: strings("requiredChecks"),
        },
    ))
}

/// True when a FAIL answering this request body cannot be read by the host and
/// should be asked for once more in the row shape.
#[must_use]
pub fn needs_finding_rows(body: &JsonValue, reason: &str) -> bool {
    later_round(body).is_some_and(|(_, context)| decide(reason, &context) == Decision::Unreadable)
}

/// The words that ask for the row shape.
#[must_use]
pub fn finding_rows_request(task_id: &str, summary: &str) -> String {
    let missing = missing_words(summary);
    let missing = if missing.is_empty() {
        "no finding row".to_owned()
    } else {
        missing.join("; ")
    };
    format!(
        "Your FAIL for task {task_id} has findings the program cannot count ({missing}). Answer again with the line VERDICT FAIL: <reason> (or PASS) and one row per finding: {ROW_SHAPE} (add | REPEAT: <id> for an open earlier finding)."
    )
}

#[cfg(test)]
#[path = "converge_tests.rs"]
mod tests;
