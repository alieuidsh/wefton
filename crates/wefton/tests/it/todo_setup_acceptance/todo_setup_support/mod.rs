use std::path::Path;
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports},
};

pub fn fixture() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("setup 測試 ")
        .tempdir()
        .unwrap();
    println!("fixture: {}", dir.path().display());
    dir
}
pub fn state(root: &Path) -> StorageStatePorts {
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root.to_owned(),
        lock_timeout: std::time::Duration::from_secs(1),
        max_cache_bytes: 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: std::time::Duration::from_secs(1),
        max_segment_bytes: 1024,
    });
    storage_state_ports(store, audit, Box::new(fs), Box::new(credentials))
}
pub fn adapter(root: &Path) -> wefton_host_state::fs_boundary::HostFilesystemAdapter {
    wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap()
}

pub struct FixedClock;
impl wefton_execution_ports::clock::ClockPort for FixedClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected reconciliation")
    }
}
pub struct ReplacedSetupClock(pub std::path::PathBuf);
impl wefton_execution_ports::clock::ClockPort for ReplacedSetupClock {
    fn now(&self) -> std::time::SystemTime {
        std::fs::remove_dir(&self.0).unwrap();
        std::fs::write(&self.0, b"sentinel").unwrap();
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected sleep")
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected reconciliation")
    }
}
pub struct FixedWorkingDirectory(std::path::PathBuf);
impl FixedWorkingDirectory {
    pub fn current() -> Self {
        Self(std::env::current_dir().unwrap())
    }
    pub fn new(path: &Path) -> Self {
        Self(path.to_owned())
    }
}
impl wefton_execution_ports::clock::WorkingDirectoryPort for FixedWorkingDirectory {
    fn working_directory(
        &self,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Ok(self.0.clone())
    }
}

pub fn operations(
    root: &Path,
    skills_override: Option<String>,
) -> (
    wefton_feature_ports::compose::ServiceGraph,
    std::sync::Arc<StorageStatePorts>,
    wefton_setup::operations::SetupOperations,
) {
    use std::sync::Arc;
    let state = Arc::new(state(root));
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let signin = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let process = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let operations = wefton_setup::operations::setup_operations(state.clone(), signin, process)
        .with_host_inputs(wefton_setup::operations::SetupHostInputs {
            clock: Arc::new(FixedClock),
            working_directory: Arc::new(FixedWorkingDirectory::new(root)),
            home: root.to_path_buf(),
            skills_dir_override: skills_override,
            platform: "linux".into(),
        });
    (graph, state, operations)
}

pub struct CountingWorkingDirectory {
    pub path: std::path::PathBuf,
    pub calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl wefton_execution_ports::clock::WorkingDirectoryPort for CountingWorkingDirectory {
    fn working_directory(
        &self,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.path.clone())
    }
}
