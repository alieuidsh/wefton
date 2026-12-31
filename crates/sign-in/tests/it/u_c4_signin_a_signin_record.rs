use wefton_sign_in::signin_record::structural_guard_findings;

const STORE_PLAN: &str = "crates/sign-in/src/store_plan.rs";
const APPROVED_SINK: &str = "crates/sign-in/src/signin_record.rs";
const RAW_LINE: &str = "    std::fs::write(log_path, line);\n";

const CLEAN_SOURCE: &str = "pub fn append_session(\n    port: &dyn SigninRecordingPort,\n    record: &SanitizedSigninRecord,\n) -> Result<(), WeftonError> {\n    port.write(SigninRecordingDestination::SessionLog, record)?;\n    Ok(())\n}\n";

fn flagged_source() -> String {
    CLEAN_SOURCE.replace("    Ok(())\n", &format!("{RAW_LINE}    Ok(())\n"))
}

#[test]
fn w224c_guard_flags_raw_writer() {
    let findings = structural_guard_findings(STORE_PLAN, &flagged_source());
    assert_eq!(findings.len(), 1);
}

#[test]
fn w224c_guard_clean_module_passes() {
    let findings = structural_guard_findings(STORE_PLAN, CLEAN_SOURCE);
    assert_eq!(findings, Vec::<String>::new());
}

#[test]
fn edge_path_non_sink_raw_line_one_finding() {
    let findings = structural_guard_findings(STORE_PLAN, RAW_LINE);
    assert_eq!(findings.len(), 1);
}

#[test]
fn edge_path_approved_sink_no_findings() {
    let findings = structural_guard_findings(APPROVED_SINK, RAW_LINE);
    assert_eq!(findings, Vec::<String>::new());
}

#[test]
fn edge_path_empty_is_not_sink() {
    let findings = structural_guard_findings("", RAW_LINE);
    assert_eq!(findings.len(), 1);
}

#[test]
fn edge_path_whitespace_is_not_sink() {
    let findings = structural_guard_findings("   ", RAW_LINE);
    assert_eq!(findings.len(), 1);
}

#[test]
fn edge_path_non_ascii_is_not_sink() {
    let findings = structural_guard_findings("crates/sign-in/src/登入.rs", RAW_LINE);
    assert_eq!(findings.len(), 1);
}

#[test]
fn edge_source_empty_no_findings() {
    let findings = structural_guard_findings(STORE_PLAN, "");
    assert_eq!(findings, Vec::<String>::new());
}

#[test]
fn edge_source_whitespace_no_findings() {
    let findings = structural_guard_findings(STORE_PLAN, " \t \n   \n");
    assert_eq!(findings, Vec::<String>::new());
}

#[test]
fn edge_source_non_ascii_raw_line_flagged() {
    let findings = structural_guard_findings(STORE_PLAN, "    println!(\"登入失敗\");\n");
    assert_eq!(findings.len(), 1);
}

#[test]
fn edge_source_duplicate_raw_lines_each_flagged() {
    let source = format!("{RAW_LINE}{RAW_LINE}");
    let findings = structural_guard_findings(STORE_PLAN, &source);
    assert_eq!(findings.len(), 2);
}

#[test]
fn edge_source_stdout_write_all_flagged() {
    let findings = structural_guard_findings(
        STORE_PLAN,
        "    std::io::stdout().write_all(line.as_bytes());\n",
    );
    assert_eq!(findings.len(), 1);
}

#[test]
fn edge_source_comment_only_no_findings() {
    let findings = structural_guard_findings(STORE_PLAN, "// println!(\"message\");\n");
    assert_eq!(findings, Vec::<String>::new());
}

#[test]
fn real_sources_have_no_raw_writer() {
    let sources = [
        (
            "crates/sign-in/src/lib.rs",
            include_str!("../../src/lib.rs"),
        ),
        (
            "crates/sign-in/src/signin_flow.rs",
            include_str!("../../src/signin_flow.rs"),
        ),
        (
            "crates/sign-in/src/signin_login.rs",
            include_str!("../../src/signin_login.rs"),
        ),
        (STORE_PLAN, include_str!("../../src/store_plan.rs")),
    ];
    for (path, source) in sources {
        let actual = structural_guard_findings(path, source);
        let expected = Vec::<String>::new();
        assert!(
            actual == expected,
            "real non-sink findings equal empty findings"
        );
    }
}

#[test]
fn real_store_plan_with_raw_writer_is_flagged() {
    let source = include_str!("../../src/store_plan.rs");
    let anchor = "    let root = forward(_logins_dir);\n";
    assert_eq!(source.matches(anchor).count(), 1);
    let insertion = source.find(anchor).expect("unique root normalization") + anchor.len();
    let inserted_line = source[..insertion]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    let mut modified = source.to_owned();
    modified.insert_str(insertion, RAW_LINE);
    let actual = structural_guard_findings(STORE_PLAN, &modified);
    let expected = vec![format!(
        "{STORE_PLAN}:{inserted_line}: raw write outside the approved sink {APPROVED_SINK}"
    )];
    assert!(
        actual == expected,
        "modified store plan findings equal the inserted writer finding"
    );

    let restored = structural_guard_findings(STORE_PLAN, source);
    let expected_restored = Vec::<String>::new();
    assert!(
        restored == expected_restored,
        "restored store plan findings equal empty findings"
    );
}

#[test]
fn real_sink_file_is_exempt() {
    let source = include_str!("../../src/signin_record.rs");
    let actual = structural_guard_findings(APPROVED_SINK, source);
    let expected = Vec::<String>::new();
    assert!(
        actual == expected,
        "approved sink findings equal empty findings"
    );

    let actual_as_non_sink = structural_guard_findings(STORE_PLAN, source);
    let expected_as_non_sink = Vec::<String>::new();
    assert!(
        actual_as_non_sink == expected_as_non_sink,
        "sink source findings under non-sink path equal empty findings"
    );
}
