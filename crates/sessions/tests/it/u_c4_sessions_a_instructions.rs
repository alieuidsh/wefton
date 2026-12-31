use std::fs;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_sessions::instructions::{default_instructions_file, load_instructions, priming_prompt};

struct FakeState(Option<&'static [u8]>);
struct FakeBoundary {
    parent: PathBuf,
    data: Option<&'static [u8]>,
}
struct FakePinned;

fn fake_error() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: ErrorCode::IoError,
        message: "fake error".into(),
        details: Default::default(),
    }
}

fn fake_identity() -> wefton_state_ports::filesystem::EntryIdentity {
    wefton_state_ports::filesystem::EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: std::time::UNIX_EPOCH,
        kind: wefton_state_ports::filesystem::EntryKind::Directory,
    }
}

impl wefton_state_ports::store::StatePorts for FakeState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
}

impl wefton_state_ports::store::StorePort for FakeState {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<bool>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<
            wefton_state_ports::store::InsertRecord,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<String>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}

impl wefton_state_ports::audit::AuditPort for FakeState {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditVerification,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditArchiveResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}

impl wefton_state_ports::credentials::CredentialPort for FakeState {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for FakeState {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        Err(fake_error())
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        fs::canonicalize(_path).map_err(|_| fake_error())
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Box::new(FakePinned))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Box::new(FakeBoundary {
            parent: _request.registered_source.clone(),
            data: self.0,
        }))
    }
}

impl wefton_state_ports::filesystem::FilesystemBoundary for FakeBoundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        fake_identity()
    }
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn stat(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Option<wefton_state_ports::filesystem::EntryIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn list(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn read(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        match self.data {
            Some(bytes) => Ok(bytes.to_vec()),
            None => fs::read(self.parent.join(_relative)).map_err(|_| fake_error()),
        }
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
        Err(fake_error())
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn remove_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn remove_tree(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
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
        Err(fake_error())
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}

impl wefton_state_ports::filesystem::PinnedEntry for FakePinned {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        Some(fake_identity())
    }
    fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
}

const EXACT_BYTES_SHA256: &str = "2aab3ce9bcf521b56a5136a7f0da901554affd73edc1019ce6afc81de31779f8";

fn reason_from_error(err: &wefton_foundation::core_error::WeftonError) -> Option<&str> {
    match err.details.get("reason") {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

struct TempDir(PathBuf);

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir_in(base: &Path, prefix: &str) -> TempDir {
    for suffix in 0..1000 {
        let dir = base.join(format!("{prefix}-{}-{suffix}", std::process::id()));
        match fs::create_dir(&dir) {
            Ok(()) => return TempDir(dir),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => panic!("cannot create temp directory: {err}"),
        }
    }
    panic!(
        "1000 test directories already exist for {prefix} in {}",
        base.display()
    )
}

fn temp_dir(prefix: &str) -> TempDir {
    temp_dir_in(&std::env::temp_dir(), prefix)
}

#[test]
fn temp_dir_does_not_delete_preexisting_sentinel() {
    let base = temp_dir("instructions-collision-base");
    let existing = base.join(format!("fixture-{}-0", std::process::id()));
    fs::create_dir(&existing).expect("create pre-existing directory");
    let sentinel = existing.join("sentinel");
    fs::write(&sentinel, b"keep").expect("write sentinel");
    let created = temp_dir_in(&base, "fixture");
    assert_ne!(&*created, existing.as_path());
    assert_eq!(fs::read(&sentinel).expect("read sentinel"), b"keep");
}

fn write_bytes(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write file");
}

#[test]
fn instructions_exact_bytes() {
    let dir = temp_dir("instructions-exact");
    let content = "# 共用規則\r\nRule two.\n";
    let file = dir.join("AGENT.md");
    write_bytes(&file, content.as_bytes());
    let loaded = load_instructions(&FakeState(None), &file).expect("load ok");
    let bytes = content.as_bytes();
    assert_eq!(loaded.sha256, EXACT_BYTES_SHA256);
    assert_eq!(loaded.bytes, bytes.len());
    assert_eq!(loaded.text, content);
    let resolved = fs::canonicalize(&file).expect("canonicalize");
    assert_eq!(loaded.file, resolved);
}

#[test]
fn instructions_load_ascii() {
    let dir = temp_dir("instructions-ascii");
    let content = "Rule two.\n";
    let file = dir.join("AGENT.md");
    write_bytes(&file, content.as_bytes());
    let loaded = load_instructions(&FakeState(None), &file).expect("load ok");
    assert_eq!(loaded.text, content);
    assert_eq!(
        loaded.sha256,
        "f74bd9cae879bac15a2e1e8a0dbdd0454e511499d360868fa4da31d70d7a65d9"
    );
    assert_eq!(loaded.bytes, content.len());
    let resolved = fs::canonicalize(&file).expect("canonicalize");
    assert_eq!(loaded.file, resolved);
}

#[test]
fn instructions_unreadable_directory() {
    let dir = temp_dir("instructions-isdir");
    let err = load_instructions(&FakeState(None), &dir).expect_err("directory path");
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(reason_from_error(&err), Some("instructions_unreadable"));
}

#[test]
fn instructions_empty_path() {
    let err = load_instructions(&FakeState(None), Path::new("")).expect_err("empty path");
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(reason_from_error(&err), Some("instructions_unreadable"));
}

#[test]
fn instructions_missing() {
    let dir = temp_dir("instructions-missing");
    let file = dir.join("missing.md");
    let err = load_instructions(&FakeState(None), &file).expect_err("missing file");
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(reason_from_error(&err), Some("instructions_unreadable"));
}

#[test]
fn instructions_blank() {
    let dir = temp_dir("instructions-blank");
    let file = dir.join("blank.md");
    write_bytes(&file, b" \n\t\n");
    fs::create_dir(dir.join("sub")).expect("create subdirectory");
    let alias = dir.join("sub").join("..").join("blank.md");
    let err = load_instructions(&FakeState(None), &alias).expect_err("blank file");
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(reason_from_error(&err), Some("instructions_empty"));
    let resolved = fs::canonicalize(&file).expect("canonicalize");
    assert_eq!(
        err.details.get("file"),
        Some(&JsonValue::String(resolved.to_string_lossy().into_owned()))
    );
}

#[test]
fn default_instructions_file_name() {
    assert_eq!(default_instructions_file(), PathBuf::from("AGENT.md"));
}

#[test]
fn priming_prompt_empty_text() {
    let got = priming_prompt("");
    assert_eq!(
        got,
        "Below is your identity in this wefton session and any shared instructions (if present). Remember them and follow them in every later turn. You need not do anything this turn; reply OK only.\n\n---\n\n"
    );
}

#[test]
fn priming_prompt_whitespace_body() {
    let got = priming_prompt("   ");
    assert_eq!(
        got,
        "Below is your identity in this wefton session and any shared instructions (if present). Remember them and follow them in every later turn. You need not do anything this turn; reply OK only.\n\n---\n\n   "
    );
}

#[test]
fn instructions_priming_prompt_non_ascii() {
    let body = "# 共用規則";
    let got = priming_prompt(body);
    assert!(got.ends_with(body));
}

#[test]
fn instructions_priming_prompt() {
    let got = priming_prompt("BODY");
    let want = "Below is your identity in this wefton session and any shared instructions (if present). Remember them and follow them in every later turn. You need not do anything this turn; reply OK only.\n\n---\n\nBODY";
    assert_eq!(got, want);
}

#[test]
fn instructions_read_from_injected_filesystem() {
    let loaded = load_instructions(
        &FakeState(Some(b"Rule two.\n")),
        Path::new("virtual/AGENT.md"),
    )
    .expect("injected file");
    assert_eq!(loaded.text, "Rule two.\n");
    assert_eq!(
        loaded.sha256,
        "f74bd9cae879bac15a2e1e8a0dbdd0454e511499d360868fa4da31d70d7a65d9"
    );
    assert_eq!(loaded.file, PathBuf::from("virtual/AGENT.md"));
}

#[test]
fn instructions_bom_only() {
    let err = load_instructions(
        &FakeState(Some(b"\xef\xbb\xbf")),
        Path::new("virtual/AGENT.md"),
    )
    .expect_err("BOM is blank");
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(reason_from_error(&err), Some("instructions_empty"));
}

#[test]
fn instructions_nel_only() {
    let loaded = load_instructions(&FakeState(Some(b"\xc2\x85")), Path::new("virtual/AGENT.md"))
        .expect("NEL is not blank");
    assert_eq!(loaded.text, "\u{85}");
}

#[test]
fn instructions_error_scrubs_url_userinfo() {
    let err = load_instructions(
        &FakeState(None),
        Path::new("https://testuser:testpass@example.invalid/missing"),
    )
    .expect_err("missing file");
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(matches!(
        err.details.get("file"),
        Some(JsonValue::String(path)) if !path.contains("testuser:testpass")
    ));
}
