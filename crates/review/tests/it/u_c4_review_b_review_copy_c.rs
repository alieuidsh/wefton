#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::extra::attach;
use review_copy_fakes::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeResult, BackendProbeStatus,
    BackendSpawnRequest, BoundedExecRequest, EnforcementCapabilityEvidence,
    EnforcementCapabilityLevel, InteractiveSessionStatus, NetworkApplyRequest, PlatformScope,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::review_copy::{CopyRemovalReason, expire_review_copy, remove_review_copy};
use wefton_state_ports::store::StorePort;

fn unused_port_method() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not used".to_string(),
        details: BTreeMap::new(),
    }
}

struct FakeBackend {
    mount: Mutex<String>,
    supported: bool,
    omit_capability: Mutex<bool>,
    probe_error: Mutex<bool>,
    capability_level: Mutex<EnforcementCapabilityLevel>,
}

impl FakeBackend {
    fn new(mount: &str, supported: bool) -> Self {
        Self {
            mount: Mutex::new(mount.to_string()),
            supported,
            omit_capability: Mutex::new(false),
            probe_error: Mutex::new(false),
            capability_level: Mutex::new(EnforcementCapabilityLevel::Native),
        }
    }
}

impl IsolationBackend for FakeBackend {
    fn run_check(
        &self,
        _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _: &dyn wefton_execution_ports::clock::ClockPort,
        _: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "sandboxed verification requires a disposable copy".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("sandbox_unavailable".to_string()),
            )]),
        })
    }
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(unused_port_method())
    }

    fn probe(&self, _request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        if *self.probe_error.lock().unwrap() {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "probe failed".into(),
                details: BTreeMap::new(),
            });
        }
        if !self.supported {
            return Ok(BackendProbeResult {
                interface_revision: "IF-test".to_string(),
                schema_version: 1,
                request_id: "probe".to_string(),
                scope: PlatformScope {
                    os: std::env::consts::OS.to_string(),
                    user_identity: "u".to_string(),
                    data_dir_identity: "d".to_string(),
                    project_id: None,
                },
                reason_code: "review.mountinfo".to_string(),
                status: BackendProbeStatus::Unsupported,
                backend_id: "fake".to_string(),
                observed_integration: None,
                os_version: None,
                interactive_session: InteractiveSessionStatus::Present,
                capabilities: Vec::new(),
                observed_at: UNIX_EPOCH,
                fix_keys: Vec::new(),
            });
        }
        let mount = self.mount.lock().unwrap().clone();
        Ok(BackendProbeResult {
            interface_revision: "IF-test".to_string(),
            schema_version: 1,
            request_id: "probe".to_string(),
            scope: PlatformScope {
                os: std::env::consts::OS.to_string(),
                user_identity: "u".to_string(),
                data_dir_identity: "d".to_string(),
                project_id: None,
            },
            reason_code: "review.mountinfo".to_string(),
            status: BackendProbeStatus::Supported,
            backend_id: "fake".to_string(),
            observed_integration: Some(BackendIntegrationIdentity {
                backend_id: "fake".to_string(),
                sdk_or_helper_version: "1".to_string(),
                policy_contract_version: "1".to_string(),
            }),
            os_version: None,
            interactive_session: InteractiveSessionStatus::Present,
            capabilities: if *self.omit_capability.lock().unwrap() {
                Vec::new()
            } else {
                vec![EnforcementCapabilityEvidence {
                    name: "host.mountinfo".to_string(),
                    level: self.capability_level.lock().unwrap().clone(),
                    evidence_ref: mount,
                    preserved_gpu_semantics: Vec::new(),
                }]
            },
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }

    fn spawn(
        &self,
        _request: &BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new(
            wefton_contracts::platform_records::PlatformError {
                interface_revision: "IF-test".to_string(),
                schema_version: 1,
                request_id: "spawn".to_string(),
                scope: PlatformScope {
                    os: std::env::consts::OS.to_string(),
                    user_identity: "u".to_string(),
                    data_dir_identity: "d".to_string(),
                    project_id: None,
                },
                class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported,
                reason_code: "unused".to_string(),
                retryable: false,
                phase: "spawn".to_string(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: "unused".to_string(),
                message_args: BTreeMap::new(),
                remedy_key: "none".to_string(),
            },
        ))
    }

    fn network_apply(
        &self,
        _request: &NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn exec_bounded(
        &self,
        _request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused".to_string(),
            details: BTreeMap::new(),
        })
    }
}

#[test]
fn e36_review_copy_reads_js_task_binding() {
    use wefton_foundation::core_error::JsonNumber;
    use wefton_state_ports::store::InsertRecord;
    let state = make_state();
    let base = fresh_dir("e36-golden");
    std::fs::create_dir_all(base.join("data")).expect("data root");
    pin_data_root(&base.join("data"));
    let copy_fields = BTreeMap::from([
        (
            "dir".to_string(),
            JsonValue::String("/copies/c1/work/files".to_string()),
        ),
        (
            "tmpDir".to_string(),
            JsonValue::String("/copies/c1/scratch/files".to_string()),
        ),
        (
            "rootDir".to_string(),
            JsonValue::String("/copies/c1".to_string()),
        ),
        (
            "createdAt".to_string(),
            JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
        ),
        ("skippedSymlinks".to_string(), JsonValue::Array(vec![])),
        (
            "copiedBytes".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
        (
            "reviewerAgentId".to_string(),
            JsonValue::String("a1".to_string()),
        ),
        (
            "reportRevision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
    ]);
    let fields = BTreeMap::from([
        ("reviewCopy".to_string(), JsonValue::Object(copy_fields)),
        ("reviewCopyUnavailable".to_string(), JsonValue::Null),
        (
            "updatedAt".to_string(),
            JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
        ),
    ]);
    state
        .store
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".to_string(),
                fields,
            },
        )
        .expect("golden task");
    let mut copy = probe_copy(
        Path::new("/copies/c1/work/files").to_path_buf(),
        base.join("scratch"),
    );
    copy.root_dir = base.join("data/review-copies/c1");
    let removal = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
        .expect("absent root removal");
    assert!(removal.removed);
    assert_eq!(removal.retained, None);
    let events = audit_data(&state, "review.copy_removed");
    assert_eq!(
        events[0].1.get("taskId"),
        Some(&JsonValue::String("t1".to_string()))
    );
    assert_eq!(
        events[0].1.get("reviewerAgentId"),
        Some(&JsonValue::String("a1".to_string()))
    );
    state
        .store
        .update("tasks", "t1", None, &mut |row| {
            let attached = row.fields.remove("reviewCopy").unwrap();
            wefton_review::review::parts::insert_part(
                &mut row.fields,
                1,
                "p1",
                "docs",
                "a1",
                "request",
                Some(&attached),
            )?;
            Ok(Some(row.clone()))
        })
        .unwrap();
    remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict).unwrap();
    let events = audit_data(&state, "review.copy_removed");
    assert_eq!(events[1].0, "task:t1");
    assert_eq!(
        events[1].1.get("reviewerAgentId"),
        Some(&JsonValue::String("a1".into()))
    );
    rm(&base);
}

#[test]
fn e36_review_copy_expire_reads_js_record_and_nulls() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_e36", "agent_e36", 1);
    attach(&state, "task_e36", &copy);
    let timestamp = JsonValue::String("2026-11-13T04:00:00.000Z".to_string());
    let mut set_time = |record: &mut wefton_state_ports::store::StoredRecord| {
        record
            .fields
            .insert("updatedAt".to_string(), timestamp.clone());
        Ok(Some(record.clone()))
    };
    state
        .store
        .update("tasks", "task_e36", None, &mut set_time)
        .expect("seed updatedAt");
    let removal = expire_review_copy(
        &copies_of(&state),
        "task_e36",
        CopyRemovalReason::Timeout,
        Some(&copy.dir),
    )
    .expect("expire")
    .expect("removal");
    assert!(removal.removed);
    assert_eq!(removal.retained, None);
    let task = state
        .store
        .get("tasks", "task_e36")
        .expect("read task")
        .expect("task exists");
    assert!(
        task.fields.get("reviewCopy") == Some(&JsonValue::Null),
        "expired reviewCopy is null"
    );
    assert_eq!(
        task.fields.get("updatedAt"),
        Some(&JsonValue::String("2033-05-18T03:33:20.000Z".into()))
    );
    assert!(!copy.dir.exists());
    let events = audit_data(&state, "review.copy_expired");
    assert_eq!(
        events[0].1.get("taskId"),
        Some(&JsonValue::String("task_e36".to_string()))
    );
    assert_eq!(
        events[0].1.get("reviewerAgentId"),
        Some(&JsonValue::String("agent_e36".to_string()))
    );
    assert_eq!(
        events[0].1.get("reason"),
        Some(&JsonValue::String("timeout".to_string()))
    );
    rm(&data);
    rm(&work);
}

#[test]
fn empty_project_id_refuses_removal_before_any_delete() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_e36_empty", "agent_e36", 1);
    let ports: Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
    let copies =
        wefton_review::review_copy::review_copies(ports, " ".to_string(), Arc::new(FakeClock));
    let error = remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict)
        .expect_err("empty project refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("project_scope_unavailable".to_string()))
    );
    assert!(copy.dir.is_dir());
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy remains"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn malformed_source_identity_cannot_match_directory() {
    use wefton_review::review_isolation::{
        IsolationContext, IsolationDirectory, ReviewIsolation, assert_review_copy_isolation,
        review_isolation_checks,
    };
    use wefton_state_ports::filesystem::{EntryKind, FilesystemPort};
    let base = fresh_dir("source-identity");
    let data = base.join("data");
    let root = data.join("review-copies/c1");
    let work = base.join("worker");
    let dir = root.join("work/files");
    let tmp = root.join("scratch/files");
    std::fs::create_dir_all(&dir).expect("copy tree");
    std::fs::create_dir_all(&tmp).expect("scratch tree");
    std::fs::create_dir_all(&work).expect("source tree");
    let fs = Arc::new(FakeFilesystem);
    let identity = |path: &Path| {
        let pin = fs.checked_path(path, false).expect("pin");
        let result = pin.identity().expect("identity");
        pin.close().expect("close pin");
        result
    };
    let directories = [
        data.join("review-copies"),
        root.clone(),
        root.join("work"),
        root.join("scratch"),
        dir.clone(),
        tmp.clone(),
    ]
    .into_iter()
    .map(|path| IsolationDirectory {
        identity: identity(&path),
        path,
    })
    .collect();
    let mut source_identity = identity(&work);
    source_identity.kind = EntryKind::File;
    let isolation = ReviewIsolation {
        directories,
        source: work.clone(),
        source_identity,
        mount: None,
    };
    let context = IsolationContext {
        data_dir: data,
        root_dir: root,
        copy_dir: dir,
        tmp_dir: tmp,
        worktree: work,
    };
    let checks = review_isolation_checks(fs.clone(), Arc::new(FakeBackend::new("", false)));
    let error =
        assert_review_copy_isolation(&checks, &context, &isolation).expect_err("source mismatch");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_isolation".to_string()))
    );
    assert_eq!(
        error.message,
        "review_copy_isolation: review paths overlap or alias the worker tree"
    );
    std::fs::remove_dir(&context.worktree).expect("remove source directory");
    std::fs::write(&context.worktree, "file source").expect("create source file");
    let mut file_isolation = isolation.clone();
    file_isolation.source_identity = identity(&context.worktree);
    assert_eq!(file_isolation.source_identity.kind, EntryKind::File);
    assert_eq!(file_isolation.source_identity, identity(&context.worktree));
    let error = assert_review_copy_isolation(&checks, &context, &file_isolation)
        .expect_err("equal file identity refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_isolation".to_string()))
    );
    assert_eq!(
        error.message,
        "review_copy_isolation: review paths overlap or alias the worker tree"
    );
    rm(&base);
}

#[test]
fn t_edge_remove_metadata() {
    let cases = [
        (SystemTime::UNIX_EPOCH, Vec::<String>::new(), 0, "", 0),
        (
            fixed_now(),
            vec!["é".to_string(), "é".to_string()],
            5,
            "  ",
            3,
        ),
        (fixed_now(), vec!["link".to_string()], 1, "réviseur", 1),
        (fixed_now(), vec!["link".to_string()], 1, "reviewer", 1),
    ];
    for (created, skipped, bytes, reviewer, revision) in cases {
        let state = make_state();
        let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
        let mut copy = create_ok(&state, &data, &work, "task_metadata", "agent_r", 1);
        copy.created_at = created;
        copy.skipped_symlinks = skipped;
        copy.copied_bytes = bytes;
        copy.reviewer_agent_id = reviewer.to_string();
        copy.report_revision = revision;
        assert!(
            state
                .store
                .list("tasks", &|_| true)
                .expect("tasks")
                .is_empty()
        );
        let removal = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
            .expect("metadata does not affect removal");
        assert_eq!(
            removal,
            wefton_review::review_copy::CopyRemoval {
                removed: true,
                retained: None
            }
        );
        assert_eq!(
            std::fs::symlink_metadata(&copy.root_dir)
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        assert_eq!(
            std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
            "reviewed"
        );
        assert_eq!(
            audit_reasons(&state, "review.copy_removed"),
            vec!["verdict".to_string()]
        );
        rm(&data);
        rm(&work);
    }
}

#[test]
fn t_edge_remove_invalid() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_invalid_remove", "agent_r", 1);
    let mut cases = Vec::new();
    let mut candidate = copy.clone();
    candidate.dir = Path::new("").to_path_buf();
    cases.push((
        candidate,
        ErrorCode::InvalidInput,
        "Review copy removal refused: dataDir and copyDir are required",
        None,
    ));
    let mut candidate = copy.clone();
    candidate.dir = Path::new(" ").to_path_buf();
    cases.push((
        candidate,
        ErrorCode::Forbidden,
        "Review copy removal refused: path is outside the review-copies root",
        Some("outside_root"),
    ));
    let mut candidate = copy.clone();
    candidate.tmp_dir = work.clone();
    cases.push((
        candidate,
        ErrorCode::Forbidden,
        "Review copy removal refused: path is outside the review-copies root",
        Some("outside_root"),
    ));
    for root in ["", " "] {
        let mut candidate = copy.clone();
        candidate.root_dir = Path::new(root).to_path_buf();
        cases.push((
            candidate,
            ErrorCode::InvalidInput,
            "Review copy removal refused: invalid envelope",
            None,
        ));
    }
    for (candidate, code, message, reason) in cases {
        let error = remove_review_copy(&copies_of(&state), &candidate, CopyRemovalReason::Verdict)
            .expect_err("invalid removal refused");
        assert_eq!(error.code, code);
        assert!(error.message == message, "removal refusal message matches");
        assert!(
            error.details.get("reason")
                == reason
                    .map(|value| JsonValue::String(value.to_string()))
                    .as_ref(),
            "removal refusal reason matches"
        );
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("review.md")).expect("copy remains"),
            "reviewed"
        );
        assert_eq!(
            std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
            "reviewed"
        );
    }
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_remove_missing() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_missing_remove", "agent_r", 1);
    for (value, code, message, reason) in [
        (
            "",
            ErrorCode::InvalidInput,
            "Review copy removal refused: tmpDir is required",
            None,
        ),
        (
            " ",
            ErrorCode::Forbidden,
            "Review copy removal refused: path is outside the review-copies root",
            Some("outside_root"),
        ),
    ] {
        let mut candidate = copy.clone();
        candidate.tmp_dir = Path::new(value).to_path_buf();
        let error = remove_review_copy(&copies_of(&state), &candidate, CopyRemovalReason::Verdict)
            .expect_err("invalid temp refused");
        assert_eq!(error.code, code);
        assert!(error.message == message, "temp refusal message matches");
        assert!(
            error.details.get("reason")
                == reason
                    .map(|value| JsonValue::String(value.to_string()))
                    .as_ref(),
            "temp refusal reason matches"
        );
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("review.md")).expect("copy remains"),
            "reviewed"
        );
    }
    make_writable_tree(&copy.dir);
    std::fs::remove_dir_all(&copy.dir).expect("remove copy directory");
    let removal = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
        .expect("missing copy tolerated");
    assert_eq!(
        removal,
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    let copy = create_ok(&state, &data, &work, "task_missing_temp", "agent_r", 1);
    std::fs::remove_dir_all(&copy.tmp_dir).expect("remove temp directory");
    let removal = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
        .expect("missing temp tolerated");
    assert_eq!(
        removal,
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_remove_absent_root_dir() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_absent_root", "agent_r", 1);
    make_writable_tree(&copy.root_dir);
    std::fs::remove_dir_all(&copy.root_dir).expect("remove root before cleanup");
    let error = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
        .expect_err("absent root is invalid");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("invalid_envelope".to_string()))
    );
    assert_eq!(
        error.message,
        "Review copy removal refused: invalid envelope"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_max_bytes_out_of_range() {
    for limit in [9_007_199_254_740_992, u64::MAX] {
        let state = make_state();
        let (_base, data, work) = setup_tree(&[("review.md", "x")]);
        let error = wefton_review::review_copy::create_review_copy(
            &copies_of(&state),
            &mkreq(&data, &work, "task_limit", "agent_r", 1, limit),
        )
        .expect_err("unsafe maxBytes refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.message,
            "review copy maxBytes must be a positive safe integer"
        );
        assert_eq!(
            std::fs::symlink_metadata(data.join("review-copies"))
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        assert!(
            state
                .store
                .list("review_copy_sequences", &|_| true)
                .expect("sequences")
                .is_empty()
        );
        assert!(
            state
                .store
                .list("review_copy_bindings", &|_| true)
                .expect("bindings")
                .is_empty()
        );
        assert_eq!(
            std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
            "x"
        );
        rm(&data);
        rm(&work);
    }
}

#[test]
fn t_edge_create_max_bytes_safe_boundary() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "x")]);
    let copy = wefton_review::review_copy::create_review_copy(
        &copies_of(&state),
        &mkreq(
            &data,
            &work,
            "task_safe_limit",
            "agent_r",
            1,
            9_007_199_254_740_991,
        ),
    )
    .expect("safe maxBytes accepted");
    assert_eq!(copy.copied_bytes, 1);
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy"),
        "x"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_max_bytes_below_boundary() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "x")]);
    let copy = wefton_review::review_copy::create_review_copy(
        &copies_of(&state),
        &mkreq(
            &data,
            &work,
            "task_below_limit",
            "agent_r",
            1,
            9_007_199_254_740_990,
        ),
    )
    .expect("below safe maxBytes accepted");
    assert_eq!(copy.copied_bytes, 1);
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy"),
        "x"
    );
    rm(&data);
    rm(&work);
}
