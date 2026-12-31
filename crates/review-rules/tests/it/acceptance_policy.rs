use std::collections::BTreeMap;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review_rules::review_directives::ReviewDirective as D;
use wefton_review_rules::review_directives::rework_request_key;
use wefton_review_rules::review_directives::verdict_correction_text;
use wefton_review_rules::review_directives::{ReviewRequestArgsInput, Verdict};
use wefton_review_rules::review_directives::{directive_lines_of, has_verdict_line};
use wefton_review_rules::review_directives::{parse_verdict_line, review_checks_of};
use wefton_review_rules::review_directives::{review_directives_of, review_question_of};
use wefton_review_rules::review_directives::{review_request_args, review_request_key};
use wefton_review_rules::review_policy::DiversityMode::{self, Auto, AutoModel, AutoNone};
use wefton_review_rules::review_policy::DiversityMode::{AutoRuntime, AutoUnavailable};
use wefton_review_rules::review_policy::DiversityMode::{Model, Off, Runtime};
use wefton_review_rules::review_policy::rework_path;
use wefton_review_rules::review_policy::{EffortChoice, EffortWarning, FindingShapeWarning};
use wefton_review_rules::review_policy::{ReworkPath, check_diversity, effort_warning};
use wefton_review_rules::review_policy::{default_max_rework_rounds, finding_shape_warnings};

const UNMET: &str = "FORBIDDEN review_diversity_unmet";
const LMH: &[&str] = &["low", "medium", "high"];
const FID: &str = "task_ffffffffffffffffffffffffffffffff";

fn s(t: &str) -> String {
    t.to_string()
}

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| s(i)).collect()
}

fn st(t: &str) -> JsonValue {
    JsonValue::String(s(t))
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn rec(fields: &str) -> JsonValue {
    let value = |x: &str| match x.strip_prefix('#') {
        Some(n) => int(n.parse().unwrap_or(i64::MIN)),
        None if x == "~" => JsonValue::Null,
        None => st(x),
    };
    let pair = |f: &str| f.split_once('=').map(|(k, x)| (s(k), value(x)));
    JsonValue::Object(fields.split(';').filter_map(pair).collect())
}

fn rt(runtime: &str) -> JsonValue {
    rec(&format!("runtimePluginId={runtime}"))
}

fn ag(runtime: &str, model: &str) -> JsonValue {
    rec(&format!(
        "runtimePluginId={runtime};reviewResolvedModel={model}"
    ))
}

fn a1() -> JsonValue {
    ag("rt.one", "model.one")
}

fn outcome(result: Result<(), WeftonError>) -> String {
    let Err(e) = result else { return s("ok") };
    let code = if e.code == ErrorCode::Forbidden {
        "FORBIDDEN"
    } else {
        "OTHER"
    };
    match e.details.get("reason") {
        Some(JsonValue::String(reason)) => format!("{code} {reason}"),
        _ => format!("{code} -"),
    }
}

fn div(author: JsonValue, reviewer: JsonValue, mode: DiversityMode) -> String {
    outcome(check_diversity(&author, &reviewer, mode, false))
}

fn ch(effort: Option<&str>, levels: Option<&[&str]>, sup: Option<bool>) -> EffortChoice {
    EffortChoice {
        effort: effort.map(s),
        levels: levels.map(v),
        supported: sup,
    }
}

fn on(effort: &str, levels: &[&str]) -> EffortChoice {
    ch(Some(effort), Some(levels), None)
}

fn word(warning: Option<EffortWarning>) -> &'static str {
    match warning {
        None => "none",
        Some(EffortWarning::Equal) => "equal",
        Some(EffortWarning::Lower) => "lower",
        Some(EffortWarning::Unresolved) => "unresolved",
    }
}

fn warn(reviewer: &EffortChoice) -> &'static str {
    word(effort_warning(Some(&on("medium", LMH)), Some(reviewer)))
}

fn awarn(author: &EffortChoice) -> &'static str {
    word(effort_warning(Some(author), Some(&on("high", LMH))))
}

fn shapes(report: &str) -> Vec<String> {
    let one = |w: &FindingShapeWarning| match w {
        FindingShapeWarning::FindingSeverityMissing { count } => format!("severity:{count}"),
        FindingShapeWarning::NotCheckedMissing => s("not_checked"),
    };
    let mut out: Vec<String> = finding_shape_warnings(report).iter().map(one).collect();
    out.sort();
    out
}

fn path(n: u32) -> &'static str {
    match rework_path(n) {
        ReworkPath::Quality5 => "quality5",
        ReworkPath::RetainedConfigured => "retained_configured",
    }
}

fn kinds(text: &str) -> Vec<String> {
    let show = |d: &D| match d {
        D::Verdict {
            index,
            task_id,
            summary,
            ..
        } => {
            format!("V{index}:{}:{summary}", task_id.clone().unwrap_or_default())
        }
        D::Question { index, question } => format!("Q{index}:{question}"),
        D::Malformed { .. } => s("M"),
        _ => s("TR"),
    };
    review_directives_of(text).iter().map(show).collect()
}

fn checks(text: &str) -> Vec<String> {
    let all = review_checks_of(text);
    all.iter()
        .map(|c| format!("{}|{}", c.name, c.exit_code))
        .collect()
}

fn req(task: JsonValue) -> ReviewRequestArgsInput {
    ReviewRequestArgsInput {
        project_id: s("p"),
        task,
        assigner: rec("id=s"),
        reviewer: rec("id=r"),
        assignee: None,
        author_alias: None,
        reviewer_mounts: Vec::new(),
        key: s("k"),
        changed_files: None,
        artifact: None,
    }
}

fn text_of(args: &EnvelopeInput) -> String {
    match args.body.get("text") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => s("<no text>"),
    }
}

fn task_text(fields: &str) -> String {
    text_of(&review_request_args(&req(rec(fields))))
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn reviewer_prompt_text_is_english_only() {
    // Language ruling: the review request and the verdict
    // nudge are model-read, so their fixed words carry no Chinese.
    // (Task-provided words such as a Chinese description stay as the
    // leader wrote them; wefton never translates.)
    let text = task_text("id=t;description=d");
    assert!(!has_cjk(&text), "{text}");
    let nudge = verdict_correction_text("t");
    assert!(!has_cjk(&nudge), "{nudge}");
    // The reviewer checks the brief's premise first.
    assert!(
        text.contains("Check the premise of the brief first"),
        "{text}"
    );
    assert!(text.contains("new code that nobody calls"), "{text}");
}

fn hex48(key: &str, prefix: &str) -> bool {
    let hex = key.strip_prefix(prefix).unwrap_or("");
    hex.len() == 48 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[test]
fn r8_runtime_mode_different_runtimes_ok() {
    assert_eq!(div(rt("rt.one"), rt("rt.two"), Runtime), "ok");
}

#[test]
fn r8_runtime_mode_same_runtime_unmet() {
    assert_eq!(div(rt("rt.one"), rt("rt.one"), Runtime), UNMET);
}

#[test]
fn r8_runtime_mode_reviewer_without_runtime_unmet() {
    assert_eq!(div(rt("rt.one"), rec(""), Runtime), UNMET);
}

#[test]
fn r8_model_mode_same_model_unmet() {
    assert_eq!(div(a1(), ag("rt.two", "model.one"), Model), UNMET);
}

#[test]
fn r8_model_mode_reviewer_model_null_unmet() {
    let reviewer = rec("runtimePluginId=rt.two;reviewResolvedModel=~");
    assert_eq!(div(a1(), reviewer, Model), UNMET);
}

#[test]
fn r8_model_mode_author_model_null_unmet() {
    let author = rec("runtimePluginId=rt.one;reviewResolvedModel=~");
    assert_eq!(div(author, ag("rt.two", "model.two"), Model), UNMET);
}

#[test]
fn r8_model_mode_different_models_ok() {
    assert_eq!(div(a1(), ag("rt.two", "model.two"), Model), "ok");
}

#[test]
fn r8_model_mode_same_launch_model_unmet() {
    let author = ag("rt.one", "shared-id");
    assert_eq!(div(author, ag("rt.two", "shared-id"), Model), UNMET);
}

#[test]
fn r8_off_and_auto_fallback_modes_accept_identical() {
    for mode in [Off, AutoNone, AutoUnavailable] {
        assert_eq!(div(a1(), a1(), mode), "ok");
    }
}

#[test]
fn r8_auto_model_equal_models_unmet() {
    assert_eq!(div(a1(), ag("rt.two", "model.one"), AutoModel), UNMET);
}

#[test]
fn r8_auto_model_missing_model_compares_runtime() {
    assert_eq!(div(a1(), rt("rt.two"), AutoModel), "ok");
    assert_eq!(div(a1(), rt("rt.one"), AutoModel), UNMET);
}

#[test]
fn r8_auto_runtime_same_runtime_unmet() {
    assert_eq!(div(a1(), ag("rt.one", "model.two"), AutoRuntime), UNMET);
}

#[test]
fn r8_human_override_allows_unmet_pair() {
    let result = check_diversity(&a1(), &ag("rt.two", "model.one"), Model, true);
    assert_eq!(outcome(result), "ok");
}

#[test]
fn r9_equal_effort_warns_equal() {
    assert_eq!(warn(&on("medium", LMH)), "equal");
}

#[test]
fn r9_lower_effort_warns_lower() {
    assert_eq!(warn(&on("low", LMH)), "lower");
}

#[test]
fn r9_higher_effort_no_warning() {
    assert_eq!(warn(&on("high", LMH)), "none");
}

#[test]
fn r9_lower_relative_position_on_longer_scale() {
    assert_eq!(warn(&on("high", &["low", "high", "max", "ultra"])), "lower");
}

#[test]
fn r9_higher_relative_position_on_shorter_scale() {
    assert_eq!(warn(&on("deep", &["quick", "deep"])), "none");
}

#[test]
fn r9_equal_relative_position_different_scales() {
    assert_eq!(warn(&on("high", &["low", "high", "max"])), "equal");
}

#[test]
fn r9_absent_levels_use_default_scale() {
    assert_eq!(warn(&ch(Some("high"), None, None)), "none");
}

#[test]
fn r9_unknown_effort_without_scale_unresolved() {
    assert_eq!(warn(&ch(Some("custom"), None, None)), "unresolved");
}

#[test]
fn r9_effort_outside_scale_unresolved() {
    assert_eq!(warn(&on("unknown", LMH)), "unresolved");
}

#[test]
fn r9_missing_reviewer_effort_unresolved() {
    assert_eq!(warn(&ch(None, Some(LMH), None)), "unresolved");
}

#[test]
fn r9_unsupported_reviewer_exempt() {
    assert_eq!(warn(&ch(None, None, Some(false))), "none");
}

#[test]
fn r9_unsupported_author_exempt() {
    let author = ch(None, None, Some(false));
    assert!(effort_warning(Some(&author), Some(&on("low", LMH))).is_none());
}

#[test]
fn r14_well_shaped_findings_no_warnings() {
    let report = "VERDICT FAIL t: wrong total\nsrc/sum.js:12 returns 0 for empty input, must fix the accumulator to start at 0\nCHECK unit: exit 1\nNot checked: network retry path";
    assert_eq!(shapes(report), v(&[]));
}

#[test]
fn r14_finding_without_severity_warns_count_1() {
    let report = "VERDICT FAIL: wrong total\nsrc/sum.js:12 returns 0 for empty input\nNot checked: network retry path";
    assert_eq!(shapes(report), v(&["severity:1"]));
    let first = review_directives_of(report).into_iter().next();
    let first_line = match &first {
        Some(D::Verdict {
            verdict: Verdict::Fail,
            summary,
            ..
        }) => summary.lines().next(),
        _ => None,
    };
    assert_eq!(first_line, Some("wrong total"));
}

#[test]
fn r14_missing_not_checked_tail_warns() {
    let report = "VERDICT PASS t: fixed\nsrc/sum.js:12 accumulator fixed, must keep the new test\nCHECK unit: exit 0";
    assert_eq!(shapes(report), v(&["not_checked"]));
}

#[test]
fn r14_no_finding_lines_no_warnings() {
    let reports = [
        "VERDICT PASS t: looks right\nCHECK unit: exit 0",
        "VERDICT PASS t: looks right",
        "",
    ];
    for report in reports {
        assert_eq!(shapes(report), v(&[]), "{report}");
    }
}

#[test]
fn r14_both_warnings_reported() {
    let report = "VERDICT FAIL: x\nsrc/a.js:3 broken";
    assert_eq!(shapes(report), v(&["not_checked", "severity:1"]));
}

#[test]
fn r14_severity_count_counts_each_bare_line() {
    let report = "src/a.js:1 bare\nsrc/b.js:2 bare\nsrc/c.js:3 must fix\nNot checked: docs";
    assert_eq!(shapes(report), v(&["severity:2"]));
}

#[test]
fn r14_fenced_finding_line_not_counted() {
    assert_eq!(
        shapes("```\nsrc/a.js:1 bare\n```\nNot checked: docs"),
        v(&[])
    );
}

#[test]
fn x1_default_max_rework_rounds_is_3() {
    assert_eq!(default_max_rework_rounds(), 3);
}

#[test]
fn x1_rework_path_0_to_5_is_quality5() {
    for n in 0..=5 {
        assert_eq!(path(n), "quality5", "{n}");
    }
}

#[test]
fn x1_rework_path_6_to_20_is_retained() {
    for n in 6..=20 {
        assert_eq!(path(n), "retained_configured", "{n}");
    }
}

#[test]
fn t03_limit_20_selects_retained_configured() {
    assert_eq!(path(20), "retained_configured");
}

#[test]
fn t03_limits_0_and_2_select_quality5() {
    assert_eq!(path(0), "quality5");
    assert_eq!(path(2), "quality5");
}

#[test]
fn r8_auto_effective_mode_compares_models() {
    assert_eq!(div(a1(), ag("rt.two", "model.one"), Auto), UNMET);
    assert_eq!(div(a1(), ag("rt.two", "model.two"), Auto), "ok");
}

#[test]
fn edge_directive_text_parsers() {
    for line in ["", "   ", "VERDICTS PASS: x"] {
        assert!(parse_verdict_line(line).is_none(), "{line}");
        assert!(!has_verdict_line(line), "{line}");
    }
    let text = |line: &str| {
        let parsed = parse_verdict_line(line);
        parsed.map(|p| format!("{}|{}", p.task_id.unwrap_or_default(), p.text))
    };
    let id_line = format!("VERDICT PASS {FID}: x");
    assert_eq!(text(&id_line), Some(format!("{FID}|x")));
    assert_eq!(text("VERDICT PASS: 通過"), Some(s("|通過")));
    let both = "VERDICT PASS: a VERDICT FAIL: b";
    assert_eq!(text(both), Some(s("|a VERDICT FAIL: b")));
    for t in [
        id_line.as_str(),
        "VERDICT PASS: 好",
        "VERDICT PASS: a\nVERDICT FAIL: b",
    ] {
        assert!(has_verdict_line(t), "{t}");
    }
    assert_eq!(directive_lines_of(""), v(&[""]));
    assert_eq!(directive_lines_of("  "), v(&["  "]));
    assert_eq!(directive_lines_of("**NOTE: x**"), v(&["**NOTE: x**"]));
    assert_eq!(
        directive_lines_of("a\n```\nVERDICT PASS: x"),
        v(&["a", "", ""])
    );
    assert_eq!(
        directive_lines_of("**VERDICT PASS: 好**"),
        v(&["VERDICT PASS: 好"])
    );
    let quoted = directive_lines_of("VERDICT PASS: a\n  VERDICT FAIL: b");
    assert_eq!(quoted, v(&["VERDICT PASS: a", ">   VERDICT FAIL: b"]));
    for t in ["", "  \n\t", "SEND a: x"] {
        assert_eq!(kinds(t), v(&[]), "{t:?}");
    }
    assert_eq!(kinds(&id_line), vec![format!("Vr0:{FID}:x")]);
    assert_eq!(
        kinds("VERDICT PASS: a\nVERDICT FAIL: b"),
        v(&["Vr0::a", "Vr1::b"])
    );
    for n in [3999, 4000] {
        let y = "y".repeat(n);
        assert_eq!(
            kinds(&format!("VERDICT FAIL: {y}")),
            vec![format!("Vr0::{y}")]
        );
    }
}

#[test]
fn edge_question_and_checks() {
    for t in ["", "  ", "QUESTIONS: x", "QUESTION:"] {
        assert_eq!(review_question_of(t), None, "{t}");
    }
    for n in [3999, 4001, 50_000] {
        let asked = review_question_of(&format!("QUESTION: {}", "q".repeat(n)));
        let asked = asked.unwrap_or_default();
        assert_eq!(asked.chars().count(), n);
    }
    assert_eq!(
        review_question_of("QUESTION: 需要日誌"),
        Some(s("需要日誌"))
    );
    assert_eq!(review_question_of("QUESTION: a\nQUESTION: b"), Some(s("a")));
    for t in ["", "  ", "CHECKS u: exit 0"] {
        assert_eq!(checks(t), v(&[]), "{t}");
    }
    assert_eq!(checks("CHECK u: exit 0"), v(&["u|0"]));
    assert_eq!(checks("CHECK 單元: exit 0"), v(&["單元|0"]));
    assert_eq!(
        checks("CHECK u: exit 1\nCHECK u: exit 1"),
        v(&["u|1", "u|1"])
    );
    for n in [i64::MAX - 1, i64::MAX] {
        assert_eq!(
            checks(&format!("CHECK u: exit {n}")),
            vec![format!("u|{n}")]
        );
    }
    assert_eq!(checks("CHECK u: exit 9223372036854775808"), v(&[]));
}

#[test]
fn edge_finding_and_rework() {
    assert_eq!(shapes("   \n "), v(&[]));
    assert_eq!(shapes("src/a.js:-1 bare\nsrc/b.js:x bare"), v(&[]));
    let unknown_tail = "src/a.js:1 must fix\nNot verified: x";
    assert_eq!(shapes(unknown_tail), v(&["not_checked"]));
    assert_eq!(
        shapes("src/檔.js:1 必須修正"),
        v(&["not_checked", "severity:1"])
    );
    let twice = "src/a.js:1 bare\nsrc/a.js:1 bare\nNot checked: x";
    assert_eq!(shapes(twice), v(&["severity:2"]));
    let paths: Vec<&str> = [4, 5, 6, 19, 21, u32::MAX].into_iter().map(path).collect();
    let (q, r) = ("quality5", "retained_configured");
    assert_eq!(paths, [q, q, r, r, r, r]);
}

#[test]
fn edge_check_diversity_identities() {
    for bad in [
        "runtimePluginId=",
        "",
        "runtimePluginId=#0",
        "runtimePluginId=#-1",
    ] {
        assert_eq!(div(rec(bad), rt("rt.two"), Runtime), UNMET, "author {bad}");
        assert_eq!(
            div(rt("rt.one"), rec(bad), Runtime),
            UNMET,
            "reviewer {bad}"
        );
    }
    assert_eq!(div(JsonValue::Null, rt("rt.two"), Runtime), UNMET);

    let good = [
        "runtimePluginId=  ",
        "runtimePluginId=rt.x;extra=x",
        "runtimePluginId=rt.unknown",
        "runtimePluginId=執行.一",
    ];
    for fields in good {
        assert_eq!(
            div(rec(fields), rt("rt.two"), Runtime),
            "ok",
            "author {fields}"
        );
        assert_eq!(
            div(rt("rt.one"), rec(fields), Runtime),
            "ok",
            "reviewer {fields}"
        );
    }
    assert_eq!(div(rt("rt.one"), rt("rt.two"), Runtime), "ok");
}

#[test]
fn control_model_shared_id_ok() {
    let author = ag("rt.one", "shared-id");
    assert_eq!(div(author, ag("rt.two", "other-id"), Model), "ok");
}

#[test]
fn control_auto_model_distinct_ok() {
    assert_eq!(div(a1(), ag("rt.two", "model.two"), AutoModel), "ok");
}

#[test]
fn control_auto_runtime_distinct_ok() {
    assert_eq!(div(a1(), ag("rt.two", "model.two"), AutoRuntime), "ok");
}

#[test]
fn edge_effort_warning_scales() {
    assert_eq!(awarn(&on("", &[""])), "unresolved");
    assert_eq!(awarn(&on("medium", &[])), "unresolved");
    assert_eq!(awarn(&on("  ", &["  "])), "unresolved");
    assert_eq!(awarn(&on("medium", &["a", "b"])), "unresolved");
    assert_eq!(awarn(&on("medium", &["medium"])), "unresolved");
    assert_eq!(awarn(&ch(Some("medium"), None, None)), "none");
    assert_eq!(awarn(&on("medium", &["low", "medium"])), "equal");
    assert_eq!(awarn(&on("medium", LMH)), "none");
    assert_eq!(awarn(&on("中", &["低", "中"])), "equal");
    assert_eq!(awarn(&on("medium", &["medium", "medium", "high"])), "none");
    assert_eq!(warn(&on("", &[""])), "unresolved");
    assert_eq!(warn(&on("high", &[])), "unresolved");
    assert_eq!(warn(&on("  ", &["  "])), "unresolved");
    assert_eq!(warn(&on("high", &["a", "b"])), "unresolved");
    assert_eq!(warn(&on("high", &["high"])), "unresolved");
    assert_eq!(warn(&on("high", &["low", "high"])), "none");
    assert_eq!(warn(&on("high", &["low", "high", "max"])), "equal");
    assert_eq!(warn(&on("高", &["低", "高"])), "none");
    assert_eq!(warn(&on("high", &["high", "high", "max"])), "lower");
}

#[test]
fn edge_review_request_args_input() {
    let empty = review_request_args(&req(rec("")));
    assert!(text_of(&empty).starts_with("Review task undefined: undefined\n"));
    assert_eq!(empty.task_id, None);
    assert!(task_text("id=;description=d").starts_with("Review task : d\n"));
    assert!(task_text("id=t;description=  ").starts_with("Review task t:   \n"));
    assert!(task_text("id=t;description=檢查").starts_with("Review task t: 檢查\n"));
    for (rev, n) in [("#0", 0), ("#-1", -1)] {
        let args = review_request_args(&req(rec(&format!("id=t;reportRevision={rev}"))));
        assert_eq!(args.body.get("reportRevision"), Some(&int(n)));
    }
    let focus = "Review focus:\nCheck the acceptance criteria.\n";
    assert!(task_text("id=t").contains(focus));
    assert_eq!(task_text("id=t;zzz=x"), task_text("id=t"));
    assert!(
        task_text("id=task_unknown").contains("use the disposable copy named in your context pack")
    );
    let text = task_text("id=t;acceptanceCriteria=x");
    assert!(!text.contains("Acceptance criteria:"), "{text}");
    assert!(text.contains("Review focus:"), "{text}");
    let mut twice = BTreeMap::new();
    twice.insert(s("id"), st("t"));
    twice.insert(
        s("acceptanceCriteria"),
        JsonValue::Array(vec![st("c"), st("c")]),
    );
    let text = text_of(&review_request_args(&req(JsonValue::Object(twice))));
    assert!(text.contains("criteria:\n- c\n- c\n"), "{text}");
    let run = |changed: Option<JsonValue>| {
        let mut input = req(rec("id=t"));
        input.changed_files = changed;
        text_of(&review_request_args(&input))
    };
    assert_eq!(run(Some(JsonValue::Null)), run(None));
    for (n, tail) in [
        (19, "f18 (19 total)"),
        (20, "f19 (20 total)"),
        (21, "f19, f20 (21 total)"),
        (500, "f498, f499 (500 total)"),
    ] {
        let paths = (0..n).map(|i| st(&format!("f{i}"))).collect();
        let mut changed = BTreeMap::new();
        changed.insert(s("paths"), JsonValue::Array(paths));
        changed.insert(s("count"), int(n));
        assert!(run(Some(JsonValue::Object(changed))).contains(tail), "{n}");
    }
}

#[test]
fn edge_request_keys() {
    for x in ["", " ", "審查", "x"] {
        let keys = [
            review_request_key(x, "r", 1, 0, "h", "d"),
            review_request_key("t", x, 1, 0, "h", "d"),
            review_request_key("t", "r", 1, 0, x, "d"),
            review_request_key("t", "r", 1, 0, "h", x),
            review_request_key(x, x, 1, 0, x, x),
        ];
        assert_eq!(keys[4], review_request_key(x, x, 1, 0, x, x));
        assert!(keys.iter().all(|key| hex48(key, "review-request:")), "{x}");
    }
    for (rev, round) in [(0, 0), (u64::MAX, u32::MAX)] {
        let key = review_request_key("t", "r", rev, round, "h", "d");
        assert!(hex48(&key, "review-request:"));
    }
    for (task, cause) in [
        ("", ""),
        (" ", " "),
        ("任務", "審查"),
        ("t", ""),
        ("t", "review-1"),
        ("t", "3"),
    ] {
        let key = rework_request_key(task, cause);
        assert_eq!(key, rework_request_key(task, cause));
        assert!(hex48(&key, "review-rework:"), "{task}");
    }
    assert_ne!(
        rework_request_key("t", "review-1"),
        rework_request_key("t", "review-2")
    );
    assert_ne!(
        rework_request_key("t", "review-1"),
        rework_request_key("t", "1")
    );
}

#[test]
fn edge_rework_keys_fit_128_at_full_length_ids() {
    // Ids of real length: task 37, agent 38, review 39. The raw
    // `rework-limit:task:author:cause` form is past the 128-char message id
    // rule at these lengths, so every limit send with it is refused; the
    // digested key fits. Red with the digest removed, green with it.
    use wefton_review_rules::review_directives::rework_limit_key;
    let task = format!("task_{}", "c".repeat(32));
    let author = format!("agent_{}", "d".repeat(32));
    let cause = format!("review_{}", "e".repeat(32));
    assert_eq!((task.len(), author.len(), cause.len()), (37, 38, 39));
    let raw = format!("rework-limit:{task}:{author}:{cause}");
    assert!(
        raw.len() > 128,
        "the raw limit form must exceed the rule, got {}",
        raw.len()
    );
    let digested = rework_limit_key(&task, &author, &cause);
    assert!(hex48(&digested, "rework-limit:"), "{digested}");
    assert!(
        digested.len() <= 128,
        "the digested limit key must fit, got {}",
        digested.len()
    );
    let request = rework_request_key(&task, &cause);
    assert!(hex48(&request, "review-rework:"), "{request}");
    assert!(request.len() <= 128, "the request key must fit");
}
