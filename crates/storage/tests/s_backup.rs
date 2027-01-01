use wefton_storage::st_backup::{self, DataDirClassification, RestoreEntry, RestoreRequest};

struct Classification;
impl DataDirClassification for Classification {
    fn restore_entries(&self) -> Vec<RestoreEntry> {
        Vec::new()
    }
    fn is_transient_name(&self, _: &str) -> bool {
        false
    }
    fn backup_name_allowed(&self, name: &str) -> bool {
        name == "wefton.db"
    }
    fn unclassified_names(&self, _: &[String]) -> Vec<String> {
        Vec::new()
    }
}

#[test]
fn audit_segments_in_manifest_restore_byte_identically_and_floor_refuses_before_effects() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("資料 data");
    let output = root.path().join("backup");
    let target = root.path().join("restored");
    for dir in [&data, &output, &target] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::create_dir(data.join("audit-segments")).unwrap();
    let audit = [
        ("audit.log", b"active\n".as_slice()),
        ("audit.jsonl", b"legacy\n".as_slice()),
        ("audit-segments.json", b"{\"version\":1}\n".as_slice()),
        ("audit-segments/audit-1-2.log", b"sealed\n\0\xff".as_slice()),
    ];
    for (name, bytes) in &audit {
        std::fs::write(data.join(name), bytes).unwrap();
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let manifest = st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        &data,
        &output,
        &key,
        &mut |_, _| Ok(()),
    )
    .unwrap();
    for (name, bytes) in &audit {
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.name == *name && file.bytes == bytes.len() as u64)
        );
        assert_eq!(std::fs::read(output.join(name)).unwrap(), *bytes);
    }
    let request = RestoreRequest {
        backup_dir: output.clone(),
        data_dir: target.clone(),
        force: false,
        accept_unverified: false,
        key,
        secret_key: None,
    };
    let error = st_backup::restore_backup_with_space_check(&fs, &request, &mut |path, needed| {
        assert_eq!(path, target);
        assert!(needed > 0);
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "injected floor".into(),
            details: Default::default(),
        })
    })
    .unwrap_err();
    assert_eq!(error.message, "injected floor");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    st_backup::restore_backup_with_space_check(&fs, &request, &mut |_, _| Ok(())).unwrap();
    for (name, bytes) in &audit {
        assert_eq!(std::fs::read(target.join(name)).unwrap(), *bytes);
    }
    assert!(
        st_backup::create_backup_with_space_check(
            &fs,
            &Classification,
            &data,
            &output,
            &request.key,
            &mut |_, _| Ok(())
        )
        .is_err()
    );
    for (name, bytes) in &audit {
        assert_eq!(std::fs::read(output.join(name)).unwrap(), *bytes);
    }
}

/// A restore marks its data directory unfinished before it writes anything and clears the
/// mark only after everything was written. A restore that fails after it started writing
/// keeps the mark, so the data directory is refused at use; a finished restore has none.
#[test]
fn restore_keeps_its_unfinished_mark_until_everything_is_written() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    let failed = root.path().join("failed");
    let finished = root.path().join("finished");
    for dir in [&data, &output, &failed, &finished] {
        std::fs::create_dir(dir).unwrap();
    }
    std::fs::write(data.join("audit.log"), b"active\n").unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        &data,
        &output,
        &key,
        &mut |_, _| Ok(()),
    )
    .unwrap();
    let request = |target: &std::path::Path| RestoreRequest {
        backup_dir: output.clone(),
        data_dir: target.to_path_buf(),
        force: false,
        accept_unverified: false,
        key: key.clone(),
        secret_key: None,
    };
    let mark = wefton_foundation::RESTORE_INCOMPLETE_FILE;

    // The space check runs after the emptiness check and before any write; a folder put at
    // the database's name meanwhile makes the last write of the restore fail.
    st_backup::restore_backup_with_space_check(&fs, &request(&failed), &mut |_, _| {
        std::fs::create_dir(failed.join("wefton.db")).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(
        failed.join(mark).is_file(),
        "the failed restore lost its mark"
    );
    assert!(
        !failed.join("audit.log").exists(),
        "the restore's own writes are rolled back"
    );

    st_backup::restore_backup_with_space_check(&fs, &request(&finished), &mut |_, _| Ok(()))
        .unwrap();
    assert!(
        !finished.join(mark).exists(),
        "a finished restore kept its mark"
    );
    assert!(finished.join("wefton.db").is_file());
    assert_eq!(
        std::fs::read(finished.join("audit.log")).unwrap(),
        b"active\n"
    );
}

/// A legacy (pre-fingerprint) backup with exactly the given payload files.
/// The manifest HMAC is unchecked for legacy backups restored with
/// `accept_unverified`, but names, hashes, and sizes are still verified.
fn write_legacy_backup(backup: &std::path::Path, files: &[(&str, &[u8])]) {
    use sha2::{Digest, Sha256};
    let entries: Vec<serde_json::Value> = files
        .iter()
        .map(|(name, bytes)| {
            let hash = Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            serde_json::json!({"name": name, "sha256": hash, "bytes": bytes.len()})
        })
        .collect();
    let manifest = serde_json::json!({
        "createdAt": "2026-01-01T00:00:00Z",
        "files": entries,
        "hmac": "00".repeat(32),
    });
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    for (name, bytes) in files {
        std::fs::write(backup.join(name), bytes).unwrap();
    }
}

type SyncLog = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

fn recording_failure(message: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: message.into(),
        details: Default::default(),
    }
}

/// Forwards everything to the real host adapter while logging every
/// durability call (`sync`, `sync_directory`, `remove`) in order.
struct RecordingPort {
    inner: wefton_host_state::fs_boundary::HostFilesystemAdapter,
    log: SyncLog,
    fail_marker_remove: bool,
}

impl wefton_state_ports::filesystem::FilesystemPort for RecordingPort {
    fn entry_stat(
        &self,
        path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        self.inner.entry_stat(path)
    }
    fn real_path(
        &self,
        path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        self.inner.real_path(path)
    }
    fn readable_dir(
        &self,
        path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.readable_dir(path)
    }
    fn checked_path(
        &self,
        path: &std::path::Path,
        allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.checked_path(path, allow_missing)
    }
    fn acquire(
        &self,
        request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Box::new(RecordingBoundary {
            inner: self.inner.acquire(request)?,
            log: self.log.clone(),
            fail_marker_remove: self.fail_marker_remove,
        }))
    }
    fn allocate_disposable_copy(
        &self,
        source: &wefton_state_ports::filesystem::AcquisitionRequest,
        cwd: &std::path::Path,
        parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.allocate_disposable_copy(source, cwd, parent)
    }
}

struct RecordingBoundary {
    inner: Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    log: SyncLog,
    fail_marker_remove: bool,
}

impl RecordingBoundary {
    fn wrap(
        &self,
        entry: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        relative: &std::path::Path,
    ) -> Box<dyn wefton_state_ports::filesystem::OwnedEntry> {
        let marker = std::path::Path::new(wefton_foundation::RESTORE_INCOMPLETE_FILE);
        Box::new(RecordingOwned {
            inner: entry,
            name: relative.to_string_lossy().into_owned(),
            log: self.log.clone(),
            fail_remove: self.fail_marker_remove && relative == marker,
        })
    }
}

impl wefton_state_ports::filesystem::FilesystemBoundary for RecordingBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.inner.identity()
    }
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.validate_for_launch()
    }
    fn lease(
        &self,
        relative: &std::path::Path,
        options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.lease(relative, options)
    }
    fn stat(
        &self,
        relative: &std::path::Path,
    ) -> Result<
        Option<wefton_state_ports::filesystem::EntryIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.stat(relative)
    }
    fn list(
        &self,
        relative: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        self.inner.list(relative)
    }
    fn read(
        &self,
        relative: &std::path::Path,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        self.inner.read(relative)
    }
    fn digest_file(
        &self,
        relative: &std::path::Path,
        max_bytes: u64,
    ) -> Result<(u64, String), wefton_foundation::core_error::WeftonError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("digest {} {max_bytes}", relative.display()));
        self.inner.digest_file(relative, max_bytes)
    }
    fn create_file(
        &self,
        relative: &std::path::Path,
        bytes: &[u8],
        permissions: u32,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self.wrap(
            self.inner.create_file(relative, bytes, permissions)?,
            relative,
        ))
    }
    fn read_link(
        &self,
        relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        self.inner.read_link(relative)
    }
    fn create_symlink(
        &self,
        relative: &std::path::Path,
        target: &std::path::Path,
        directory: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.create_symlink(relative, target, directory)
    }
    fn remove_link(
        &self,
        relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.remove_link(relative)
    }
    fn remove_tree(
        &self,
        relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.remove_tree(relative)
    }
    fn acquire_owned(
        &self,
        relative: &std::path::Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
        ownership_ref: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self.wrap(
            self.inner
                .acquire_owned(relative, expected, ownership_ref)?,
            relative,
        ))
    }
    fn new_child_destination(
        &self,
        relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.new_child_destination(relative)
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.close()
    }
    fn create_directory(
        &self,
        relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self.wrap(self.inner.create_directory(relative)?, relative))
    }
    fn sync_directory(
        &self,
        relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("sync_dir {}", relative.display()));
        self.inner.sync_directory(relative)
    }
}

struct RecordingOwned {
    inner: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    name: String,
    log: SyncLog,
    fail_remove: bool,
}

impl wefton_state_ports::filesystem::RenameDestination for RecordingOwned {}

impl wefton_state_ports::filesystem::OwnedEntry for RecordingOwned {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.inner.identity()
    }
    fn write(
        &mut self,
        bytes: &[u8],
        permissions: u32,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.write(bytes, permissions)
    }
    fn rename(
        &mut self,
        destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.rename(destination)
    }
    fn sync(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.log.lock().unwrap().push(format!("sync {}", self.name));
        self.inner.sync()
    }
    fn remove(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("remove {}", self.name));
        if self.fail_remove {
            return Err(recording_failure("injected marker removal failure"));
        }
        self.inner.remove()
    }
}

#[test]
fn backup_verify_streams_database_with_a_bound_and_detects_growth() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let backup = root.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&backup).unwrap();
    let inner = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    st_backup::create_backup_with_space_check(
        &inner,
        &Classification,
        &data,
        &backup,
        &key,
        &mut |_, _| Ok(()),
    )
    .unwrap();
    let log: SyncLog = Default::default();
    let recording = RecordingPort {
        inner,
        log: log.clone(),
        fail_marker_remove: false,
    };
    let database = backup.join("state.sqlite");
    let size = database.metadata().unwrap().len();
    let verify =
        || st_backup::verify_backup(&recording, &Classification, &backup, &key, None).unwrap();
    assert!(verify().ok);
    assert!(
        log.lock()
            .unwrap()
            .contains(&format!("digest state.sqlite {}", size + 1))
    );
    std::fs::OpenOptions::new()
        .write(true)
        .open(database)
        .unwrap()
        .set_len(size + 100)
        .unwrap();
    assert_eq!(
        verify().problems,
        [st_backup::BackupProblem::Changed("state.sqlite".to_owned())]
    );
}

#[test]
fn backup_restore_checks_space_for_both_copies_of_promoted_audit() {
    let root = tempfile::tempdir().unwrap();
    let backup = root.path().join("backup");
    let target = root.path().join("target");
    std::fs::create_dir(&backup).unwrap();
    std::fs::create_dir(&target).unwrap();
    let history = vec![b' '; 4096];
    write_legacy_backup(
        &backup,
        &[("state.sqlite", b"root"), ("audit.jsonl", &history)],
    );
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let request = RestoreRequest {
        backup_dir: backup,
        data_dir: target.clone(),
        force: false,
        accept_unverified: true,
        key: st_backup::backup_key(&[5; 32]).unwrap(),
        secret_key: None,
    };
    let refused = st_backup::restore_backup_with_space_check(&fs, &request, &mut |_, needed| {
        if needed > 8192 {
            return Err(recording_failure("would exceed available space"));
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(refused.message, "would exceed available space");
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    st_backup::restore_backup_with_space_check(&fs, &request, &mut |_, _| Ok(())).unwrap();
    for name in ["audit.jsonl", "audit.log"] {
        assert_eq!(std::fs::read(target.join(name)).unwrap(), history);
    }
}

#[test]
fn restore_syncs_marker_files_and_projects_before_clearing_its_mark() {
    let root = tempfile::tempdir().unwrap();
    let backup = root.path().join("backup");
    let target = root.path().join("target");
    std::fs::create_dir(&backup).unwrap();
    std::fs::create_dir(&target).unwrap();
    let project = "proj_0123456789abcdef0123456789abcdef";
    let project_snapshot = format!("project-{project}.sqlite");
    write_legacy_backup(
        &backup,
        &[
            ("state.sqlite", b"root-db".as_slice()),
            (project_snapshot.as_str(), b"project-db".as_slice()),
            ("audit.log", b"active\n".as_slice()),
        ],
    );
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let log: SyncLog = Default::default();
    let recording = RecordingPort {
        inner: fs,
        log: log.clone(),
        fail_marker_remove: false,
    };
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let request = RestoreRequest {
        backup_dir: backup,
        data_dir: target.clone(),
        force: false,
        accept_unverified: true,
        key,
        secret_key: None,
    };
    let result =
        st_backup::restore_backup_with_space_check(&recording, &request, &mut |_, _| Ok(()))
            .unwrap_or_else(|error| {
                panic!(
                    "restore failed: {error:?}\ndurability log: {:#?}",
                    log.lock().unwrap()
                )
            });
    assert!(result.marker_removed);
    assert!(
        target
            .join("projects")
            .join(project)
            .join("wefton.db")
            .is_file(),
        "the project database must be restored"
    );
    let log = log.lock().unwrap();
    let marker = wefton_foundation::RESTORE_INCOMPLETE_FILE;
    let position = |entry: &str| {
        log.iter()
            .position(|line| line == entry)
            .unwrap_or(usize::MAX)
    };
    let removed = position(&format!("remove {marker}"));
    assert!(
        removed < log.len(),
        "the marker removal is missing: {log:?}"
    );
    for synced in [
        format!("sync {marker}"),
        "sync wefton.db".to_string(),
        "sync audit.log".to_string(),
        format!("sync projects/{project}/wefton.db"),
        "sync_dir projects".to_string(),
    ] {
        assert!(
            position(&synced) < removed,
            "{synced} must precede the marker removal: {log:?}"
        );
    }
}

#[test]
fn restore_with_an_unremovable_marker_reports_not_removed() {
    let root = tempfile::tempdir().unwrap();
    let backup = root.path().join("backup");
    let target = root.path().join("target");
    std::fs::create_dir(&backup).unwrap();
    std::fs::create_dir(&target).unwrap();
    write_legacy_backup(
        &backup,
        &[
            ("state.sqlite", b"root-db".as_slice()),
            ("audit.log", b"active\n".as_slice()),
        ],
    );
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let log: SyncLog = Default::default();
    let recording = RecordingPort {
        inner: fs,
        log: log.clone(),
        fail_marker_remove: true,
    };
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let request = RestoreRequest {
        backup_dir: backup,
        data_dir: target.clone(),
        force: false,
        accept_unverified: true,
        key,
        secret_key: None,
    };
    let result =
        st_backup::restore_backup_with_space_check(&recording, &request, &mut |_, _| Ok(()))
            .unwrap();
    assert!(
        !result.marker_removed,
        "a stuck marker must be reported, not fail the restore"
    );
    let marker = wefton_foundation::RESTORE_INCOMPLETE_FILE;
    assert!(target.join(marker).is_file(), "the stuck marker must stay");
    assert!(target.join("wefton.db").is_file());
    let log = log.lock().unwrap();
    assert!(
        log.iter().any(|line| line == &format!("sync {marker}")),
        "the marker must be synced even when its removal fails: {log:?}"
    );
}

/// The backup set from the class table: every State entry is taken, secrets never
/// leave, caches/locks/the person's files/local State stay with a reason each.
#[test]
fn backup_takes_state_and_leaves_secrets_caches_and_locks() {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    let target = root.path().join("restored");
    for dir in [&data, &output, &target] {
        std::fs::create_dir(dir).unwrap();
    }
    let state_files = [
        "optimizer.json",
        "usage.json",
        "local-admissions.json",
        "community-admissions.json",
        "home-openings.json",
        "update-policies.json",
        "index-exclusions.txt",
        "context.json",
        "mcp-audit.jsonl",
        "models-missing.json",
        "home-note.txt",
        "windows-switch-codex.json",
        "community-audit.jsonl",
        "sandbox.json",
        "red-list.txt",
        ".acp-model-agent_1",
        "audit.log",
    ];
    for name in state_files {
        std::fs::write(data.join(name), format!("{name}\n")).unwrap();
    }
    let state_dirs = [
        ("budget/2026.json", "budget\n"),
        ("usage/day.json", "usage\n"),
        ("mods/mod.json", "mod\n"),
        ("libraries/lib.json", "lib\n"),
        ("spaces/s/x", "space\n"),
        ("tls-roots/r.pem", "roots\n"),
    ];
    for (name, body) in state_dirs {
        let path = data.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    // One payload big enough to prove the streaming path end to end.
    let big = vec![0xABu8; 8 * 1024 * 1024];
    std::fs::write(data.join("budget/big.bin"), &big).unwrap();
    std::fs::write(
        data.join(".wefton-made"),
        format!("wefton-data 1\n{}\n", data.display()),
    )
    .unwrap();
    std::fs::create_dir(data.join("runtimes")).unwrap();
    std::fs::write(data.join("runtimes/runtime-list.json"), "{}\n").unwrap();
    std::fs::write(data.join("runtimes/fetched-1G.bin"), b"fetched").unwrap();
    for name in [
        "secret.key",
        "kernel-key-names",
        "credentials/k",
        "login/x",
        "logins/x",
        "login-codex/x",
    ] {
        let path = data.join(name);
        if let Some(parent) = path.parent().filter(|parent| *parent != data) {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"secret").unwrap();
    }
    for name in [
        "cargo-targets/big",
        "index/i",
        "models/m.bin",
        "logs/l.log",
        "launch-times.log",
    ] {
        let path = data.join(name);
        if let Some(parent) = path.parent().filter(|parent| *parent != data) {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"cache").unwrap();
    }
    for name in [
        "usage.lock",
        "locks/a",
        "object-leases/b",
        "restore-incomplete",
        "wefton.db.init.lock",
        "audit.log.lock",
        "wefton.db-wal",
        "usage.json.tmp",
    ] {
        let path = data.join(name);
        if let Some(parent) = path.parent().filter(|parent| *parent != data) {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"transient").unwrap();
    }
    std::fs::write(data.join("mine.txt"), b"mine").unwrap();
    for name in [
        "audit-9-99.log",
        "wefton.db.pre-upgrade-3-to-4-1-1.sqlite",
        "wefton.db.migrating",
    ] {
        std::fs::write(data.join(name), b"local").unwrap();
    }
    // A real store with a project, so project snapshots are covered too.
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "proj_0123456789abcdef0123456789abcdef".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let project =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data
                .join("projects")
                .join("proj_0123456789abcdef0123456789abcdef"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(project);
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let manifest = st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        &data,
        &output,
        &key,
        &mut |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(manifest.format, 1);
    assert_eq!(manifest.wefton_version, env!("CARGO_PKG_VERSION"));
    let schema: i64 = rusqlite::Connection::open_with_flags(
        data.join("wefton.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .pragma_query_value(None, "user_version", |row| row.get(0))
    .unwrap();
    assert_eq!(manifest.store_format, u64::try_from(schema).unwrap());
    // Garbage audit: the cut is present but unproven, and the backup goes on.
    let cut = manifest.audit_cut.as_ref().expect("audit cut filled");
    let (verified, bytes) = match cut {
        wefton_foundation::core_error::JsonValue::Object(cut) => {
            (cut.get("verified").cloned(), cut.get("bytes").cloned())
        }
        _ => (None, None),
    };
    assert_eq!(
        verified,
        Some(wefton_foundation::core_error::JsonValue::Bool(false))
    );
    // The cut names the active file's length at the moment; the whole file went in.
    assert_eq!(
        bytes,
        Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(
                std::fs::metadata(output.join("audit.log")).unwrap().len()
            )
        ))
    );
    let mut names: Vec<&str> = manifest
        .files
        .iter()
        .map(|file| file.name.as_str())
        .collect();
    names.sort();
    let mut expected = vec![
        ".acp-model-agent_1",
        ".wefton-made",
        "audit.log",
        "budget/2026.json",
        "budget/big.bin",
        "community-admissions.json",
        "community-audit.jsonl",
        "context.json",
        "home-note.txt",
        "home-openings.json",
        "index-exclusions.txt",
        "libraries/lib.json",
        "local-admissions.json",
        "mcp-audit.jsonl",
        "models-missing.json",
        "mods/mod.json",
        "optimizer.json",
        "project-proj_0123456789abcdef0123456789abcdef.sqlite",
        "red-list.txt",
        "runtimes/runtime-list.json",
        "sandbox.json",
        "spaces/s/x",
        "state.sqlite",
        "tls-roots/r.pem",
        "update-policies.json",
        "usage.json",
        "usage/day.json",
        "windows-switch-codex.json",
    ];
    expected.sort();
    assert_eq!(names, expected);
    for reason in ["secret", "cache", "yours", "local"] {
        assert!(
            manifest
                .skipped
                .iter()
                .any(|skipped| skipped.reason == reason),
            "no {reason} skip reported: {:?}",
            manifest.skipped
        );
    }
    assert!(
        !manifest
            .skipped
            .iter()
            .any(|skipped| skipped.name == "usage.lock"),
        "locks are silent: {:?}",
        manifest.skipped
    );
    let request = RestoreRequest {
        backup_dir: output.clone(),
        data_dir: target.clone(),
        force: false,
        accept_unverified: false,
        key: key.clone(),
        secret_key: None,
    };
    st_backup::restore_backup_with_space_check(&fs, &request, &mut |_, _| Ok(())).unwrap();
    for name in expected {
        if name == "state.sqlite"
            || name == "project-proj_0123456789abcdef0123456789abcdef.sqlite"
            || name == ".wefton-made"
        {
            continue;
        }
        assert_eq!(
            std::fs::read(target.join(name)).unwrap(),
            std::fs::read(output.join(name)).unwrap(),
            "{name}"
        );
    }
    assert_eq!(std::fs::read(target.join("budget/big.bin")).unwrap(), big);
    assert!(target.join("wefton.db").is_file());
    assert!(
        target
            .join("projects")
            .join("proj_0123456789abcdef0123456789abcdef")
            .join("wefton.db")
            .is_file()
    );
    for missing in [
        "secret.key",
        "credentials",
        "login",
        "cargo-targets",
        "index",
        "mine.txt",
        "audit-9-99.log",
        "wefton.db.pre-upgrade-3-to-4-1-1.sqlite",
        "runtimes/fetched-1G.bin",
    ] {
        assert!(!target.join(missing).exists(), "{missing} restored");
    }
    // The mark travels with the backup but names the new folder.
    let mark = std::fs::read_to_string(target.join(".wefton-made")).unwrap();
    let real = std::fs::canonicalize(&target).unwrap();
    assert_eq!(mark, format!("wefton-data 1\n{}\n", real.display()));
    // And the restored store opens with its records, without stepping.
    let project =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: target
                .join("projects")
                .join("proj_0123456789abcdef0123456789abcdef"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    assert!(project.get("tasks", "t1").unwrap().is_some());
    drop(project);
    assert!(
        std::fs::read_dir(&target)
            .unwrap()
            .flatten()
            .all(|entry| !entry.file_name().to_string_lossy().contains("pre-upgrade")),
        "the restored store stepped on open"
    );
}

/// A manifest from a newer wefton is refused as newer on both paths, before any HMAC
/// work that could misname it as broken.
#[test]
fn newer_manifest_is_refused_as_newer_not_broken() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    let target = root.path().join("restored");
    for dir in [&data, &output, &target] {
        std::fs::create_dir(dir).unwrap();
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        &data,
        &output,
        &key,
        &mut |_, _| Ok(()),
    )
    .unwrap();
    let path = output.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["format"] = serde_json::json!(99);
    std::fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let verdict = st_backup::verify_backup(&fs, &Classification, &output, &key, None).unwrap_err();
    assert_eq!(
        verdict.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "manifest_too_new".to_string()
        ))
    );
    let request = RestoreRequest {
        backup_dir: output.clone(),
        data_dir: target.clone(),
        force: false,
        accept_unverified: false,
        key: key.clone(),
        secret_key: None,
    };
    let restore =
        st_backup::restore_backup_with_space_check(&fs, &request, &mut |_, _| Ok(())).unwrap_err();
    assert_eq!(
        restore.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "manifest_too_new".to_string()
        ))
    );
}

/// A committed row that lives only in the WAL: the database is checkpointed
/// clean, the row is inserted and committed, and the connection stays open so
/// nothing checkpoints it into the main file. Answers the open connection: drop
/// it only after the backup ran.
fn wal_only_row(db_path: &std::path::Path, insert_sql: &str) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .unwrap();
    conn.execute(insert_sql, []).unwrap();
    let wal = format!("{}-wal", db_path.display());
    assert!(
        std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0) > 0,
        "the test setup left no WAL behind at {wal}"
    );
    conn
}

/// The row is truly WAL-only: the main file bytes alone do not hold it.
fn assert_row_only_in_wal(db_path: &std::path::Path, scratch: &std::path::Path, count_sql: &str) {
    let copy = scratch.join("main-file-only.db");
    std::fs::copy(db_path, &copy).unwrap();
    let conn = rusqlite::Connection::open(&copy).unwrap();
    let found: i64 = conn.query_row(count_sql, [], |row| row.get(0)).unwrap();
    assert_eq!(found, 0, "the row reached the main file, not only the WAL");
    drop(conn);
    let _ = std::fs::remove_file(&copy);
    let _ = std::fs::remove_file(scratch.join("main-file-only.db-wal"));
    let _ = std::fs::remove_file(scratch.join("main-file-only.db-shm"));
}

fn backup_and_restore(data: &std::path::Path, output: &std::path::Path, target: &std::path::Path) {
    let root = data.parent().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        data,
        output,
        &key,
        &mut |_, _| Ok(()),
    )
    .unwrap();
    let request = RestoreRequest {
        backup_dir: output.to_path_buf(),
        data_dir: target.to_path_buf(),
        force: false,
        accept_unverified: false,
        key,
        secret_key: None,
    };
    st_backup::restore_backup_with_space_check(&fs, &request, &mut |_, _| Ok(())).unwrap();
}

#[test]
fn wal_only_row_in_root_store_is_in_the_restored_backup() {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    let target = root.path().join("restored");
    for dir in [&data, &output, &target] {
        std::fs::create_dir(dir).unwrap();
    }
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "seed".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let db_path = data.join("wefton.db");
    let held = wal_only_row(
        &db_path,
        "INSERT INTO records (collection, id, version, body) VALUES ('usage-blocked', 'wal-t1', 1, '{}')",
    );
    assert_row_only_in_wal(
        &db_path,
        root.path(),
        "SELECT COUNT(*) FROM records WHERE id = 'wal-t1'",
    );
    backup_and_restore(&data, &output, &target);
    drop(held);
    let restored = rusqlite::Connection::open(target.join("wefton.db")).unwrap();
    let found: i64 = restored
        .query_row(
            "SELECT COUNT(*) FROM records WHERE id = 'wal-t1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(found, 1, "the WAL-only row missed the backup");
}

#[test]
fn wal_only_row_in_project_store_is_in_the_restored_backup() {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    let target = root.path().join("restored");
    for dir in [&data, &output, &target] {
        std::fs::create_dir(dir).unwrap();
    }
    let id = "proj_0123456789abcdef0123456789abcdef";
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: id.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let project_dir = data.join("projects").join(id);
    let project =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: project_dir.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    project
        .insert(
            "tasks",
            &InsertRecord {
                id: "seed".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(project);
    let db_path = project_dir.join("wefton.db");
    let held = wal_only_row(
        &db_path,
        "INSERT INTO records (collection, id, version, body) VALUES ('tasks', 'wal-p1', 1, '{}')",
    );
    assert_row_only_in_wal(
        &db_path,
        root.path(),
        "SELECT COUNT(*) FROM records WHERE id = 'wal-p1'",
    );
    backup_and_restore(&data, &output, &target);
    drop(held);
    let restored =
        rusqlite::Connection::open(target.join("projects").join(id).join("wefton.db")).unwrap();
    let found: i64 = restored
        .query_row(
            "SELECT COUNT(*) FROM records WHERE id = 'wal-p1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(found, 1, "the WAL-only row missed the backup");
}

#[test]
fn wal_only_row_in_library_db_is_in_the_restored_backup() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    let target = root.path().join("restored");
    for dir in [&data, &output, &target] {
        std::fs::create_dir(dir).unwrap();
    }
    // A library database through the writer gate, so it carries its marks.
    let lib_dir = data.join("libraries").join("lib1");
    let db = wefton_storage::st_store::open_library_db_write(
        &lib_dir,
        std::time::Duration::from_secs(10),
        true,
    )
    .unwrap()
    .unwrap();
    db.execute_batch("CREATE TABLE chunks (id INTEGER PRIMARY KEY, text TEXT NOT NULL); INSERT INTO chunks VALUES (1, 'seed');")
        .unwrap();
    drop(db);
    let db_path = lib_dir.join("library.db");
    let held = wal_only_row(&db_path, "INSERT INTO chunks VALUES (2, 'wal-l1')");
    assert_row_only_in_wal(
        &db_path,
        root.path(),
        "SELECT COUNT(*) FROM chunks WHERE id = 2",
    );
    backup_and_restore(&data, &output, &target);
    drop(held);
    let restored =
        rusqlite::Connection::open(target.join("libraries").join("lib1").join("library.db"))
            .unwrap();
    let found: i64 = restored
        .query_row("SELECT COUNT(*) FROM chunks WHERE id = 2", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(found, 1, "the WAL-only row missed the backup");
    // The copy is whole, marks included.
    let marks: i64 = restored
        .query_row("SELECT COUNT(*) FROM store_meta", [], |row| row.get(0))
        .unwrap();
    assert_eq!(marks, 6);
}
