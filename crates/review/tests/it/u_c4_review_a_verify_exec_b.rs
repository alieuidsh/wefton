use crate::harness::{
    RecordingBackend, RecordingFilesystem, RecordingProcess, allowed, check_map, fixture_executor,
    run_request,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::verify_exec::{CheckIsolation, run_checks, validate_check_definitions};
use wefton_state_ports::filesystem::FilesystemPort;

#[test]
fn r12_verify_exec_parent_segment() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.cwd = "../outside".into();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "cwd and root must not contain parent segments",
                "parent segment refusal message must match"
            );
        }
        Ok(_) => panic!("expected parent segment refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn verification_output_read_failure_is_typed_and_closes_child() {
    let process = Arc::new(RecordingProcess::default());
    process.fail_read.store(true, Ordering::SeqCst);
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    match run_checks(&executor, &run_request()) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::IoError);
            assert!(
                error.message == "verification output read failed",
                "output read failure message must match"
            );
        }
        Ok(_) => panic!("expected output read failure"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn empty_cwd_is_refused_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.cwd.clear();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "cwd must be a non-empty string",
                "empty cwd refusal message must match"
            );
        }
        Ok(_) => panic!("expected empty cwd refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn whitespace_cwd_missing_directory_refuses_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.cwd = " ".into();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "cwd must be a non-empty string",
                "cwd refusal message must match"
            );
        }
        Ok(_) => panic!("expected missing directory refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn missing_cwd_refuses_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.cwd = "missing-dir".into();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "cwd must be an existing directory",
                "cwd refusal message must match"
            );
        }
        Ok(_) => panic!("expected missing directory refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn cwd_resolved_outside_root_refuses_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.cwd = "escape-link".into();
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert!(
                error.message == "cwd is outside the verification root",
                "cwd containment refusal must match"
            );
        }
        Ok(_) => panic!("expected outside-root refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn non_ascii_existing_cwd_is_passed_exactly() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let executor = fixture_executor(
        process.clone(),
        backend.clone(),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.cwd = "café".into();
    let expected = request.root.join("café");
    let rows = match run_checks(&executor, &request) {
        Ok(rows) => rows,
        Err(error) => panic!("unexpected refusal: {}", error.message),
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
    assert!(
        process
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|call| call.cwd == expected),
        "resolved non-ASCII cwd must match"
    );
}

#[test]
fn cwd_resolution_unavailable_fails_closed() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let filesystem = Arc::new(RecordingFilesystem::default());
    filesystem.fail_resolve.store(true, Ordering::SeqCst);
    let executor = fixture_executor(process.clone(), backend.clone(), filesystem);
    match run_checks(&executor, &run_request()) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert!(
                error.message == "verify_cwd_resolution_unavailable",
                "resolution refusal must match"
            );
        }
        Ok(_) => panic!("expected resolution refusal"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn cwd_process_spawn_failure_records_unavailable_check() {
    let process = Arc::new(RecordingProcess::default());
    process.fail_spawn.store(true, Ordering::SeqCst);
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let rows = match run_checks(&executor, &run_request()) {
        Ok(rows) => rows,
        Err(error) => panic!("unexpected refusal: {}", error.message),
    };
    assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(
            row.spawn_error.as_deref() == Some("fake spawn failure"),
            "spawn error must match"
        );
        assert_eq!(row.exit_code, Some(-1));
    }
    let comparison = wefton_review::verify_checks::compare_claims(&[], &rows, "p");
    assert!(comparison.failed.is_empty());
    assert!(comparison.unclaimed.is_empty());
}

#[test]
fn whitespace_existing_cwd_refuses_before_spawn() {
    let process = Arc::new(RecordingProcess::default());
    let backend = Arc::new(RecordingBackend::default());
    let filesystem = Arc::new(RecordingFilesystem::default());
    let mut request = run_request();
    request.cwd = "\t".into();
    let path = request.root.join(&request.cwd);
    let resolved = match filesystem.real_path(&path) {
        Ok(path) => path,
        Err(error) => panic!("fixture path resolution failed: {}", error.message),
    };
    assert!(
        resolved == path,
        "fixture must resolve the whitespace directory inside the root"
    );
    assert!(
        matches!(filesystem.readable_dir(&resolved), Ok(true)),
        "fixture must report an existing directory"
    );
    let calls_before = filesystem.calls.load(Ordering::SeqCst);
    let executor = fixture_executor(process.clone(), backend.clone(), filesystem.clone());
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.message == "cwd must be a non-empty string",
                "whitespace cwd refusal must match"
            );
        }
        Ok(_) => panic!("expected whitespace cwd refusal"),
    }
    assert_eq!(filesystem.calls.load(Ordering::SeqCst), calls_before);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn non_object_checks_refused() {
    match validate_check_definitions(&JsonValue::Null, &allowed()) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert_eq!(
                error.message,
                "checks must be an object mapping check names to { argv }"
            );
        }
        Ok(_) => panic!("expected non-object refusal"),
    }
}

#[test]
fn code_execution_flag_clusters_are_refused() {
    for (executable, flag) in [("node", "-pe"), ("sh", "-ec"), ("bash", "-xc")] {
        match validate_check_definitions(
            &check_map("lint", &[executable, flag]),
            &[executable.to_string()],
        ) {
            Err(error) => {
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert_eq!(error.message, "argv contains a code-execution flag");
            }
            Ok(_) => panic!("expected clustered flag refusal"),
        }
    }
}

#[test]
fn sandbox_temp_parent_inside_root_refused() {
    let process = Arc::new(RecordingProcess::default());
    let executor = fixture_executor(
        process.clone(),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let mut request = run_request();
    request.commands[0].sandbox = true;
    request.temp_parent = request.root.join("temp");
    match run_checks(&executor, &request) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::InvalidInput);
            assert!(
                error.details.get("reason")
                    == Some(&JsonValue::String(
                        "verification_temp_parent_invalid".into()
                    )),
                "temp parent refusal reason must match"
            );
        }
        Ok(_) => panic!("expected invalid temp parent"),
    }
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn process_ignores_empty_whitespace_and_non_ascii_temp_parent() {
    for parent in ["", " ", "é"] {
        let process = Arc::new(RecordingProcess::default());
        let executor = fixture_executor(
            process.clone(),
            Arc::new(RecordingBackend::default()),
            Arc::new(RecordingFilesystem::default()),
        );
        let mut request = run_request();
        request.temp_parent = PathBuf::from(parent);
        let rows = match run_checks(&executor, &request) {
            Ok(rows) => rows,
            Err(error) => panic!("unexpected refusal: {}", error.message),
        };
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row.isolation == CheckIsolation::Process)
        );
        assert_eq!(process.spawns.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn published_check_defaults_match() {
    assert_eq!(
        wefton_review::verify_exec::check_output_cap_bytes(),
        1_048_576
    );
    assert_eq!(wefton_review::verify_exec::check_cancel_slice_ms(), 50);
}

#[test]
fn successful_fixture_evidence_is_not_truncated() {
    let executor = fixture_executor(
        Arc::new(RecordingProcess::default()),
        Arc::new(RecordingBackend::default()),
        Arc::new(RecordingFilesystem::default()),
    );
    let rows = run_checks(&executor, &run_request()).expect("fixture run succeeds");
    assert!(!rows[0].output_truncated, "output_truncated must be false");
}
