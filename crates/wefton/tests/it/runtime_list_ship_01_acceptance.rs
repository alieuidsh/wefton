//! ACCEPTANCE:
#![cfg(all(debug_assertions, any(target_os = "linux", windows)))]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::Ed25519KeyPair;
use serde_json::{Value, json};
use wefton_contracts::runtime_list::document::{VersionRow, render_document};
use wefton_contracts::runtime_list::production_floor;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{StorePort, StoredRecord};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const RUNTIME: &str = "github.copilot";

/// The fixture release rides one patch above the floor's newest copilot row:
/// the envelope keeps every floor row untouched, and the new row clears the
/// floor minimum. Computed from the packed floor, never pinned, so the
/// follower can move the floor without breaking the suite.
pub(super) fn fixture_version() -> String {
    let floor = production_floor().unwrap();
    let block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == RUNTIME)
        .expect("packed floor carries a copilot block");
    let numeric = |version: &str| {
        version
            .split('.')
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()
    };
    let mut max = block.min_version.clone();
    for row in &block.versions {
        if let (Ok(candidate), Ok(current)) = (numeric(&row.version), numeric(&max))
            && candidate > current
        {
            max = row.version.clone();
        }
    }
    let mut parts = numeric(&max).expect("floor copilot version is numeric");
    *parts.last_mut().expect("floor version has a patch") += 1;
    parts
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

pub(super) fn deadline(days: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let ms = i64::try_from(now.as_millis()).unwrap() + days * 86_400_000;
    super::harness::time_fmt::iso_ms(ms).replace(&format!(".{:03}Z", ms % 1000), "Z")
}

pub(super) fn envelope(sequence: u64, expires: &str, binary: &[u8], forged: bool) -> Vec<u8> {
    let mut document = production_floor().unwrap();
    let version = fixture_version();
    // The envelope keeps the floor copilot block (identity and rows) and
    // adds one fixture row for this platform: pushing a second copilot
    // block would be a duplicate runtime_id, and a row below the floor
    // minimum would be refused.
    let block = document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == RUNTIME)
        .expect("packed floor carries a copilot block");
    let template = block
        .versions
        .iter()
        .flat_map(|row| row.platforms.iter())
        .find(|platform| {
            platform.os == std::env::consts::OS && platform.arch == std::env::consts::ARCH
        })
        .expect("floor copilot row for this platform")
        .clone();
    let digest = wefton_contracts::runtime_list::hex(
        ring::digest::digest(&ring::digest::SHA256, binary).as_ref(),
    );
    let suffix = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("windows", "x86_64") => "win32-x64",
        (os, arch) => panic!("ship-01 fixture has no npm suffix for {os}/{arch}"),
    };
    let mut platform = template;
    platform.npm_platform_version = Some(format!("{version}-{suffix}"));
    platform.executable.sha256 = digest;
    block.versions.push(VersionRow {
        version,
        admission: "signed".into(),
        platforms: vec![platform],
    });
    document.sequence = sequence;
    document.issued_at = deadline(-2);
    document.expires_at = expires.into();
    fixture_envelope(&document, forged)
}

pub(super) fn fixture_envelope(
    document: &wefton_contracts::runtime_list::document::ListDocument,
    forged: bool,
) -> Vec<u8> {
    let payload = render_document(document);
    let seed = [
        0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c,
        0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae,
        0x7f, 0x60,
    ];
    let signature = Ed25519KeyPair::from_seed_unchecked(&seed)
        .unwrap()
        .sign(&payload);
    serde_json::to_vec(&json!({
        "key_id": "sr-rp-05-fixture",
        "payload": STANDARD.encode(payload),
        "signature": STANDARD.encode(if forged { &[0; 64] } else { signature.as_ref() }),
    }))
    .unwrap()
}

pub(super) fn cli(root: &Path, args: &[&str]) -> (String, String) {
    let mut command = crate::harness::ext::wefton_command();
    // Bound the sandbox's home scan to this fixture across repeated setup calls.
    #[cfg(target_os = "linux")]
    {
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        command.env("HOME", home);
    }
    command
        .current_dir(root)
        .args(args)
        .arg("--data-dir")
        .arg(root.join("data"))
        .env_remove("WEFTON_RUNTIME_LIST_URL")
        .env("WEFTON_TEST_RUNTIME_LIST", "runtime-list-ship-01")
        .env(
            "WEFTON_TEST_RUNTIME_LIST_EMBEDDED",
            root.join("embedded.json"),
        )
        .env(
            "WEFTON_TEST_RUNTIME_LIST_DEFAULT",
            format!("file://{}", root.join("source.json").display()),
        );
    let output = super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(75))
        .expect("installed command must terminate");
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn setup(root: &Path) -> (String, String) {
    let binary = root.join("runtime.exe");
    cli(
        root,
        &[
            "setup",
            "--json",
            "--actor",
            "human:test",
            "--runtime",
            RUNTIME,
            "--runtime-binary",
            binary.to_str().unwrap(),
        ],
    )
}

fn trusted(root: &Path) -> Option<StoredRecord> {
    open_file_store(FileStoreOptions {
        dir: root.join("data"),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
    .get("runtime-lists", "current")
    .unwrap()
}

pub(super) fn fixture(root: &Path) -> Vec<u8> {
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(data.join("sandbox")).unwrap();
        fs::write(
            data.join("sandbox/approved-roots.json"),
            json!({"write": [data], "read_only": []}).to_string(),
        )
        .unwrap();
        fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();
        crate::harness::cli::seed_settled_sandbox_authorization(&data);
        for name in ["approved-roots.json", "git-metadata.json"] {
            fs::set_permissions(
                data.join("sandbox").join(name),
                fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        fs::write(data.join("sandbox.json"),
            json!({"runtime": "bubblewrap", "executable": "/usr/bin/bwrap", "write": [data], "read_only": []}).to_string()).unwrap();
    }
    let source = root.join("fixture.rs");
    let binary = root.join("runtime.exe");
    fs::write(
        &source,
        format!(
            r#"fn main() {{ println!("GitHub Copilot CLI {}."); }}"#,
            fixture_version()
        ),
    )
    .unwrap();
    let mut compile = Command::new("rustc");
    compile.arg(&source).arg("-o").arg(&binary);
    let output =
        super::harness::ext::run_command_timeout(&mut compile, Duration::from_secs(30)).unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::read(binary).unwrap()
}

#[test]
fn runtime_list_ship_embedded_admits() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    #[cfg(windows)]
    let _install = super::win_sandbox_install::SandboxInstall::new(&root.join("data"));
    fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let (stdout, stderr) = setup(root);
    assert!(stdout.contains(r#""ready":true"#), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(r#""listSource":"embedded""#),
        "{stdout}\n{stderr}"
    );
    assert_eq!(
        trusted(root).unwrap().fields["sequence"],
        JsonValue::String("2".into())
    );
}

#[test]
fn runtime_list_ship_default_fetch_verifies_and_rejects_replay() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    let end = deadline(30);
    let url = root.join("source.json");
    fs::write(&url, envelope(3, &end, &binary, true)).unwrap();
    let (stdout, stderr) = setup(root);
    let output = format!("{stdout}\n{stderr}");
    assert!(output.contains("runtime_list_rejected"), "{output}");
    assert!(trusted(root).is_none());

    fs::write(
        root.join("embedded.json"),
        envelope(2, &end, &binary, false),
    )
    .unwrap();
    let newer = envelope(4, &end, &binary, false);
    fs::write(&url, &newer).unwrap();
    let (stdout, stderr) = setup(root);
    assert!(
        stdout.contains(r#""listSource":"fetched""#),
        "{stdout}\n{stderr}"
    );
    let kept = trusted(root).unwrap();
    assert_eq!(kept.fields["sequence"], JsonValue::String("4".into()));
    assert_eq!(
        kept.fields["envelope"],
        JsonValue::String(String::from_utf8(newer).unwrap())
    );

    fs::write(&url, envelope(3, &end, &binary, false)).unwrap();
    let (stdout, stderr) = setup(root);
    assert!(format!("{stdout}\n{stderr}").contains("runtime_list_rejected"));
    assert_eq!(trusted(root).unwrap(), kept);

    fs::write(&url, envelope(u64::MAX, &end, &binary, false)).unwrap();
    let (stdout, stderr) = setup(root);
    let output = format!("{stdout}\n{stderr}");
    assert!(output.contains("runtime_list_rejected"), "{output}");
    assert_eq!(trusted(root).unwrap(), kept);

    fs::write(&url, envelope(5, &end, &binary, false)).unwrap();
    setup(root);
    assert_eq!(
        trusted(root).unwrap().fields["sequence"],
        JsonValue::String("5".into())
    );
}

#[test]
fn runtime_list_ship_expired_refuses_admission() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    let expires = deadline(-1);
    let expired = envelope(2, &expires, &binary, false);
    fs::write(root.join("embedded.json"), &expired).unwrap();
    let (stdout, stderr) = setup(root);
    for expected in [
        "runtime_list_expired",
        expires.as_str(),
        "Update wefton",
        "run setup with network access",
        "--runtime-list-file",
        "請更新 wefton",
        "在可連線時執行 setup",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?}\n{stdout}\n{stderr}"
        );
    }
    assert!(trusted(root).is_none());
    assert!(!root.join("data/runtimes/registry.json").exists());
    super::rt_policy_01_acceptance::assert_admitted_launches_with_expired_list(&expired);
}

#[test]
fn runtime_list_ship_expired_embedded_yields_to_valid_fetch() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    fs::write(
        root.join("embedded.json"),
        envelope(4, &deadline(-1), &binary, false),
    )
    .unwrap();
    fs::write(
        root.join("source.json"),
        envelope(3, &deadline(30), &binary, false),
    )
    .unwrap();
    let (stdout, stderr) = setup(root);
    assert!(
        !format!("{stdout}\n{stderr}").contains("runtime_list_expired"),
        "expired embedded must yield to valid fetch\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains(r#""listSource":"fetched""#),
        "{stdout}\n{stderr}"
    );
    assert_eq!(
        trusted(root).unwrap().fields["sequence"],
        JsonValue::String("3".into())
    );
}

#[test]
fn runtime_list_ship_write_failure_preserves_embedded() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root.join("data"),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    store
        .insert(
            "runtime-probes",
            &wefton_state_ports::store::InsertRecord {
                id: "init".into(),
                fields: [("k".to_owned(), JsonValue::String("v".into()))].into(),
            },
        )
        .unwrap();
    store.delete("runtime-probes", "init", None).unwrap();
    let db = rusqlite::Connection::open(root.join("data/wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER ship_01_reject_audit BEFORE INSERT ON records
         WHEN NEW.collection = 'audit-obligations'
         BEGIN SELECT RAISE(ABORT, 'fixture audit write failure'); END;",
    )
    .unwrap();
    let (stdout, stderr) = setup(root);
    assert!(
        stdout.contains(r#""listSource":"embedded""#),
        "verified embedded must be preserved when the cache write fails\n{stdout}\n{stderr}"
    );
    assert!(
        stderr.contains("the verified list could not be committed"),
        "{stdout}\n{stderr}"
    );
    assert!(
        stderr.contains("runtime list embedded:"),
        "{stdout}\n{stderr}"
    );
    assert!(trusted(root).is_none());
}

#[test]
fn runtime_list_ship_success_line_is_bilingual() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let binary = fixture(root);
    fs::write(
        root.join("embedded.json"),
        envelope(2, &deadline(30), &binary, false),
    )
    .unwrap();
    let (stdout, stderr) = setup(root);
    assert!(
        stdout.contains(r#""listSource":"embedded""#),
        "{stdout}\n{stderr}"
    );
    // People read one line, English then Chinese, with no internal reason id.
    assert!(!stderr.contains("runtime_list_ok"), "{stderr}");
    for expected in [
        "Using the reviewed runtime list",
        "正在使用已審核的執行階段清單",
    ] {
        assert!(
            stderr.contains(expected),
            "missing {expected:?}\n{stdout}\n{stderr}"
        );
    }
}

#[test]
fn runtime_list_ship_expiring_warning() {
    let root = wefton_testkit::ForceTempDir::new().unwrap();
    let root = root.path();
    let mut commands: Vec<&[&str]> = vec![&["status", "--json"]];
    if cfg!(target_os = "linux") {
        commands.push(&["doctor", "--no-canary"]);
    }
    for days in [10, 20, -1] {
        let expires = deadline(days);
        fs::write(
            root.join("embedded.json"),
            envelope(2, &expires, b"unused", false),
        )
        .unwrap();
        for args in &commands {
            let (stdout, stderr) = cli(root, args);
            let report: Value = serde_json::from_str(&stdout)
                .unwrap_or_else(|error| panic!("{error}\n{stdout}\n{stderr}"));
            let list = &report["runtime_list"];
            assert_eq!(list["source"], "embedded", "{report}");
            assert_eq!(list["sequence"], 2);
            assert_eq!(list["expiresAt"], expires);
            let warning = &list["warning"];
            match days {
                10 => {
                    assert_eq!(warning["reason"], "runtime_list_expiring");
                    assert_eq!(warning["daysLeft"], 10);
                    assert!(warning["message"].as_str().unwrap().contains("in 10 days"));
                    assert!(
                        warning["messageZh"]
                            .as_str()
                            .unwrap()
                            .contains("剩餘 10 天")
                    );
                }
                20 => assert!(warning.is_null(), "{warning}"),
                _ => assert_eq!(warning["reason"], "runtime_list_expired"),
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn community_reserves_uninstalled_shipped_and_cached_hashes() {
    for shipped in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let data = root.join("data");
        fs::create_dir_all(data.join("runtimes")).unwrap();
        // Non-executable. An attempted version probe fails with a different reason.
        let binary = b"reserved before any probe";
        let candidate = root.join("demo");
        fs::write(&candidate, binary).unwrap();
        let list = if shipped {
            root.join("embedded.json")
        } else {
            data.join("runtimes/runtime-list.json")
        };
        fs::write(list, envelope(2, &deadline(30), binary, false)).unwrap();
        let manifest = root.join("demo.json");
        fs::write(&manifest, include_str!("fixtures/acp_demo.json")).unwrap();
        let hash = wefton_contracts::runtime_list::hex(
            ring::digest::digest(&ring::digest::SHA256, binary).as_ref(),
        );
        let (out, err) = cli(
            root,
            &[
                "runtime",
                "community",
                "add",
                "--manifest",
                manifest.to_str().unwrap(),
                "--runtime-binary",
                candidate.to_str().unwrap(),
                "--pin-sha256",
                &hash,
                "--accept-unverified",
                "--actor",
                "human:tester",
            ],
        );
        assert!(
            err.contains("community_reserved_runtime"),
            "shipped={shipped} {out} {err}"
        );
        assert!(!data.join("community-admissions.json").exists());
        assert!(!data.join("runtimes/registry.json").exists());
    }
}
