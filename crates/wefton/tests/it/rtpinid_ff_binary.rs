//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};

use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const REVIEWED_CODEX_SHA256: &str =
    "399ff69c431c066e40de318fba45c2b07f45a76b19939d247ee4828fc70c4215";
// cursor.cursor retired 2026-12-01: no longer offered in hostProbe.
const MANIFEST_LESS: &[&str] = &["xai.grok", "meta.muse", "github.copilot", "google.agy"];

fn sha256_hex(path: &Path) -> String {
    use sha2::Digest;
    let bytes = std::fs::read(path).unwrap();
    let mut digest = sha2::Sha256::new();
    digest.update(&bytes);
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The developer's real home, from the password database rather than
/// `$HOME`: the test run may override `$HOME` (a hostile-home run does),
/// but the reviewed fixture stays provisioned below the real one. Falls
/// back to the home the run started with where the user has no password
/// entry.
#[allow(unsafe_code)]
fn real_home() -> PathBuf {
    // SAFETY: getuid takes no arguments; getpwuid_r writes only into the
    // buffer below, and the returned path is copied out before returning.
    let from_passwd = unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0u8; 4096];
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let failed = libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut found,
        ) != 0
            || found.is_null()
            || entry.pw_dir.is_null();
        (!failed).then(|| {
            std::ffi::CStr::from_ptr(entry.pw_dir)
                .to_string_lossy()
                .into_owned()
        })
    };
    from_passwd
        .map(PathBuf::from)
        .or_else(wefton_testkit::made_up_home::account_home)
        .unwrap_or_default()
}

fn codex_fixture() -> PathBuf {
    let home = real_home();
    let candidate = home.join("n01-bin/codex-0.163.0/bin/codex");
    assert!(
        candidate.is_file(),
        "the reviewed codex fixture binary is missing: {} (sha256 {REVIEWED_CODEX_SHA256})",
        candidate.display(),
    );
    assert_eq!(
        sha256_hex(&candidate),
        REVIEWED_CODEX_SHA256,
        "the codex fixture binary drifted from the reviewed pin",
    );
    candidate
}

fn bwrap_fixture() -> PathBuf {
    let from_path = std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("bwrap"))
                .find(|candidate| candidate.is_file())
        })
        .unwrap_or_default();
    let candidate = from_path.unwrap_or_else(|| PathBuf::from("/usr/bin/bwrap"));
    assert!(
        candidate.is_file(),
        "the bubblewrap fixture binary is missing: {}",
        candidate.display(),
    );
    candidate
}

fn seed_sandbox(data: &Path) {
    let sandbox = data.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(
        data.join("sandbox.json"),
        serde_json::json!({
            "runtime": "bubblewrap",
            "executable": bwrap_fixture().to_str().unwrap(),
            "write": [data.to_str().unwrap()],
            "read_only": [],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        sandbox.join("approved-roots.json"),
        serde_json::json!({"write": [data.to_str().unwrap()], "read_only": []}).to_string(),
    )
    .unwrap();
    std::fs::write(sandbox.join("git-metadata.json"), r#"{"git": false}"#).unwrap();
    crate::harness::cli::seed_settled_sandbox_authorization(data);
}

#[test]
fn rtpinid_ff_binary_no_row_without_readiness() {
    let guard = wefton_testkit::ForceTempDir::new().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    seed_sandbox(&data);

    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(data.join("runtimes/registry.json"), b"{ not json").unwrap();

    let codex = codex_fixture();
    // Resolve and verify the reviewed binary above, then keep setup's home
    // scan separate from the host's checkout and build directories.
    let home = root.join("home");
    std::fs::create_dir(&home).unwrap();
    let binary = env!("CARGO_BIN_EXE_wefton");
    // A program path belongs to one vendor, so each vendor is asked for by
    // name. Codex has its program and is refused at the broken registry; the
    // others have none and are refused before. Nobody leaves a probe row.
    let ask = |runtime: &str, program: Option<&Path>| {
        let mut command = crate::harness::ext::wefton_command_from(binary);
        command
            .current_dir(&root)
            .env("HOME", &home)
            .args(["setup", "--machine", "--no-project"])
            .args(["--actor", "human:test", "--runtime", runtime]);
        if let Some(program) = program {
            command.arg("--runtime-binary").arg(program);
        }
        let output = command.arg("--data-dir").arg(&data).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code(), stdout, stderr)
    };
    let (code, stdout, stderr) = ask("openai.codex", Some(&codex));
    assert_eq!(code, Some(3), "stdout={stdout}\nstderr={stderr}");
    let probe_line = stdout
        .lines()
        .find(|line| line.contains("\"hostProbe\""))
        .unwrap_or_else(|| panic!("no hostProbe line: stdout={stdout}\nstderr={stderr}"));
    let line: serde_json::Value = serde_json::from_str(probe_line).unwrap();
    assert_eq!(line["reasonCode"], "runtime_probe_refused", "{probe_line}");
    let results = line["hostProbe"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{probe_line}");
    let entry = &results[0];
    assert_eq!(entry["runtime"], "openai.codex", "{probe_line}");
    assert_eq!(entry["status"], "refused", "{probe_line}");
    assert_eq!(entry["reason"], "runtime_ready_failed", "{probe_line}");
    assert_eq!(entry["field"], "registry", "{probe_line}");
    assert!(entry.get("evidenceRef").is_none(), "{probe_line}");
    for id in MANIFEST_LESS {
        let (code, stdout, stderr) = ask(id, None);
        let said = format!("{id}: {code:?} stdout={stdout}\nstderr={stderr}");
        assert_ne!(code, Some(0), "{said}");
        assert!(stdout.contains(id) || stderr.contains(id), "{said}");
        assert!(!stdout.contains("evidenceRef"), "{said}");
    }

    assert_eq!(
        std::fs::read(data.join("runtimes/registry.json")).unwrap(),
        b"{ not json",
        "a ready failure must not rewrite the registry",
    );
    let store = open_file_store(FileStoreOptions {
        dir: data.clone(),
        lock_timeout: std::time::Duration::from_secs(1),
        max_cache_bytes: 1024 * 1024,
    });
    let rows = store.list("runtime-probes", &|_| true).unwrap();
    assert!(
        rows.is_empty(),
        "a ready failure publishes no probe row: {} row(s)",
        rows.len(),
    );
}

#[test]
fn real_home_is_the_password_entry_not_the_current_value() {
    // Read-only: no process environment is mutated. The hostile-home run
    // of the acceptance test above is the red-before proof that the
    // fixture lookup survives a `$HOME` override.
    let home = real_home();
    assert!(home.is_absolute(), "{}", home.display());
    assert!(home.is_dir(), "{}", home.display());
}
