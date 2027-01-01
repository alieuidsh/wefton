#[allow(dead_code)]
#[path = "../../build.rs"]
mod build_script;

use std::{path::Path, process::Command};

#[test]
fn installed_version_is_one_json_document() {
    let root = tempfile::tempdir().unwrap();
    let original = Path::new(env!("CARGO_BIN_EXE_wefton"));
    let executable = root.path().join(original.file_name().unwrap());
    wefton_testkit::exec_fixture::copy_executable(original, &executable).unwrap();
    let mut probe = crate::harness::ext::wefton_command_from(&executable);
    let output = wefton_testkit::exec_fixture::output_retry(
        probe.args(["version", "--json"]).current_dir(root.path()),
    )
    .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["version"], "0.1.1");
    // The installed binary is the main-workspace build: no engine linked in.
    assert_eq!(report["browser"]["builtIn"], false);
    assert!(report["browser"]["engine"].is_null());
    // The embedded list is whatever envelope the tree carried at build time.
    let envelope =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/runtime-list.envelope.json");
    let expected = std::fs::read(&envelope)
        .ok()
        .and_then(|bytes| wefton::build_identity::list_sequence_of_envelope(&bytes));
    assert_eq!(
        report["listSequence"],
        expected.map_or(serde_json::Value::Null, serde_json::Value::from)
    );
    if let (Some(commit), Some(describe)) = (
        option_env!("WEFTON_BUILD_COMMIT"),
        option_env!("WEFTON_BUILD_DESCRIBE"),
    ) {
        assert_eq!(
            report["git"],
            serde_json::json!({"commit": commit, "describe": describe})
        );
        assert_eq!(report.as_object().unwrap().len(), 4);
    } else if let Some(archive) = option_env!("WEFTON_BUILD_ARCHIVE")
        .and_then(wefton_cli::cli_version_status::parse_build_info)
    {
        assert_eq!(report["sourceArchive"]["commit"], archive.commit);
        assert_eq!(report.as_object().unwrap().len(), 4);
    } else {
        assert!(report["note"].is_string());
        assert_eq!(report.as_object().unwrap().len(), 4);
    }
}

#[test]
fn checkout_probe_reads_the_workspace_head_and_ignores_a_parent_checkout() {
    let root = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = wefton_testkit::git::command()
            .arg("-c")
            .arg("commit.gpgsign=false")
            .args(args)
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "--quiet"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.test",
        "commit",
        "--allow-empty",
        "--quiet",
        "-m",
        "first version",
    ]);
    let revision = git(&["rev-parse", "HEAD"]);
    git(&["tag", "fixture-version"]);
    assert_eq!(
        build_script::checkout_identity(root.path()),
        Some((
            revision[..12].to_owned(),
            "fixture-version".into(),
            revision.trim().to_ascii_lowercase()
        )),
    );
    let child = root.path().join("standalone-source");
    std::fs::create_dir(&child).unwrap();
    assert!(build_script::checkout_identity(&child).is_none());
}

#[test]
fn build_script_watches_the_optional_runtime_list() {
    use std::fs;

    let tmp = tempfile::tempdir().unwrap();
    let manifest = tmp.path().join("crates/wefton");
    let assets = manifest.join("../../assets");
    let roles = assets.join("runtimes/roles");
    fs::create_dir_all(&manifest).unwrap();
    fs::create_dir_all(&roles).unwrap();
    fs::write(roles.join("test.json"), "{}").unwrap();

    let source = manifest.join("build.rs");
    fs::write(&source, include_str!("../../build.rs")).unwrap();
    let script = tmp.path().join("build-script.exe");
    let compile = Command::new("rustc")
        .arg("--edition=2024")
        .arg(source)
        .arg("-o")
        .arg(&script)
        .output()
        .unwrap();
    assert!(compile.status.success(), "{compile:?}");

    let envelope = assets.join("runtime-list.envelope.json");
    let check = |watch: &Path, expected: &[u8]| {
        let output = wefton_testkit::command_from(&script)
            .env("CARGO_MANIFEST_DIR", &manifest)
            .env("OUT_DIR", tmp.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let watches: Vec<_> = stdout
            .lines()
            .filter_map(|line| line.strip_prefix("cargo:rerun-if-changed="))
            .map(Path::new)
            .collect();
        assert!(watches.contains(&watch), "{watches:?}");
        assert!(watches.iter().all(|path| path.exists()), "{watches:?}");
        assert_eq!(
            fs::read(tmp.path().join("runtime-list.envelope.json")).unwrap(),
            expected
        );
    };

    check(&assets, b"");
    fs::write(&envelope, b"first").unwrap();
    check(&envelope, b"first");
    fs::write(&envelope, b"second").unwrap();
    check(&envelope, b"second");
    fs::remove_file(&envelope).unwrap();
    check(&assets, b"");
}

#[test]
fn surf_version_alias_still_prints() {
    let run = |arg| {
        crate::harness::ext::wefton_command()
            .args([arg, "--json"])
            .output()
            .unwrap()
    };
    let version = run("version");
    assert!(version.status.success());
    for arg in ["--version", "-v"] {
        let alias = run(arg);
        assert!(alias.status.success());
        assert_eq!(alias.stdout, version.stdout);
    }
}

#[test]
fn surf_status_without_data_dir_prints_version() {
    let dir = tempfile::tempdir().unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["status", "--data-dir"])
        .arg(dir.path().join("missing"))
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["data_dir_missing"], true);
    assert_eq!(value["version"]["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn surf_status_has_version() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["status", "--data-dir"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["version"]["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn surf_usage_lists_version_and_session_run() {
    let output = crate::harness::ext::wefton_command()
        .arg("--help")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.lines().any(|line| line.starts_with("version ")));
    assert!(text.lines().any(|line| line.starts_with("session run ")));
    assert!(text.contains("status"));
}

#[test]
fn surf_usage_zh_tw() {
    let output = crate::harness::ext::wefton_command()
        .arg("--help")
        .env("WEFTON_LANG", "zh-TW")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("用法"));
    assert!(text.lines().any(|line| line.starts_with("session run ")));
}
