use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone)]
pub struct Record {
    pub method: &'static str,
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct FailRule {
    pub method: &'static str,
    pub marker: String,
    pub error: wefton_foundation::core_error::WeftonError,
}

#[derive(Clone, Default)]
pub struct Shared {
    pub records: Vec<Record>,
    pub fails: Vec<FailRule>,
    pub before_publish: Option<Arc<dyn Fn() + Send + Sync>>,

    pub stat_swaps: Vec<(String, wefton_state_ports::filesystem::EntryIdentity)>,
    pub stat_hits: BTreeMap<String, usize>,
}

impl Shared {
    fn observe(
        records: &Arc<Mutex<Shared>>,
        method: &'static str,
        path: &str,
        bytes: &[u8],
    ) -> Option<wefton_foundation::core_error::WeftonError> {
        let mut shared = records.lock().unwrap();
        shared.records.push(Record {
            method,
            path: path.to_string(),
            bytes: bytes.to_vec(),
        });
        let hook = shared.before_publish.clone();
        let failure = shared
            .fails
            .iter()
            .find(|rule| {
                rule.method == method && (rule.marker.is_empty() || path.contains(&rule.marker))
            })
            .map(|rule| rule.error.clone());
        drop(shared);
        if method == "new_child_destination"
            && let Some(hook) = hook
        {
            hook();
        }
        failure
    }
}

pub fn typed_error(
    code: ErrorCode,
    en: &str,
    zh: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.to_string()),
    );
    wefton_foundation::core_error::wefton_error(
        code,
        &format!("{en} / {zh}"),
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub fn fixture_root(label: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("wire setup 技能 {label} "))
        .tempdir()
        .unwrap();
    println!("fixture root: {}", dir.path().display());
    dir
}

pub fn fixture_source(root: &Path) -> PathBuf {
    let source = root.join("fixture source 技能");
    std::fs::create_dir_all(source.join("rules")).unwrap();
    std::fs::write(source.join("SKILL.md"), b"# Wefton skill\n").unwrap();
    std::fs::write(source.join("rules").join("a.md"), b"rule a\n").unwrap();
    std::fs::write(source.join("rules").join("b.md"), b"rule b\n").unwrap();
    source
}

pub fn fixture_home(root: &Path) -> PathBuf {
    let home = root.join("fixture home 技能");
    std::fs::create_dir_all(home.join(".claude").join("skills")).unwrap();
    std::fs::create_dir_all(home.join(".codex").join("skills")).unwrap();
    home
}

pub fn fixture_target(root: &Path, name: &str) -> PathBuf {
    let target = root.join(name).join("skills");
    std::fs::create_dir_all(&target).unwrap();
    target
}

pub fn real_state(root: &Path) -> wefton_storage::st_store::StorageStatePorts {
    use wefton_storage::{
        st_audit_log::{AuditLogOptions, open_audit_log},
        st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    };
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root.to_owned(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 8 * 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: std::time::Duration::from_secs(10),
        max_segment_bytes: 1024 * 1024,
    });
    storage_state_ports(store, audit, Box::new(fs), Box::new(credentials))
}

pub fn real_handles() -> (
    wefton_feature_ports::compose::ServiceGraph,
    std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) {
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = std::sync::Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    (graph, handles)
}

pub struct FixtureWorkingDirectory(PathBuf);

impl FixtureWorkingDirectory {
    pub fn new(root: &Path) -> Self {
        Self(root.to_owned())
    }
}

impl wefton_execution_ports::clock::WorkingDirectoryPort for FixtureWorkingDirectory {
    fn working_directory(
        &self,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Ok(self.0.clone())
    }
}

pub fn real_operations(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    home: PathBuf,
    skills_override: Option<String>,
    source: Option<PathBuf>,
) -> wefton_setup::operations::SetupOperations {
    let process = std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    wefton_setup::operations::setup_operations(state, handles.clone(), process)
        .with_host_inputs(wefton_setup::operations::SetupHostInputs {
            clock: std::sync::Arc::new(wefton_process::clock::NativeClock),
            working_directory: std::sync::Arc::new(FixtureWorkingDirectory::new(&home)),
            home,
            skills_dir_override: skills_override,
            platform: "linux".to_string(),
        })
        .with_skill_source(source)
}

pub struct DecoratedState {
    pub inner: wefton_storage::st_store::StorageStatePorts,
    pub fs: std::sync::Arc<ForwardingPort>,
}

impl DecoratedState {
    pub fn new(root: &Path, shared: Arc<Mutex<Shared>>) -> Self {
        let inner = real_state(root);
        let real = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
        Self {
            inner,
            fs: std::sync::Arc::new(ForwardingPort {
                inner: real,
                shared,
            }),
        }
    }
}

impl wefton_state_ports::store::StatePorts for DecoratedState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.inner.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.fs.as_ref()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        self.inner.project_store(_project_id)
    }
}

pub struct FixtureSandboxOwner;

impl wefton_setup::front::n01_front::SetupSandboxOwner for FixtureSandboxOwner {
    fn verify_existing(
        &self,
        path: &std::path::Path,
        _result: &wefton_setup_rules::engine::SetupEngineResult,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::{ErrorCode, WeftonError};
        let refused = |message: &str| WeftonError {
            code: ErrorCode::InvalidInput,
            message: message.to_string(),
            details: Default::default(),
        };
        let bytes = std::fs::read(path).map_err(|_| refused("the sandbox record is unreadable"))?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| refused("the sandbox record is not JSON"))?;
        let object = value
            .as_object()
            .ok_or_else(|| refused("the sandbox record is not an object"))?;
        let text = |key: &str| object.get(key).and_then(serde_json::Value::as_str);
        if text("kind") != Some("container") {
            return Err(refused("the sandbox record names no container backend"));
        }
        if !matches!(text("runtime"), Some("bubblewrap")) {
            return Err(refused("the sandbox record names no known backend"));
        }
        let executable = text("executable")
            .map(std::path::Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| refused("the sandbox record names no absolute executable"))?;
        let meta = std::fs::metadata(executable)
            .map_err(|_| refused("the sandbox executable is missing"))?;
        if !meta.is_file() {
            return Err(refused("the sandbox executable is not a file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(refused("the sandbox executable is not executable"));
            }
        }
        let mut probe = wefton_testkit::command_from(executable);
        let runs = wefton_testkit::exec_fixture::status_retry(
            probe
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null()),
        )
        .is_ok_and(|status| status.success());
        if !runs {
            return Err(refused("the sandbox executable does not run"));
        }
        Ok(())
    }
    fn initialize(
        &self,
        _path: &std::path::Path,
        _result: &wefton_setup_rules::engine::SetupEngineResult,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "the fixture sandbox owner never initializes".to_string(),
            details: Default::default(),
        })
    }
}

pub fn fixture_sandbox_box(data: &Path) -> PathBuf {
    let bin = data.join("bwrap");
    wefton_testkit::exec_fixture::write_executable(&bin, b"#!/bin/sh\nexit 0\n", 0o755).unwrap();
    let record = serde_json::json!({
        "kind": "container",
        "runtime": "bubblewrap",
        "executable": bin.to_string_lossy(),
    });
    std::fs::write(
        data.join("sandbox.json"),
        serde_json::to_string(&record).unwrap(),
    )
    .unwrap();
    data.join("sandbox.json")
}

pub fn copy_args(
    target: &Path,
    confirmed: bool,
    overwrite: bool,
) -> wefton_setup_rules::front_args::SetupFrontArgs {
    use wefton_setup_rules::front_args::{SetupFront, SetupOperation};
    wefton_setup_rules::front_args::SetupFrontArgs {
        front: SetupFront::Operation,
        operation: Some(SetupOperation::SkillsCopy),
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: false,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: Some(target.to_string_lossy().into_owned()),
        overwrite,
        confirmed,
    }
}

pub fn field_text(value: &wefton_foundation::core_error::JsonValue, key: &str) -> Option<String> {
    match value {
        wefton_foundation::core_error::JsonValue::Object(fields) => match fields.get(key) {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub struct ForwardingPort {
    pub inner: wefton_host_state::fs_boundary::HostFilesystemAdapter,
    pub shared: Arc<Mutex<Shared>>,
}

impl wefton_state_ports::filesystem::FilesystemPort for ForwardingPort {
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        if let Some(error) =
            Shared::observe(&self.shared, "entry_stat", &_path.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.entry_stat(_path)
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        if let Some(error) =
            Shared::observe(&self.shared, "real_path", &_path.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.real_path(_path)
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        if let Some(error) =
            Shared::observe(&self.shared, "readable_dir", &_path.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.readable_dir(_path)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) =
            Shared::observe(&self.shared, "checked_path", &_path.to_string_lossy(), &[])
        {
            return Err(error);
        }
        Ok(Box::new(ForwardingPinned {
            inner: self.inner.checked_path(_path, _allow_missing)?,
            shared: self.shared.clone(),
            path: _path.to_string_lossy().into_owned(),
        }))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "acquire",
            &_request.registered_source.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        Ok(Box::new(ForwardingBoundary {
            inner: self.inner.acquire(_request)?,
            shared: self.shared.clone(),
        }))
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "allocate_disposable_copy",
            &_source.registered_source.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        self.inner.allocate_disposable_copy(_source, _cwd, _parent)
    }
}

pub struct ForwardingPinned {
    pub inner: Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
    pub shared: Arc<Mutex<Shared>>,
    pub path: String,
}

impl wefton_state_ports::filesystem::PinnedEntry for ForwardingPinned {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        Shared::observe(&self.shared, "identity", &self.path, &[]);
        self.inner.identity()
    }
    fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "check", &self.path, &[]) {
            return Err(error);
        }
        self.inner.check()
    }
    fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "check_parents", &self.path, &[]) {
            return Err(error);
        }
        self.inner.check_parents()
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Shared::observe(&self.shared, "close", &self.path, &[]);
        self.inner.close()
    }
}

pub struct ForwardingBoundary {
    pub inner: Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    pub shared: Arc<Mutex<Shared>>,
}

impl wefton_state_ports::filesystem::FilesystemBoundary for ForwardingBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        Shared::observe(&self.shared, "identity", "", &[]);
        self.inner.identity()
    }
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "validate_for_launch", "", &[]) {
            return Err(error);
        }
        self.inner.validate_for_launch()
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) =
            Shared::observe(&self.shared, "lease", &_relative.to_string_lossy(), &[])
        {
            return Err(error);
        }
        Ok(Box::new(ForwardingPinned {
            inner: self.inner.lease(_relative, _options)?,
            shared: self.shared.clone(),
            path: _relative.to_string_lossy().into_owned(),
        }))
    }
    fn stat(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Option<wefton_state_ports::filesystem::EntryIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) =
            Shared::observe(&self.shared, "stat", &_relative.to_string_lossy(), &[])
        {
            return Err(error);
        }
        let path = _relative.to_string_lossy().into_owned();
        let mut shared = self.shared.lock().unwrap();
        if let Some(substitute) = shared
            .stat_swaps
            .iter()
            .find(|(marker, _)| path.contains(marker))
            .map(|(_, identity)| identity.clone())
        {
            let hits = shared.stat_hits.entry(path).or_insert(0);
            *hits += 1;
            if *hits >= 2 {
                return Ok(Some(substitute));
            }
        }
        drop(shared);
        self.inner.stat(_relative)
    }
    fn list_entries_bounded(
        &self,
        relative: &Path,
        entries: usize,
        bytes: usize,
    ) -> Result<
        Vec<wefton_state_ports::filesystem::ListedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(&self.shared, "list", &relative.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.list_entries_bounded(relative, entries, bytes)
    }
    fn list(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        if let Some(error) =
            Shared::observe(&self.shared, "list", &_relative.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.list(_relative)
    }
    fn read(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        if let Some(error) =
            Shared::observe(&self.shared, "read", &_relative.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.read(_relative)
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "create_file",
            &_relative.to_string_lossy(),
            _bytes,
        ) {
            return Err(error);
        }
        Ok(Box::new(ForwardingOwned {
            inner: self.inner.create_file(_relative, _bytes, _permissions)?,
            shared: self.shared.clone(),
            path: _relative.to_string_lossy().into_owned(),
        }))
    }
    fn create_private_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "create_directory",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        Ok(Box::new(ForwardingOwned {
            inner: self.inner.create_private_directory(_relative)?,
            shared: self.shared.clone(),
            path: _relative.to_string_lossy().into_owned(),
        }))
    }
    fn sync_directory(
        &self,
        path: &Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.sync_directory(path)
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "create_directory",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        Ok(Box::new(ForwardingOwned {
            inner: self.inner.create_directory(_relative)?,
            shared: self.shared.clone(),
            path: _relative.to_string_lossy().into_owned(),
        }))
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        if let Some(error) =
            Shared::observe(&self.shared, "read_link", &_relative.to_string_lossy(), &[])
        {
            return Err(error);
        }
        self.inner.read_link(_relative)
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(
            &self.shared,
            "create_symlink",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        self.inner.create_symlink(_relative, _target, _directory)
    }
    fn remove_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(
            &self.shared,
            "remove_link",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        self.inner.remove_link(_relative)
    }
    fn remove_tree(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(
            &self.shared,
            "remove_tree",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        self.inner.remove_tree(_relative)
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &wefton_state_ports::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "acquire_owned",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        Ok(Box::new(ForwardingOwned {
            inner: self
                .inner
                .acquire_owned(_relative, _expected, _ownership_ref)?,
            shared: self.shared.clone(),
            path: _relative.to_string_lossy().into_owned(),
        }))
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(error) = Shared::observe(
            &self.shared,
            "new_child_destination",
            &_relative.to_string_lossy(),
            &[],
        ) {
            return Err(error);
        }
        self.inner.new_child_destination(_relative)
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Shared::observe(&self.shared, "close", "", &[]);
        self.inner.close()
    }
}

pub struct ForwardingOwned {
    pub inner: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    pub shared: Arc<Mutex<Shared>>,
    pub path: String,
}

impl wefton_state_ports::filesystem::RenameDestination for ForwardingOwned {}

impl wefton_state_ports::filesystem::OwnedEntry for ForwardingOwned {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        Shared::observe(&self.shared, "owned_identity", &self.path, &[]);
        self.inner.identity()
    }
    fn read_bounded(
        &self,
        limit: usize,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "read", &self.path, &[]) {
            return Err(error);
        }
        self.inner.read_bounded(limit)
    }
    fn write(
        &mut self,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "owned_write", &self.path, _bytes) {
            return Err(error);
        }
        self.inner.write(_bytes, _permissions)
    }
    fn sync(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.sync()
    }
    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "rename", &self.path, &[]) {
            return Err(error);
        }
        self.inner.rename(_destination)
    }
    fn remove(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(error) = Shared::observe(&self.shared, "remove", &self.path, &[]) {
            return Err(error);
        }
        self.inner.remove()
    }
}

pub fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

pub fn is_unavailable(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Object(fields) if fields.get("available") == Some(&JsonValue::Bool(false)))
}

pub fn is_copied(value: &JsonValue) -> bool {
    matches!(value, JsonValue::Object(fields) if fields.get("copied") == Some(&JsonValue::Bool(true)))
}

pub fn existing_dest(target: &Path, body: &[u8]) -> PathBuf {
    let dest = target.join("wefton");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("SKILL.md"), body).unwrap();
    dest
}

pub fn fail_rule(method: &'static str, marker: &str, code: ErrorCode, reason: &str) -> FailRule {
    FailRule {
        method,
        marker: marker.to_string(),
        error: typed_error(code, "injected failure", "注入的失敗", reason),
    }
}

pub fn spawn_child(scenario: &str, data: &Path, target: &Path, envs: &[(&str, &str)]) -> String {
    let exe = std::env::current_exe().unwrap();
    let mut command = wefton_testkit::command_from(exe);
    command
        .arg("--exact")
        .arg("wire_setup_skills_acceptance::child_runner")
        .arg("--nocapture");
    command.env_remove("WEFTON_SKILLS_DIR");
    command.env("WIRE_SETUP_SKILLS_CHILD", scenario);
    command.env("WIRE_DATA_DIR", data);
    command.env("WIRE_TARGET", target);
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("the child process runs");
    assert!(
        output.status.success(),
        "the child runner failed: {output:?}"
    );
    String::from_utf8(output.stdout).expect("the child stdout is utf8")
}

pub fn sandbox_done(data: &Path) {
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::create_dir_all(data.join("sandbox")).unwrap();
    std::fs::write(data.join("sandbox").join("approved-roots.json"), b"{}").unwrap();
    std::fs::write(data.join("sandbox").join("git-metadata.json"), b"{}").unwrap();
}

pub fn package() -> wefton_setup::front::PackageContext {
    wefton_setup::front::PackageContext {
        status: wefton_setup::front::PackageContextStatus::Unpackaged,
        pid: 0,
    }
}

pub fn machine_args() -> wefton_setup_rules::front_args::SetupFrontArgs {
    wefton_setup_rules::front_args::SetupFrontArgs {
        front: wefton_setup_rules::front_args::SetupFront::Machine,
        operation: None,
        lang: None,
        defaults: false,
        answers_file: None,
        confirm: true,
        json: false,
        runtime: None,
        variant: None,
        review: None,
        sandbox: None,
        name: None,
        id: None,
        target: None,
        overwrite: false,
        confirmed: false,
    }
}

mod public_output;
