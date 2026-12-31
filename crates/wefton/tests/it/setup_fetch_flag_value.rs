#[test]
fn fetch_does_not_take_the_next_option_as_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["setup", "fetch", "--runtime", "--check", "--data-dir"])
        .arg(dir.path().join("data"))
        .env("WEFTON_LANG", "en")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("--runtime needs a value"), "{text}");
}
