//! ACCEPTANCE: the two script reproductions.
//!
//! `real-run.sh`: a failed part A never reaches part B, and a failed
//! grok leg does not skip copilot. `acp_probe.py`: a notification and
//! the response arriving in one pipe read do not hang the probe.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn scripts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/realacp")
}

/// Part A fails (the review's
/// `FAIL: leader.sock exists after probe`), so part B must never run
/// and copilot must still be attempted. The harness sources the real
/// script with `main` held back, stubs `probe` to fail and the part-B
/// entry points to record any breach, then runs the real `main`.
#[test]
fn real_run_sh_failed_part_a_never_reaches_part_b() {
    let dir = tempfile::tempdir().unwrap();
    let harness = dir.path().join("leg.sh");
    let script = scripts_dir().join("real-run.sh");
    assert!(script.is_file(), "script under test: {}", script.display());
    let mut file = std::fs::File::create(&harness).unwrap();
    writeln!(
        file,
        r#"#!/usr/bin/env bash
set -euo pipefail
export REAL_RUN_SOURCED=1 WEFTON=/bin/true
source "{script}"
probe() {{ echo "PROBE $1"; echo "FAIL: leader.sock exists after probe" >&2; return 1; }}
require_login() {{ echo "REACHED PART B (spends real quota)!"; }}
sync_models() {{ echo "REACHED PART B (spends real quota)!"; }}
set +e
( main --confirm-quota-use )
rc=$?
set -e
echo "main rc=$rc"
exit "$rc"
"#,
        script = script.display(),
    )
    .unwrap();
    drop(file);
    let out = Command::new("bash")
        .arg(&harness)
        .env("TMPDIR", dir.path())
        .output()
        .expect("bash runs the leg harness");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("PROBE grok") && stdout.contains("PROBE copilot"),
        "both legs are attempted:\n{stdout}\n{stderr}"
    );
    assert!(
        stderr.contains("FAIL: leader.sock exists after probe"),
        "the review's part-A failure shows:\n{stdout}\n{stderr}"
    );
    assert!(
        !stdout.contains("REACHED PART B") && !stdout.contains("Part B: turns"),
        "no leg walks a failed part A into part B:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("main rc=1") && stderr.contains("one runtime failed"),
        "the collected status fails the run, loudly:\n{stdout}\n{stderr}"
    );
    assert!(
        !out.status.success(),
        "harness itself ends nonzero:\n{stdout}\n{stderr}"
    );
}

/// The fake agent writes a `session/update`
/// notification and the `initialize` response in ONE `write()`. The
/// old text-mode `readline` swallowed both and the next `select()`
/// hung to the 180 s bound; the probe must answer in seconds now.
/// The session/new answer also pins the one-parser rule in the probe
/// script's checks (`id` first, `enum` values).
#[test]
fn acp_probe_py_coalesced_notification_does_not_hang() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("fake-agent");
    std::fs::write(
        &fake,
        r#"#!/usr/bin/env python3
import json, os, sys
if "--version" in sys.argv:
    print("fake 9.9.9")
    sys.exit(0)
data = sys.stdin.buffer
line = data.readline()
rid = json.loads(line)["id"]
notif = json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {}}) + "\n"
resp = json.dumps({"jsonrpc": "2.0", "id": rid, "result": {
    "protocolVersion": 1, "agentCapabilities": {}, "authMethods": []}}) + "\n"
os.write(1, (notif + resp).encode())  # ONE write: notification + response
line = data.readline()
rid = json.loads(line)["id"]
new = {"jsonrpc": "2.0", "id": rid, "result": {
    "sessionId": "s1",
    "models": {"availableModels": [{"modelId": "m1"}], "currentModelId": "m1"},
    "configOptions": [{"id": "reasoning_effort", "currentValue": "low",
                       "enum": ["low", "high"]}]}}
os.write(1, (json.dumps(new) + "\n").encode())
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let probe = scripts_dir().join("acp_probe.py");
    assert!(probe.is_file(), "script under test: {}", probe.display());
    let mut child = Command::new("python3")
        .arg(&probe)
        .args(["--runtime", "grok", "--bin"])
        .arg(&fake)
        .args(["--", "ignored"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 runs acp_probe.py");
    // The old code hung to the 180 s bound; 60 s proves the fix with
    // slack for a loaded host. The child is ours: kill only it.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let id = child.id();
            assert!(id > 1);
            child.kill().unwrap();
            let _ = child.wait();
            panic!(
                "acp_probe.py hung on a coalesced notification+response (killed own child {id})"
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "the probe exits 0");
    let mut out = Vec::new();
    let mut err = Vec::new();
    use std::io::Read;
    stdout.read_to_end(&mut out).unwrap();
    stderr.read_to_end(&mut err).unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&out).expect("the probe prints one JSON report");
    assert_eq!(report["prompt_sent"], false);
    assert_eq!(report["model_ids"], serde_json::json!(["m1"]));
    assert_eq!(report["effort_levels"], serde_json::json!(["low", "high"]));
    assert_eq!(report["effort_option_id"], "reasoning_effort");
}
