#[path = "../../../setup/tests/it/n01_r1b/fakes.rs"]
mod fakes;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use fakes::{FakeFs, FakeState, FrozenClock, fronts_over, text};
use wefton_feature_ports::commands::GlobalContext;
use wefton_setup::front::{PackageContext, PackageContextStatus};
use wefton_state_ports::filesystem::CredentialFileMetadata;
use wefton_state_ports::store::StoredRecord;

use super::{
    LoginFlags, SetupHandlerPorts, login_flags_error, offered_runtimes, setup_handler,
    signed_in_runtimes, splice_wsl_leader, split_login_flags,
};

#[cfg(target_os = "linux")]
#[test]
fn updatewalk_runtime_setup_retry_does_not_initialize_twice() {
    use super::{SetupCommitWriter, SetupSandboxOwner};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};

    #[derive(Default)]
    struct Sandbox {
        initialized: AtomicUsize,
        verified: AtomicUsize,
    }
    impl SetupSandboxOwner for Sandbox {
        fn initialize(
            &self,
            path: &Path,
            _: &wefton_setup_rules::engine::SetupEngineResult,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            self.initialized.fetch_add(1, Ordering::SeqCst);
            std::fs::write(path, b"fixture sandbox")
                .map_err(|error| super::invalid(&error.to_string()))
        }
        fn verify_existing(
            &self,
            path: &Path,
            _: &wefton_setup_rules::engine::SetupEngineResult,
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            assert_eq!(std::fs::read(path).unwrap(), b"fixture sandbox");
            self.verified.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let factory = Arc::new(move |path: &Path| {
        let pinned = fs.checked_path(path, false)?;
        let boundary = fs.acquire(&AcquisitionRequest {
            registered_source: path.to_path_buf(),
            authorized_identity: pinned.identity().unwrap(),
        })?;
        Ok(Arc::from(boundary))
    });
    let owner = Arc::new(Sandbox::default());
    let writer = super::LazyWriter {
        root: data.clone(),
        boundary: factory,
        sandbox: Some(owner.clone()),
        codex_sign_in_file: None,
        explicit_review: false,
        explicit_allow_api_key: false,
    };
    let mut answers = wefton_setup_rules::engine::setup_defaults(&data, None);
    answers.runtime = Some("fixture.runtime".into());
    answers.search_by_meaning = Some(wefton_setup_rules::engine::OnOffChoice::On);
    let result = wefton_setup_rules::engine::SetupEngineResult {
        explanation: String::new(),
        install_details: Vec::new(),
        path_notice: None,
        cleanup_notice: None,
        status: wefton_setup_rules::engine::SetupStatus::Ready,
        screen: None,
        questions: Vec::new(),
        field_errors: Vec::new(),
        answers,
        resolved_data_dir: None,
        writes: Vec::new(),
    };
    let context = data.join("context.json");
    let sandbox = data.join("sandbox.json");
    let document = serde_json::json!({"dataDir": data, "setupSandbox": sandbox, "answers": {"runtime": "fixture.runtime", "loginRuntimes": [], "runtimeOptions": {}}}).to_string();
    let settings = data.join("config/embed.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, b"{").unwrap();
    assert!(
        writer
            .commit(&context, &document, Some(&sandbox), &result)
            .is_err()
    );
    assert!(context.exists());
    std::fs::remove_file(&settings).unwrap();
    writer
        .commit(&context, &document, Some(&sandbox), &result)
        .unwrap();
    assert_eq!(owner.initialized.load(Ordering::SeqCst), 1);
    assert_eq!(owner.verified.load(Ordering::SeqCst), 1);
    assert_eq!(wefton_library::parts::meaning(&data), Some(true));
}

#[cfg(target_os = "linux")]
#[test]
fn updatewalk_setup_retries_after_settings_write_fails() {
    use super::SetupCommitWriter;
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};

    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let factory = Arc::new(move |path: &Path| {
        let pinned = fs.checked_path(path, false)?;
        let boundary = fs.acquire(&AcquisitionRequest {
            registered_source: path.to_path_buf(),
            authorized_identity: pinned.identity().unwrap(),
        })?;
        Ok(Arc::from(boundary))
    });
    let writer = super::LazyWriter {
        root: data.clone(),
        boundary: factory,
        sandbox: None,
        codex_sign_in_file: None,
        explicit_review: false,
        explicit_allow_api_key: false,
    };
    let mut answers = wefton_setup_rules::engine::setup_defaults(&data, None);
    answers.runtime = None;
    answers.search_by_meaning = Some(wefton_setup_rules::engine::OnOffChoice::On);
    let result = wefton_setup_rules::engine::SetupEngineResult {
        explanation: String::new(),
        install_details: Vec::new(),
        path_notice: None,
        cleanup_notice: None,
        status: wefton_setup_rules::engine::SetupStatus::Ready,
        screen: None,
        questions: Vec::new(),
        field_errors: Vec::new(),
        answers,
        resolved_data_dir: None,
        writes: Vec::new(),
    };
    let context = data.join("context.json");
    let document = serde_json::json!({"dataDir": data, "answers": {"runtime": null, "loginRuntimes": [], "runtimeOptions": {}}}).to_string();
    let settings = data.join("config/embed.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, b"{").unwrap();
    assert!(writer.commit(&context, &document, None, &result).is_err());
    let first_context = std::fs::read(&context).unwrap();
    assert_eq!(std::fs::read(&settings).unwrap(), b"{");
    std::fs::remove_file(&settings).unwrap();
    writer.commit(&context, &document, None, &result).unwrap();
    assert_eq!(std::fs::read(&context).unwrap(), first_context);
    assert_eq!(wefton_library::parts::meaning(&data), Some(true));
    let mut different: serde_json::Value = serde_json::from_str(&document).unwrap();
    different["answers"]["runtime"] = "different".into();
    assert!(
        writer
            .commit(&context, &different.to_string(), None, &result)
            .is_err()
    );
    assert_eq!(std::fs::read(&context).unwrap(), first_context);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn updatewalk_setup_does_not_publish_context_after_newer_format() {
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "usage-blocked",
            &InsertRecord {
                id: "keep".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute(
        "UPDATE store_meta SET value='2' WHERE key='format_write_min'",
        [],
    )
    .unwrap();
    drop(db);
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
    let pinned = fs.checked_path(&data, false).unwrap();
    let boundary: Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary> = fs
        .acquire(&AcquisitionRequest {
            registered_source: data.clone(),
            authorized_identity: pinned.identity().unwrap(),
        })
        .unwrap()
        .into();
    let writer = super::LazyWriter {
        root: data.clone(),
        boundary: Arc::new(|_| Err(fakes::fake_error())),
        sandbox: None,
        codex_sign_in_file: None,
        explicit_review: false,
        explicit_allow_api_key: false,
    };
    let mut answers = wefton_setup_rules::engine::setup_defaults(&data, None);
    answers.search_by_meaning = None;
    let result = wefton_setup_rules::engine::SetupEngineResult {
        explanation: String::new(),
        install_details: Vec::new(),
        path_notice: None,
        cleanup_notice: None,
        status: wefton_setup_rules::engine::SetupStatus::Ready,
        screen: None,
        questions: Vec::new(),
        field_errors: Vec::new(),
        answers,
        resolved_data_dir: None,
        writes: Vec::new(),
    };
    let context = data.join("context.json");
    let error = writer
        .publish(
            boundary,
            &context,
            &serde_json::json!({}),
            None,
            &result,
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("update wefton"), "{error:?}");
    assert!(
        !context.exists(),
        "an old setup must not publish context after an upgrade"
    );
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute(
        "UPDATE store_meta SET value='1' WHERE key='format_write_min'",
        [],
    )
    .unwrap();
    drop(db);
    let other = tempfile::tempdir().unwrap();
    let other_dir = other.path().canonicalize().unwrap();
    let other_fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&other_dir).unwrap();
    let other_pin = other_fs.checked_path(&other_dir, false).unwrap();
    let other_boundary: Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary> = other_fs
        .acquire(&AcquisitionRequest {
            registered_source: other_dir.clone(),
            authorized_identity: other_pin.identity().unwrap(),
        })
        .unwrap()
        .into();
    let mismatch = writer
        .publish(
            other_boundary,
            &context,
            &serde_json::json!({}),
            None,
            &result,
            None,
        )
        .unwrap_err();
    assert!(
        mismatch.message.contains("data folder changed"),
        "{mismatch:?}"
    );
    assert!(!other_dir.join("context.json").exists());
    let boundary: Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary> = fs
        .acquire(&AcquisitionRequest {
            registered_source: data.clone(),
            authorized_identity: pinned.identity().unwrap(),
        })
        .unwrap()
        .into();
    writer
        .publish(
            boundary,
            &context,
            &serde_json::json!({}),
            None,
            &result,
            None,
        )
        .unwrap();
    assert_eq!(std::fs::read(&context).unwrap(), b"{}\n");
}

#[test]
fn first_use_fetch_skips_unreadable_binaries() {
    // A supplied binary whose version is unreadable is reported, not
    // fetched around (d20 hung fetching codex for a fake binary).
    use super::super::host_probe::{HostProbeResult, NOT_SUPPLIED};
    use super::first_use_fetch_wanted;
    let row = |version: Option<&str>, reason: Option<&str>| HostProbeResult {
        runtime: "openai.codex".to_string(),
        version: version.map(str::to_owned),
        reason: reason.map(str::to_owned),
        ..Default::default()
    };
    let rows = |rows: Vec<HostProbeResult>| first_use_fetch_wanted(&rows, "openai.codex");
    assert!(!rows(vec![row(
        Some("9.9.9"),
        Some("runtime_signed_entry_missing")
    )]));
    assert!(rows(vec![row(None, Some(NOT_SUPPLIED))]));
    assert!(!rows(vec![row(
        None,
        Some("runtime_version_file_unreadable")
    )]));
    assert!(!rows(vec![row(None, Some("runtime_binary_unreadable"))]));
    assert!(!rows(vec![HostProbeResult {
        runtime: "openai.codex".to_string(),
        probed: true,
        ..Default::default()
    }]));
    assert!(!rows(vec![HostProbeResult {
        runtime: "meta.muse".to_string(),
        ..Default::default()
    }]));
}

#[test]
fn first_use_only_fetches_the_selected_runtime() {
    use super::super::host_probe::{HostProbeResult, NOT_SUPPLIED};
    use super::super::runtime_install::FIRST_RELEASE;
    let rows: Vec<_> = FIRST_RELEASE
        .iter()
        .map(|id| HostProbeResult {
            runtime: (*id).into(),
            reason: Some(NOT_SUPPLIED.into()),
            ..Default::default()
        })
        .collect();
    for selected in FIRST_RELEASE {
        assert!(super::first_use_fetch_wanted(&rows, selected));
        let others: Vec<_> = rows
            .iter()
            .filter(|row| row.runtime != *selected)
            .cloned()
            .collect();
        assert!(!super::first_use_fetch_wanted(&others, selected));
    }
}

#[test]
fn operation_front_accepts_confirm_spelling() {
    // T10: the text front's `--confirm` spelling commits operations too.
    let argv = ["--operation", "skills-copy", "--target", "t", "--confirm"]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
    let (args, _) = super::parse_operation_args(&argv).expect("confirm alias parses");
    assert!(args.confirmed);
    assert!(!args.confirm);
}

#[test]
fn leader_splice_touches_only_machine_lines() {
    let leader = Some("{\"distro\":\"d\"}".to_owned());
    let machine = "{\"front\":\"machine\",\"exit\":3}";
    let spliced = splice_wsl_leader(machine, &leader);
    let value: serde_json::Value = serde_json::from_str(&spliced).unwrap();
    assert_eq!(value["exit"], 3);
    assert_eq!(value["wslLeader"]["distro"], "d");
    // Anything else passes through byte-identical.
    let other = "{\"ok\":true}";
    assert_eq!(splice_wsl_leader(other, &leader), other);
    assert_eq!(splice_wsl_leader(machine, &None), machine);
}

#[cfg(target_os = "linux")]
#[test]
fn leader_block_is_paste_ready_and_data_dir_free() {
    let program = "/home/example user/.local/bin/wefton";
    let block: serde_json::Value =
        serde_json::from_str(&super::leader_json_for("example-linux", program)).unwrap();
    assert!(std::path::Path::new(program).is_absolute());
    assert_eq!(block["distro"], "example-linux");
    // The whole command is fixed: identical setups print identical bytes.
    assert_eq!(
        block["command"],
        serde_json::json!(["wsl.exe", "-d", "example-linux", "--", program, "mcp"])
    );
    assert_eq!(
        block["config"]["mcpServers"]["wefton"]["command"],
        "wsl.exe"
    );
    assert_eq!(
        block["config"]["mcpServers"]["wefton"]["args"],
        serde_json::json!(["-d", "example-linux", "--", program, "mcp"])
    );
    let hint = block["hintEn"].as_str().unwrap();
    assert!(hint.contains("/mnt/c/"), "{hint}");
    assert!(hint.contains("--data-dir"), "{hint}");
    let hint = block["hintZh"].as_str().unwrap();
    assert!(!hint.is_ascii(), "{hint}");
    assert!(hint.contains("--data-dir"), "{hint}");
}

const NOW_SECS: u64 = 1_000_000;

fn at(secs: u64) -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn nanos_text(secs: u64) -> String {
    (u128::from(secs) * 1_000_000_000).to_string()
}

fn probe(id: &str, runtime: &str, observed: u64, expires: u64) -> StoredRecord {
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields: [
            ("runtime".to_string(), text(runtime)),
            ("observedAtNanos".to_string(), text(&nanos_text(observed))),
            ("expiresAtNanos".to_string(), text(&nanos_text(expires))),
        ]
        .into_iter()
        .collect(),
    }
}

fn metadata(size: u64, owner: u32, modified: u64) -> CredentialFileMetadata {
    CredentialFileMetadata {
        size,
        mode: 0o100600,
        owner_uid: owner,
        effective_uid: 1000,
        modified: at(modified),
    }
}

fn fixture_volume() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        "C:\\volume".into()
    }
    #[cfg(not(windows))]
    {
        "/volume".into()
    }
}

fn flags(not_before: u64) -> LoginFlags {
    LoginFlags {
        volume: Some(fixture_volume()),
        file: Some("auth.json".to_string()),
        not_before: Some(not_before),
        ..Default::default()
    }
}

fn signed_in(fs: &FakeFs, flags: &LoginFlags) -> Vec<String> {
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime|
     -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        wefton_sign_in::signin_login::verify_login_file(fs, runtime, volume, name, not_before, now)
    };
    // A runtime id with no login files: auto-discovery must find nothing
    // to verify against the fake filesystem; only the explicit flags count.
    signed_in_runtimes(
        Some("test.nologin"),
        &["test.nologin".to_string()],
        flags,
        &verify,
        at(NOW_SECS),
        None,
    )
    .0
}

#[test]
fn r1b_signed_in_only_when_login_file_verifies() {
    let fresh = FakeFs {
        metadata: Some(metadata(10, 1000, NOW_SECS - 5)),
        ..Default::default()
    };
    assert_eq!(signed_in(&fresh, &flags(NOW_SECS - 100)), ["test.nologin"]);
    assert_eq!(
        fresh.queries.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the metadata query was made"
    );

    let stale = FakeFs {
        metadata: Some(metadata(10, 1000, NOW_SECS - 500)),
        ..Default::default()
    };
    assert!(signed_in(&stale, &flags(NOW_SECS - 100)).is_empty());
    let empty = FakeFs {
        metadata: Some(metadata(0, 1000, NOW_SECS - 5)),
        ..Default::default()
    };
    assert!(signed_in(&empty, &flags(NOW_SECS - 100)).is_empty());
    let other_owner = FakeFs {
        metadata: Some(metadata(10, 0, NOW_SECS - 5)),
        ..Default::default()
    };
    assert!(signed_in(&other_owner, &flags(NOW_SECS - 100)).is_empty());
    let missing = FakeFs::default();
    assert!(signed_in(&missing, &flags(NOW_SECS - 100)).is_empty());

    let untouched = FakeFs {
        metadata: Some(metadata(10, 1000, NOW_SECS - 5)),
        ..Default::default()
    };
    assert!(signed_in(&untouched, &LoginFlags::default()).is_empty());
    assert_eq!(
        untouched.queries.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r1b_signed_in_counts_every_offered_vendor_not_only_the_selected() {
    // Two stand-in sign-ins on this machine: the chosen runtime and one
    // more. Both verify through the real login-file check.
    let fs = FakeFs {
        metadata: Some(metadata(10, 1000, NOW_SECS - 5)),
        ..Default::default()
    };
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime|
     -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        wefton_sign_in::signin_login::verify_login_file(&fs, runtime, volume, name, not_before, now)
    };
    let data = tempfile::tempdir().unwrap();
    let offered = vec!["meta.muse".to_string(), "openai.codex".to_string()];
    let (signed_in, refusal, _) = signed_in_runtimes(
        Some("meta.muse"),
        &offered,
        &LoginFlags::default(),
        &verify,
        at(NOW_SECS),
        Some(data.path()),
    );
    assert!(refusal.is_none());
    assert_eq!(signed_in, vec!["meta.muse", "openai.codex"]);
    assert!(
        fs.queries.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "both sign-in files are read"
    );
    // Selecting agy must not stop the scan of other offered vendors.
    let offered_with_agy = vec!["google.agy".to_string(), "openai.codex".to_string()];
    let (signed_in, refusal, _) = signed_in_runtimes(
        Some("google.agy"),
        &offered_with_agy,
        &LoginFlags::default(),
        &verify,
        at(NOW_SECS),
        Some(data.path()),
    );
    assert!(refusal.is_none());
    assert!(signed_in.iter().any(|id| id == "openai.codex"));
    // Control: with no verifying login file, nothing counts.
    let bare = FakeFs::default();
    let verify_bare =
        |runtime: &str,
         volume: &Path,
         name: &str,
         not_before: std::time::SystemTime,
         now: std::time::SystemTime|
         -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
            wefton_sign_in::signin_login::verify_login_file(
                &bare, runtime, volume, name, not_before, now,
            )
        };
    let (signed_in, _, _) = signed_in_runtimes(
        Some("meta.muse"),
        &offered,
        &LoginFlags::default(),
        &verify_bare,
        at(NOW_SECS),
        Some(data.path()),
    );
    assert!(signed_in.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn r1b_handler_counts_both_sign_ins_for_the_guided_setup() {
    // The setup command with two stand-in sign-ins: both runtimes are
    // offered, one is chosen, and both logins verify. The guided setup
    // must accept the other vendor's loginRuntimes entry because it counts
    // it, not only the chosen runtime.
    let mut state = FakeState::default();
    state.store.rows = vec![
        probe("fresh-muse", "meta.muse", NOW_SECS - 100, NOW_SECS + 100),
        probe(
            "fresh-codex",
            "openai.codex",
            NOW_SECS - 100,
            NOW_SECS + 100,
        ),
    ];
    let fs = FakeFs {
        metadata: Some(metadata(10, 1000, NOW_SECS - 5)),
        ..Default::default()
    };
    let verify = |runtime: &str,
                  volume: &Path,
                  name: &str,
                  not_before: std::time::SystemTime,
                  now: std::time::SystemTime|
     -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        wefton_sign_in::signin_login::verify_login_file(&fs, runtime, volume, name, not_before, now)
    };
    let dir = std::env::temp_dir().join("wefton-n01-r1b-both-signed");
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let answers = dir.join("answers.json");
    std::fs::write(
        &answers,
        br#"{"runtime":"meta.muse","useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":["meta.muse","openai.codex"]}"#,
    )
    .unwrap();
    let context = GlobalContext {
        data_dir: dir.clone(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let state = Arc::new(state);
    let clock = FrozenClock(at(NOW_SECS));
    let ports = SetupHandlerPorts {
        state: &*state,
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(state.clone()),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(
            |_: &Path| -> Result<
                Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
                wefton_foundation::core_error::WeftonError,
            > { Err(fakes::fake_error()) },
        ),
        sandbox: None,
        host_probe: None,
        home_dir: Some(&home),
        fetch: None,
    };
    let argv: Vec<String> = ["--machine", "--answers-file", answers.to_str().unwrap()]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut out = Vec::new();
    let status = setup_handler(&argv, &context, ports, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let line = out
        .lines()
        .find(|line| line.contains("\"front\":\"machine\""))
        .unwrap_or_else(|| panic!("no machine line: {out}"));
    let report: serde_json::Value = serde_json::from_str(line).expect("machine JSON");
    let errors = report["fieldErrors"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !errors.iter().any(|error| error["field"] == "loginRuntimes"),
        "both sign-ins count: {out}"
    );
    assert!(
        fs.queries.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "both sign-in files are read through the command: {out}"
    );
    assert_eq!(report["outcome"], "missing", "{out}");
    assert_eq!(report["missing"], serde_json::json!(["confirm"]), "{out}");
    assert_eq!(status, 3, "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn r1b_handler_offered_from_probe_rows() {
    let mut state = FakeState::default();
    state.store.rows = vec![
        probe("fresh", "codex", NOW_SECS - 100, NOW_SECS + 100),
        probe("expired", "muse", NOW_SECS - 200, NOW_SECS - 1),
    ];
    state.project.rows = vec![probe("project", "go", NOW_SECS - 10, NOW_SECS + 50)];
    assert_eq!(
        offered_runtimes(&state, None, at(NOW_SECS)).unwrap(),
        ["codex"]
    );
    assert_eq!(
        offered_runtimes(&state, Some("p1"), at(NOW_SECS)).unwrap(),
        ["go"]
    );

    let dir = std::env::temp_dir().join("wefton-n01-r1b-handler");
    std::fs::create_dir_all(&dir).unwrap();
    let answers = dir.join("answers.json");
    std::fs::write(
        &answers,
        br#"{"runtime":"codex","useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[]}"#,
    )
    .unwrap();
    let context = GlobalContext {
        data_dir: dir.clone(),
        data_source: "test".to_string(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".to_string(),
    };
    let state = Arc::new(state);
    let clock = FrozenClock(at(NOW_SECS));
    let verify = |_: &str,
                  _: &Path,
                  _: &str,
                  _: std::time::SystemTime,
                  _: std::time::SystemTime|
     -> Result<std::time::SystemTime, wefton_foundation::core_error::WeftonError> {
        Err(fakes::fake_error())
    };
    let boundary_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = boundary_calls.clone();
    let ports = SetupHandlerPorts {
        state: &*state,
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(state.clone()),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(
            move |_: &Path| -> Result<
                Arc<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
                wefton_foundation::core_error::WeftonError,
            > {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(fakes::fake_error())
            },
        ),
        sandbox: None,
        host_probe: None,
        home_dir: None,
        fetch: None,
    };
    let argv: Vec<String> = [
        "--machine",
        "--confirm",
        "--answers-file",
        answers.to_str().unwrap(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut out = Vec::new();
    let status = setup_handler(&argv, &context, ports, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(status, 3, "{out}");
    assert!(out.contains("signin:openai.codex"), "{out}");
    assert_eq!(
        boundary_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no boundary is opened for a plan that cannot commit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn r1b_probe_store_error_is_not_an_empty_registry() {
    let mut state = FakeState::default();
    state.project.fail_list = true;

    let error = offered_runtimes(&state, Some("p1"), at(NOW_SECS)).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert_eq!(error.message, "fake port: not reached by this test");

    state.project.fail_list = false;
    let error = offered_runtimes(&state, Some("p1"), at(NOW_SECS)).unwrap_err();
    assert_eq!(error.message, "setup_runtime_probes_unavailable");
}

#[test]
fn gprobe_global_store_error_propagates_and_empty_is_nothing_probed() {
    let mut state = FakeState::default();
    state.store.fail_list = true;
    let error = offered_runtimes(&state, None, at(NOW_SECS)).unwrap_err();
    assert_eq!(error.message, "fake port: not reached by this test");

    state.store.fail_list = false;
    state.store.rows = vec![probe("expired", "muse", NOW_SECS - 200, NOW_SECS - 1)];
    assert!(
        offered_runtimes(&state, None, at(NOW_SECS))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn login_flags_are_split_from_setup_flags() {
    let argv: Vec<String> = [
        "--machine",
        "--login-volume=/v",
        "--login-file",
        "auth.json",
        "--login-not-before",
        "42",
        "--confirm",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (login, rest) = split_login_flags(&argv).unwrap();
    assert_eq!(login.volume.as_deref(), Some(Path::new("/v")));
    assert_eq!(login.file.as_deref(), Some("auth.json"));
    assert_eq!(login.not_before, Some(42));
    assert_eq!(rest, ["--machine", "--confirm"]);
    assert!(split_login_flags(&["--login-not-before".to_string(), "soon".to_string()]).is_err());
}

#[test]
fn signin_check_named_for_each_branch() {
    let cases = [
        (
            "relative",
            "auth",
            at(900),
            Some(metadata(10, 1000, 950)),
            "volume_not_absolute",
        ),
        (
            "/volume",
            "../auth",
            at(900),
            Some(metadata(10, 1000, 950)),
            "name_invalid",
        ),
        (
            "/volume",
            "auth",
            at(1001),
            Some(metadata(10, 1000, 950)),
            "not_before_in_future",
        ),
        ("/volume", "auth", at(900), None, "metadata_unreadable"),
        (
            "/volume",
            "auth",
            at(900),
            Some(metadata(0, 1000, 950)),
            "empty",
        ),
        (
            "/volume",
            "auth",
            at(900),
            Some(CredentialFileMetadata {
                mode: 0o040700,
                ..metadata(10, 1000, 950)
            }),
            "not_regular_file",
        ),
        (
            "/volume",
            "auth",
            at(900),
            Some(metadata(10, 0, 950)),
            "owner_mismatch",
        ),
        (
            "/volume",
            "auth",
            at(900),
            Some(metadata(10, 1000, 899)),
            "modified_before_not_before",
        ),
        (
            "/volume",
            "auth",
            at(900),
            Some(metadata(10, 1000, 1001)),
            "modified_after_now",
        ),
    ];
    let abs_volume = std::env::temp_dir()
        .join("wefton-fixture-volume")
        .to_string_lossy()
        .into_owned();
    for (volume, name, not_before, metadata, check) in cases {
        let volume = if volume == "/volume" {
            abs_volume.as_str()
        } else {
            volume
        };
        let fs = FakeFs {
            metadata,
            ..Default::default()
        };
        let error = wefton_sign_in::signin_login::verify_login_file(
            &fs,
            "codex",
            Path::new(volume),
            name,
            not_before,
            at(1000),
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("check"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                check.to_string()
            ))
        );
        assert_eq!(error.details.len(), 2);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn setup_prints_stale_not_before_reason() {
    wefton_testkit::test_lang::pin_process_lang();
    let dir = tempfile::tempdir().unwrap();
    let login = dir.path().join("auth.json");
    let file = std::fs::File::create(&login).unwrap();
    std::fs::write(&login, b"secret").unwrap();
    file.set_modified(at(NOW_SECS - 500)).unwrap();
    let answers = dir.path().join("answers.json");
    std::fs::write(&answers, br#"{"runtime":"codex","useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[]}"#).unwrap();
    let mut state = FakeState::default();
    state.store.rows = vec![probe("fresh", "codex", NOW_SECS - 100, NOW_SECS + 100)];
    let state = Arc::new(state);
    let clock = FrozenClock(at(NOW_SECS));
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).unwrap();
    let verify = |runtime: &str, volume: &Path, name: &str, not_before, now| {
        wefton_sign_in::signin_login::verify_login_file(&fs, runtime, volume, name, not_before, now)
    };
    let context = GlobalContext {
        data_dir: dir.path().to_owned(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    let ports = SetupHandlerPorts {
        state: &*state,
        clock: &clock,
        verify_login: &verify,
        fronts: fronts_over(state.clone()),
        package: PackageContext {
            status: PackageContextStatus::Unpackaged,
            pid: 0,
        },
        boundary: Arc::new(|_| Err(fakes::fake_error())),
        sandbox: None,
        host_probe: None,
        home_dir: None,
        fetch: None,
    };
    let argv: Vec<String> = [
        "--machine",
        "--confirm",
        "--answers-file",
        answers.to_str().unwrap(),
        "--login-volume",
        dir.path().to_str().unwrap(),
        "--login-file",
        "auth.json",
        "--login-not-before",
        "999900",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status =
        super::setup_handler_with_stderr(&argv, &context, ports, &mut out, &mut err).unwrap();
    let out = String::from_utf8(out).unwrap();
    let err = String::from_utf8(err).unwrap();
    assert_eq!(status, 3, "{out}");
    assert_eq!(out.lines().count(), 1);
    assert!(out.contains("signin:openai.codex"), "{out}");
    assert_eq!(
        err,
        "setup: sign-in for openai.codex refused: human_login_required (check=modified_before_not_before)\n"
    );
}

#[test]
fn signin_no_path_in_details() {
    let fs = FakeFs::default();
    let error = wefton_sign_in::signin_login::verify_login_file(
        &fs,
        "codex",
        Path::new("/secret-volume"),
        "secret-file",
        at(1),
        at(2),
    )
    .unwrap_err();
    let details = format!("{:?}", error.details);
    assert!(!details.contains("secret"));
    assert_eq!(error.details.len(), 2);
}

#[test]
fn login_flags_error_only_for_partial_flags() {
    assert!(login_flags_error(&LoginFlags::default()).is_none());
    assert!(login_flags_error(&flags(NOW_SECS - 100)).is_none());
    let partial = LoginFlags {
        volume: Some(fixture_volume()),
        ..Default::default()
    };
    let error = login_flags_error(&partial).unwrap();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "login_flags_incomplete".to_string()
        ))
    );
    assert!(error.message.contains("--login-file"));
    assert!(error.message.contains("--login-not-before"));
}

#[test]
fn partial_login_flags_name_the_missing_flags() {
    let dir = std::env::temp_dir().join("wefton-n01-partial-flags");
    std::fs::create_dir_all(&dir).unwrap();
    let answers = dir.join("answers.json");
    std::fs::write(
        &answers,
        br#"{"runtime":"openai.codex","useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[]}"#,
    )
    .unwrap();
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["--login-volume", "/v"],
            &["--login-file", "--login-not-before"],
        ),
        (
            &["--login-volume", "/v", "--login-file", "auth.json"],
            &["--login-not-before"],
        ),
        (
            &["--login-not-before", "42"],
            &["--login-volume", "--login-file"],
        ),
        (
            &["--login-file", "auth.json", "--login-not-before", "42"],
            &["--login-volume"],
        ),
    ];
    for (given, missing) in cases {
        let mut state = FakeState::default();
        state.store.rows = vec![probe(
            "fresh",
            "openai.codex",
            NOW_SECS - 100,
            NOW_SECS + 100,
        )];
        let state = Arc::new(state);
        let clock = FrozenClock(at(NOW_SECS));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let verify = move |_: &str,
                           _: &Path,
                           _: &str,
                           _: std::time::SystemTime,
                           now: std::time::SystemTime|
              -> Result<
            std::time::SystemTime,
            wefton_foundation::core_error::WeftonError,
        > {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(now)
        };
        let context = GlobalContext {
            data_dir: dir.clone(),
            data_source: "test".to_string(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".to_string(),
        };
        let ports = SetupHandlerPorts {
            state: &*state,
            clock: &clock,
            verify_login: &verify,
            fronts: fronts_over(state.clone()),
            package: PackageContext {
                status: PackageContextStatus::Unpackaged,
                pid: 0,
            },
            boundary: Arc::new(|_: &Path| Err(fakes::fake_error())),
            sandbox: None,
            host_probe: None,
            home_dir: None,
            fetch: None,
        };
        let mut argv: Vec<String> = [
            "--machine",
            "--confirm",
            "--answers-file",
            answers.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        argv.extend(given.iter().map(|s| s.to_string()));
        let mut out = Vec::new();
        let status = setup_handler(&argv, &context, ports, &mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert_eq!(status, 2, "{given:?}: {out}");
        for flag in *missing {
            assert!(out.contains(flag), "{given:?}: {out}");
        }
        assert!(out.contains("login_flags_incomplete"), "{out}");
        assert!(out.contains("登入旗標不完整"), "{out}");
        assert!(!out.contains("signin:"), "{given:?}: {out}");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no login verification runs for partial flags"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn missing_or_stale_fixture_login_is_still_unsigned_in() {
    let dir = tempfile::tempdir().unwrap();
    let answers = dir.path().join("answers.json");
    std::fs::write(&answers, br#"{"runtime":"openai.codex","useDefaults":true,"environmentReady":true,"skillsTarget":"skip","loginRuntimes":[]}"#).unwrap();
    let stale = dir.path().join("auth.json");
    std::fs::write(&stale, b"secret").unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(at(NOW_SECS - 500))
        .unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    for (file, not_before) in [("absent.json", "0"), ("auth.json", "999900"), ("", "")] {
        let mut state = FakeState::default();
        state.store.rows = vec![probe(
            "fresh",
            "openai.codex",
            NOW_SECS - 100,
            NOW_SECS + 100,
        )];
        let state = Arc::new(state);
        let clock = FrozenClock(at(NOW_SECS));
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).unwrap();
        let verify = |runtime: &str, volume: &Path, name: &str, not_before, now| {
            wefton_sign_in::signin_login::verify_login_file(
                &fs, runtime, volume, name, not_before, now,
            )
        };
        let context = GlobalContext {
            data_dir: dir.path().to_owned(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let ports = SetupHandlerPorts {
            state: &*state,
            clock: &clock,
            verify_login: &verify,
            fronts: fronts_over(state.clone()),
            package: PackageContext {
                status: PackageContextStatus::Unpackaged,
                pid: 0,
            },
            boundary: Arc::new(|_| Err(fakes::fake_error())),
            sandbox: None,
            host_probe: None,
            home_dir: Some(&home),
            fetch: None,
        };
        let volume = dir.path().to_str().unwrap();
        let mut argv: Vec<String> = [
            "--machine",
            "--confirm",
            "--answers-file",
            answers.to_str().unwrap(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if !file.is_empty() {
            argv.extend(
                [
                    "--login-volume",
                    volume,
                    "--login-file",
                    file,
                    "--login-not-before",
                    not_before,
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status =
            super::setup_handler_with_stderr(&argv, &context, ports, &mut out, &mut err).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert_eq!(status, 3, "{file}: {out}");
        assert!(out.contains("signin:openai.codex"), "{file}: {out}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn signin_real_files_report_metadata_checks() {
    let dir = tempfile::tempdir().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).unwrap();
    let path = dir.path().join("credential");
    let file = std::fs::File::create(&path).unwrap();
    std::fs::write(&path, b"data").unwrap();
    let check = |name: &str, not_before, now| {
        let error = wefton_sign_in::signin_login::verify_login_file(
            &fs,
            "codex",
            dir.path(),
            name,
            not_before,
            now,
        )
        .unwrap_err();
        error.details.get("check").cloned().unwrap()
    };
    let value = |s: &str| wefton_foundation::core_error::JsonValue::String(s.to_string());
    file.set_modified(at(899)).unwrap();
    assert_eq!(
        check("credential", at(900), at(1000)),
        value("modified_before_not_before")
    );
    file.set_modified(at(1001)).unwrap();
    assert_eq!(
        check("credential", at(900), at(1000)),
        value("modified_after_now")
    );
    file.set_len(0).unwrap();
    assert_eq!(check("credential", at(900), at(1000)), value("empty"));
    assert_eq!(
        check("missing", at(900), at(1000)),
        value("metadata_unreadable")
    );
    std::fs::create_dir(dir.path().join("directory")).unwrap();
    assert_eq!(
        check("directory", at(900), at(1000)),
        value("metadata_unreadable")
    );
}

#[test]
fn api_key_setup_handler_reports_presence_and_refusals_without_secret_output() {
    use crate::app_entry::setup_api_key::fixture::with_keyring;
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("no-bootstrap");
    let secret = wefton_foundation::sha256_hex::sha256_hex(
        format!("{:?}-{}", std::time::SystemTime::now(), std::process::id()).as_bytes(),
    );
    let secret = secret.as_bytes();
    let state = Arc::new(FakeState::default());
    let clock = FrozenClock(at(NOW_SECS));
    let context = GlobalContext {
        data_dir: root.clone(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: std::env::consts::OS.into(),
    };
    let run = |arguments: &[&str]| {
        let ports = SetupHandlerPorts {
            state: &*state,
            clock: &clock,
            verify_login: &|_, _, _, _, _| panic!("no login probe during key operations"),
            fronts: fronts_over(state.clone()),
            package: PackageContext {
                status: PackageContextStatus::Unpackaged,
                pid: 0,
            },
            boundary: Arc::new(|_| panic!("no filesystem boundary during key operations")),
            sandbox: None,
            host_probe: None,
            home_dir: None,
            fetch: None,
        };
        let argv = arguments
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect::<Vec<_>>();
        let mut out = Vec::new();
        let status = setup_handler(&argv, &context, ports, &mut out)
            .expect("API key operations return a structured status");
        assert!(
            !out.windows(secret.len()).any(|bytes| bytes == secret),
            "key leaked to stdout"
        );
        assert!(
            !root.exists(),
            "API key operation created the data directory"
        );
        (
            status,
            serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
        )
    };
    let paste = ["--operation", "api-paste", "--runtime", "openai.codex"];
    let status = ["--operation=api-status", "--runtime=openai.codex"];
    let size_limit = [b'a'; 8192];
    with_keyring(secret, false, || {
        let (exit, fields) = run(&status);
        assert_eq!(exit, 0);
        assert_eq!(fields["status"], "missing");
        assert!(fields["hint"].as_str().unwrap().contains("api-paste"));
        assert!(fields["hintZh"].as_str().unwrap().contains("重新執行"));
        let expected = serde_json::json!({"source": "keyring", "present": true});
        assert_eq!(run(&paste), (0, expected.clone()));
        assert_eq!(run(&status), (0, expected));
        let (_, fields) = run(&["--operation=api-status", "--runtime=xai.grok"]);
        assert_eq!(fields["present"], false);
    });
    with_keyring(secret, true, || {
        for args in [&paste[..], &status] {
            let (exit, fields) = run(args);
            assert_ne!(exit, 0);
            assert_eq!(fields["code"], "storageUnavailable");
            assert!(
                fields["message"]
                    .as_str()
                    .unwrap()
                    .contains("Linux keyring")
            );
            assert!(
                fields["messageZh"]
                    .as_str()
                    .unwrap()
                    .contains("Linux 金鑰圈")
            );
        }
    });
    with_keyring(&size_limit, false, || assert_eq!(run(&paste).0, 0));
    for invalid in [&[][..], &[b'a'; 8193], &b"control\x7f"[..], &b"line\n"[..]] {
        with_keyring(invalid, false, || {
            let (exit, fields) = run(&paste);
            assert_eq!(exit, 2);
            assert_eq!(fields["code"], "invalidApiKeyInput");
            assert!(fields["message"].as_str().unwrap().contains("stdin"));
            assert!(fields["messageZh"].as_str().unwrap().contains("標準輸入"));
        });
    }
}

#[test]
fn fetched_receipt_read_rejects_links_fifo_and_oversize() {
    let root = tempfile::tempdir().unwrap();
    let fetched = root.path().join("runtimes/fetched");
    std::fs::create_dir_all(&fetched).unwrap();
    let good = fetched.join("fetch-receipt.json");
    std::fs::write(&good, r#"{"runtime_id":"x"}"#).unwrap();
    assert_eq!(
        super::read_receipt_bounded(&good, &fetched, 65536).as_deref(),
        Some(r#"{"runtime_id":"x"}"#)
    );
    let big = fetched.join("big.json");
    std::fs::write(&big, vec![b'x'; 65537]).unwrap();
    assert!(super::read_receipt_bounded(&big, &fetched, 65536).is_none());
    let target = fetched.join("target.json");
    std::fs::write(&target, "{}").unwrap();
    #[cfg(unix)]
    let link = fetched.join("link.json");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(unix)]
    assert!(super::read_receipt_bounded(&link, &fetched, 65536).is_none());
    #[cfg(unix)]
    {
        let fifo = fetched.join("fifo.json");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let fetched_clone = fetched.clone();
        let fifo_clone = fifo.clone();
        std::thread::spawn(move || {
            let refused = super::read_receipt_bounded(&fifo_clone, &fetched_clone, 65536).is_none();
            let _ = done_tx.send(refused);
        });
        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("FIFO receipt must not block")
        );
    }
    let outside = root.path().join("outside.json");
    std::fs::write(&outside, "{}").unwrap();
    assert!(super::read_receipt_bounded(&outside, &fetched, 65536).is_none());
}

#[cfg(unix)]
#[test]
fn fetched_tree_walk_never_follows_links_outside_the_root() {
    let root = tempfile::tempdir().unwrap();
    let fetched = root.path().join("runtimes/fetched");
    let id_dir = fetched.join("github.copilot");
    let version_name = format!(
        "1.0.104-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let version_dir = id_dir.join(&version_name);
    std::fs::create_dir_all(&version_dir).unwrap();
    std::fs::write(version_dir.join("fetch-receipt.json"), "{}").unwrap();
    assert_eq!(super::fetched_id_dirs(&fetched), vec!["github.copilot"]);
    let versions = super::fetched_version_dirs(&fetched, "github.copilot");
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].0, "1.0.104");
    assert_eq!(versions[0].1, version_dir);

    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("fetch-receipt.json"), "{}").unwrap();
    let evil_name = format!("9.9.9-{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    std::os::unix::fs::symlink(&outside, id_dir.join(&evil_name)).unwrap();
    let versions = super::fetched_version_dirs(&fetched, "github.copilot");
    assert_eq!(
        versions
            .iter()
            .map(|(version, _)| version)
            .collect::<Vec<_>>(),
        vec!["1.0.104"],
        "the linked version directory is never followed"
    );

    std::os::unix::fs::symlink(&outside, fetched.join("meta.muse")).unwrap();
    assert_eq!(super::fetched_id_dirs(&fetched), vec!["github.copilot"]);

    let linked_root = root.path().join("linked-root");
    std::os::unix::fs::symlink(&fetched, &linked_root).unwrap();
    assert!(super::fetched_id_dirs(&linked_root).is_empty());

    std::fs::write(version_dir.join("tool"), b"x").unwrap();
    assert_eq!(
        super::fetched_executable(&version_dir, "tool").as_deref(),
        Some(version_dir.join("tool").as_path())
    );
    assert!(super::fetched_executable(&version_dir, "../tool").is_none());
    std::os::unix::fs::symlink(version_dir.join("tool"), version_dir.join("link-tool")).unwrap();
    assert!(super::fetched_executable(&version_dir, "link-tool").is_none());
    std::fs::create_dir(version_dir.join("sub")).unwrap();
    std::os::unix::fs::symlink(&outside, version_dir.join("sub/evil")).unwrap();
    assert!(super::fetched_executable(&version_dir, "sub/evil/x").is_none());
}

#[test]
fn fetched_fill_only_names_the_copy_in_use() {
    let (en, zh) = super::fetched_fill_lines(&("meta.muse".into(), "1.4.14-R7309.1".into()));
    assert_eq!(en, "setup: using wefton-fetched meta.muse 1.4.14-R7309.1.");
    assert!(zh.contains("meta.muse 1.4.14-R7309.1"), "{zh}");
}

#[test]
fn community_runtime_flag_is_stripped_from_probe_argv() {
    // The list probe would refuse a community id as "not offered in
    // this release"; setup verifies community runtimes through the
    // registry and the login flags instead, so their flag never
    // reaches the probe. Vendor flags pass through untouched.
    let words = |list: &[&str]| list.iter().map(|word| word.to_string()).collect::<Vec<_>>();
    assert_eq!(
        super::strip_community_filter(&words(&[
            "setup",
            "--runtime",
            "unverified.rehearsal",
            "--machine"
        ])),
        words(&["setup", "--machine"])
    );
    assert_eq!(
        super::strip_community_filter(&words(&["setup", "--runtime=unverified.rehearsal"])),
        words(&["setup"])
    );
    let vendor = words(&["setup", "--runtime", "openai.codex", "--machine"]);
    assert_eq!(super::strip_community_filter(&vendor), vendor);
}

#[cfg(target_os = "linux")]
#[test]
fn leader_command_uses_absolute_program_path() {
    let block: serde_json::Value = serde_json::from_str(&super::leader_json("My distro")).unwrap();
    let program = block["config"]["mcpServers"]["wefton"]["args"][3]
        .as_str()
        .unwrap();
    assert!(std::path::Path::new(program).is_absolute(), "{program}");
}

#[cfg(target_os = "linux")]
#[test]
fn leader_shows_powershell_command_with_quoted_names() {
    let block: serde_json::Value = serde_json::from_str(&super::leader_json_for(
        "我的 distro's name",
        "/home/使用者's dir/bin/wefton",
    ))
    .unwrap();
    let line = block["commandLine"].as_str().expect("PowerShell command");
    assert!(line.contains("'我的 distro''s name'"), "{line}");
    assert!(line.contains("'/home/使用者''s dir/bin/wefton'"), "{line}");
    assert_eq!(
        block["config"]["mcpServers"]["wefton"]["args"][3],
        "/home/使用者's dir/bin/wefton"
    );
}

#[test]
fn operation_flag_rejects_option_as_its_value() {
    let argv = [
        "--operation",
        "describe",
        "--name",
        "x",
        "--runtime",
        "--json",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect::<Vec<_>>();
    let error = super::parse_operation_args(&argv).unwrap_err();
    assert!(
        error.message.contains("--runtime needs a value"),
        "{}",
        error.message
    );
    // The inline form still takes the text as written.
    let argv = ["--operation", "describe", "--name", "x", "--runtime=--json"]
        .iter()
        .map(|word| word.to_string())
        .collect::<Vec<_>>();
    let (args, _) = super::parse_operation_args(&argv).unwrap();
    assert_eq!(args.runtime.as_deref(), Some("--json"));
}

#[test]
fn setup_offered_runtime_is_admissible_by_floor_vendor_signature_or_signed_list() {
    // Every runtime the shipped registry offers on this
    // platform must be admissible somewhere: a built-in floor row, the
    // vendor's own client-verifiable signature, or a signable clis.json
    // block the signed list can carry rows for. A runtime setup offers
    // that none of the three can admit fails here.
    use wefton_foundation::core_error::JsonValue;
    let registry = wefton_plugin_rules::manifest::load_embedded_runtime_registry()
        .expect("shipped runtime registry");
    let floor = wefton_contracts::runtime_list::production_floor().expect("production floor");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let clis: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("../../tools/runtime-list/clis.json"))
            .expect("read clis.json"),
    )
    .expect("clis.json parses");
    let os = std::env::consts::OS;
    let arches: Vec<&str> = match std::env::consts::ARCH {
        "aarch64" => vec!["aarch64", "arm64"],
        arch => vec![arch],
    };
    fn strings(value: &JsonValue) -> Vec<&str> {
        match value {
            JsonValue::Array(items) => items
                .iter()
                .filter_map(|item| match item {
                    JsonValue::String(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
        match value {
            JsonValue::Object(fields) => fields.get(key),
            _ => None,
        }
    }
    let mut offered = Vec::new();
    let mut uncovered = Vec::new();
    for runtime in &registry.runtimes {
        let Some(metadata) = field(runtime, "metadata") else {
            continue;
        };
        let Some(JsonValue::String(id)) = field(metadata, "id") else {
            continue;
        };
        let Some(spec) = field(runtime, "spec") else {
            continue;
        };
        let Some(platforms) = field(spec, "platforms") else {
            continue;
        };
        let offered_here = field(platforms, "os")
            .is_some_and(|os_list| strings(os_list).contains(&os))
            && field(platforms, "architecture").is_some_and(|arch_list| {
                strings(arch_list).iter().any(|arch| arches.contains(arch))
            });
        if !offered_here {
            continue;
        }
        offered.push(id.clone());
        let on_floor = floor.block(id).is_some_and(|block| {
            arches.iter().any(|arch| {
                block
                    .listed_versions(os, arch)
                    .is_ok_and(|rows| !rows.is_empty())
            })
        });
        let vendor_signed = floor.policy(id).is_some_and(|policy| {
            policy.client_verifiable()
                && arches
                    .iter()
                    .any(|arch| policy.platform(os, arch).is_some())
        });
        let signable = clis["clis"].as_array().is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block["runtime_id"].as_str() == Some(id.as_str())
                    && matches!(
                        block["vendor_evidence_kind"].as_str(),
                        Some(
                            "npm-registry-signature"
                                | "meta-manifest-sha256"
                                | "https-archive-sha512"
                                | "https-binary-sha512"
                        )
                    )
                    && block["platforms"].as_array().is_some_and(|platforms| {
                        platforms.iter().any(|platform| {
                            platform["os"] == os
                                && platform["arch"]
                                    .as_str()
                                    .is_some_and(|arch| arches.contains(&arch))
                        })
                    })
            })
        });
        if !on_floor && !vendor_signed && !signable {
            uncovered.push(id.clone());
        }
    }
    assert!(
        !offered.is_empty(),
        "the shipped registry offers nothing here"
    );
    assert!(
        uncovered.is_empty(),
        "setup offers these with no admission anywhere (floor, vendor signature, clis.json): {uncovered:?}"
    );
}

// The words around a first-use download — the intent
// before it (what, version, size, source), the failure when it breaks
// off, and the unadmitted line when the copy is fetched but not used.
mod first_use_notice_tests {
    use super::super::{FirstUsePlan, first_use_failure, first_use_intent, first_use_unadmitted};
    use wefton_artifacts::native_release::acquire::fetch::{FetchError, FetchReason};

    fn plan() -> FirstUsePlan {
        FirstUsePlan {
            version: "0.171.0".into(),
            url: "http://127.0.0.1:9/codex.tgz".into(),
            max_bytes: 3 * 1024 * 1024,
            present: None,
            signed: None,
        }
    }

    fn failed(reason: FetchReason) -> FetchError {
        FetchError {
            reason,
            runtime_id: "openai.codex".into(),
            extract_detail: None,
        }
    }

    #[test]
    fn missing_install_says_so_without_an_installed_version() {
        let (en, zh) = first_use_intent("openai.codex", &plan());
        assert!(en.contains("60 to 565 MB") && zh.contains("60 至 565 MB"));
        assert!(
            en.contains("no checked copy of openai.codex is installed"),
            "{en}"
        );
        assert!(en.contains("fetching 0.171.0"), "{en}");
        assert!(en.contains("not touched"), "{en}");
        assert!(!en.contains("has no installed copy"), "{en}");
        assert!(zh.contains("沒有已安裝的已檢查副本"), "{zh}");
        assert!(zh.contains("0.171.0"), "{zh}");
        assert!(zh.contains("不會被更動"), "{zh}");
        assert!(en.contains("up to 3 MB"), "{en}");
        assert!(en.contains("from http://127.0.0.1:9/codex.tgz"), "{en}");
        assert!(zh.contains("至多 3 MB"), "{zh}");
        assert!(zh.contains("來自 http://127.0.0.1:9/codex.tgz"), "{zh}");
    }

    #[test]
    fn superseded_present_copy_names_both_versions() {
        let older = FirstUsePlan {
            version: "0.171.0".into(),
            url: "http://127.0.0.1:9/codex.tgz".into(),
            max_bytes: 3 * 1024 * 1024,
            present: Some("0.163.0".into()),
            signed: None,
        };
        let (en, zh) = first_use_intent("openai.codex", &older);
        assert!(
            en.contains(
                "checked copy of openai.codex on this machine (0.163.0) is older than 0.171.0"
            ),
            "{en}"
        );
        assert!(en.contains("fetching 0.171.0"), "{en}");
        assert!(en.contains("not touched"), "{en}");
        assert!(zh.contains("0.163.0"), "{zh}");
        assert!(zh.contains("比 0.171.0 舊"), "{zh}");
        assert!(zh.contains("不會被更動"), "{zh}");
    }

    #[test]
    fn tiny_size_still_reads_one_mb() {
        let small = FirstUsePlan {
            version: "0.171.0".into(),
            url: "http://127.0.0.1:9/codex.tgz".into(),
            max_bytes: 1,
            present: None,
            signed: None,
        };
        let (en, zh) = first_use_intent("openai.codex", &small);
        assert!(en.contains("up to 1 MB"), "{en}");
        assert!(zh.contains("至多 1 MB"), "{zh}");
    }

    #[test]
    fn broken_transfer_says_what_failed_and_that_nothing_was_installed() {
        let (en, zh) = first_use_failure(
            std::path::Path::new("data"),
            "openai.codex",
            "0.171.0",
            &failed(FetchReason::Offline),
        );
        assert!(en.contains("fetching openai.codex 0.171.0 failed"), "{en}");
        assert!(en.contains("not reachable"), "{en}");
        assert!(en.contains("Nothing was installed"), "{en}");
        assert!(en.contains("not touched"), "{en}");
        assert!(zh.contains("下載 openai.codex 0.171.0 失敗"), "{zh}");
        assert!(zh.contains("未安裝任何副本"), "{zh}");
        assert!(zh.contains("不會被更動"), "{zh}");
        assert!(!zh.is_ascii(), "{zh}");
    }

    #[test]
    fn refused_admission_says_the_copy_is_placed_but_not_used() {
        let (en, zh) = first_use_failure(
            std::path::Path::new("data"),
            "openai.codex",
            "0.171.0",
            &failed(FetchReason::AdmissionRefused),
        );
        assert!(en.contains("fetching openai.codex 0.171.0 failed"), "{en}");
        assert!(en.contains("placed copy is not used"), "{en}");
        assert!(!en.contains("Nothing was installed"), "{en}");
        assert!(zh.contains("已放置的副本未被使用"), "{zh}");
        assert!(!zh.contains("未安裝任何副本"), "{zh}");
    }

    #[test]
    fn fetched_but_unadmitted_claims_no_use() {
        let (en, zh) = first_use_unadmitted("openai.codex", "0.171.0");
        assert!(en.contains("fetched openai.codex 0.171.0"), "{en}");
        assert!(en.contains("no fetched copy is used"), "{en}");
        assert!(zh.contains("已下載 openai.codex 0.171.0"), "{zh}");
        assert!(zh.contains("未使用任何擷取副本"), "{zh}");
        assert!(!zh.is_ascii(), "{zh}");
    }
}

#[cfg(target_os = "linux")]
mod first_use_guard_tests {
    use super::super::{SetupFetchCap, first_use_execute, first_use_plan, newest_present_fetched};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    const ID: &str = "openai.codex";

    fn table_for(version: &str) -> String {
        // A row the reviewed-table parser admits: the artifact carries
        // every required field and a sha512 SRI of 64 zero bytes.
        serde_json::json!([{
            "runtime_id": ID,
            "channel": "stable",
            "version": version,
            "source_kind": "npm_tarball",
            "artifacts": [{
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "url": "http://127.0.0.1:9/none.tgz",
                "sri": "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
                "triple": "x86_64-unknown-linux-gnu",
                "windows": false,
                "max_bytes": 1000000,
                "entry": "bin/x",
            }],
        }])
        .to_string()
    }

    fn version_dir(data: &std::path::Path, version: &str) -> std::path::PathBuf {
        data.join("runtimes").join("fetched").join(ID).join(format!(
            "{version}-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
    }

    fn seed_present(data: &std::path::Path, version: &str, receipted: bool) {
        let dir = version_dir(data, version);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("x"), b"#!/bin/sh\nexit 0\n").unwrap();
        if receipted {
            std::fs::write(
                dir.join("fetch-receipt.json"),
                serde_json::json!({"runtime_id": ID, "version": version, "executable": "bin/x"})
                    .to_string(),
            )
            .unwrap();
        }
    }

    fn seed_receipt_only(data: &std::path::Path, version: &str) {
        let dir = version_dir(data, version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("fetch-receipt.json"),
            serde_json::json!({"runtime_id": ID, "version": version}).to_string(),
        )
        .unwrap();
    }

    fn fail_error() -> wefton_foundation::core_error::WeftonError {
        wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "fixture offline".into(),
            details: Default::default(),
        }
    }

    struct FailHttp {
        called: AtomicBool,
    }
    impl wefton_execution_ports::http::HttpPort for FailHttp {
        fn transfer(
            &self,
            _request: &wefton_execution_ports::http::HttpTransferRequest,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            self.called.store(true, Ordering::SeqCst);
            Err(fail_error())
        }
        fn transfer_from_hosts(
            &self,
            _request: &wefton_execution_ports::http::HttpTransferRequest,
            _hosts: &[String],
            _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
        ) -> Result<
            wefton_execution_ports::http::HttpTransferResult,
            wefton_foundation::core_error::WeftonError,
        > {
            self.called.store(true, Ordering::SeqCst);
            Err(fail_error())
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn loopback_guard_covers_first_use_redirects_and_vendor_metadata() {
        use crate::app_entry::runtime_fetch::{HostFetch, RuntimeFetchPort};
        use crate::app_entry::setup_fetch::{download_spec, download_table, loopback_only};
        use wefton_contracts::runtime_list::refresh::{DownloadKind, PlannedFetch};

        // Isolate the environment change from concurrent setup tests.
        if std::env::var_os("WEFTON_TEST_FETCH_TABLE").as_deref()
            != Some(std::ffi::OsStr::new("loopback-only"))
        {
            let mut child = wefton_testkit::command_from(std::env::current_exe().unwrap())
                .arg("loopback_guard_covers_first_use_redirects_and_vendor_metadata")
                .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
                .spawn()
                .unwrap();
            for _ in 0..500 {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success());
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("loopback guard test timed out");
        }

        let root = tempfile::tempdir().unwrap();
        let http = Arc::new(FailHttp {
            called: AtomicBool::new(false),
        });
        assert!(loopback_only());
        let fetch = HostFetch::new(http.clone(), root.path().join("stage"));
        let url = "https://vendor.invalid/release";
        assert!(fetch.fetch(url, 1024).is_err());
        assert!(!http.called.load(Ordering::SeqCst));
        let table = table_for("2.0.0").replace("http://127.0.0.1:9/none.tgz", url);
        let plan = first_use_plan(&table, ID, root.path(), None, None).unwrap();
        assert!(plan.url.starts_with("http://127.0.0.1:9/"));
        let mut rows: serde_json::Value = serde_json::from_str(&table).unwrap();
        rows[0]["redirect_host"] = "cdn.invalid".into();
        let escaped = rows.to_string().replace("https://", r"https:\/\/");
        let rewritten = download_table(&escaped);
        assert!(!rewritten.contains("cdn.invalid"));
        assert!(rewritten.contains(&plan.url));
        let guarded = download_spec(PlannedFetch {
            version: plan.version,
            url: url.into(),
            host: "vendor.invalid".into(),
            sri: String::new(),
            max_bytes: 1024,
            entry: "bin/x".into(),
            kind: DownloadKind::NpmTarball,
            redirect_host: Some("cdn.invalid".into()),
        });
        assert_eq!(guarded.url, plan.url);
        assert_eq!(guarded.redirect_host, None);
    }

    #[test]
    fn newest_present_fetched_keeps_usable_only() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        seed_present(data, "1.2.3", true);
        seed_present(data, "8.8.8", false);
        seed_receipt_only(data, "9.9.9");
        seed_present(data, "0.1.0", true);
        assert_eq!(newest_present_fetched(data, ID).as_deref(), Some("1.2.3"));
    }

    #[test]
    fn guard_skips_an_older_or_equal_table_copy() {
        for (present, table) in [("1.2.3", "1.2.3"), ("2.0.0", "1.2.3")] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            seed_present(data, present, true);
            // The plan decides without the network: no http port is
            // even passed, so a guarded fetch cannot touch it.
            assert!(
                first_use_plan(&table_for(table), ID, data, None, None).is_none(),
                "present {present} must win over table {table}"
            );
            assert!(
                !super::super::super::setup_attempts::read_attempts(data).contains_key(ID),
                "a guarded fetch records no attempt"
            );
        }
    }

    #[test]
    fn firstday_first_use_obeys_the_effective_policy_before_announcing_or_requesting() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let http = Arc::new(FailHttp {
            called: AtomicBool::new(false),
        });
        let fetch = SetupFetchCap {
            http: http.clone(),
            table_text: table_for("2.0.0"),
        };
        let plan = first_use_plan(&fetch.table_text, ID, data, None, None).unwrap();
        let clock = super::fakes::FrozenClock(std::time::UNIX_EPOCH);
        let mut effective = wefton_contracts::runtime_list::production_floor().unwrap();
        effective
            .policies
            .iter_mut()
            .find(|p| p.runtime_id == ID)
            .unwrap()
            .min_version = "2.0.1".into();
        assert!(
            first_use_execute(
                &fetch,
                ID,
                data,
                &clock,
                &plan,
                &effective,
                || panic!("an ineligible version must never be announced"),
                None,
            )
            .is_err()
        );
        assert!(!http.called.load(Ordering::SeqCst));
        assert!(!super::super::super::setup_attempts::read_attempts(data).contains_key(ID));
    }

    #[test]
    fn guard_yields_to_a_newer_table_copy() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        seed_present(data, "1.2.3", true);
        let table = table_for("2.0.0");
        let plan = first_use_plan(&table, ID, data, None, None).expect("a newer table copy plans");
        assert_eq!(plan.version, "2.0.0");
        assert_eq!(plan.present.as_deref(), Some("1.2.3"));
        let http = Arc::new(FailHttp {
            called: AtomicBool::new(false),
        });
        let fetch = SetupFetchCap {
            http: http.clone(),
            table_text: table,
        };
        let clock = super::fakes::FrozenClock(std::time::UNIX_EPOCH);
        assert!(
            first_use_execute(
                &fetch,
                ID,
                data,
                &clock,
                &plan,
                &wefton_contracts::runtime_list::production_floor().unwrap(),
                || Ok(()),
                None,
            )
            .is_err()
        );
        assert!(
            http.called.load(Ordering::SeqCst),
            "a newer table copy must be attempted"
        );
    }

    #[test]
    fn signed_fetched_executable_needs_no_archive_retry() {
        let root = tempfile::tempdir().unwrap();
        let id = "meta.muse";
        let version = "1.4.28-R10562.1";
        let dir = root.path().join("runtimes/fetched").join(id).join(format!(
            "{version}-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let executable = dir.join("muse");
        std::fs::write(&executable, b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"muse 1.4.28-R10562.1\"\nelse\necho \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"\nfi\n").unwrap();
        std::fs::write(dir.join("fetch-receipt.json"), serde_json::json!({"runtime_id":id,"version":version,"sri":"sha512-vzxOPeBqvEunmqG4pn0qrITetpxlpHdizlaRFL3KusqW7570rl7Dab8K4E7gIM9gRxvp7f2XY6viKzvMjkne5w==","executable":"muse","executable_sha256":"09d5d70059de7947f5d805b91d15fa2c52113c041b57269cedcb8e8bb42aefa5"}).to_string()).unwrap();
        let list = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "../../tests/it/fixtures/lnx_d47_muse_floor.json"
        ))
        .unwrap();
        let table = table_for("1.5.5-R11585.1").replace(ID, id);
        assert!(first_use_plan(&table, id, root.path(), Some(&list), None).is_none());
        std::fs::write(executable, b"untrusted").unwrap();
        assert!(first_use_plan(&table, id, root.path(), Some(&list), None).is_some());
    }

    #[test]
    fn guard_ignores_an_unreceipted_present_copy() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        seed_present(data, "9.9.9", false);
        let table = table_for("1.2.3");
        let plan = first_use_plan(&table, ID, data, None, None).expect("an unreceipted copy plans");
        assert_eq!(plan.present, None);
        let http = Arc::new(FailHttp {
            called: AtomicBool::new(false),
        });
        let fetch = SetupFetchCap {
            http: http.clone(),
            table_text: table,
        };
        let clock = super::fakes::FrozenClock(std::time::UNIX_EPOCH);
        assert!(
            first_use_execute(
                &fetch,
                ID,
                data,
                &clock,
                &plan,
                &wefton_contracts::runtime_list::production_floor().unwrap(),
                || Ok(()),
                None,
            )
            .is_err()
        );
        assert!(
            http.called.load(Ordering::SeqCst),
            "an unreceipted copy must not block the table"
        );
    }

    #[test]
    fn guard_ignores_a_receipt_whose_program_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        // A receipt alone, even a newer one, is not a present copy: the
        // executable it would name is gone.
        seed_receipt_only(data, "9.9.9");
        let table = table_for("1.2.3");
        let plan = first_use_plan(&table, ID, data, None, None)
            .expect("a receipt without a program plans");
        assert_eq!(plan.present, None);
        let http = Arc::new(FailHttp {
            called: AtomicBool::new(false),
        });
        let fetch = SetupFetchCap {
            http: http.clone(),
            table_text: table,
        };
        let clock = super::fakes::FrozenClock(std::time::UNIX_EPOCH);
        assert!(
            first_use_execute(
                &fetch,
                ID,
                data,
                &clock,
                &plan,
                &wefton_contracts::runtime_list::production_floor().unwrap(),
                || Ok(()),
                None,
            )
            .is_err()
        );
        assert!(
            http.called.load(Ordering::SeqCst),
            "a receipt without a program must not block the table"
        );
    }
}

#[cfg(target_os = "linux")]
mod paid_consent_tests {
    use super::SetupHandlerPorts;
    use super::{FakeState, FrozenClock, NOW_SECS, at, fakes, fronts_over};
    use std::path::Path;
    use std::sync::Arc;
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_setup::front::{PackageContext, PackageContextStatus};

    fn run_consent(
        data: &Path,
        answers_json: &str,
        actor_flag: Option<&str>,
        context_actor: Option<&str>,
        data_source: &str,
    ) -> (i32, String) {
        let answers_path = data.join("consent-answers.json");
        std::fs::write(&answers_path, answers_json).unwrap();
        let state = Arc::new(FakeState::default());
        let clock = FrozenClock(at(NOW_SECS));
        let verify = |_: &str,
                      _: &Path,
                      _: &str,
                      _: std::time::SystemTime,
                      _: std::time::SystemTime|
         -> Result<
            std::time::SystemTime,
            wefton_foundation::core_error::WeftonError,
        > { Err(fakes::fake_error()) };
        let context = GlobalContext {
            data_dir: data.to_owned(),
            data_source: data_source.to_string(),
            actor: context_actor.map(str::to_owned),
            project: None,
            json_output: true,
            platform: "linux".to_string(),
        };
        let ports = SetupHandlerPorts {
            state: &*state,
            clock: &clock,
            verify_login: &verify,
            fronts: fronts_over(state.clone()),
            package: PackageContext {
                status: PackageContextStatus::Unpackaged,
                pid: 0,
            },
            boundary: Arc::new(|_| Err(fakes::fake_error())),
            sandbox: None,
            host_probe: None,
            home_dir: None,
            fetch: None,
        };
        let mut words = vec![
            "--machine".to_owned(),
            "--confirm".to_owned(),
            "--answers-file".to_owned(),
            answers_path.to_str().unwrap().to_owned(),
        ];
        if let Some(actor) = actor_flag {
            words.push("--actor".to_owned());
            words.push(actor.to_owned());
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status =
            super::super::setup_handler_with_stderr(&words, &context, ports, &mut out, &mut err)
                .unwrap();
        let shown = format!(
            "{}{}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        (status, shown)
    }

    fn write_saved(data: &Path, allow: &str) {
        std::fs::write(
            data.join("context.json"),
            format!(r#"{{"answers":{{"allowApiKeyModels":"{allow}"}}}}"#),
        )
        .unwrap();
    }

    #[test]
    fn no_to_yes_needs_a_named_person() {
        for (actor_flag, context_actor, what) in [
            (None, None, "no actor"),
            (Some("agent:lead"), None, "agent flag"),
            (None, Some("agent:lead"), "bound agent"),
            (
                Some("human:lead"),
                Some("agent:lead"),
                "human flag over bound agent",
            ),
            (Some("bob"), None, "bare word"),
            (Some("human:"), None, "blank human name"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().canonicalize().unwrap();
            let (status, shown) = run_consent(
                &data,
                r#"{"allowApiKeyModels":"on"}"#,
                actor_flag,
                context_actor,
                "test",
            );
            assert_eq!(status, 2, "{what}: {shown}");
            assert!(
                shown.contains("allowApiKeyModels")
                    && shown.contains("--actor human:<name>")
                    && shown.contains("api_key_models_human_required"),
                "{what}: {shown}"
            );
            assert!(
                !data.join("context.json").exists(),
                "{what} writes nothing: {shown}"
            );
        }
    }

    #[test]
    fn no_to_yes_refuses_inside_a_worker_session() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let (status, shown) = run_consent(
            &data,
            r#"{"allowApiKeyModels":"on"}"#,
            Some("human:tester"),
            None,
            "worker-cli",
        );
        assert_eq!(status, 2, "{shown}");
        assert!(shown.contains("api_key_models_human_required"), "{shown}");
    }

    #[test]
    fn no_to_yes_passes_for_a_named_person_on_the_host() {
        if !wefton_cli::cli_context::outside_sandbox() {
            eprintln!("SKIP: requires a host outside the sandbox");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        let (status, shown) = run_consent(
            &data,
            r#"{"allowApiKeyModels":"on"}"#,
            Some("human:tester"),
            None,
            "test",
        );
        assert!(
            !shown.contains("api_key_models_human_required"),
            "a named person passes the consent gate (status {status}): {shown}"
        );
    }

    #[test]
    fn yes_to_no_is_free_for_everybody() {
        for (actor_flag, context_actor, what) in [
            (None, None, "no actor"),
            (Some("agent:lead"), None, "agent flag"),
            (None, Some("agent:lead"), "bound agent"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().canonicalize().unwrap();
            write_saved(&data, "on");
            let (status, shown) = run_consent(
                &data,
                r#"{"allowApiKeyModels":"off"}"#,
                actor_flag,
                context_actor,
                "test",
            );
            assert!(
                !shown.contains("api_key_models_human_required"),
                "{what} turns Yes to No freely (status {status}): {shown}"
            );
        }
    }

    #[test]
    fn yes_to_yes_and_fresh_defaults_need_no_person() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        write_saved(&data, "on");
        let (_, shown) = run_consent(&data, r#"{"allowApiKeyModels":"on"}"#, None, None, "test");
        assert!(
            !shown.contains("api_key_models_human_required"),
            "re-asserting Yes is not a new spend: {shown}"
        );
        let fresh = tempfile::tempdir().unwrap();
        let fresh = fresh.path().canonicalize().unwrap();
        let (_, shown) = run_consent(&fresh, r#"{"useDefaults":true}"#, None, None, "test");
        assert!(
            !shown.contains("api_key_models_human_required"),
            "fresh defaults stay No with no actor: {shown}"
        );
    }
}
