use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_setup_rules::engine::{
    SetupEngineResult, SetupEvaluationInput, evaluate_setup, setup_defaults,
};
use wefton_setup_rules::i18n::SetupLanguage;

use super::RecordedSandboxOwner;
use wefton_setup::front::n01_front::SetupSandboxOwner;

fn result(root: &Path) -> SetupEngineResult {
    let input = SetupEvaluationInput {
        answers: JsonValue::Object(Default::default()),
        defaults: setup_defaults(root, None),
        signed_in_runtimes: vec![],
        offered_runtimes: vec![],
        meaning_machine: None,
    };
    evaluate_setup(
        &input,
        wefton_feature_ports::setup::SetupScreen::Welcome,
        SetupLanguage::En,
    )
    .unwrap()
}

fn init_shape(runtime: &str, executable: &Path) -> String {
    serde_json::json!({
        "kind": "container", "runtime": runtime, "executable": executable,
        "image": "img", "network": "none", "write": [], "read_only": []
    })
    .to_string()
}

struct Fixture {
    root: tempfile::TempDir,
    executable: PathBuf,
    bwrap: PathBuf,
}

fn script(dir: &Path, name: &str, body: &str, mode: u32) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    wefton_testkit::exec_fixture::write_executable(&path, body.as_bytes(), mode).unwrap();
    path
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    let executable = script(
        &bin,
        "podman",
        "#!/bin/sh
echo podman 1
",
        0o755,
    );
    let bwrap = script(
        &bin,
        "bwrap",
        "#!/bin/sh
echo bwrap 1
",
        0o755,
    );
    Fixture {
        root,
        executable,
        bwrap,
    }
}

fn verify(f: &Fixture, text: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let path = f.root.path().join("sandbox.json");
    std::fs::write(&path, text).unwrap();
    RecordedSandboxOwner::new(f.root.path().to_path_buf())
        .verify_existing(&path, &result(f.root.path()))
}

#[test]
fn scommit_verify_existing_accepts_init_shape() {
    let f = fixture();
    verify(&f, &init_shape("bubblewrap", &f.bwrap)).unwrap();
}

#[test]
fn scommit_verify_existing_refuses_unsupported_network_before_launch() {
    let f = fixture();
    for (key, value) in [
        ("network", serde_json::json!("allowlist")),
        ("egress", serde_json::json!({})),
    ] {
        let mut config: serde_json::Value =
            serde_json::from_str(&init_shape("bubblewrap", &f.bwrap)).unwrap();
        config[key] = value;
        let error = verify(&f, &config.to_string()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("none"));
    }
}

#[test]
fn scommit_verify_existing_refuses_bad_runtime() {
    let f = fixture();
    for runtime in ["docker", "podman"] {
        let text = init_shape(runtime, &f.executable);
        let error = verify(&f, &text).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("`runtime`"), "{}", error.message);
        assert!(error.message.contains("bubblewrap"), "{}", error.message);
        assert!(error.message.contains("wefton setup") && !error.message.contains("sandbox init"));
        assert_eq!(
            std::fs::read_to_string(f.root.path().join("sandbox.json")).unwrap(),
            text
        );
    }
    let text = init_shape("docker", &f.executable);
    let bad_kind = text
        .replace("container", "host")
        .replace("docker", "podman");
    let error = verify(&f, &bad_kind).unwrap_err();
    assert!(error.message.contains("`kind`"), "{}", error.message);
    let error = verify(&f, "not json").unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn scommit_verify_existing_refuses_missing_executable() {
    let f = fixture();
    let missing = f.root.path().join("absent");
    let text = init_shape("bubblewrap", &missing);
    let error = verify(&f, &text).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(error.message.contains("`executable`"), "{}", error.message);
    assert!(error.message.contains("wefton setup") && !error.message.contains("sandbox init"));
    let relative = init_shape("bubblewrap", Path::new("bwrap"));
    let error = verify(&f, &relative).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("`executable`"), "{}", error.message);
    assert_eq!(
        std::fs::read_to_string(f.root.path().join("sandbox.json")).unwrap(),
        relative
    );
}

#[test]
fn scommit_verify_existing_refuses_non_executable_file() {
    let f = fixture();
    let plain = script(
        &f.root.path().join("plain"),
        "bwrap",
        "#!/bin/sh
",
        0o644,
    );
    let text = init_shape("bubblewrap", &plain);
    let error = verify(&f, &text).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("`executable`"), "{}", error.message);
    assert!(
        error.message.contains("not executable"),
        "{}",
        error.message
    );
    assert!(error.message.contains("wefton setup") && !error.message.contains("sandbox init"));
    let failing = script(
        &f.root.path().join("fail"),
        "bwrap",
        "#!/bin/sh
exit 1
",
        0o755,
    );
    let error = verify(&f, &init_shape("bubblewrap", &failing)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("--version"), "{}", error.message);
}

#[test]
fn scommit_verify_existing_refuses_wrong_binary() {
    let f = fixture();
    let error = verify(&f, &init_shape("bubblewrap", Path::new("/bin/sh"))).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("`bwrap`"), "{}", error.message);
    assert!(error.message.contains("wefton setup") && !error.message.contains("sandbox init"));
    let error = verify(&f, &init_shape("bubblewrap", &f.executable)).unwrap_err();
    assert!(error.message.contains("`bwrap`"), "{}", error.message);
}

#[test]
fn scommit_verify_existing_refuses_other_path_and_initialize_always_refuses() {
    let f = fixture();
    let owner = RecordedSandboxOwner::new(f.root.path().to_path_buf());
    let other = f.root.path().join("elsewhere.json");
    let error = owner
        .verify_existing(&other, &result(f.root.path()))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let path = f.root.path().join("sandbox.json");
    let error = owner.initialize(&path, &result(f.root.path())).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("wefton setup") && !error.message.contains("sandbox init"));
    assert!(!path.exists(), "setup never creates a sandbox");
}
