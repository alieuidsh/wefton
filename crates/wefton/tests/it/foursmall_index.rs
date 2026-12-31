//! A broken code index is named once on `wefton status`.

#![cfg(target_os = "linux")]

use crate::harness;

const PROJECT: &str = "project_f045a11c0de1dec00000000000000001";

#[test]
fn status_names_a_broken_code_index_once() {
    let host = harness::Prod::new();
    host.seed_project(PROJECT);
    host.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("project store");
    let dir = host.data_dir().join("index").join(PROJECT);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("LAST_BUILD_STATUS.json"),
        r#"{"ok":false,"reason":"parser_missing","message":"prlimit"}"#,
    )
    .unwrap();
    let json = host.run_cli(&["status", "--json"]);
    assert!(
        json.status.success(),
        "status --json: {}",
        json.stderr_str()
    );
    let value: serde_json::Value = serde_json::from_str(&json.stdout_str()).expect("status JSON");
    let line = value["codeIndex"]
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(|row| row["line"].as_str())
        .unwrap_or("");
    assert!(
        line.contains("parser_missing"),
        "status JSON names the broken index: {value}"
    );
    let human = host.run_cli(&["status", "--human"]);
    assert!(
        human.status.success(),
        "status --human: {}",
        human.stderr_str()
    );
    let text = human.stdout_str();
    assert!(
        text.contains("parser_missing"),
        "status --human names the broken index: {text}"
    );
    assert_eq!(
        text.lines()
            .filter(|row| row.contains("parser_missing"))
            .count(),
        1,
        "the broken index is named once: {text}"
    );
}
