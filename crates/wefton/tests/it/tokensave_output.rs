#[cfg(target_os = "linux")]
#[test]
fn tokensave_output_names_the_unshortened_file_through_cli() {
    let full = installed_help_output(None, &[]);
    let compact = installed_help_output(Some("WEFTON_SANDBOX"), &[]);
    assert_compact_help(&full, compact);
}

#[cfg(target_os = "linux")]
#[test]
fn tokensave_output_host_can_opt_in_through_cli() {
    let full = installed_help_output(None, &[]);
    let compact = installed_help_output(Some("WEFTON_COMPACT_OUTPUT"), &[]);
    assert_compact_help(&full, compact);

    for flag in ["--json", "--raw", "--brief-raw"] {
        assert_eq!(
            installed_help_output(Some("WEFTON_COMPACT_OUTPUT"), &[flag]),
            installed_help_output(None, &[flag]),
            "{flag} must bypass compact output"
        );
    }
}

#[cfg(target_os = "linux")]
fn installed_help_output(opt_in: Option<&str>, args: &[&str]) -> Vec<u8> {
    let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    cmd.arg("--help")
        .args(args)
        .env_remove("WEFTON_COMPACT_OUTPUT");
    if let Some(opt_in) = opt_in {
        cmd.env(opt_in, "1");
    }
    let result = cmd.output().unwrap();
    assert!(result.status.success(), "{result:?}");
    result.stdout
}

#[cfg(target_os = "linux")]
fn assert_compact_help(full: &[u8], compact: Vec<u8>) {
    assert!(full.len() > 8192);
    let compact = String::from_utf8(compact).unwrap();
    let (path, count) = compact
        .lines()
        .next()
        .unwrap_or_default()
        .strip_prefix("Full output: ")
        .and_then(|header| header.rsplit_once(" ("))
        .expect("the agent output names a file");
    // The file is in the command's temporary directory. This stand-in
    // runs outside the mount namespace, so the test removes its own file.
    let path = std::path::Path::new(path);
    assert_eq!(path.parent(), Some(std::path::Path::new("/tmp")));
    assert!(
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("wefton-output-")
    );
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(path, full.len() as u64 + 1);
    std::fs::remove_file(path).unwrap();
    assert_eq!(bytes.unwrap(), full);
    assert_eq!(count, format!("{} bytes)", full.len()));
    assert!(compact.len() < 2048);
}
