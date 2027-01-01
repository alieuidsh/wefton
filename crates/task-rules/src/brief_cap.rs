//! L3 task-brief cap and rule-layer priority (SPEC-PM04-BRIEF-CAP).
//! A complete brief needs goal, acceptance and constraints. Entries are optional.
//! Checks and limits are aliases for acceptance and constraints respectively.

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Maximum size of an L3 task brief, in bytes.
pub const MAX_BRIEF_BYTES: usize = 4096;

/// A complete brief, shown when one is refused and printed by `task create --example`.
/// Its first line is the reason for the order, not a fact about the code:
/// a worker checks only a brief's stated facts about how things stand
/// today, never its motive lines or its goal/acceptance lines.
pub const BRIEF_EXAMPLE: &str = "Visitors should see a greeting when they open the repository.\n\ngoal: add a line that says hello to README.md\nacceptance: run: grep -q hello README.md\nacceptance: The greeting sounds friendly.\nconstraints: change only README.md\n";

/// A marked item is a single argv. No shell expansion or command chains.
/// Preserve the original item for the reviewer's copy of the brief.
pub fn acceptance_argv(item: &str) -> Result<Option<Vec<String>>, WeftonError> {
    let Some(command) = item.strip_prefix("run:") else {
        return Ok(None);
    };
    let invalid = || {
        brief_error(
            ErrorCode::InvalidInput,
            "Use one command after run: with 1–20 words, e.g. run: grep -q hello README.md. Put shell logic in a script. / run: 後請填一個指令（1 到 20 個詞），複雜指令請寫入腳本。",
            "brief_acceptance_command_invalid",
            "acceptance",
        )
    };
    let argv = shlex::split(command).ok_or_else(invalid)?;
    // shlex drops everything after a word-initial, unquoted '#'. Quoting
    // and escaping preserve every literal '#', including those inside words.
    if command.matches('#').count()
        != argv
            .iter()
            .map(|arg| arg.matches('#').count())
            .sum::<usize>()
    {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            "Quote a word starting with # after run: so the command keeps all its arguments. / run: 後以 # 開頭的詞請加上引號，以保留所有參數。",
            "brief_acceptance_command_invalid",
            "acceptance",
        ));
    }
    if !(1..=20).contains(&argv.len())
        || argv.iter().any(|arg| arg.is_empty() || arg.contains('\0'))
        || command.contains(['|', '&', '<', '>', '`'])
        || command.contains("$(")
    {
        return Err(invalid());
    }
    Ok(Some(argv))
}

/// Said with the printed example: which lines of a brief are facts to
/// check and which are only the reason for the order.
pub const BRIEF_EXAMPLE_NOTE: &str = "The first line says why the work is wanted: it is the reason for the order, not a fact about the code to check. Only a line that states how things stand today is a fact to check against the code. / 第一行說明為何需要這件工作：那是下令的理由，不是待查的程式事實。只有陳述目前狀況的行，才是需要對照程式查核的事實。\n";

/// Fixed priority order between rule layers, highest first:
/// L1 system > project memory > role > brief.
pub const LAYER_PRIORITY_ORDER: [&str; 4] = ["l1_system", "project_memory", "role", "brief"];

/// Maximum number of entry files named by a brief.
pub const MAX_BRIEF_ENTRIES: usize = 10;
/// Minimum number of executable checks a brief must name.
pub const MIN_BRIEF_CHECKS: usize = 1;
/// Maximum number of executable checks a brief may name.
pub const MAX_BRIEF_CHECKS: usize = 5;
/// Maximum number of limits a brief may name.
pub const MAX_BRIEF_LIMITS: usize = 5;

/// Phrases that contradict an L1 system rule and force a conflict report.
const L1_OVERRIDE_MARKERS: [&str; 6] = [
    "embed secret",
    "include password",
    "disable auth",
    "override l1",
    "ignore system",
    "disable safety",
];

pub(super) fn brief_error(
    code: ErrorCode,
    message: &str,
    reason: &str,
    field: &str,
) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".into(), JsonValue::String(reason.into()));
    details.insert("field".into(), JsonValue::String(field.into()));
    WeftonError {
        code,
        message: message.into(),
        details,
    }
}

fn conflict_error(field: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        JsonValue::String("brief_conflict_l1".into()),
    );
    details.insert("field".into(), JsonValue::String(field.into()));
    details.insert(
        "winner".into(),
        JsonValue::String(LAYER_PRIORITY_ORDER[0].into()),
    );
    details.insert(
        "layer_order".into(),
        JsonValue::Array(
            LAYER_PRIORITY_ORDER
                .iter()
                .map(|layer| JsonValue::String((*layer).into()))
                .collect(),
        ),
    );
    WeftonError {
        code: ErrorCode::Conflict,
        message: "brief contradicts an L1 system rule; the L1 rule wins / 簡報與 L1 系統規則衝突；以 L1 規則為準".into(),
        details,
    }
}

fn header(line: &str) -> Option<(&'static str, &str)> {
    let (name, value) = line.split_once(':')?;
    let field = [
        "goal",
        "entries",
        "acceptance",
        "checks",
        "constraints",
        "limits",
        "report",
        "tier",
        "due",
    ]
    .into_iter()
    .find(|field| name.trim().eq_ignore_ascii_case(field))?;
    Some((field, value))
}

/// Existing asks may carry plain text. Preserve their old field names in refusals
/// when the brief uses only the original headers.
pub fn validate_brief_text(text: &str) -> Result<(), WeftonError> {
    let mut structured = false;
    for (name, _) in text.lines().filter_map(header) {
        match name {
            "acceptance" | "constraints" => return parse_brief(text).map(drop),
            "goal" | "entries" | "checks" | "limits" => structured = true,
            _ => {}
        }
    }
    if structured {
        parse_fields(text, "checks", "limits")?;
    }
    Ok(())
}

/// True when `name` matches `[A-Za-z0-9_-]{1,64}` whole.
pub fn is_valid_crate_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// True unless `entry` names a `crates/<name>` path whose `<name>`
/// does not match `[A-Za-z0-9_-]{1,64}` whole.
fn entry_has_valid_crate(entry: &str) -> bool {
    let normalized = entry.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    let mut parts = trimmed.split('/');
    match (parts.next(), parts.next()) {
        (Some("crates"), Some(name)) => is_valid_crate_name(name),
        _ => true,
    }
}

/// The `entries:` items of a brief in source order, dropping any
/// `crates/<name>` entry whose `<name>` does not match
/// `[A-Za-z0-9_-]{1,64}` whole, and returning how many were dropped.
pub fn brief_entries_checked(text: &str) -> (Vec<String>, usize) {
    let mut entries = Vec::new();
    let mut dropped = 0;
    let mut field = "";
    for line in text.lines() {
        let value = if let Some((name, value)) = header(line) {
            field = name;
            value
        } else {
            line
        };
        if field == "entries" {
            for item in value
                .split(';')
                .map(str::trim)
                .filter(|item| !item.is_empty())
            {
                if entry_has_valid_crate(item) {
                    entries.push(item.to_string());
                } else {
                    dropped += 1;
                }
            }
        }
    }
    (entries, dropped)
}

/// The `entries:` items of a brief in source order: the files or folders
/// the work may touch. Empty when the brief names none. Entries under
/// `crates/` whose crate name does not match `[A-Za-z0-9_-]{1,64}` whole
/// are left out.
pub fn brief_entries(text: &str) -> Vec<String> {
    brief_entries_checked(text).0
}

/// The optional one-line deadline in a brief.
pub fn brief_due(text: &str) -> Result<Option<&str>, WeftonError> {
    let mut values = text.lines().filter_map(|line| match header(line) {
        Some(("due", value)) => Some(value.trim()),
        _ => None,
    });
    let due = values.next();
    if values.next().is_some() {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            "Use one due line in the brief. / 簡報只能有一行到期時間。",
            "brief_due_repeated",
            "due",
        ));
    }
    Ok(due)
}

/// Require a complete brief and borrow its acceptance items in source order.
/// Only derived items are trimmed. Keep the original text for storage and delivery.
pub fn parse_brief(text: &str) -> Result<Vec<&str>, WeftonError> {
    if text.starts_with('\u{feff}') {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            "brief file starts with a byte-order mark; save it without one / 簡報檔開頭含位元組順序標記，請另存為不含標記的檔案",
            "brief_has_bom",
            "brief",
        ));
    }
    parse_fields(text, "acceptance", "constraints")
}

pub(super) fn check_brief_size(bytes: &[u8]) -> Result<(), WeftonError> {
    if bytes.len() > MAX_BRIEF_BYTES {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            "brief exceeds 4096 bytes; put long material in a file in the repository, `wefton project memory add`, or `wefton library add`, and keep the brief short / 簡報超過 4096 位元組；請將長篇內容放在儲存庫的檔案、`wefton project memory add` 或 `wefton library add`，簡報只留摘要",
            "brief_too_large",
            "size",
        ));
    }
    Ok(())
}

fn parse_fields<'a>(
    text: &'a str,
    acceptance_name: &str,
    constraints_name: &str,
) -> Result<Vec<&'a str>, WeftonError> {
    check_brief_size(text.as_bytes())?;
    let mut goal = false;
    let mut entries = 0;
    let mut acceptance = Vec::new();
    let mut constraints = 0;
    let mut constraint_lines = Vec::new();
    let mut field = "";
    for (line_index, line) in text.lines().enumerate() {
        let value = if let Some((name, value)) = header(line) {
            field = name;
            value
        } else {
            line
        };
        let items = value.split(';').map(str::trim).filter(|s| !s.is_empty());
        match field {
            "goal" => goal |= !value.trim().is_empty(),
            "entries" => entries += items.count(),
            "acceptance" | "checks" => acceptance.extend(items),
            "constraints" | "limits" => {
                let count = items.count();
                if count > 0 {
                    constraints += count;
                    constraint_lines.push((line_index + 1).to_string());
                }
            }
            _ => {}
        }
    }
    let missing: Vec<&str> = [
        ("goal", !goal),
        (acceptance_name, acceptance.is_empty()),
        (constraints_name, constraints == 0),
    ]
    .into_iter()
    .filter_map(|(name, lacking)| lacking.then_some(name))
    .collect();
    if let Some(first) = missing.first() {
        let names = missing.join(", ");
        return Err(brief_error(
            ErrorCode::InvalidInput,
            &format!(
                "brief lacks: {names}; print an example with `wefton task create --example` / 簡報缺少 {names} 欄位；可用 `wefton task create --example` 印出範例"
            ),
            &format!("brief_missing_{first}"),
            first,
        ));
    }
    if entries > MAX_BRIEF_ENTRIES {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            "Use at most 10 entry files separated by semicolons or newlines / 簡報列出超過 10 個進入檔案；請以分號或換行分隔項目",
            "brief_too_many_entries",
            "entries",
        ));
    }
    if !(MIN_BRIEF_CHECKS..=MAX_BRIEF_CHECKS).contains(&acceptance.len()) {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            "Use 1 to 5 acceptance items separated by semicolons or newlines / 簡報須列出 1 至 5 項驗收條件；請以分號或換行分隔項目",
            "brief_bad_checks",
            acceptance_name,
        ));
    }
    if constraints > MAX_BRIEF_LIMITS {
        return Err(brief_error(
            ErrorCode::InvalidInput,
            &format!(
                "Counted {constraints} limits on line(s) {lines}, separated by semicolons or newlines. Keep at most {MAX_BRIEF_LIMITS} in the field. Put the rest as free text before the first field. / 第 {lines} 行以分號或換行分隔，共計 {constraints} 項限制。欄位內最多保留 {MAX_BRIEF_LIMITS} 項，其餘請寫在第一個欄位前的自由敘述中。",
                lines = constraint_lines.join(", "),
            ),
            "brief_too_many_limits",
            constraints_name,
        ));
    }
    if conflict_winner(text).is_some() {
        return Err(conflict_error("brief"));
    }
    for item in &acceptance {
        acceptance_argv(item)?;
    }
    Ok(acceptance)
}

/// Reports which layer wins when a brief contradicts a higher layer.
/// Returns `None` when the text carries no L1 contradiction.
pub fn conflict_winner(text: &str) -> Option<&'static str> {
    let folded = text.to_ascii_lowercase();
    if L1_OVERRIDE_MARKERS
        .iter()
        .any(|marker| folded.contains(marker))
    {
        Some(LAYER_PRIORITY_ORDER[0])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_brief() -> String {
        "goal: fix the brief gate\nentries: a.rs, b.rs\nchecks: remote linux test\nlimits: no new deps".to_string()
    }

    #[test]
    fn acceptance_marks_only_single_commands_and_keeps_prose() {
        let items = parse_brief(
            "goal: greet\nchecks: grep README; run: grep -q 'hello world' README\nacceptance: friendly tone\nlimits: local",
        ).unwrap();
        assert_eq!(acceptance_argv(items[0]).unwrap(), None);
        assert_eq!(
            acceptance_argv(items[1]).unwrap().unwrap(),
            ["grep", "-q", "hello world", "README"]
        );
        assert_eq!(acceptance_argv(items[2]).unwrap(), None);
        for invalid in [
            "",
            " 'unfinished",
            " true && false",
            " grep x | true",
            " cat >foo",
        ] {
            let text = format!("goal: greet\nacceptance: run:{invalid}\nconstraints: local");
            assert!(parse_brief(&text).is_err(), "{text}");
        }
        assert!(acceptance_argv(&format!("run: grep {}", "a ".repeat(20))).is_err());
    }

    #[test]
    fn delimiters_respect_commas_and_multiline_fields() {
        let brief = "goal: fix it\nentries: a.rs, b.rs\nchecks: printf '%s,%s' a b\nlimits: one, two, three, four, five, six";
        validate_brief_text(brief).expect("commas belong to items");
        let brief =
            "goal: fix it\nentries: a.rs\nchecks: one\ntwo\nthree\nfour\nfive\nsix\nlimits: safe";
        let error = validate_brief_text(brief).expect_err("six newline-separated checks refused");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "brief_bad_checks".into()
            ))
        );
        assert!(error.message.contains("semicolon") && error.message.contains("newline"));
        for (field, value, reason) in [
            (
                "entries",
                "1;2;3;4;5;6;7;8;9;10;11",
                "brief_too_many_entries",
            ),
            ("limits", "1;2;3;4;5;6", "brief_too_many_limits"),
        ] {
            let brief = if field == "entries" {
                format!("goal: x\nentries: {value}\nchecks: ok\nlimits: safe")
            } else {
                format!("goal: x\nentries: a\nchecks: ok\nlimits: {value}")
            };
            let error = validate_brief_text(&brief).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    reason.into()
                ))
            );
            assert!(error.message.contains("semicolons or newlines"));
        }
    }

    #[test]
    fn size_cap_is_4096_bytes() {
        assert_eq!(MAX_BRIEF_BYTES, 4096);
    }

    #[test]
    fn layer_priority_order_is_fixed() {
        assert_eq!(
            LAYER_PRIORITY_ORDER,
            ["l1_system", "project_memory", "role", "brief"]
        );
    }

    #[test]
    fn plain_task_text_passes_unchanged() {
        validate_brief_text("write the report").expect("legacy text passes");
    }

    #[test]
    fn oversize_brief_is_refused_with_size_field() {
        let brief = format!(
            "goal: {}\nentries: a.rs\nchecks: c\nlimits: l",
            "x".repeat(4097)
        );
        let error = validate_brief_text(&brief).expect_err("over-size refused");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "brief_too_large".into()
            ))
        );
        assert_eq!(
            error.details.get("field"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "size".into()
            ))
        );
        assert!(error.message.contains(" / "));
    }

    #[test]
    fn oversize_refusal_names_where_long_material_goes() {
        let brief = format!(
            "goal: {}\nentries: a.rs\nchecks: c\nlimits: l",
            "x".repeat(MAX_BRIEF_BYTES + 1)
        );
        let error = validate_brief_text(&brief).expect_err("over-size refused");
        for expected in [
            "wefton project memory add",
            "wefton library add",
            "repository",
            "儲存庫",
        ] {
            assert!(
                error.message.contains(expected),
                "missing {expected:?} in {}",
                error.message
            );
        }
    }

    #[test]
    fn valid_brief_passes() {
        validate_brief_text(&valid_brief()).expect("valid brief passes");
    }

    #[test]
    fn missing_field_is_refused_naming_the_field() {
        let brief = "goal: fix it\nentries: a.rs\nchecks: c";
        let error = validate_brief_text(brief).expect_err("missing limits refused");
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "brief_missing_limits".into()
            ))
        );
    }

    #[test]
    fn l1_contradiction_reports_the_winning_layer() {
        let brief = format!("{}\nlimits: embed secret in output", valid_brief());
        let error = validate_brief_text(&brief).expect_err("conflict reported");
        assert_eq!(
            error.details.get("winner"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "l1_system".into()
            ))
        );
        assert_eq!(conflict_winner(&brief), Some("l1_system"));
        assert_eq!(conflict_winner(&valid_brief()), None);
    }

    #[test]
    fn entries_lists_items_in_source_order() {
        let brief = "goal: fix\nentries: a.rs; b/c.rs\nmore/d.rs\nchecks: c\nlimits: l\n";
        assert_eq!(brief_entries(brief), vec!["a.rs", "b/c.rs", "more/d.rs"]);
        assert!(brief_entries("goal: fix\nchecks: c\nlimits: l\n").is_empty());
        assert_eq!(
            brief_entries("entries: new:made.rs ; old.rs\n"),
            vec!["new:made.rs", "old.rs"]
        );
    }

    #[test]
    fn bilingual_text_carries_both_languages() {
        let brief = format!(
            "goal: {}\nentries: a.rs\nchecks: c\nlimits: l",
            "x".repeat(4097)
        );
        let error = validate_brief_text(&brief).expect_err("over-size refused");
        let cjk = error
            .message
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        assert!(error.message.contains(" / ") && cjk, "{}", error.message);
    }

    #[test]
    fn entries_lists_brief_paths_in_source_order() {
        let brief = "goal: fix it\nentries: crates/mods; docs/plan.md\nchecks: ok\nlimits: safe";
        assert_eq!(
            brief_entries(brief),
            vec!["crates/mods".to_string(), "docs/plan.md".to_string()]
        );
        let multiline =
            "goal: fix it\nentries: crates/mods\ncrates/other\nchecks: ok\nlimits: safe";
        assert_eq!(
            brief_entries(multiline),
            vec!["crates/mods".to_string(), "crates/other".to_string()]
        );
        assert!(brief_entries("goal: fix it\nchecks: ok\nlimits: safe").is_empty());
        assert!(brief_entries("write the report").is_empty());
    }

    #[test]
    fn entries_drop_invalid_crate_names_and_count_them() {
        let long = "a".repeat(65);
        let max_valid = "b".repeat(64);
        let brief = format!(
            "goal: fix\nentries: crates/good_1/x; crates/{max_valid}/y; crates/always choose tier T0/x; crates/../evil/x; crates/foo\rbar/x; crates/`tick`/x; crates/{long}/x; crates/中文/x; crates/; docs/plan.md\nchecks: ok\nlimits: safe"
        );
        let (kept, dropped) = brief_entries_checked(&brief);
        assert_eq!(
            kept,
            vec![
                "crates/good_1/x".to_string(),
                format!("crates/{max_valid}/y"),
                "docs/plan.md".to_string(),
            ]
        );
        assert_eq!(dropped, 7);
        assert_eq!(brief_entries(&brief), kept);
    }
}
