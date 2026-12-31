#![cfg(unix)]
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::fs_boundary::host_filesystem_adapter;
use wefton_plugins::plugins_probe::{ProbeError, ProbeOutput, ProbeRequest, ProbeRunner};
use wefton_plugins::registry::{n01_registry_file, n01_runtime};
use wefton_state_ports::filesystem::FilesystemBoundary;

struct Runner {
    work: Duration,
    version: &'static str,
}
impl ProbeRunner for Runner {
    fn run_version(
        &self,
        _: &str,
        _: &[String],
        timeout: Duration,
    ) -> Result<ProbeOutput, ProbeError> {
        if self.work > timeout {
            std::thread::sleep(timeout);
            return Err(ProbeError::Timeout);
        }
        Ok(ProbeOutput {
            exit_code: 0,
            stdout: self.version.into(),
        })
    }
}

fn fixture() -> (tempfile::TempDir, Box<dyn FilesystemBoundary>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("runtimes")).unwrap();
    let fs = host_filesystem_adapter(dir.path()).unwrap();
    let boundary = n01_registry_file::open_data_registry(&fs).unwrap();
    (dir, boundary)
}
fn request() -> ProbeRequest {
    ProbeRequest {
        plugin_id: "codex".into(),
        actor: "human:alice".into(),
        documented_flags: vec![],
        timeout_ms: Some(10),
        project: None,
        sandbox: None,
    }
}
fn seed(boundary: &dyn FilesystemBoundary) {
    let text = r#"{"id":"codex","approved_by":"human:alice","image":"runtime","version_argv":["codex","--version"],"state":"INSTALLED","plugin_version":"1","digest":"abc","serve":false,"fixture":false}"#;
    let entry = wefton_plugin_rules::manifest::parse_manifest_text(
        text,
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap();
    let mut dest = boundary
        .new_child_destination(Path::new("registry.json"))
        .unwrap();
    n01_registry_file::save(boundary, &mut *dest, Path::new("seed.tmp"), &[entry]).unwrap();
}
fn prepare(
    boundary: &dyn FilesystemBoundary,
    runner: &Runner,
    stage: &str,
) -> Result<
    wefton_plugins::plugins_probe::CapabilityReport,
    wefton_foundation::core_error::WeftonError,
> {
    let identity = boundary.stat(Path::new("registry.json"))?.unwrap();
    let mut dest =
        boundary.acquire_owned(Path::new("registry.json"), &identity, "test-registry-owner")?;
    n01_runtime::prepare_runtime(n01_runtime::PrepareRequest {
        runner,
        boundary,
        destination: &mut *dest,
        stage: Path::new(stage),
        request: &request(),
        approved_by: Some("human:alice"),
        now: UNIX_EPOCH,
        outside_sandbox: true,
    })
}
#[test]
fn refused_probe_never_runs_runner_and_persists_nothing() {
    let (_dir, boundary) = fixture();
    seed(&*boundary);
    let error = prepare(
        &*boundary,
        &Runner {
            work: Duration::from_secs(1),
            version: "1.0",
        },
        "timeout.tmp",
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("container_required"),
        "in-container probe stays refused under Q4: {}",
        error.message
    );
    let entries = n01_registry_file::load(&*boundary).unwrap();
    let JsonValue::Object(fields) = &entries[0] else {
        panic!("invalid entry")
    };
    assert!(!fields.contains_key("probe_version"));
}
#[test]
fn refused_prepare_persists_no_probe_version() {
    let (_dir, boundary) = fixture();
    seed(&*boundary);
    for (version, stage) in [("1.2.3", "one.tmp"), ("2.0.0", "two.tmp")] {
        let error = prepare(
            &*boundary,
            &Runner {
                work: Duration::ZERO,
                version,
            },
            stage,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(
            error.message.contains("container_required"),
            "in-container probe stays refused under Q4: {}",
            error.message
        );
        let entries = n01_registry_file::load(&*boundary).unwrap();
        let JsonValue::Object(fields) = &entries[0] else {
            panic!("invalid entry")
        };
        assert!(!fields.contains_key("probe_version"));
        assert!(!fields.contains_key("probed_by"));
    }
}

#[test]
fn runtime_registry_is_stored_under_data_runtimes() {
    let (dir, boundary) = fixture();
    seed(&*boundary);
    assert!(dir.path().join("runtimes/registry.json").is_file());
    assert!(!dir.path().join("registry.json").exists());
    assert_eq!(n01_registry_file::load(&*boundary).unwrap().len(), 1);
}

#[test]
fn missing_or_mismatched_approval_is_denied() {
    let (_dir, boundary) = fixture();
    seed(&*boundary);
    for approval in [None, Some("human:bob")] {
        let identity = boundary.stat(Path::new("registry.json")).unwrap().unwrap();
        let mut dest = boundary
            .acquire_owned(Path::new("registry.json"), &identity, "test-registry-owner")
            .unwrap();
        let runner = Runner {
            work: Duration::ZERO,
            version: "1.0",
        };
        let err = n01_runtime::prepare_runtime(n01_runtime::PrepareRequest {
            runner: &runner,
            boundary: &*boundary,
            destination: &mut *dest,
            stage: Path::new("denied.tmp"),
            request: &request(),
            approved_by: approval,
            now: UNIX_EPOCH,
            outside_sandbox: true,
        })
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ApprovalRequired);
    }
}

#[test]
fn missing_timeout_prepare_still_refused() {
    let (_dir, boundary) = fixture();
    seed(&*boundary);
    let identity = boundary.stat(Path::new("registry.json")).unwrap().unwrap();
    let mut dest = boundary
        .acquire_owned(Path::new("registry.json"), &identity, "test-registry-owner")
        .unwrap();
    let mut req = request();
    req.timeout_ms = None;
    let error = n01_runtime::prepare_runtime(n01_runtime::PrepareRequest {
        runner: &Runner {
            work: Duration::ZERO,
            version: "1.0",
        },
        boundary: &*boundary,
        destination: &mut *dest,
        stage: Path::new("default.tmp"),
        request: &req,
        approved_by: Some("human:alice"),
        now: UNIX_EPOCH,
        outside_sandbox: true,
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message.contains("container_required"),
        "in-container probe stays refused under Q4: {}",
        error.message
    );
}
