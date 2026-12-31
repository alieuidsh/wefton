//! ACCEPTANCE:
#![cfg(target_os = "linux")]

#[test]
fn todo_setup_skills_split() {
    use wefton_setup::setup_skills::split_skills_dir_list;
    assert!(split_skills_dir_list(None, "linux").is_empty());
    assert!(split_skills_dir_list(Some(""), "linux").is_empty());
    assert_eq!(
        split_skills_dir_list(Some(":a:: b :a:"), "linux"),
        ["a", " b ", "a"]
    );
    assert_eq!(
        split_skills_dir_list(Some(r"C:\foo;;D:\bar;"), "win32"),
        [r"C:\foo", r"D:\bar"]
    );
}

mod todo_setup_support;
use harness::{adapter, fixture, state};
use std::{fs, path::Path};
use todo_setup_support as harness;
use wefton_setup::{install::write_failure_record, setup_skills::skill_targets};

#[test]
fn todo_setup_failure_record_public() {
    let dir = fixture();
    let state = state(dir.path());
    let text = format!(
        "{}\n\u{1b}[31msecret=syntheticvalue\u{1b}[0m test@example.invalid\n{}😀",
        "x".repeat(6100),
        (0..15).map(|i| format!("line{i}\n")).collect::<String>()
    );
    let record = write_failure_record(
        &state,
        None,
        None,
        None,
        "synthetic",
        &text,
        "detail",
        &harness::FixedClock,
    )
    .unwrap();
    assert_eq!(record.reason_code, "synthetic");
    assert!(!record.detail.contains("syntheticvalue"));
    assert!(!record.detail.contains("test@example.invalid"));
    assert!(record.detail.encode_utf16().count() <= 1000);
    assert_eq!(record.tail.len(), 12);
    assert!(record.tail.iter().all(|s| s.encode_utf16().count() <= 300));
    assert!(record.detail.ends_with('😀'));
    assert_eq!(record.log_path, None);
    let secret = write_failure_record(
        &state,
        None,
        None,
        None,
        "reason",
        "\u{1b}[31mtoken=syntheticvalue test@example.invalid\u{1b}[0m",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(!secret.detail.contains("syntheticvalue"));
    assert!(!secret.detail.contains("test@example.invalid"));
    assert!(!secret.detail.contains('\u{1b}'));
    let shapes = write_failure_record(
        &state,
        None,
        None,
        None,
        "reason",
        "sk-a ghp_a github_pat_a Bearer z token=q",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    for raw in ["sk-a", "ghp_a", "github_pat_a", "Bearer z", "token=q"] {
        assert!(!shapes.detail.contains(raw));
    }
    let bounded = format!("x😀{}", "界".repeat(5999));
    let long = write_failure_record(
        &state,
        None,
        None,
        None,
        "reason",
        &bounded,
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert_eq!(long.detail, "界".repeat(1000));
    assert_eq!(long.tail, ["界".repeat(300)]);
    let detail_cut = format!("x😀{}", "界".repeat(999));
    let detail_record = write_failure_record(
        &state,
        None,
        None,
        None,
        "reason",
        &detail_cut,
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert_eq!(detail_record.detail, "界".repeat(999));
    let head_cut = format!("{}😀z", "界".repeat(299));
    let head_record = write_failure_record(
        &state,
        None,
        None,
        None,
        "reason",
        &head_cut,
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert_eq!(head_record.tail, ["界".repeat(299)]);
    assert_eq!(record.tail.first().unwrap(), "line4");
    assert_eq!(record.tail.last().unwrap(), "😀");
}
#[test]
fn todo_setup_failure_record_no_directory() {
    if std::env::var_os("TODO_SETUP_NO_DIRECTORY_CHILD").is_none() {
        let dir = fixture();
        let status = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "todo_setup_acceptance::todo_setup_failure_record_no_directory",
                "--nocapture",
            ])
            .env("TODO_SETUP_NO_DIRECTORY_CHILD", "1")
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let root = std::env::current_dir().unwrap();
    let state = state(&root);
    let snapshot = || {
        let mut entries: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                )
            })
            .collect();
        entries.sort();
        entries
    };
    let before = snapshot();
    let record = write_failure_record(
        &state,
        None,
        None,
        None,
        "reason",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert_eq!(record.detail, "hello");
    assert!(record.log_path.is_none());
    assert!(!root.join("setup").exists());
    assert_eq!(before, snapshot());
}
#[test]
fn todo_setup_failure_record_log_requested() {
    let dir = fixture();
    let state = state(dir.path());
    let record = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(record.log_path.is_some());
    assert!(
        fs::read_to_string(record.log_path.unwrap())
            .unwrap()
            .contains("hello")
    );
}
#[test]
fn todo_setup_failure_record_directory_created() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture();
    let state = state(dir.path());
    let record = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(dir.path().join("setup").is_dir());
    assert_eq!(
        fs::metadata(dir.path().join("setup"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        record.log_path.unwrap().parent(),
        Some(dir.path().join("setup").as_path())
    );
}
#[test]
fn todo_setup_failure_record_directory_reused() {
    let dir = fixture();
    let state = state(dir.path());
    fs::create_dir(dir.path().join("setup")).unwrap();
    fs::write(dir.path().join("setup/check-sentinel.log"), b"sentinel").unwrap();
    let record = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(record.log_path.is_some());
    assert_eq!(
        fs::read(dir.path().join("setup/check-sentinel.log")).unwrap(),
        b"sentinel"
    );
}
#[test]
fn todo_setup_failure_record_private_log() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture();
    let state = state(dir.path());
    fs::create_dir(dir.path().join("setup")).unwrap();
    let record = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(record.log_path.is_some());
    let path = record.log_path.unwrap();
    let content = fs::read_to_string(&path).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        content
            .lines()
            .all(|l| l.as_bytes().get(10) == Some(&b'T') && l.contains("Z "))
    );
    assert!(
        content
            .lines()
            .all(|line| line.starts_with("2023-11-14T22:13:20.000Z "))
    );
    assert!(content.contains("Stage: setup"));
    assert!(content.contains("Runtime: unknown"));
    assert!(content.contains("Reason: reason"));
    assert!(content.contains("No process output was recorded."));
    let second = write_failure_record(
        &state,
        Some(dir.path()),
        Some("token=syntheticvalue"),
        Some("test@example.invalid"),
        "secret=syntheticvalue",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    let p2 = second.log_path.unwrap();
    assert_ne!(path, p2);
    assert_eq!(fs::read_to_string(path).unwrap(), content);
    let data = fs::read_to_string(p2).unwrap();
    assert!(!data.contains("syntheticvalue"));
    assert!(!data.contains("test@example.invalid"));
}
#[test]
fn todo_setup_failure_record_log_published() {
    let dir = fixture();
    let state = state(dir.path());
    let record = write_failure_record(
        &state,
        Some(dir.path()),
        Some("stage"),
        Some("runtime"),
        "reason",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(record.log_path.is_some());
    let bytes = fs::read_to_string(record.log_path.unwrap()).unwrap();
    assert!(bytes.contains("Reason: reason"));
    assert!(bytes.contains("hello"));
}
#[test]
fn todo_setup_failure_record_directory_failure() {
    let dir = fixture();
    let state = state(dir.path());
    fs::write(dir.path().join("setup"), b"sentinel").unwrap();
    let result = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "token=syntheticvalue",
        "",
        &harness::FixedClock,
    );
    assert!(result.is_ok());
    let record = result.unwrap();
    assert!(record.log_path.is_none());
    assert!(!record.detail.contains("syntheticvalue"));
    assert_eq!(fs::read(dir.path().join("setup")).unwrap(), b"sentinel");
}
#[test]
fn todo_setup_failure_record_identity_unknown() {
    let dir = fixture();
    let outside = fixture();
    let state = state(dir.path());
    std::os::unix::fs::symlink(outside.path(), dir.path().join("setup")).unwrap();
    let result = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "token=syntheticvalue",
        "",
        &harness::FixedClock,
    );
    assert!(result.is_ok());
    let record = result.unwrap();
    assert!(record.log_path.is_none());
    assert!(!record.detail.contains("syntheticvalue"));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}
#[test]
fn todo_setup_failure_record_write_failure() {
    let dir = fixture();
    let state = state(dir.path());
    let blocker = dir.path().join("setup");
    fs::create_dir(&blocker).unwrap();
    let result = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "token=syntheticvalue",
        "",
        &harness::ReplacedSetupClock(blocker.clone()),
    );
    assert!(result.is_ok());
    let record = result.unwrap();
    assert!(record.log_path.is_none());
    assert!(!record.detail.contains("syntheticvalue"));
    assert_eq!(fs::read(blocker).unwrap(), b"sentinel");
}
#[test]
fn todo_setup_failure_record_interrupted_retry() {
    let dir = fixture();
    let state = state(dir.path());
    fs::create_dir(dir.path().join("setup")).unwrap();
    let partial = dir.path().join("setup/check-partial.log");
    fs::write(&partial, b"partial").unwrap();
    let record = write_failure_record(
        &state,
        Some(dir.path()),
        None,
        None,
        "reason",
        "hello",
        "",
        &harness::FixedClock,
    )
    .unwrap();
    assert!(record.log_path.is_some());
    let path = record.log_path.unwrap();
    assert_ne!(path, partial);
    assert!(fs::read_to_string(path).unwrap().contains("hello"));
    assert_eq!(fs::read(partial).unwrap(), b"partial");
}
#[test]
fn todo_setup_skills_targets() {
    let dir = fixture();
    for name in [".claude", ".codex", ".other", "normal"] {
        fs::create_dir_all(dir.path().join(name).join("skills")).unwrap();
    }
    fs::write(dir.path().join(".unrelated"), b"file").unwrap();
    let fs = adapter(dir.path());
    let targets = skill_targets(
        dir.path(),
        None,
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::current(),
    )
    .unwrap();
    assert_eq!(
        targets,
        [
            dir.path().join(".claude/skills"),
            dir.path().join(".codex/skills"),
            dir.path().join(".other/skills")
        ]
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 5);
}
#[test]
fn todo_setup_skills_override() {
    let dir = fixture();
    fs::create_dir_all(dir.path().join(".claude/skills")).unwrap();
    let fs = adapter(dir.path());
    let a = dir.path().join("missing");
    let b = dir.path().join("another");
    let list = format!("{}:{}:{}", a.display(), b.display(), a.display());
    let targets = skill_targets(
        dir.path(),
        Some(&list),
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::current(),
    )
    .unwrap();
    assert_eq!(targets, [a, b]);
}
#[test]
fn todo_setup_skills_relative_override() {
    let dir = fixture();
    let fs = adapter(dir.path());
    let targets = skill_targets(
        dir.path(),
        Some("foo/./bar/../baz"),
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::current(),
    )
    .unwrap();
    assert_eq!(targets, [std::env::current_dir().unwrap().join("foo/baz")]);
    let injected = skill_targets(
        dir.path(),
        Some("foo/../bar"),
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::new(dir.path()),
    )
    .unwrap();
    assert_eq!(injected, [dir.path().join("bar")]);
}
#[test]
fn todo_setup_skills_empty_override() {
    let dir = fixture();
    fs::create_dir_all(dir.path().join(".claude/skills")).unwrap();
    let fs = adapter(dir.path());
    let empty = skill_targets(
        dir.path(),
        Some(""),
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::current(),
    )
    .unwrap();
    let separators = skill_targets(
        dir.path(),
        Some(":::"),
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::current(),
    )
    .unwrap();
    assert_eq!(empty, [dir.path().join(".claude/skills")]);
    assert_eq!(separators, empty);
}
#[test]
fn todo_setup_skills_detection_read_failure() {
    let dir = fixture();
    let home = dir.path().join("ordinary");
    fs::write(&home, b"sentinel").unwrap();
    let fs = adapter(dir.path());
    let result = skill_targets(
        Path::new(&home),
        None,
        "linux",
        &fs,
        &harness::FixedWorkingDirectory::current(),
    );
    assert!(result.is_ok());
    let targets = result.unwrap();
    assert!(targets.is_empty());
    assert_eq!(std::fs::read(home).unwrap(), b"sentinel");
}

#[test]
fn todo_setup_operation_image_failure_record() {
    use wefton_state_ports::{filesystem::AcquisitionRequest, store::StatePorts};
    let dir = fixture();
    let (_graph, state, operations) = harness::operations(dir.path(), None);
    let (args, _) = wefton_setup::n01_setup_args::parse_setup_args(&[]).unwrap();
    let result = wefton_setup::operations::run_setup_operation(
        &operations,
        wefton_setup_rules::front_args::SetupOperation::ImagePrewarm,
        &args,
        Some(dir.path()),
    )
    .unwrap();
    assert_eq!(
        wefton_setup::operations::operation_exit_code(&result),
        wefton_setup::front::SetupExitCode::Invalid
    );
    let fs = state.filesystem();
    let pin = fs.checked_path(dir.path(), false).unwrap();
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: dir.path().to_owned(),
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    assert!(boundary.stat(Path::new("setup")).unwrap().is_some());
    let paths = boundary.list(Path::new("setup")).unwrap();
    assert_eq!(paths.len(), 1);
    let log =
        String::from_utf8(boundary.read(&Path::new("setup").join(&paths[0])).unwrap()).unwrap();
    assert!(log.contains("Stage: image"));
    assert!(log.contains("Reason: image"));
}

#[test]
fn todo_setup_operation_skills_override() {
    let dir = fixture();
    fs::create_dir_all(dir.path().join(".claude/skills")).unwrap();
    let first = dir.path().join("missing");
    let second = dir.path().join("another");
    let override_value = format!(
        "{}:{}:{}",
        first.display(),
        second.display(),
        first.display()
    );
    let (_graph, _state, operations) = harness::operations(dir.path(), Some(override_value));
    let (args, _) = wefton_setup::n01_setup_args::parse_setup_args(&[]).unwrap();
    let result = wefton_setup::operations::run_setup_operation(
        &operations,
        wefton_setup_rules::front_args::SetupOperation::Skills,
        &args,
        None,
    )
    .unwrap();
    let wefton_foundation::core_error::JsonValue::Object(fields) = result else {
        panic!("expected choices")
    };
    assert_eq!(
        fields.get("choices"),
        Some(&wefton_foundation::core_error::JsonValue::Array(vec![
            wefton_foundation::core_error::JsonValue::String("skip".into()),
            wefton_foundation::core_error::JsonValue::String(first.display().to_string()),
            wefton_foundation::core_error::JsonValue::String(second.display().to_string())
        ]))
    );
}

#[test]
fn todo_setup_operation_login_failure_record() {
    use wefton_state_ports::{filesystem::AcquisitionRequest, store::StatePorts};
    let dir = fixture();
    let (_graph, state, operations) = harness::operations(dir.path(), None);
    let (args, _) = wefton_setup::n01_setup_args::parse_setup_args(&[]).unwrap();
    let result = wefton_setup::operations::run_setup_operation(
        &operations,
        wefton_setup_rules::front_args::SetupOperation::LoginPrepare,
        &args,
        Some(dir.path()),
    )
    .unwrap();
    assert_eq!(
        wefton_setup::operations::operation_exit_code(&result),
        wefton_setup::front::SetupExitCode::Invalid
    );
    let fs = state.filesystem();
    let pin = fs.checked_path(dir.path(), false).unwrap();
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: dir.path().to_owned(),
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    assert!(boundary.stat(Path::new("setup")).unwrap().is_some());
    let paths = boundary.list(Path::new("setup")).unwrap();
    assert_eq!(paths.len(), 2);
    let logs: Vec<_> = paths
        .iter()
        .map(|path| {
            String::from_utf8(boundary.read(&Path::new("setup").join(path)).unwrap()).unwrap()
        })
        .collect();
    assert!(
        logs.iter()
            .any(|log| log.contains("Stage: login") && log.contains("Reason: login_failed"))
    );
}

#[test]
fn todo_setup_operation_copy_targets() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let dir = fixture();
    let (_graph, _state, operations) = harness::operations(dir.path(), None);
    let calls = Arc::new(AtomicUsize::new(0));
    let operations = operations.with_host_inputs(wefton_setup::operations::SetupHostInputs {
        clock: Arc::new(harness::FixedClock),
        working_directory: Arc::new(harness::CountingWorkingDirectory {
            path: dir.path().to_owned(),
            calls: calls.clone(),
        }),
        home: dir.path().to_owned(),
        skills_dir_override: Some("missing".into()),
        platform: "linux".into(),
    });
    let (args, _) = wefton_setup::n01_setup_args::parse_setup_args(&[]).unwrap();
    let result = wefton_setup::operations::run_setup_operation(
        &operations,
        wefton_setup_rules::front_args::SetupOperation::SkillsCopy,
        &args,
        None,
    )
    .unwrap();
    assert_eq!(
        wefton_setup::operations::operation_exit_code(&result),
        wefton_setup::front::SetupExitCode::Invalid
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn todo_setup_operation_login_starting_record() {
    use wefton_state_ports::{filesystem::AcquisitionRequest, store::StatePorts};
    let dir = fixture();
    let (_graph, state, operations) = harness::operations(dir.path(), None);
    let (args, _) = wefton_setup::n01_setup_args::parse_setup_args(&[]).unwrap();
    let result = wefton_setup::operations::run_setup_operation(
        &operations,
        wefton_setup_rules::front_args::SetupOperation::LoginStart,
        &args,
        Some(dir.path()),
    )
    .unwrap();
    assert_eq!(
        wefton_setup::operations::operation_exit_code(&result),
        wefton_setup::front::SetupExitCode::Invalid
    );
    let fs = state.filesystem();
    let pin = fs.checked_path(dir.path(), false).unwrap();
    let boundary = fs
        .acquire(&AcquisitionRequest {
            registered_source: dir.path().to_owned(),
            authorized_identity: pin.identity().unwrap(),
        })
        .unwrap();
    let paths = boundary.list(Path::new("setup")).unwrap();
    let logs: Vec<_> = paths
        .iter()
        .map(|path| {
            String::from_utf8(boundary.read(&Path::new("setup").join(path)).unwrap()).unwrap()
        })
        .collect();
    assert!(
        logs.iter()
            .any(|log| log.contains("Stage: login") && log.contains("Reason: starting"))
    );
}
