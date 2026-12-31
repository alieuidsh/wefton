use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_review_rules::orch_evidence::{CheckEvidence, Evidence};
use wefton_review_rules::orch_evidence::{evidence_lines, evidence_of, max_evidence_chars};
use wefton_review_rules::review_directives::ReviewDirective as D;
use wefton_review_rules::review_directives::rework_request_key;
use wefton_review_rules::review_directives::{CheckLine, DirectiveKind, Verdict};
use wefton_review_rules::review_directives::{ReviewRequestArgsInput, directive_lines_of};
use wefton_review_rules::review_directives::{focus_char_cap, has_verdict_line};
use wefton_review_rules::review_directives::{parse_verdict_line, review_checks_of};
use wefton_review_rules::review_directives::{review_directives_of, review_question_of};
use wefton_review_rules::review_directives::{review_request_args, review_request_key};

const TID: &str = "task_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn s(t: &str) -> String {
    t.to_string()
}

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| s(i)).collect()
}

fn checks(e: &Evidence) -> Vec<String> {
    let one = |c: &CheckEvidence| {
        let exit = c.exit.map_or(s("-"), |x| x.to_string());
        format!("{}|{exit}|{}", c.name.as_deref().unwrap_or("-"), c.text)
    };
    e.checks.iter().map(one).collect()
}

fn fields(e: &Evidence) -> Vec<Option<String>> {
    let all = [&e.repro, &e.root_cause, &e.baseline, &e.result, &e.method];
    all.into_iter().cloned().collect()
}

fn result_of(value: &str) -> Option<String> {
    evidence_of(&format!("TASK_REPORT: done\n  RESULT: {value}")).result
}

fn ev(checks: Vec<CheckEvidence>) -> Evidence {
    let mut e = evidence_of("");
    e.checks = checks;
    e
}

fn ck(name: Option<&str>, exit: Option<i64>, text: &str) -> CheckEvidence {
    CheckEvidence {
        name: name.map(s),
        exit,
        text: s(text),
    }
}

fn lines_of(c: CheckEvidence) -> Vec<String> {
    evidence_lines(&ev(vec![c]))
}

fn word(w: &Verdict) -> &'static str {
    match w {
        Verdict::Pass => "PASS",
        Verdict::Fail => "FAIL",
    }
}

fn kind_word(kind: &DirectiveKind) -> &'static str {
    match kind {
        DirectiveKind::Verdict => "Verdict",
        DirectiveKind::TaskReport => "TaskReport",
        DirectiveKind::Review => "Review",
        DirectiveKind::Question => "Question",
    }
}

fn show(d: &D) -> String {
    let id = |t: &Option<String>| t.clone().unwrap_or(s("-"));
    match d {
        D::Verdict {
            index,
            verdict,
            task_id,
            summary,
        } => {
            format!("V|{index}|{}|{}|{summary}", word(verdict), id(task_id))
        }
        D::TaskReport {
            index,
            task_id,
            summary,
        } => format!("T|{index}|{}|{summary}", id(task_id)),
        D::Review { index, task_id } => format!("R|{index}|{}", id(task_id)),
        D::Question { index, question } => format!("Q|{index}|{question}"),
        D::Malformed { index, kind } => format!("M|{index}|{}", kind_word(kind)),
    }
}

fn shown(text: &str) -> Vec<String> {
    review_directives_of(text).iter().map(show).collect()
}

fn summaries(text: &str) -> Vec<String> {
    let pick = |d: D| match d {
        D::Verdict { summary, .. } => Some(summary),
        _ => None,
    };
    let all = review_directives_of(text);
    all.into_iter().filter_map(pick).collect()
}

fn checks_of(text: &str) -> Vec<String> {
    let one = |c: &CheckLine| format!("{}|{}", c.name, c.exit_code);
    review_checks_of(text).iter().map(one).collect()
}

fn st(t: &str) -> JsonValue {
    JsonValue::String(s(t))
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn rec(fields: &str) -> JsonValue {
    let pair = |f: &str| f.split_once('=').map(|(k, x)| (s(k), st(x)));
    JsonValue::Object(fields.split(';').filter_map(pair).collect())
}

fn input(task: JsonValue, changed: Option<JsonValue>) -> ReviewRequestArgsInput {
    ReviewRequestArgsInput {
        project_id: s("p"),
        task,
        assigner: rec("id=s"),
        reviewer: rec("id=r"),
        assignee: Some(rec("id=e;worktree=/worktree")),
        author_alias: None,
        reviewer_mounts: Vec::new(),
        key: s("k"),
        changed_files: changed,
        artifact: None,
    }
}

fn base_task() -> JsonValue {
    rec("id=t;assignee=e;description=check sum.js")
}

fn body_text(i: &ReviewRequestArgsInput) -> String {
    match review_request_args(i).body.get("text") {
        Some(JsonValue::String(t)) => t.clone(),
        _ => s("<no text>"),
    }
}

#[test]
fn f9_evidence_of_inline_segments() {
    let e = evidence_of("TASK_REPORT t1: done; CHECK build: exit 0; REPRO: …");
    assert_eq!(checks(&e), v(&["build|0|exit 0"]));
    assert_eq!(fields(&e), vec![Some(s("…")), None, None, None, None]);
    assert!(e.refs.is_empty());
}

#[test]
fn f9_evidence_of_ignores_fenced_keys() {
    let text = "TASK_REPORT: done\n  ```\n  REPRO: hidden\n  CHECK fenced: exit 0\n  ```";
    let e = evidence_of(text);
    assert_eq!(e.repro, None);
    assert!(e.checks.is_empty());
}

#[test]
fn f9_value_2000_chars_kept() {
    assert_eq!(result_of(&"a".repeat(2000)), Some("a".repeat(2000)));
}

#[test]
fn f9_value_2001_chars_cut_to_2000() {
    assert_eq!(result_of(&"a".repeat(2001)), Some("a".repeat(2000)));
}

#[test]
fn f9_cap_counts_chars_not_bytes() {
    let value = "好".repeat(2000);
    assert_eq!(value.len(), 6000);
    let result = result_of(&value);
    assert_eq!(result.as_ref().map(|r| r.chars().count()), Some(2000));
    assert_eq!(result, Some(value));
}

#[test]
fn f9_max_evidence_chars_is_2000() {
    assert_eq!(max_evidence_chars(), 2000);
}

#[test]
fn f9_indented_continuation_lines() {
    let text = "I fixed it.\nTASK_REPORT: parser no longer crashes on empty lines\n  REPRO: tests/unit/parser.test.js \"empty line\" failed before the fix\n  ROOT_CAUSE: src/parser.js:41 calls trim on null\n  CHECK unit: exit 0\n  CHECK lint: exit code 2\n  REFS: src/parser.js:41, tests/unit/parser.test.js:10";
    let e = evidence_of(text);
    let repro = "tests/unit/parser.test.js \"empty line\" failed before the fix";
    assert_eq!(e.repro, Some(s(repro)));
    assert_eq!(e.root_cause, Some(s("src/parser.js:41 calls trim on null")));
    assert_eq!(checks(&e), v(&["unit|0|exit 0", "lint|2|exit code 2"]));
    let refs = v(&["src/parser.js:41", "tests/unit/parser.test.js:10"]);
    assert_eq!(e.refs, refs);
}

#[test]
fn f9_markdown_emphasis_and_cjk_colon() {
    let text = "**TASK_REPORT**: one change to the cache\n- **BASELINE**: 120 ms median\n- RESULT：95 ms median\n* METHOD: 5 runs of bench.js\n- `CHECK` bench: passed";
    let e = evidence_of(text);
    assert_eq!(e.baseline, Some(s("120 ms median")));
    assert_eq!(e.result, Some(s("95 ms median")));
    assert_eq!(e.method, Some(s("5 runs of bench.js")));
    assert_eq!(checks(&e), v(&["bench|0|passed"]));
}

#[test]
fn f9_block_ends_at_blank_or_unindented() {
    let text = "REPRO: before the report, ignored\nTASK_REPORT: done\n  ```\n  CHECK fenced: exit 0\n  ```\n  > CHECK quoted: exit 0\n  CHECK unit: exit 0\n\n  CHECK after-blank: exit 0";
    let e = evidence_of(text);
    let names: Vec<String> = e.checks.iter().filter_map(|c| c.name.clone()).collect();
    assert_eq!(names, v(&["unit"]));
    assert_eq!(e.repro, None);
    let later = evidence_of("TASK_REPORT: done\nnot evidence\n  CHECK x: exit 0");
    assert_eq!(later.checks.len(), 0);
}

#[test]
fn f9_no_task_report_reads_every_line() {
    let e = evidence_of("CHECK: exit 1\nROOT_CAUSE extra: ignored\nRESULT: 3 of 3");
    assert_eq!(checks(&e), v(&["-|1|exit 1"]));
    assert_eq!(e.root_cause, None);
    assert_eq!(e.result, Some(s("3 of 3")));
    let empty = evidence_of("");
    assert_eq!(fields(&empty), vec![None; 5]);
    assert!(empty.checks.is_empty() && empty.refs.is_empty());
}

#[test]
fn f9_lines_emit_valid_check() {
    let lines = lines_of(ck(Some("build"), Some(0), "exit 0"));
    assert_eq!(lines, v(&["CHECK build: exit 0"]));
}

#[test]
fn f9_lines_skip_check_without_name() {
    assert_eq!(lines_of(ck(None, Some(1), "exit 1")), v(&[]));
}

#[test]
fn f9_lines_skip_check_without_exit() {
    assert_eq!(lines_of(ck(Some("lint"), None, "passed")), v(&[]));
}

#[test]
fn f9_lines_skip_invalid_check_name() {
    assert_eq!(lines_of(ck(Some("Bad Name"), Some(0), "exit 0")), v(&[]));
}

#[test]
fn f9_lines_negative_exit_is_integer() {
    let lines = lines_of(ck(Some("build"), Some(-1), "exit -1"));
    assert_eq!(lines, v(&["CHECK build: exit -1"]));
}

#[test]
fn f9_lines_canonical_order() {
    let mut e = ev(vec![ck(Some("build"), Some(0), "exit 0")]);
    let slots = [
        &mut e.repro,
        &mut e.root_cause,
        &mut e.baseline,
        &mut e.result,
        &mut e.method,
    ];
    for (slot, value) in slots.into_iter().zip(["r", "c", "b", "s", "m"]) {
        *slot = Some(s(value));
    }
    e.refs = v(&["a:1", "b:2"]);
    let expected =
        "CHECK build: exit 0|REPRO: r|ROOT_CAUSE: c|BASELINE: b|RESULT: s|METHOD: m|REFS: a:1, b:2";
    let expected: Vec<&str> = expected.split('|').collect();
    assert_eq!(evidence_lines(&e), v(&expected));
}

#[test]
fn r7_parse_verdict_line_pass_with_task_id() {
    let Some(line) = parse_verdict_line(&format!("VERDICT PASS {TID}: looks right")) else {
        panic!("no verdict line");
    };
    assert!(matches!(line.verdict, Verdict::Pass));
    assert_eq!(line.task_id, Some(s(TID)));
    assert_eq!(line.text, "looks right");
}

#[test]
fn r7_parse_verdict_line_fail_without_task_id() {
    let Some(line) = parse_verdict_line("VERDICT FAIL: wrong output") else {
        panic!("no verdict line");
    };
    assert!(matches!(line.verdict, Verdict::Fail));
    assert_eq!(line.task_id, None);
    assert_eq!(line.text, "wrong output");
}

#[test]
fn r7_parse_verdict_line_unknown_word_is_prose() {
    assert!(parse_verdict_line("VERDICT maybe: unsure").is_none());
}

#[test]
fn r7_parse_verdict_line_bad_task_id_is_prose() {
    assert!(parse_verdict_line("VERDICT PASS task_123: reason").is_none());
}

#[test]
fn r7_has_verdict_line_well_formed() {
    assert!(has_verdict_line("review text\nVERDICT PASS: looks right"));
    assert!(has_verdict_line("VERDICT FAIL: wrong output"));
    assert!(!has_verdict_line(
        "  verdict pass: lower case is not a VERDICT line"
    ));
    assert!(!has_verdict_line("review text only"));
    assert!(!has_verdict_line(""));
}

#[test]
fn r7_has_verdict_line_malformed() {
    assert!(!has_verdict_line("VERDICT maybe: unsure"));
    assert!(!has_verdict_line("VERDICT PASS task_123: reason"));
    assert!(!has_verdict_line("VERDICT PASS ok"));
}

#[test]
fn r7_has_verdict_line_mid_line_is_prose() {
    assert!(!has_verdict_line(
        "the reviewer wrote VERDICT PASS: ok inline"
    ));
}

#[test]
fn r7_documented_verdicts_parse_consistently() {
    for w in ["PASS", "FAIL"] {
        for (id, task) in [(TID, format!(" {TID}")), ("-", s(""))] {
            let text = format!("VERDICT {w}{task}: reason");
            assert!(has_verdict_line(&text));
            assert_eq!(shown(&text)[0], format!("V|r0|{w}|{id}|reason"));
        }
    }
}

#[test]
fn r7_review_line_task_id_or_none() {
    assert_eq!(shown(&format!("REVIEW {TID}")), vec![format!("R|r0|{TID}")]);
    assert_eq!(shown("REVIEW"), v(&["R|r0|-"]));
    assert_eq!(shown("REVIEW invalid"), v(&["M|r0|Review"]));
}

#[test]
fn r7_question_line_parses() {
    let text = "looked at the copy\nQUESTION: please share the failing log";
    assert_eq!(shown(text), v(&["Q|r0|please share the failing log"]));
    let asked = review_question_of("QUESTION: need context\nVERDICT PASS: ok");
    assert_eq!(asked, Some(s("need context")));
    assert_eq!(review_question_of("VERDICT PASS: ok"), None);
}

#[test]
fn r7_check_lines_parse_per_command() {
    let text = "VERDICT PASS task_abc: looks good\nCHECK unit: exit 0\nCHECK lint: exit 1";
    assert_eq!(checks_of(text), v(&["unit|0", "lint|1"]));
    assert_eq!(checks_of("VERDICT PASS: no checks here"), v(&[]));
}

#[test]
fn r18_check_lines_after_review_text() {
    let text = "checked the copy\nCHECK unit: exit 0\nVERDICT PASS: good";
    assert_eq!(checks_of(text), v(&["unit|0"]));
}

#[test]
fn r18_pass_without_check_line_has_no_checks() {
    assert_eq!(review_checks_of("VERDICT PASS: looks fine").len(), 0);
}

#[test]
fn r18_check_line_negative_exit_code() {
    assert_eq!(checks_of("CHECK unit: exit -1"), v(&["unit|-1"]));
}

#[test]
fn r18_check_line_non_integer_exit_ignored() {
    assert_eq!(checks_of("CHECK unit: exit abc"), v(&[]));
}

#[test]
fn r7_fenced_directive_lines_are_inert() {
    let text = "```\nQUESTION: not a question\nCHECK x: exit 0\nVERDICT PASS: not a verdict\n```";
    assert_eq!(shown(text), v(&[]));
    assert_eq!(checks_of(text), v(&[]));
    assert_eq!(review_question_of(text), None);
}

#[test]
fn r7_fenced_check_control() {
    assert_eq!(
        checks_of("CHECK a: exit 0\n```\nCHECK b: exit 1\n```"),
        v(&["a|0"])
    );
}

#[test]
fn r7_bold_verdict_fail_summary_plain() {
    let got = shown("**VERDICT FAIL: tests missing**");
    assert_eq!(got, v(&["V|r0|FAIL|-|tests missing"]));
}

#[test]
fn r7_bold_verdict_colon_outside_emphasis() {
    assert_eq!(shown("__VERDICT PASS__: ok"), v(&["V|r0|PASS|-|ok"]));
    assert_eq!(shown("**VERDICT** PASS: fine"), v(&["V|r0|PASS|-|fine"]));
}

#[test]
fn r7_italic_bullet_numbered_backtick_forms() {
    let forms = "*VERDICT PASS: good*|- VERDICT PASS: bullet|* **VERDICT FAIL: starred**|1. VERDICT PASS: num|`VERDICT PASS: ticks`";
    let found: Vec<String> = forms.split('|').flat_map(summaries).collect();
    assert_eq!(found, v(&["good", "bullet", "starred", "num", "ticks"]));
    assert!(has_verdict_line("review done\n**VERDICT PASS**"));
}

#[test]
fn r7_fenced_verdict_ignored_real_one_read() {
    let fenced = "example:\n```\nVERDICT PASS: sample\n**VERDICT FAIL: x**\n```";
    assert_eq!(summaries(fenced).len(), 0);
    let real = shown("```\nVERDICT PASS: sample\n```\n**VERDICT FAIL: real**");
    assert_eq!(real, v(&["V|r0|FAIL|-|real"]));
}

#[test]
fn r7_quoted_verdict_lines_never_read() {
    let quoted = "> VERDICT PASS: copied|> **VERDICT PASS: copied**|- > VERDICT PASS: copied";
    for text in quoted.split('|') {
        assert_eq!(summaries(text).len(), 0, "{text}");
    }
}

#[test]
fn r7_bold_task_report_directive() {
    assert_eq!(shown("**TASK_REPORT: all done**"), v(&["T|r0|-|all done"]));
    assert_eq!(summaries("**VERDICT PASS**"), v(&[""]));
}

#[test]
fn r7_mid_line_verdict_is_prose() {
    let prose = "my verdict is VERDICT PASS: here|**Note** the VERDICT PASS: rule|The reviewer gave a **VERDICT FAIL: x**";
    for text in prose.split('|') {
        assert_eq!(summaries(text).len(), 0, "{text}");
    }
}

#[test]
fn r7_fence_closes_only_with_same_char_and_length() {
    for (opener, closer, other) in [("````js", "````", "~~~~"), ("~~~~text", "~~~~", "````")] {
        let short = &opener[..3];
        let inner = format!("SEND a: hidden request\n{short}\nTASK_REPORT: still hidden\n");
        let tail = format!("{other}\nVERDICT FAIL: still hidden\n{closer} trailing text\n");
        let end = format!("SEND a: also hidden\n{closer}\nSEND a: visible request");
        let text = format!("{opener}\n{inner}{tail}{end}");
        assert_eq!(shown(&text), v(&[]), "{text}");
    }
}

#[test]
fn r7_unclosed_fence_leaves_later_lines_inert() {
    let got = shown("VERDICT PASS: ok\n```\nVERDICT FAIL: hidden");
    assert_eq!(got, v(&["V|r0|PASS|-|ok"]));
    for opener in ["```", "````", "~~~"] {
        let text = format!("{opener}\nVERDICT PASS: hidden");
        assert_eq!(summaries(&text).len(), 0, "{opener}");
    }
    assert!(!has_verdict_line("```\nVERDICT PASS: hidden"));
}

#[test]
fn r7_multiline_verdict_summary_keeps_blank_line() {
    let reason = "summary\nfinding one\nfinding two\n\nfinding three\nfinding four\nfinding five";
    let got = shown(&format!("VERDICT FAIL: {reason}"));
    assert_eq!(got, vec![format!("V|r0|FAIL|-|{reason}")]);
}

#[test]
fn r7_a_long_verdict_summary_is_kept_whole() {
    let long = format!("summary\n{}END", "x".repeat(50_000));
    assert_eq!(summaries(&format!("VERDICT FAIL: {long}")), vec![long]);
    let lines: Vec<String> = (1..=300).map(|n| format!("finding {n}")).collect();
    let listed = format!("summary\n{}", lines.join("\n"));
    assert_eq!(summaries(&format!("VERDICT FAIL: {listed}")), vec![listed]);
}

#[test]
fn r7_only_a_runaway_summary_is_cut_and_says_so() {
    let found = summaries(&format!("VERDICT FAIL: {}", "x".repeat(200_001)));
    assert_eq!(found[0].chars().count(), 200_000);
    assert!(found[0].ends_with("the whole text is in the reply]"));
}

#[test]
fn r7_single_line_verdict_reason_exact() {
    let got = shown("VERDICT FAIL: single-line reason");
    assert_eq!(got, v(&["V|r0|FAIL|-|single-line reason"]));
}

#[test]
fn r7_pass_verdict_continuation_is_reason() {
    let got = shown("VERDICT PASS: passed\nadditional verification notes");
    assert_eq!(
        got,
        v(&["V|r0|PASS|-|passed\nadditional verification notes"])
    );
}

#[test]
fn r14_verdict_text_never_changes_verdict() {
    let fixtures = "FAIL:Unable to verify the full suite. Authentication test failed: any password is accepted.|FAIL:無法驗證完整測試；認證測試失敗，任何密碼都能登入。|FAIL:unable to verify, nothing found|FAIL:concrete defect|PASS:verified";
    for fixture in fixtures.split('|') {
        let (w, reason) = fixture.split_once(':').unwrap_or_default();
        let first = shown(&format!("VERDICT {w}: {reason}")).remove(0);
        assert!(first.starts_with(&format!("V|r0|{w}|")), "{first}");
    }
}

#[test]
fn r14_shape_words_leave_verdict_parsing() {
    for w in ["PASS", "FAIL"] {
        let shape = "src/a.js:1 a case, must fix\nNot checked: docs";
        let first = shown(&format!("VERDICT {w} {TID}: reason\n{shape}")).remove(0);
        assert!(
            first.starts_with(&format!("V|r0|{w}|{TID}|reason\n")),
            "{first}"
        );
    }
    assert_eq!(shown("VERDICT maybe: unsure"), v(&["M|r0|Verdict"]));
}

#[test]
fn r7_directive_indices_follow_order() {
    let got = shown("QUESTION: q1\nTASK_REPORT: done\nVERDICT PASS: ok");
    assert_eq!(got, v(&["Q|r0|q1", "T|r1|-|done", "V|r2|PASS|-|ok"]));
}

#[test]
fn r7_directive_lines_blank_fenced_region() {
    let lines = directive_lines_of("a\n```\nCHECK x: exit 0\n```\nCHECK y: exit 1");
    assert_eq!(lines, v(&["a", "", "", "", "CHECK y: exit 1"]));
}

#[test]
fn r7_request_args_task_context_and_template() {
    let mut map = BTreeMap::new();
    map.insert(s("paths"), JsonValue::Array(Vec::new()));
    map.insert(s("count"), int(0));
    let changed = JsonValue::Object(map);
    let i = input(base_task(), Some(changed.clone()));
    let text = body_text(&i);
    assert!(text.contains("Review task t: check sum.js"), "{text}");
    assert!(
        text.contains("begin the reply with VERDICT PASS:"),
        "{text}"
    );
    assert_eq!(
        review_request_args(&i).body.get("changedFiles"),
        Some(&changed)
    );
}

#[test]
fn r7_request_args_worktree_names_disposable_copy() {
    let text = body_text(&input(base_task(), None));
    assert!(
        text.contains("use the disposable copy named in your context pack"),
        "{text}"
    );
}

#[test]
fn r7_request_args_keeps_requirements_over_200_chars() {
    let (description, criterion) = ("d".repeat(285), "c".repeat(300));
    let mut task = BTreeMap::new();
    task.insert(s("id"), st("t"));
    task.insert(s("description"), st(&description));
    task.insert(
        s("acceptanceCriteria"),
        JsonValue::Array(vec![st(&criterion)]),
    );
    let text = body_text(&input(JsonValue::Object(task), None));
    assert!(text.contains(&description) && text.contains(&criterion));
}

#[test]
fn r7_request_args_brief_names_check_and_question() {
    let text = body_text(&input(base_task(), None));
    assert!(text.contains("disposable"), "{text}");
    assert!(
        text.contains("Check the premise of the brief first"),
        "{text}"
    );
    assert!(text.contains("FAILREC class="), "{text}");
    // Rules already in reviewer.md are not repeated word-for-word here.
    assert!(
        !text.contains("reviewer limits"),
        "duplicated READ_ONLY_TEXT should be omitted: {text}"
    );
    assert!(
        !text.contains("You are independent and start fresh"),
        "duplicated INDEPENDENT_TEXT should be omitted: {text}"
    );
    assert!(
        !text.contains("one row in the form of your role text"),
        "duplicated REPLY_TEXT should be omitted: {text}"
    );
}

#[test]
fn r14_request_args_carries_finding_shape() {
    let text = body_text(&input(base_task(), None));
    assert!(text.contains("wefton review verdict pass|fail --reason"));
    assert!(text.contains("begin the reply with VERDICT PASS: <reason>"));
    assert!(text.contains("FAILREC class="));
}

#[test]
fn review_request_omits_acceptance_criteria_when_brief_carries_them() {
    let JsonValue::Object(mut task) = base_task() else {
        unreachable!();
    };
    task.insert("id".into(), st("t_dup"));
    task.insert(
        "description".into(),
        st("Fix parser. Acceptance: empty input returns Err."),
    );
    task.insert(
        "acceptanceCriteria".into(),
        JsonValue::Array(vec![st("empty input returns Err.")]),
    );
    let text = body_text(&input(JsonValue::Object(task), None));
    assert!(
        !text.contains("Acceptance criteria:\n"),
        "should not duplicate criteria already verbatim in brief: {text}"
    );
    assert!(text.contains("empty input returns Err."), "{text}");
}

#[test]
fn review_request_keeps_acceptance_criteria_when_brief_missing_one() {
    let JsonValue::Object(mut task) = base_task() else {
        unreachable!();
    };
    task.insert("id".into(), st("t_keep"));
    task.insert("description".into(), st("Fix parser."));
    task.insert(
        "acceptanceCriteria".into(),
        JsonValue::Array(vec![st("empty input returns Err.")]),
    );
    let text = body_text(&input(JsonValue::Object(task), None));
    assert!(
        text.contains("Acceptance criteria:\n- empty input returns Err."),
        "{text}"
    );
}

#[test]
fn review_request_excludes_stale_runner_evidence_and_reported_checks() {
    let JsonValue::Object(mut task) = base_task() else {
        unreachable!();
    };
    task.insert("reportRevision".into(), int(2));
    task.insert(
        "runnerEvidence".into(),
        JsonValue::Object([("reportRevision".into(), int(1))].into()),
    );
    task.insert(
        "checks".into(),
        JsonValue::Array(vec![rec("name=stale-check")]),
    );
    task.insert(
        "reportedChecks".into(),
        JsonValue::Array(vec![rec("name=claimed-check")]),
    );
    let args = review_request_args(&input(JsonValue::Object(task), None));
    assert!(!args.body.contains_key("runnerChecks"));
    let Some(JsonValue::String(prompt)) = args.body.get("text") else {
        unreachable!();
    };
    assert!(!prompt.contains("stale-check"));
    assert!(!prompt.contains("claimed-check"));
}

#[test]
fn blind_alias_replaces_author_identity_in_request_body() {
    let mut aliased = input(base_task(), None);
    aliased.author_alias = Some(s("author-0123456789ab"));
    let body = review_request_args(&aliased).body;
    assert_eq!(
        body.get("assigneeAgentId"),
        Some(&st("author-0123456789ab"))
    );
    assert_eq!(body.get("authorAlias"), Some(&st("author-0123456789ab")));
    assert!(
        !body.values().any(|value| value == &st("e")),
        "author identity must not leak into the reviewer-facing body"
    );
    // The worker's own worktree path may identify the author, so the blind
    // body carries none of it.
    assert_eq!(body.get("worktree"), Some(&JsonValue::Null));
    assert!(
        !body.values().any(|value| value == &st("/worktree")),
        "worktree path must not leak into the blind body"
    );
    let plain = review_request_args(&input(base_task(), None)).body;
    assert_eq!(plain.get("assigneeAgentId"), Some(&st("e")));
    assert!(!plain.contains_key("authorAlias"));
    assert_eq!(plain.get("worktree"), Some(&st("/worktree")));
}

#[test]
fn r2_request_args_routing_fields() {
    let args = review_request_args(&input(base_task(), None));
    assert_eq!(args.project_id, "p");
    assert_eq!(args.from, "s");
    assert_eq!(args.to, "r");
    assert_eq!(args.task_id, Some(s("t")));
    assert_eq!(args.idempotency_key, "k");
    assert_eq!(args.body.get("kind"), Some(&st("review_request")));
    assert_eq!(args.body.get("taskId"), Some(&st("t")));
    assert_eq!(args.body.get("reportRevision"), Some(&int(1)));
    assert_eq!(args.body.get("hops"), Some(&int(0)));
    assert!(matches!(args.message_type, MessageType::Question));
}

#[test]
fn r7_review_request_key_changes_with_each_input() {
    let key = |t: &str, r: &str, rev: u64, n: u32, h: &str, d: &str| {
        review_request_key(t, r, rev, n, h, d)
    };
    let base = key("t", "r", 1, 0, "h", "d");
    assert_eq!(base, key("t", "r", 1, 0, "h", "d"));
    let keys = [
        key("t2", "r", 1, 0, "h", "d"),
        key("t", "r2", 1, 0, "h", "d"),
        key("t", "r", 2, 0, "h", "d"),
        key("t", "r", 1, 1, "h", "d"),
        key("t", "r", 1, 0, "h2", "d"),
        key("t", "r", 1, 0, "h", "d2"),
    ];
    for (i, one) in keys.iter().enumerate() {
        assert_ne!(one, &base);
        assert!(keys[i + 1..].iter().all(|other| other != one));
    }
}

#[test]
fn r10_rework_request_key_stable_and_distinct() {
    let one = rework_request_key("task-1", "review-1");
    assert_eq!(one, rework_request_key("task-1", "review-1"));
    assert_ne!(one, rework_request_key("task-1", "review-2"));
    assert_ne!(one, rework_request_key("task-2", "review-1"));
    assert_ne!(one, rework_request_key("task-1", "3"));
}

#[test]
fn r7_focus_char_cap_is_8000() {
    assert_eq!(focus_char_cap(), 8000);
}

#[test]
fn edge_evidence_of_report() {
    for text in ["", "  \n\t"] {
        let e = evidence_of(text);
        assert_eq!(fields(&e), vec![None; 5]);
        assert!(e.checks.is_empty() && e.refs.is_empty());
    }
    let other = evidence_of("TASK_REPORT: done\n  OTHER: x");
    assert_eq!(fields(&other), vec![None; 5]);
    assert_eq!(result_of(&"a".repeat(1999)), Some("a".repeat(1999)));
    assert_eq!(
        checks(&evidence_of("CHECK x: exit -3")),
        v(&["x|-3|exit -3"])
    );
    assert_eq!(
        checks(&evidence_of("CHECK x: exit abc")),
        v(&["x|-|exit abc"])
    );
    assert_eq!(evidence_of("REPRO: a\nREPRO: b").repro, Some(s("a\nb")));
}

#[test]
fn edge_evidence_lines_inputs() {
    for name in ["", "  ", "建置"] {
        assert_eq!(lines_of(ck(Some(name), Some(0), "x")), v(&[]), "{name}");
    }
    assert_eq!(evidence_lines(&ev(Vec::new())), v(&[]));
    assert_eq!(
        lines_of(ck(Some("z"), Some(0), "ok")),
        v(&["CHECK z: exit 0"])
    );
    let twins = vec![ck(Some("a"), Some(1), "x"), ck(Some("a"), Some(1), "x")];
    assert_eq!(
        evidence_lines(&ev(twins)),
        v(&["CHECK a: exit 1", "CHECK a: exit 1"])
    );
    for (n, want) in [(19, 19), (20, 20), (21, 20)] {
        let many = (0..n)
            .map(|i| ck(Some(&format!("c{i}")), Some(0), "x"))
            .collect();
        assert_eq!(evidence_lines(&ev(many)).len(), want);
    }
    for (k, key) in ["REPRO", "ROOT_CAUSE", "BASELINE", "RESULT", "METHOD"]
        .iter()
        .enumerate()
    {
        let one = |value: Option<&str>| {
            let mut e = ev(Vec::new());
            let slots = [
                &mut e.repro,
                &mut e.root_cause,
                &mut e.baseline,
                &mut e.result,
            ];
            match slots.into_iter().nth(k) {
                Some(slot) => *slot = value.map(s),
                None => e.method = value.map(s),
            }
            evidence_lines(&e)
        };
        for value in [Some(""), Some(" \n "), None] {
            assert_eq!(one(value), v(&[]), "{key}");
        }
        for (n, want) in [(299, 299), (300, 300), (301, 300)] {
            let line = format!("{key}: {}", "v".repeat(want));
            assert_eq!(one(Some(&"v".repeat(n))), vec![line]);
        }
        for (value, line) in [("a\n\tb", "a b"), ("好", "好"), ("r", "r")] {
            assert_eq!(one(Some(value)), vec![format!("{key}: {line}")]);
        }
    }
    let refs = |items: Vec<String>| {
        let mut e = ev(Vec::new());
        e.refs = items;
        evidence_lines(&e)
    };
    for items in [v(&[""]), Vec::new(), v(&["  "])] {
        assert_eq!(refs(items), v(&[]));
    }
    for (n, want) in [(49, 49), (50, 50), (51, 50)] {
        let out = refs((0..n).map(|i| format!("f:{i}")).collect());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].matches("f:").count(), want);
    }
    assert_eq!(refs(v(&["a\nb"])), v(&["REFS: a b"]));
    assert_eq!(refs(v(&["檔:1"])), v(&["REFS: 檔:1"]));
    assert_eq!(refs(v(&["a:1", "a:1"])), v(&["REFS: a:1, a:1"]));
}
