//! One fault, one repair. The test breaks the model
//! sync, runs the command the empty catalog prints, and shows the catalog
//! is repaired: with a failing vendor the command repairs nothing (it
//! cannot fake it), with a working vendor the models are listed again.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

fn wefton(root: &Path, args: &[String]) -> Output {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("LANG", "C")
        .current_dir(root)
        .args(args);
    crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
        .unwrap_or_else(|error| panic!("execute wefton {args:?}: {error}"))
}

fn models_list(data: &Path) -> String {
    let output = wefton(
        data,
        &[
            "models".to_owned(),
            "list".to_owned(),
            "--data-dir".to_owned(),
            data.to_str().unwrap().to_owned(),
        ],
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The command the empty catalog prints, as words after `wefton`.
fn printed_repair(listing: &str) -> Vec<String> {
    assert!(
        listing.contains("The model list is empty"),
        "broken sync shows the empty note: {listing}"
    );
    let span = listing
        .split('`')
        .skip(1)
        .step_by(2)
        .find(|span| span.starts_with("wefton "))
        .unwrap_or_else(|| panic!("empty note prints no command: {listing}"));
    let words: Vec<String> = span.split_whitespace().skip(1).map(str::to_owned).collect();
    assert!(!words.is_empty(), "printed command has no words: {listing}");
    words
}

fn planted_data_dir() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(
        root.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    std::fs::create_dir(root.join("runtimes")).unwrap();
    let script = root.join("discover");
    std::fs::write(
        root.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"example.tool","state":"READY","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            script.display()
        ),
    )
    .unwrap();
    (temp, root, script)
}

fn write_script(script: &Path, body: &str) {
    let body = format!("#!/bin/sh\n{body}\n");
    wefton_testkit::exec_fixture::write_executable(script, body.as_bytes(), 0o755).unwrap();
}

const FAILING: &str = "echo '  failure detail  ' >&2\nexit 3";
const WORKING: &str = r#"printf '%s' '{"models":[{"slug":"fixture-delta","display_name":"Fixture Delta"},{"slug":"fixture-echo","display_name":"Fixture Echo"},{"slug":"fixture-hidden","visibility":"hide"}]}'"#;

#[test]
fn printed_model_repair_command_repairs_a_broken_sync() {
    let (_temp, root, script) = planted_data_dir();

    // Broken: discovery fails, the catalog stays empty, the listing prints
    // the repair command. Running it repairs nothing: the command cannot
    // fake a sync while the vendor fails.
    write_script(&script, FAILING);
    let repair = printed_repair(&models_list(&root));
    let mut args = repair.clone();
    args.extend([
        "--actor".to_owned(),
        "human:tester".to_owned(),
        "--data-dir".to_owned(),
        root.to_str().unwrap().to_owned(),
    ]);
    wefton(&root, &args);
    let still_broken = models_list(&root);
    assert!(
        still_broken.contains("The model list is empty"),
        "a failing vendor leaves the catalog empty: {still_broken}"
    );
    assert!(
        !still_broken.contains("fixture delta"),
        "no models appear while the vendor fails: {still_broken}"
    );

    // Repaired: the vendor answers, the same printed command fills the
    // catalog, the listing shows the models.
    write_script(&script, WORKING);
    wefton(&root, &args);
    let repaired = models_list(&root);
    assert!(
        repaired.contains("fixture delta") && repaired.contains("fixture echo"),
        "the printed command repaired the sync: {repaired}"
    );
    assert!(
        !repaired.contains("The model list is empty"),
        "the empty note is gone: {repaired}"
    );
}
