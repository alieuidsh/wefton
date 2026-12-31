use std::path::{Path, PathBuf};
use std::sync::Arc;

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_setup::front::{PackageContext, PackageContextStatus, setup_fronts};
use wefton_setup::operations::{SetupHostInputs, setup_operations};

struct FixtureWorkingDirectory(PathBuf);

impl wefton_execution_ports::clock::WorkingDirectoryPort for FixtureWorkingDirectory {
    fn working_directory(&self) -> Result<PathBuf, WeftonError> {
        Ok(self.0.clone())
    }
}

fn fixture_source(root: &Path) -> PathBuf {
    let source = root.join("fixture source 技能");
    std::fs::create_dir_all(source.join("rules")).unwrap();
    std::fs::write(source.join("SKILL.md"), b"# Wefton skill\n").unwrap();
    std::fs::write(source.join("rules").join("a.md"), b"rule a\n").unwrap();
    source
}

fn test_fronts(
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    handles: &Arc<wefton_feature_ports::compose::ServiceHandles>,
    home: PathBuf,
    target: &Path,
    source: Option<PathBuf>,
) -> wefton_setup::front::SetupFronts {
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let operations = setup_operations(
        state.clone() as Arc<dyn wefton_state_ports::store::StatePorts>,
        handles.clone(),
        process,
    )
    .with_host_inputs(SetupHostInputs {
        clock: Arc::new(wefton_process::clock::NativeClock),
        working_directory: Arc::new(FixtureWorkingDirectory(home)),
        home: target.to_path_buf(),
        skills_dir_override: Some(target.to_string_lossy().into_owned()),
        platform: if cfg!(windows) { "win32" } else { "linux" }.to_string(),
    })
    .with_skill_source(source);
    setup_fronts(
        state as Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc::new(operations),
        "test".to_string(),
    )
}

#[test]
fn wire_handler_routes_operation() {
    let tmp = tempfile::Builder::new()
        .prefix("wire setup 技能 handler ")
        .tempdir()
        .unwrap();
    println!("fixture root: {}", tmp.path().display());
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let source = fixture_source(tmp.path());
    let target = tmp.path().join("member").join("skills");
    std::fs::create_dir_all(&target).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 1024 * 1024,
        },
    );
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let _graph = graph;
    let verify_fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime| {
        wefton_sign_in::signin_login::verify_login_file(
            &verify_fs, runtime, volume, name, not_before, now,
        )
    };
    let clock = wefton_process::clock::NativeClock;
    let uncalled_boundary: Arc<crate::app_entry::n01_setup::BoundaryFactory> =
        Arc::new(|_: &Path| {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "the boundary is uncalled on the operation path".to_string(),
                details: Default::default(),
            })
        });
    let ports = crate::app_entry::n01_setup::SetupHandlerPorts {
        state: &*state,
        clock: &clock,
        verify_login: &verify,
        fronts: test_fronts(
            state.clone(),
            &handles,
            tmp.path().to_path_buf(),
            &target,
            Some(source),
        ),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: uncalled_boundary,
        sandbox: None,
        host_probe: None,
        home_dir: None,
        fetch: None,
    };
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data,
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let argv = vec![
        "--operation".to_string(),
        "skills-copy".to_string(),
        "--target".to_string(),
        target.to_string_lossy().into_owned(),
        "--confirmed".to_string(),
    ];
    let mut out = Vec::new();
    let status =
        crate::app_entry::n01_setup::setup_handler(&argv, &context, ports, &mut out).unwrap();
    let line = String::from_utf8(out).unwrap();
    assert_eq!(status, 0, "the operation must succeed: {line}");
    assert!(
        line.contains("\"copied\":true"),
        "expected copied JSON: {line}"
    );
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        b"# Wefton skill\n",
        "the destination bytes equal the fixture source"
    );
    assert!(
        line.contains("\"source\""),
        "the outcome names its source: {line}"
    );
}

#[test]
fn wire_handler_installs_embedded_skill_without_injected_source() {
    let tmp = tempfile::Builder::new()
        .prefix("wire setup embedded 技能 handler ")
        .tempdir()
        .unwrap();
    println!("fixture root: {}", tmp.path().display());
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let target = tmp.path().join("member").join("skills");
    std::fs::create_dir_all(&target).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 1024 * 1024,
        },
    );
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let _graph = graph;
    let verify_fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime| {
        wefton_sign_in::signin_login::verify_login_file(
            &verify_fs, runtime, volume, name, not_before, now,
        )
    };
    let clock = wefton_process::clock::NativeClock;
    let uncalled_boundary: Arc<crate::app_entry::n01_setup::BoundaryFactory> =
        Arc::new(|_: &Path| {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "the boundary is uncalled on the operation path".to_string(),
                details: Default::default(),
            })
        });
    let ports = crate::app_entry::n01_setup::SetupHandlerPorts {
        state: &*state,
        clock: &clock,
        verify_login: &verify,
        fronts: test_fronts(
            state.clone(),
            &handles,
            tmp.path().to_path_buf(),
            &target,
            None,
        ),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: uncalled_boundary,
        sandbox: None,
        host_probe: None,
        home_dir: None,
        fetch: None,
    };
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.clone(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let argv = vec![
        "--operation".to_string(),
        "skills-copy".to_string(),
        "--target".to_string(),
        target.to_string_lossy().into_owned(),
        "--confirmed".to_string(),
    ];
    let mut out = Vec::new();
    let status =
        crate::app_entry::n01_setup::setup_handler(&argv, &context, ports, &mut out).unwrap();
    let line = String::from_utf8(out).unwrap();
    assert_eq!(status, 0, "the installed operation must succeed: {line}");
    assert!(
        line.contains("\"copied\":true"),
        "expected copied JSON: {line}"
    );
    assert!(
        line.contains("\"version_hash\":\""),
        "the outcome carries the version hash: {line}"
    );
    let expected = wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD.as_bytes();
    assert_eq!(
        std::fs::read(target.join("wefton").join("SKILL.md")).unwrap(),
        expected,
        "the destination bytes equal the embedded asset"
    );
}

#[test]
fn wire_operation_parser_errors_are_bilingual() {
    let tmp = tempfile::Builder::new()
        .prefix("wire setup 技能 parser ")
        .tempdir()
        .unwrap();
    println!("fixture root: {}", tmp.path().display());
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let source = fixture_source(tmp.path());
    let target = tmp.path().join("member").join("skills");
    std::fs::create_dir_all(&target).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: 1_024 * 1_024,
        },
    );
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let _graph = graph;
    let verify_fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime| {
        wefton_sign_in::signin_login::verify_login_file(
            &verify_fs, runtime, volume, name, not_before, now,
        )
    };
    let clock = wefton_process::clock::NativeClock;
    let uncalled_boundary: Arc<crate::app_entry::n01_setup::BoundaryFactory> =
        Arc::new(|_: &Path| {
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "the boundary is uncalled on the operation path".to_string(),
                details: Default::default(),
            })
        });
    let make_ports = |source: PathBuf| crate::app_entry::n01_setup::SetupHandlerPorts {
        state: &*state,
        clock: &clock,
        verify_login: &verify,
        fronts: test_fronts(
            state.clone(),
            &handles,
            tmp.path().to_path_buf(),
            &target,
            Some(source),
        ),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: uncalled_boundary.clone(),
        sandbox: None,
        host_probe: None,
        home_dir: None,
        fetch: None,
    };
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data,
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    for (argv, english) in [
        (
            vec!["--operation".to_string(), "bogus".to_string()],
            "unknown setup operation",
        ),
        (vec!["--operation".to_string()], "--operation needs a value"),
        (
            vec!["--operation=skills".to_string(), "--json=x".to_string()],
            "--json takes no value",
        ),
        (
            vec!["--operation=skills".to_string(), "--variant=y".to_string()],
            "--variant needs plain, browser or desktop",
        ),
        (
            vec![
                "--operation=skills".to_string(),
                "--overwrite=x".to_string(),
            ],
            "--overwrite takes no value",
        ),
        (
            vec![
                "--operation=skills".to_string(),
                "--confirmed=x".to_string(),
            ],
            "--confirmed takes no value",
        ),
        (
            vec!["--operation=skills".to_string(), "--bogus".to_string()],
            "unknown setup flag",
        ),
    ] {
        let mut out = Vec::new();
        let error = crate::app_entry::n01_setup::setup_handler(
            &argv,
            &context,
            make_ports(source.clone()),
            &mut out,
        )
        .expect_err("the parser error must refuse");
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "invalid input: {error:?}"
        );
        assert!(
            error.message.contains(english),
            "english text for {argv:?}: {}",
            error.message
        );
        assert!(
            error.message.contains(" / "),
            "the message must be bilingual: {}",
            error.message
        );
    }
    let unknown = crate::app_entry::n01_setup::setup_handler(
        &["--operation".into(), "bogus".into()],
        &context,
        make_ports(source.clone()),
        &mut Vec::new(),
    )
    .expect_err("the unknown operation must refuse");
    assert_eq!(unknown.message, "unknown setup operation / 未知的設定操作");

    let mut out = Vec::new();
    let status = crate::app_entry::n01_setup::setup_handler(
        &["--ghp_fixture".into()],
        &context,
        make_ports(source),
        &mut out,
    )
    .unwrap();
    let line = String::from_utf8(out).unwrap();
    assert_eq!(status, 2);
    assert!(
        !line.contains("ghp_fixture"),
        "setup diagnostic exposed its input"
    );
    assert!(line.contains("unknown setup flag / 未知的設定旗標"));
}
