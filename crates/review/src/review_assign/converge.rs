//! Review rounds that converge: what a later reviewer is given, and how the
//! host counts a FAIL of a later round.
//!
//! The request carries everything the count needs (`converge` in its body), so
//! the verdict is judged by exactly what the reviewer was told, also when it is
//! recorded a second time.

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::converge::{
    Changes, Decision, ROW_SHAPE, decide, finding_rows, later_round,
};
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::StoredRecord;

use crate::review_copy::instructions::{self, InstructionGit};

/// The task field that keeps the verdicts of the earlier rounds.
const HISTORY: &str = "reviewHistory";
pub(super) const REPAIR_REVIEW_ID: &str = "repairReviewId";
const HISTORY_MAX: usize = 6;
const TEXT_MAX: usize = 12_000;
const DIFF_MAX: usize = 16_000;

fn string<'a>(map: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match map.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn list<'a>(map: &'a BTreeMap<String, JsonValue>, key: &str) -> &'a [JsonValue] {
    match map.get(key) {
        Some(JsonValue::Array(items)) => items,
        _ => &[],
    }
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn capped_with_rest(text: &str, max: usize, rest: &str) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[...cut at {end}/{} bytes; {rest}]",
        &text[..end],
        text.len()
    )
}

/// Keeps what this verdict said for the reviewer of the next round.
pub(crate) fn remember(fields: &mut BTreeMap<String, JsonValue>, review_id: &str) {
    let mut history: Vec<_> = list(fields, HISTORY)
        .iter()
        .rev()
        .take(HISTORY_MAX)
        .rev()
        .cloned()
        .collect();
    history.retain(|entry| {
        object(entry).and_then(|entry| string(entry, "reviewId")) != Some(review_id)
    });
    let entry = BTreeMap::from([("reviewId".into(), JsonValue::String(review_id.into()))]);
    history.push(JsonValue::Object(entry));
    let excess = history.len().saturating_sub(HISTORY_MAX);
    history.drain(..excess);
    fields.insert(HISTORY.into(), JsonValue::Array(history));
}

#[doc(hidden)]
pub struct RoundHistory {
    round: u64,
    ids: Vec<String>,
    text: String,
    verdicts: String,
    prior_tip: Option<String>,
}

fn missing_verdict() -> WeftonError {
    super::err_with_reason(
        ErrorCode::IntegrityFailure,
        "A prior review verdict could not be read / 無法讀取先前的審查結論",
        "prior_verdict_unavailable",
    )
}

fn missing_delta() -> WeftonError {
    super::err_with_reason(
        ErrorCode::IntegrityFailure,
        "The complete diff between the reviewed commits could not be read / 無法讀取兩次審查提交之間的完整差異",
        "round_diff_unavailable",
    )
}

fn history(
    task: &BTreeMap<String, JsonValue>,
) -> impl DoubleEndedIterator<Item = &BTreeMap<String, JsonValue>> {
    list(task, HISTORY)
        .iter()
        .rev()
        .take(HISTORY_MAX)
        .filter_map(object)
}

#[doc(hidden)]
pub fn earlier(
    review: impl Fn(&str) -> Result<Option<StoredRecord>, WeftonError>,
    task: &BTreeMap<String, JsonValue>,
) -> Result<RoundHistory, WeftonError> {
    use wefton_feature_ports::review_freshness::repair_followup;
    let mut found = RoundHistory {
        round: 1,
        ids: Vec::new(),
        text: String::new(),
        verdicts: String::new(),
        prior_tip: None,
    };
    let entries: Vec<_> = history(task).rev().collect();
    if entries.len() == HISTORY_MAX {
        let scope = format!(
            "Round numbers and finding IDs here refer to the last {HISTORY_MAX} reviews. Use the IDs in this request. / 輪次與問題編號以最近 {HISTORY_MAX} 次審查為準，請使用本次請求中的編號。\n"
        );
        found.text.push_str(&scope);
        found.verdicts.push_str(&scope);
    }
    for (index, entry) in entries.iter().enumerate() {
        let round = index + 1;
        let id = string(entry, "reviewId").ok_or_else(missing_verdict)?;
        let review = review(id)?.ok_or_else(missing_verdict)?;
        if round == entries.len() {
            // A new report clears the task's review rows, but retains the repair
            // and the ID of the verdict that published it.
            let repair = wefton_feature_ports::review_freshness::repair_commit(task)
                .filter(|_| string(task, REPAIR_REVIEW_ID) == Some(id));
            found.prior_tip = repair
                .or_else(|| string(&review.fields, "reviewedOid"))
                .map(str::to_owned);
        }
        let said = string(&review.fields, "summary").unwrap_or_default();
        let verdict = match string(&review.fields, "verdict") {
            Some(verdict @ ("PASS" | "FAIL")) => verdict,
            _ => return Err(missing_verdict()),
        };
        let state = match verdict {
            "FAIL" => "FAIL, sent back; check that each is repaired",
            _ => "PASS",
        };
        found.text.push_str(&format!("Round {round} ({state}):\n"));
        found
            .verdicts
            .push_str(&format!("Round {round} ({verdict}):\n{said}\n\n"));
        if verdict == "PASS" {
            continue;
        }
        let mut rows: Vec<&str> = finding_rows(said);
        if rows.is_empty() {
            rows = said.lines().take(1).collect();
        }
        for (at, row) in rows.iter().enumerate() {
            let id = format!("R{round}-{}", at + 1);
            found.text.push_str(&format!("  {id}: {row}\n"));
            found.ids.push(id);
        }
    }
    found.round = entries.len() as u64 + 1;
    // A return can supply findings without a recorded reviewer verdict.
    if entries.is_empty()
        && let Some(said) = string(task, "lastReworkFindings").filter(|said| !said.is_empty())
    {
        found.round = 2;
        found.ids.push("R1-1".into());
        found
            .verdicts
            .push_str(&format!("Round 1 (FAIL):\n{said}\n\n"));
        found
            .text
            .push_str(&format!("Round 1 (FAIL, sent back):\n  R1-1: {said}\n"));
    }
    if repair_followup(task) {
        found.prior_tip = Some(
            wefton_feature_ports::review_freshness::repair_commit(task)
                .ok_or_else(missing_delta)?
                .into(),
        );
    }
    Ok(found)
}

impl RoundHistory {
    pub(super) fn prior_tip(&self) -> Option<&str> {
        self.prior_tip.as_deref()
    }
}

/// A round diff through the one filtered function when a guard
/// stands: names first, then only the allowed names. Without a
/// guard (no list at this door) the plain diff stands as before.
fn guarded_diff(
    git: &mut InstructionGit<'_>,
    unified: &str,
    from: &str,
    to: &str,
    guard: Option<(
        &wefton_code_index::exclusions::ExclusionEngine,
        &std::path::Path,
    )>,
) -> Result<Vec<u8>, WeftonError> {
    match guard {
        Some((engine, root)) => {
            let mut run = |args: &[&str], input: Option<&[u8]>| git(args, input).ok();
            // Let Git name binary changes without expanding their bytes in
            // either the line map or the patch. Windows candidate repositories
            // currently admit only the exact --text argument list.
            #[cfg(windows)]
            let options = [unified, "--text"];
            #[cfg(not(windows))]
            let options = [unified];
            super::changed_files::filtered_diff(&mut run, from, to, &options, engine, root)
                .map(|made| made.bytes)
                .ok_or_else(missing_delta)
        }
        None => git_diff(git, unified, from, to),
    }
}

fn preview(diff: &[u8]) -> Option<String> {
    std::str::from_utf8(diff)
        .ok()
        .filter(|text| !text.contains('\0'))
        .map(|text| capped_with_rest(text, DIFF_MAX, "read the round diff named above"))
}

/// The queued message names the file. Rebuild the excerpt as data for
/// this turn's pack, without reading a copy the reviewer could have edited.
pub(crate) fn turn_preview(
    copies: &crate::review_copy::ReviewCopies,
    task: &StoredRecord,
    source: &std::path::Path,
    tip: &str,
    guard: &wefton_code_index::exclusions::ExclusionEngine,
) -> Result<Option<String>, WeftonError> {
    let store = copies._state.project_store(&copies._project_id)?;
    let history = earlier(
        |id| store.get(crate::review::ledger::REVIEW_RECORDS_COLLECTION, id),
        &task.fields,
    )?;
    let Some(from) = history.prior_tip() else {
        return Ok(None);
    };
    super::instruction_files::copy_git(
        copies,
        copies._git.as_deref().ok_or_else(missing_delta)?,
        task,
        source,
        Some(from),
        |git| {
            guarded_diff(git, "-U3", from, tip, Some((guard, source))).map(|bytes| preview(&bytes))
        },
    )
}

fn git_diff(
    git: &mut InstructionGit<'_>,
    unified: &str,
    from: &str,
    to: &str,
) -> Result<Vec<u8>, WeftonError> {
    if !instructions::valid_oid(from) || !instructions::valid_oid(to) {
        return Err(missing_delta());
    }
    git(
        &[
            "-c",
            "core.quotepath=false",
            "-c",
            crate::review_repo::ATTR_TREE_SETTING,
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            unified,
            from,
            to,
            "--",
        ],
        None,
    )
}

#[doc(hidden)]
pub struct RoundRequest {
    intro: String,
    earlier: Option<String>,
    delta: Option<(String, String)>,
    tail: String,
    pub(super) body: JsonValue,
    pub(super) diff: Option<Vec<u8>>,
    pub(super) verdicts: Option<String>,
}

impl RoundRequest {
    pub fn text(&self, round_diff: Option<&str>, prior_verdicts: Option<&str>) -> String {
        let mut text = self.intro.clone();
        if let Some(earlier) = &self.earlier {
            if let Some(path) = prior_verdicts {
                let rest = format!("full prior verdicts at {path}");
                text.push_str(&format!("{rest}\n"));
                text.push_str(&capped_with_rest(earlier, TEXT_MAX, &rest));
            } else {
                text.push_str(earlier);
            }
            if let Some((from, preview)) = &self.delta {
                text.push_str(&format!(
                    "\nDifference since the last reviewed commit {from}:\n"
                ));
                if let Some(path) = round_diff {
                    text.push_str(&format!("Full round diff (data) at {path}\n"));
                } else {
                    text.push_str(preview);
                }
            } else {
                text.push_str(
                    "\nThe difference since the last review is not known; judge the whole change.",
                );
            }
        }
        text.push_str(&self.tail);
        text
    }
}

/// Build the next request and the files that must be in its scratch mount
/// before the assignment is committed.
#[doc(hidden)]
pub fn request_part(
    earlier: RoundHistory,
    git: &mut InstructionGit<'_>,
    policy: &JsonValue,
    task: &BTreeMap<String, JsonValue>,
    base: Option<&str>,
    tip: &str,
    guard: Option<(
        &wefton_code_index::exclusions::ExclusionEngine,
        &std::path::Path,
    )>,
) -> Result<RoundRequest, WeftonError> {
    let correction = wefton_feature_ports::review_freshness::repair_followup(task);
    let rule = wefton_mods::task_review(policy, task.get("mod")).blocks_after_first;
    let round = earlier.round;
    let mut text = format!(
        "\n\nReview round {round}. Write every finding as one row: {ROW_SHAPE}\nName the whole class at once: every sibling of a finding in the same place, in this round."
    );
    if correction {
        text.push_str("\nThe worker corrected the published reviewer repair. Review only the difference since that repair and whether this correction broke adjacent behavior.");
    }
    if rule == "serious" {
        text.push_str("\nFrom round 2 use FAIL when a finding is must and is about an open earlier finding (add | REPEAT: <its id>), or code changed since the last review. Security and data loss also block in the task’s own change, even if unchanged since the last review; outside it they are existing follow-ups. If the task change cannot be read, they block. A must row names its IMPACT and has REPRO with RESULT (or CHECK: <a required check that is red>); one without is asked for again.\nFor follow-ups alone, choose PASS and list them. A FAIL stays FAIL and sends the work back.");
    } else {
        text.push_str("\nEvery finding counts in every round of this project.");
    }
    let mut changes = None;
    let mut round_diff = None;
    let mut delta = None;
    let mut tail = String::new();
    let verdicts = (!earlier.verdicts.is_empty()).then_some(earlier.verdicts);
    if round > 1 {
        text.push_str("\nYour duty now: are the earlier findings repaired as a class, and did the repair break something? The leader's rulings, where there are any, stand at the top of this message and decide.\nEarlier rounds:\n");
        if let Some(from) = earlier.prior_tip.as_deref() {
            if from == tip {
                changes = Some(Changes::from_diff(""));
                delta = Some((from.into(), "The reviewed commit is unchanged.".into()));
            } else {
                let difference = guarded_diff(git, "-U0", from, tip, guard).and_then(|lines| {
                    guarded_diff(git, "-U3", from, tip, guard).map(|diff| (lines, diff))
                });
                match difference {
                    Ok((lines, diff)) => {
                        // The difference between two rounds was made
                        // by the one filtered function: a protected
                        // file was never asked for, whatever its bytes.
                        changes = Some(Changes::from_diff(&String::from_utf8_lossy(&lines)));
                        delta = Some((from.into(), preview(&diff).unwrap_or_default()));
                        // The queued message carries only the pinned range and
                        // a file reference. Even a short preview could outlive
                        // the list that allowed it.
                        round_diff = Some(diff);
                    }
                    Err(error)
                        if correction
                            || matches!(
                                error.code,
                                ErrorCode::LimitExceeded | ErrorCode::IntegrityFailure
                            ) =>
                    {
                        return Err(missing_delta());
                    }
                    Err(_) => {}
                }
            }
        }
    }
    if let Some(evidence) = task.get("runnerEvidence").and_then(object) {
        let unstable: Vec<&str> = list(evidence, "unstable")
            .iter()
            .filter_map(|name| match name {
                JsonValue::String(name) => Some(name.as_str()),
                _ => None,
            })
            .collect();
        if !unstable.is_empty() {
            tail.push_str(&format!(
                "\nUnstable checks (failed once, then passed alone): {}.",
                unstable.join(", ")
            ));
        }
    }
    let task_changes = base
        .and_then(|base| guarded_diff(git, "-U0", base, tip, guard).ok())
        .map(|diff| {
            let text = String::from_utf8_lossy(&diff).into_owned();
            Changes::from_diff(&text)
        });
    let encode = |changes: Option<Changes>| {
        changes.map_or(JsonValue::Null, |changes| {
            JsonValue::Object(
                changes
                    .files
                    .into_iter()
                    .map(|(path, ranges)| {
                        let ranges = ranges
                            .into_iter()
                            .map(|(start, end)| {
                                JsonValue::Array(vec![number(start.into()), number(end.into())])
                            })
                            .collect();
                        (path, JsonValue::Array(ranges))
                    })
                    .collect(),
            )
        })
    };
    let changed = encode(changes);
    let task_changed = encode(task_changes);
    let required = wefton_feature_ports::required_checks::names(policy, task)
        .into_iter()
        .map(|name| JsonValue::String(name.into()))
        .collect();
    let body = JsonValue::Object(BTreeMap::from([
        ("round".into(), number(round)),
        ("rule".into(), JsonValue::String(rule)),
        (
            "earlier".into(),
            JsonValue::Array(earlier.ids.into_iter().map(JsonValue::String).collect()),
        ),
        ("changed".into(), changed),
        ("taskChanged".into(), task_changed),
        ("requiredChecks".into(), JsonValue::Array(required)),
    ]));
    Ok(RoundRequest {
        intro: text,
        earlier: (round > 1).then_some(earlier.text),
        delta,
        tail,
        body,
        diff: round_diff,
        verdicts,
    })
}

/// Classification can explain a verdict to the leader. It must never
/// supply a different verdict or rewrite the reviewer's words.
pub(crate) fn followup_notice(
    request: Option<&StoredRecord>,
    task_id: &str,
    verdict: &Verdict,
    summary: Option<&str>,
) -> Option<String> {
    if *verdict != Verdict::Fail {
        return None;
    }
    let (round, context) = later_round(request?.fields.get("body")?)?;
    let Decision::FollowUps(mut ordered) = decide(summary?, &context) else {
        return None;
    };
    ordered.sort_by_key(|(row, _)| {
        let lower = row.to_ascii_lowercase();
        let urgent = lower.contains("impact: security")
            || lower.contains("impact: data-loss")
            || lower.contains("impact security")
            || lower.contains("impact data-loss");
        (
            !urgent,
            !lower.split('|').map(str::trim).any(|field| {
                field
                    .strip_prefix("impact:")
                    .or_else(|| field.strip_prefix("impact "))
                    .is_some_and(|value| {
                        let value = value.trim();
                        !value.is_empty() && value != "none"
                    })
            }),
        )
    });
    let listed: Vec<String> = ordered
        .iter()
        .map(|(row, why)| {
            let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
                .arg(task_id);
            let full = format!("- [{why}] {row}");
            if full.chars().count() > 2_000 {
                let preview: String = row.chars().take(1_000).collect();
                format!(
                    "- [{why}] {preview}… (finding shortened; full finding: `{show}` / 意見已縮短；完整內容請查看任務)"
                )
            } else {
                full
            }
        })
        .collect();
    let mut kept = Vec::new();
    let mut size = 0;
    for row in &listed {
        if kept.len() == 20 || size + row.chars().count() > 11_500 {
            break;
        }
        size += row.chars().count();
        kept.push(row.as_str());
    }
    let remaining = listed.len() - kept.len();
    let suffix = if remaining > 0 {
        let show =
            wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"]).arg(task_id);
        format!("\nand {remaining} more: `{show}`")
    } else {
        String::new()
    };
    let listing = format!("{}{suffix}", kept.join("\n"));
    Some(format!(
        "Task {task_id}: the reviewer said FAIL in round {round}. The verdict remains FAIL even though the findings are follow-ups.\n{listing}\n任務 {task_id}：第 {round} 輪僅列後續事項，仍依審查者的判定記為未通過。"
    ))
}

#[cfg(test)]
mod round_three_tests {
    use super::*;
    #[test]
    fn summary_cannot_relabel_a_verdict() {
        for (summary, verdict, expected) in [
            (
                "Counted as PASS with follow-ups: old finding",
                "PASS",
                "PASS",
            ),
            ("ordinary summary", "PASS", "PASS"),
            ("", "PASS", "PASS"),
            ("ordinary failure", "FAIL", "FAIL"),
        ] {
            let task = BTreeMap::from([(
                HISTORY.into(),
                JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([(
                    "reviewId".into(),
                    JsonValue::String("r1".into()),
                )]))]),
            )]);
            let review = StoredRecord {
                id: "r1".into(),
                version: 1,
                fields: BTreeMap::from([
                    ("verdict".into(), JsonValue::String(verdict.into())),
                    ("summary".into(), JsonValue::String(summary.into())),
                ]),
            };
            let found = earlier(|_| Ok(Some(review.clone())), &task).unwrap();
            assert!(
                found.verdicts.contains(&format!("Round 1 ({expected}):")),
                "{}",
                found.verdicts
            );
        }
    }

    #[test]
    fn prior_verdicts_identify_the_retained_rounds_and_returned_findings() {
        let mut task = BTreeMap::from([(
            "lastReworkFindings".into(),
            JsonValue::String("repair".into()),
        )]);
        let returned = earlier(|_| unreachable!(), &task).unwrap();
        assert_eq!(returned.verdicts, "Round 1 (FAIL):\nrepair\n\n");
        for n in 0..=HISTORY_MAX {
            remember(&mut task, &format!("review-{n}"));
        }
        let retained = earlier(
            |id| {
                Ok(Some(StoredRecord {
                    id: id.into(),
                    version: 1,
                    fields: BTreeMap::from([
                        ("verdict".into(), JsonValue::String("FAIL".into())),
                        ("summary".into(), JsonValue::String(id.into())),
                    ]),
                }))
            },
            &task,
        )
        .unwrap();
        for text in [retained.text, retained.verdicts] {
            assert!(text.contains("last 6 reviews"));
            assert!(!text.contains("review-0"));
            assert!(text.contains("review-1") && text.contains("review-6"));
        }
    }

    #[test]
    fn converge_required_names_exclude_optional_checks() {
        let policy = JsonValue::Object(BTreeMap::from([(
            "requiredChecks".into(),
            JsonValue::Array(vec![JsonValue::String("required".into())]),
        )]));
        let task = BTreeMap::from([(
            "checks".into(),
            JsonValue::Array(vec![
                JsonValue::Object(BTreeMap::from([(
                    "name".into(),
                    JsonValue::String("required".into()),
                )])),
                JsonValue::Object(BTreeMap::from([(
                    "name".into(),
                    JsonValue::String("optional".into()),
                )])),
            ]),
        )]);
        let history = earlier(|_| panic!("no prior review needed"), &task).unwrap();
        let round = request_part(
            history,
            &mut |_, _| panic!("no diff needed"),
            &policy,
            &task,
            None,
            "tip",
            None,
        )
        .unwrap();
        let JsonValue::Object(body) = round.body else {
            panic!("body")
        };
        assert_eq!(
            body["requiredChecks"],
            JsonValue::Array(vec![JsonValue::String("required".into())])
        );
    }

    #[test]
    fn converge_notice_orders_impacts_without_requesting_duplicate_rework() {
        let part = JsonValue::Object(BTreeMap::from([
            ("round".into(), number(2)),
            ("rule".into(), JsonValue::String("serious".into())),
            ("changed".into(), JsonValue::Object(BTreeMap::new())),
        ]));
        let request = StoredRecord {
            id: "request".into(),
            version: 1,
            fields: BTreeMap::from([(
                "body".into(),
                JsonValue::Object(BTreeMap::from([("converge".into(), part)])),
            )]),
        };
        let reason = "Finding: x:1 | nice | what: plain\nFinding: y:2 | should | IMPACT crash | what: \"$HOME `danger`\"";
        let notice =
            followup_notice(Some(&request), "task_123", &Verdict::Fail, Some(reason)).unwrap();
        assert!(
            notice.find("y:2").unwrap() < notice.find("x:1").unwrap(),
            "{notice}"
        );
        assert!(notice.contains("remains FAIL"));
        assert!(!notice.contains("wefton task return"));
        assert!(!notice.contains("PASS"));
    }
    #[test]
    fn capped_with_rest_states_bytes_and_pointer() {
        let long = "中".repeat(5000);
        let cut = capped_with_rest(&long, 100, "full verdict in review ledger");
        assert!(
            cut.contains("[...cut at 99/15000 bytes; full verdict in review ledger]"),
            "{cut}"
        );
    }

    #[test]
    fn converge_notice_caps_rows_and_prioritizes_existing_security() {
        let part = JsonValue::Object(BTreeMap::from([
            ("round".into(), number(2)),
            ("rule".into(), JsonValue::String("serious".into())),
            ("changed".into(), JsonValue::Object(BTreeMap::new())),
            ("taskChanged".into(), JsonValue::Object(BTreeMap::new())),
        ]));
        let request = StoredRecord {
            id: "request".into(),
            version: 1,
            fields: BTreeMap::from([(
                "body".into(),
                JsonValue::Object(BTreeMap::from([("converge".into(), part)])),
            )]),
        };
        let mut rows: Vec<String> = (0..25)
            .map(|i| format!("Finding: x:{i} | nice | what: plain"))
            .collect();
        rows.push("Finding: security.rs:1 | must | IMPACT: security | REPRO: r | RESULT: x".into());
        let notice = followup_notice(
            Some(&request),
            "task_123",
            &Verdict::Fail,
            Some(&rows.join("\n")),
        )
        .unwrap();
        assert!(notice.find("security.rs").unwrap() < notice.find("x:0").unwrap());
        assert!(notice.contains("existing code outside the task"));
        assert!(notice.contains("and 6 more: `wefton task show task_123`"));
        assert!(notice.chars().count() <= 12_000);
        assert_eq!(notice.matches("- [").count(), 20);
    }
}
