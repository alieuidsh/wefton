//! ACCEPTANCE:

use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::process::{ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::signin::SigninService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_setup::data_dir_check::{check_data_dir, is_redirected_profile_path};
use wefton_setup::front::n01_front::SetupCommitWriter;
use wefton_setup::front::{
    PackageContext, PackageContextStatus, SetupFronts, route_machine_front, setup_exit_status,
    setup_fronts,
};
use wefton_setup::n01_setup_args::parse_setup_args;
use wefton_setup::operations::setup_operations;
use wefton_setup_rules::engine::{SetupEngineResult, setup_defaults};
use wefton_state_ports::audit::*;
use wefton_state_ports::credentials::*;
use wefton_state_ports::filesystem::*;
use wefton_state_ports::store::*;

fn unused_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused in this test".to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
struct UnusedStore;

#[derive(Default)]
struct UnusedAudit;

#[derive(Default)]
struct UnusedFs;

#[derive(Default)]
struct UnusedCred;

#[derive(Default)]
struct UnusedState {
    store: UnusedStore,
    audit: UnusedAudit,
    fs: UnusedFs,
    cred: UnusedCred,
}

#[derive(Default)]
struct UnusedSignin;

#[derive(Default)]
struct UnusedProcess;

fn unused_fronts() -> SetupFronts {
    let state: Arc<dyn StatePorts> = Arc::new(UnusedState::default());
    let operations = setup_operations(
        state.clone(),
        Arc::new(UnusedSignin),
        Arc::new(UnusedProcess),
    );
    setup_fronts(state, Arc::new(operations), "tester".to_string())
}

impl StorePort for UnusedStore {
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(unused_error())
    }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Err(unused_error())
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(unused_error())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(unused_error())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(unused_error())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unused_error())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(unused_error())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unused_error())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unused_error())
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(unused_error())
    }
}

impl AuditPort for UnusedAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused_error())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Err(unused_error())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(unused_error())
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(unused_error())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(unused_error())
    }
}

impl FilesystemPort for UnusedFs {
    fn credential_file_metadata(&self, _: &Path) -> Result<CredentialFileMetadata, WeftonError> {
        Err(unused_error())
    }
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(unused_error())
    }
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(unused_error())
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(unused_error())
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(unused_error())
    }
    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused_error())
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unused_error())
    }
}

impl CredentialPort for UnusedCred {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unused_error())
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unused_error())
    }
}

impl StatePorts for UnusedState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.cred
    }
}

impl SigninService for UnusedSignin {
    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<wefton_feature_ports::signin::LoginStoreRecord>, WeftonError> {
        Err(unused_error())
    }
    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, WeftonError> {
        Err(unused_error())
    }
    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, WeftonError> {
        Err(unused_error())
    }
    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::CredentialReference, WeftonError> {
        Err(unused_error())
    }
}

impl ProcessPort for UnusedProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unused_error())
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused_error())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Err(unused_error())
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused_error())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused_error())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(unused_error())
    }
}

const PROBE: &str = ".wefton-data-dir-check.tmp";

struct Base(PathBuf);

impl Drop for Base {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Ok(entries) = std::fs::read_dir(&self.0) {
            for entry in entries.flatten() {
                let _ =
                    std::fs::set_permissions(entry.path(), std::fs::Permissions::from_mode(0o755));
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct CountingWriter {
    calls: Mutex<Vec<PathBuf>>,
}

impl SetupCommitWriter for CountingWriter {
    fn commit(
        &self,
        context: &Path,
        _json: &str,
        _sandbox: Option<&Path>,
        _result: &SetupEngineResult,
    ) -> Result<(), WeftonError> {
        self.calls.lock().unwrap().push(context.to_path_buf());
        Ok(())
    }
}

fn snapshot(root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            assert_ne!(path.file_name().unwrap(), PROBE, "probe left at {rel}");
            if kind.is_dir() {
                out.insert(rel, b"<dir>".to_vec());
                stack.push(path);
            } else if kind.is_symlink() {
                out.insert(
                    rel,
                    format!("link:{}", std::fs::read_link(&path).unwrap().display()).into_bytes(),
                );
            } else {
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
}

fn object(fields: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    )
}

#[test]
fn rf_w08_datadir_check_acceptance() {
    let base = Base(tempfile::tempdir().unwrap().keep());
    let real = base.0.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("context.json"), b"keep-me").unwrap();

    // (2) redirected-profile string function, both slashes, case-insensitive.
    for refused in [
        r"C:\Users\a\AppData\Local\Packages\Vendor.App_abc\LocalCache\Local\wefton",
        "C:/Users/a/AppData/Local/Packages/X/LocalState/d",
        r"c:\users\a\appdata\local\packages\x\LOCALCACHE\d",
    ] {
        assert!(
            is_redirected_profile_path(refused),
            "string fn refuses {refused}"
        );
        let err = check_data_dir(Path::new(refused)).unwrap_err();
        assert_eq!(err.reason_code, "data_dir_redirected_profile", "{refused}");
        assert!(err.bilingual_text().contains("data_dir_redirected_profile"));
        assert!(
            err.bilingual_text().contains("Fix:"),
            "{}",
            err.bilingual_text()
        );
        assert!(err.bilingual_text().contains("請選擇"), "zh-TW fix present");
    }
    for accepted in [
        r"C:\Users\a\AppData\Local\wefton",
        r"C:\Users\a\Packages\wefton",
        r"C:\Users\a\AppData\Local\wefton\Packages\foo",
        r"D:\Packages\a\LocalCache\d",
    ] {
        assert!(
            !is_redirected_profile_path(accepted),
            "string fn accepts {accepted}"
        );
    }

    // (3) existing regular file as the data dir.
    let file_path = base.0.join("a-file");
    std::fs::write(&file_path, b"x").unwrap();
    let err = check_data_dir(&file_path).unwrap_err();
    assert_eq!(err.reason_code, "data_dir_not_directory");
    assert!(err.offending_component.contains("a-file"));

    // Nearest existing ancestor is a file.
    let err = check_data_dir(&file_path.join("data")).unwrap_err();
    assert_eq!(err.reason_code, "data_dir_parent_missing");

    // (1) plain nested directory passes; probe file is gone afterwards (6).
    let nested = real.join("nested").join("deep");
    check_data_dir(&nested).unwrap();
    assert!(!real.join(PROBE).exists(), "probe removed after pass");
    assert!(!nested.exists(), "check creates no data directory");

    // (4) unwritable parent.
    #[cfg(unix)]
    {
        let locked = base.0.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        match check_data_dir(&locked.join("data")) {
            Err(err) => {
                assert_eq!(err.reason_code, "data_dir_not_writable", "{err:?}");
                assert!(err.offending_component.contains("locked"));
            }
            Ok(()) => {
                println!(
                    "rf_w08 unwritable-parent subcase SKIPPED: user can still write a 0555 directory"
                );
            }
        }
        assert!(!locked.join(PROBE).exists(), "probe gone after refusal");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // (1)+(5)+(6) through the production setup entry: a data dir under a
    // symlinked directory is refused before any state is written.
    let link = base.0.join("link");
    let linked = make_link(&real, &link);
    if linked {
        let data_dir = link.join("data");
        let err = check_data_dir(&data_dir).unwrap_err();
        assert_eq!(err.reason_code, "data_dir_reparse");
        assert!(
            err.offending_component.contains("link"),
            "names the link: {}",
            err.offending_component
        );

        let mut before = BTreeMap::new();
        snapshot(&base.0, &mut before);
        let writer = Arc::new(CountingWriter::default());
        let fronts = unused_fronts()
            .with_installed_command(base.0.join("wefton-bin"))
            .with_commit_writer(writer.clone());
        let argv: Vec<String> = ["--machine", "--defaults", "--confirm"]
            .iter()
            .map(|word| word.to_string())
            .collect();
        let (args, positionals) = parse_setup_args(&argv).unwrap();
        let answers = object(&[
            ("runtime", JsonValue::String("codex".into())),
            ("environmentReady", JsonValue::Bool(true)),
            ("skillsTarget", JsonValue::String("skip".into())),
            ("loginRuntimes", JsonValue::Array(vec![])),
        ]);
        let input = wefton_setup_rules::engine::SetupEvaluationInput {
            answers,
            defaults: setup_defaults(&data_dir, Some("codex")),
            signed_in_runtimes: vec!["codex".into()],
            offered_runtimes: vec!["codex".into()],
            meaning_machine: None,
        };
        let mut lines = Vec::new();
        let outcome = route_machine_front(
            &fronts,
            &args,
            &positionals,
            &PackageContext {
                status: PackageContextStatus::Unpackaged,
                pid: 0,
            },
            &input,
            &mut |line| lines.push(line.to_string()),
        );
        let all = lines.join("\n");
        let refusal_text = match &outcome {
            Err(error) => error.message.clone(),
            Ok(code) => {
                assert_ne!(
                    setup_exit_status(*code),
                    0,
                    "refused setup entry exits non-zero; lines={all}"
                );
                all.clone()
            }
        };
        assert!(
            outcome.is_err() || setup_exit_status(outcome.unwrap()) != 0,
            "non-zero exit, lines={all}"
        );
        for needle in [
            "data_dir_reparse",
            "Fix:",
            "symlink or junction",
            "請選擇",
            "重新執行設定",
        ] {
            assert!(
                refusal_text.contains(needle) || all.contains(needle),
                "refusal contains {needle:?}: {refusal_text} || {all}"
            );
        }
        assert!(
            writer.calls.lock().unwrap().is_empty(),
            "no setup state written through the production entry"
        );
        let mut after = BTreeMap::new();
        snapshot(&base.0, &mut after);
        assert_eq!(before, after, "store byte-identical after refused setup");
        assert!(!real.join("data").join("context.json").exists());
        assert!(!real.join(PROBE).exists(), "probe gone after refusal");
    } else {
        println!("rf_w08 symlink subcase skipped: cannot create a symlink here");
    }
}

fn make_link(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

/// The admission flags the refusals name must parse on setup.
/// Before the fix this failed with "unknown setup flag".
#[test]
fn setup_accepts_the_admission_flags_its_refusals_name() {
    let argv: Vec<String> = [
        "--confirm-unsigned-runtime",
        "--unverified-updates",
        "auto",
        "--runtime",
        "codex",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    let (args, _) = parse_setup_args(&argv).expect("admission flags parse");
    assert_eq!(args.runtime.as_deref(), Some("codex"));
    let inline: Vec<String> = ["--unverified-updates=ask"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    parse_setup_args(&inline).expect("inline value parses");
    let bad: Vec<String> = ["--confirm-unsigned-runtime=yes"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    assert!(
        parse_setup_args(&bad).is_err(),
        "the confirm switch takes no value"
    );
}
