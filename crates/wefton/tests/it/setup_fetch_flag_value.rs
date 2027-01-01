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

#[test]
fn setup_operation_refuses_both_provider_spellings() {
    let dir = tempfile::tempdir().unwrap();
    for flags in [&["--provider", "foo"][..], &["--provider=foo"]] {
        let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["setup", "--operation", "actions"])
            .args(flags)
            .arg("--data-dir")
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
        assert!(
            text.contains("--provider") && !text.contains("positional"),
            "{text}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn unadmit_argument_errors_explain_the_problem_in_both_languages() {
    let dir = tempfile::tempdir().unwrap();
    for (args, en, zh) in [
        (
            &["extra"][..],
            "unexpected setup operation argument",
            "多餘的引數",
        ),
        (
            &[][..],
            "unadmit-runtime requires --runtime",
            "必須指定 --runtime",
        ),
    ] {
        let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args([
                "setup",
                "--operation",
                "unadmit-runtime",
                "--actor",
                "human:test",
            ])
            .args(args)
            .arg("--data-dir")
            .arg(dir.path())
            .env("WEFTON_LANG", "zh-TW")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "{text}");
        assert!(text.contains(en) && text.contains(zh), "{text}");
    }
}
