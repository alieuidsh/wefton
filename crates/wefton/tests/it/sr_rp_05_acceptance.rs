//! ACCEPTANCE:
#![cfg(all(any(target_os = "linux", windows), target_arch = "x86_64"))]

use std::path::Path;
use std::time::Duration;
use wefton_state_ports::store::{StorePort, StoredRecord};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const RUNTIME: &[u8] = b"SR-RP-05 installed runtime identity fixture\n";
#[cfg(all(debug_assertions, feature = "test-runtime"))]
const CAP: usize = 4 * 1024 * 1024;

fn data_root(root: &Path) {
    #[cfg(target_os = "linux")]
    {
        let sandbox = root.join("sandbox");
        std::fs::create_dir_all(&sandbox).unwrap();
        let roots = serde_json::json!({"write":[root],"read_only":[]});
        std::fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
        std::fs::write(sandbox.join("git-metadata.json"), br#"{"git":false}"#).unwrap();
        crate::harness::cli::seed_settled_sandbox_authorization(root);
        std::fs::write(
            root.join("sandbox.json"),
            serde_json::json!({
                "runtime":"bubblewrap", "executable":"/usr/bin/bwrap",
                "write":[root], "read_only":[]
            })
            .to_string(),
        )
        .unwrap();
    }
    std::fs::write(root.join("runtime.exe"), RUNTIME).unwrap();
}

fn setup(root: &Path, source: &Path, runtime: &str, fixture: bool) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .current_dir(root)
        .args([
            "setup",
            "--machine",
            "--actor",
            "human:test",
            "--runtime",
            runtime,
        ])
        .arg("--data-dir")
        .arg(root)
        .arg("--runtime-binary")
        .arg(root.join("runtime.exe"))
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", source.display()),
        )
        // Opt-in setup phase timing: a stalled setup then names the phase
        // that never ended in the captured stderr.
        .env("WEFTON_SETUP_TIMING", "1");
    for name in [
        "PATH",
        #[cfg(windows)]
        "HOME",
        "TMP",
        "TEMP",
        "USERPROFILE",
        "LOCALAPPDATA",
        "SYSTEMROOT",
        "WINDIR",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(target_os = "linux")]
    let home = tempfile::tempdir().expect("create setup home");
    #[cfg(target_os = "linux")]
    command.env("HOME", home.path());
    if fixture {
        command.env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05");
    }
    let output = super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(45))
        .expect("bounded installed setup command");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    format!("{stdout}\n{stderr}")
}

fn trusted(root: &Path) -> Option<StoredRecord> {
    let record = open_file_store(FileStoreOptions {
        dir: root.to_path_buf(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    record.get("runtime-lists", "current").unwrap()
}

#[test]
fn sr_rp_05_unverified_source_cannot_publish_trust() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    data_root(root.path());
    let url = root.path().join("source.json");
    std::fs::write(
        &url,
        br#"{"key_id":"wefton-cli-list-1","payload":"e30=","signature":"AA=="}"#,
    )
    .unwrap();
    let rejected = setup(root.path(), &url, "openai.codex", false);
    assert!(rejected.contains("runtime_list_rejected"), "{rejected}");
    assert!(
        rejected.contains("已審核清單") || rejected.contains("已驗證"),
        "{rejected}"
    );
    assert!(trusted(root.path()).is_none());
    assert!(!root.path().join("runtimes/runtime-list.json").exists());
    assert!(!root.path().join("runtimes/runtime-list.seq").exists());
    let offline = setup(
        root.path(),
        &root.path().join("absent.json"),
        "openai.codex",
        false,
    );
    assert!(offline.contains("runtime_list_offline"), "{offline}");
    assert!(trusted(root.path()).is_none());
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
#[test]
fn sr_rp_05_verified_floor_survives_forgery_rollback_and_offline_startup() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ring::signature::Ed25519KeyPair;
    use wefton_contracts::runtime_list::document::{parse_document, render_document};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::audit::AuditPort;
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};

    let root = wefton_testkit::ForceTempDir::new().unwrap();
    data_root(root.path());
    let url = root.path().join("source.json");
    let fixture = parse_document(include_bytes!("fixtures/sr_rp_05_floor.json")).unwrap();
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.clis.extend(fixture.clis);
    let index = document.clis.len() - 1;
    let runtime = document.clis[index].runtime_id.clone();

    // RFC 8032 test vector 1. The compiled fixture trusts its corresponding public key.
    let seed = [
        0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c,
        0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae,
        0x7f, 0x60,
    ];
    let signer = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let envelope = |sequence, minimum: &str, forged| {
        let mut candidate = document.clone();
        candidate.sequence = sequence;
        candidate.clis[index].min_version = minimum.into();
        let payload = render_document(&candidate);
        let signature = signer.sign(&payload);
        serde_json::to_vec(&serde_json::json!({
            "key_id": "sr-rp-05-fixture",
            "payload": STANDARD.encode(payload),
            "signature": STANDARD.encode(if forged { &[0; 64] } else { signature.as_ref() }),
        }))
        .unwrap()
    };
    let mut valid = envelope(10, "1.1.0", false);
    valid.resize(CAP, b' ');
    std::fs::write(&url, &valid).unwrap();
    let applied = setup(root.path(), &url, &runtime, true);
    let assert_floor = |output: &str| {
        assert!(output.contains("runtime_version_downgrade"), "{output}");
        assert!(
            output.contains("below the reviewed minimum 1.1.0"),
            "{output}"
        );
        assert!(output.contains("低於已審核的最低版本 1.1.0"), "{output}");
    };
    assert!(applied.contains("runtime list fetched"), "{applied}");
    let kept =
        trusted(root.path()).expect("verified envelope and high-water mark committed together");
    assert_floor(&applied);
    assert_eq!(kept.fields["sequence"], JsonValue::String("10".into()));
    assert_eq!(
        kept.fields["envelope"],
        JsonValue::String(String::from_utf8(valid).unwrap())
    );
    let audit_count = || {
        let audit = open_audit_log(AuditLogOptions {
            file: root.path().join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        });
        audit
            .read_tail(32, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter(|event| event.action == "runtime_list.verified")
            .count()
    };
    assert_eq!(audit_count(), 1);

    for bad in [
        envelope(11, "1.2.0", true),
        envelope(9, "1.2.0", false),
        envelope(11, "1.0.0", false),
    ] {
        std::fs::write(&url, bad).unwrap();
        let rejected = setup(root.path(), &url, &runtime, true);
        // People read one line, English then Chinese, with no internal
        // reason id; the bilingual sentences below pin the meaning.
        assert!(rejected.contains("runtime list cached:"), "{rejected}");
        assert!(
            rejected.contains("The downloaded reviewed list was refused"),
            "{rejected}"
        );
        assert!(rejected.contains("下載的已審核清單遭拒絕"), "{rejected}");
        assert_floor(&rejected);
        assert_eq!(trusted(root.path()).as_ref(), Some(&kept));
    }

    // Fail the audit-obligation insert inside the real store transaction.
    let db = rusqlite::Connection::open(root.path().join("wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER sr_rp_05_reject_audit BEFORE INSERT ON records
         WHEN NEW.collection = 'audit-obligations'
         BEGIN SELECT RAISE(ABORT, 'fixture audit write failure'); END;",
    )
    .unwrap();
    std::fs::write(&url, envelope(11, "1.2.0", false)).unwrap();
    let failed = setup(root.path(), &url, &runtime, true);
    assert!(failed.contains("runtime list cached:"), "{failed}");
    assert!(
        failed.contains("the verified list could not be committed"),
        "{failed}"
    );
    assert_floor(&failed);
    assert_eq!(trusted(root.path()).as_ref(), Some(&kept));
    assert_eq!(audit_count(), 1);
    db.execute_batch("DROP TRIGGER sr_rp_05_reject_audit;")
        .unwrap();

    let mut oversized = envelope(11, "1.2.0", false);
    oversized.resize(CAP + 1, b' ');
    std::fs::write(&url, oversized).unwrap();
    let capped = setup(root.path(), &url, &runtime, true);
    assert!(
        capped.contains("the source exceeds the size limit"),
        "{capped}"
    );
    assert_floor(&capped);
    let offline = setup(
        root.path(),
        &root.path().join("missing.json"),
        &runtime,
        true,
    );
    assert!(offline.contains("runtime list cached:"), "{offline}");
    assert!(
        offline.contains("The last verified list remains usable"),
        "{offline}"
    );
    assert!(offline.contains("仍可使用上次驗證的清單"), "{offline}");
    assert!(
        offline.contains("automatic updates will retry when enabled")
            && offline.contains("啟用自動更新時會自動重試"),
        "{offline}"
    );
    assert_floor(&offline);
    assert_eq!(trusted(root.path()).as_ref(), Some(&kept));
    assert_eq!(audit_count(), 1);
    assert!(!root.path().join("runtimes/runtime-list.json").exists());
    assert!(!root.path().join("runtimes/runtime-list.seq").exists());
    // A previously trusted envelope can become unverifiable after local corruption.
    let store = open_file_store(FileStoreOptions {
        dir: root.path().to_path_buf(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    store
        .update("runtime-lists", "current", Some(kept.version), &mut |row| {
            row.fields.insert(
                "envelope".into(),
                JsonValue::String("corrupt envelope".into()),
            );
            Ok(None)
        })
        .unwrap();
    let corrupt = trusted(root.path()).unwrap();
    // The corrupt envelope drops the fixture runtime from the offered set, so
    // the sign-in admission check refuses before list verification runs. No new
    // trust is published either way, which the record assertions below pin.
    let withheld = setup(
        root.path(),
        &root.path().join("missing.json"),
        &runtime,
        true,
    );
    assert!(withheld.contains("runtime_not_offered"), "{withheld}");
    assert_eq!(trusted(root.path()).as_ref(), Some(&corrupt));
    for candidate in [envelope(10, "1.1.0", false), envelope(11, "1.2.0", true)] {
        std::fs::write(&url, candidate).unwrap();
        let refused = setup(root.path(), &url, &runtime, true);
        assert!(refused.contains("runtime_not_offered"), "{refused}");
        assert_eq!(trusted(root.path()).as_ref(), Some(&corrupt));
    }
    std::fs::write(&url, envelope(11, "1.1.0", false)).unwrap();
    let recovered = setup(root.path(), &url, &runtime, true);
    assert!(
        recovered.contains("runtime list fetched"),
        "newer signed list must recover corrupted trust: {recovered}"
    );
    assert_floor(&recovered);
    assert_eq!(
        trusted(root.path()).unwrap().fields["sequence"],
        JsonValue::String("11".into())
    );
    assert_eq!(audit_count(), 2);

    let current = trusted(root.path()).unwrap();
    store
        .update(
            "runtime-lists",
            "current",
            Some(current.version),
            &mut |row| {
                row.fields
                    .insert("sequence".into(), JsonValue::String("12".into()));
                Ok(None)
            },
        )
        .unwrap();
    let mismatched = trusted(root.path()).unwrap();
    // The high-water mismatch withholds the trusted envelope as well, so the
    // fixture runtime is unoffered and the sign-in admission check refuses.
    for candidate in [envelope(11, "1.1.0", false), envelope(12, "1.1.0", false)] {
        std::fs::write(&url, candidate).unwrap();
        let refused = setup(root.path(), &url, &runtime, true);
        assert!(refused.contains("runtime_not_offered"), "{refused}");
        assert_eq!(trusted(root.path()).as_ref(), Some(&mismatched));
    }
    std::fs::write(&url, envelope(13, "1.1.0", false)).unwrap();
    let recovered = setup(root.path(), &url, &runtime, true);
    assert!(recovered.contains("runtime list fetched"), "{recovered}");
    assert_floor(&recovered);
    assert_eq!(audit_count(), 3);
}
