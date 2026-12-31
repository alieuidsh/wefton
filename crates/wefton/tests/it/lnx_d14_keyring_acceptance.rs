//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::Path;
use std::time::{Duration, SystemTime};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_host_state::signin_store::{ApiKeyringOperation, api_keyring_operation};
use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};

#[test]
fn installed_setup_api_key_uses_stdin_and_keeps_public_surfaces_clean() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let secret = wefton_foundation::sha256_hex(
        format!("{:?}-{}", SystemTime::now(), std::process::id()).as_bytes(),
    );
    let secret = secret.as_bytes();
    let runtime = "openai.codex";
    struct Clear<'a>(&'a Path, &'a str);
    impl Drop for Clear<'_> {
        fn drop(&mut self) {
            let _ = api_keyring_operation(self.0, self.1, ApiKeyringOperation::Delete);
        }
    }
    let _clear = Clear(&data, runtime);
    let run = |operation: &str, stdin| {
        // The probe reports its actual argv and environment, then execs the CLI
        // with the same argv and environment. The only secret channel is stdin.
        let args = [
            "-ec",
            "printf '%s\\n' \"$@\" >&2; /usr/bin/env >&2; exec \"$@\"",
            "api-key-probe",
            env!("CARGO_BIN_EXE_wefton"),
            "setup",
            "--operation",
            operation,
            "--runtime",
            runtime,
            "--data-dir",
            data.to_str().unwrap(),
        ];
        let outcome = run_bounded(BoundedSpec {
            program: "/bin/sh".into(),
            args: args.map(str::to_owned).into(),
            env: ChildEnvironment::from([
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("WEFTON_RUNNER_AUTO_START".into(), "0".into()),
            ]),
            cwd: fixture.path().to_owned(),
            stdin,
            timeout: Duration::from_secs(10),
            cleanup: Duration::from_secs(2),
            max_output: 8192,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        });
        for (surface, bytes) in [
            ("stdout/JSON", &outcome.stdout),
            ("stderr/argv/env", &outcome.stderr),
            ("Debug/error", &format!("{outcome:?}").into_bytes()),
        ] {
            assert!(
                !bytes.windows(secret.len()).any(|value| value == secret),
                "key leaked via {surface}"
            );
        }
        assert!(!outcome.timed_out && !outcome.output_overflow);
        assert!(
            outcome
                .stderr
                .windows(b"PATH=/usr/bin:/bin".len())
                .any(|value| value == b"PATH=/usr/bin:/bin")
        );
        // Nothing is written to the data directory, no audit and no credential file,
        // but the folder's own mark and the name of the stored key: the runtime's, not
        // the key.
        for entry in std::fs::read_dir(&data).unwrap() {
            let path = entry.unwrap().path();
            if path == data.join(".wefton-made") {
                continue;
            }
            assert_eq!(path, data.join("kernel-key-names"));
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                format!("{runtime}\n")
            );
        }
        let fields: serde_json::Value =
            serde_json::from_slice(&outcome.stdout).expect("expected a keyring report");
        (outcome.exit_code(), fields)
    };
    let (exit, pasted) = run("api-paste", BoundedStdin::Bytes(secret.to_vec()));
    if pasted["code"] == "storageUnavailable" {
        assert_eq!(exit, Some(1));
        assert!(pasted["message"].as_str().unwrap().contains("api-paste"));
        assert!(
            pasted["messageZh"]
                .as_str()
                .unwrap()
                .contains("無法使用 Linux 金鑰圈")
        );
        let (exit, status) = run("api-status", BoundedStdin::Null);
        assert_eq!(exit, Some(1));
        assert_eq!(status["code"], "storageUnavailable");
        assert!(crate::harness::keyring_skip::skip_without_keyring());
        return;
    }
    crate::harness::keyring_guard::TestKeys::all_end(&data);
    let present = serde_json::json!({"source": "keyring", "present": true});
    assert_eq!((exit, pasted), (Some(0), present.clone()));
    assert_eq!(run("api-status", BoundedStdin::Null), (Some(0), present));
    assert!(!api_keyring_operation(&data, runtime, ApiKeyringOperation::Delete).unwrap());
    let (exit, status) = run("api-status", BoundedStdin::Null);
    assert_eq!(exit, Some(0));
    assert_eq!(status["status"], "missing");
}
