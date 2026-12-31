//! Tests for prepared self-unpacked payloads.
//! Fake binaries stand in for the real 350 MB programs: they unpack a
//! tiny payload into the same home-relative paths through the same
//! trigger protocol.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::runtime_prepared::{
    PrepareOutcome, ensure_prepared, prepared_store_bind, verified_prepared_payload_bind,
};
use wefton_execution_ports::linux_launch_inputs::{LinuxBind, LinuxMountAccess};

/// The preparation runs its trigger in a user scope: without one
/// there is no sandbox to unpack in. Loud when the REAL-BWRAP job
/// requires it; otherwise the real_iso_ routing keeps these tests on
/// hosts with a user manager.
fn require_user_scope_or_skip() -> bool {
    if super::bwrap_launch::Scope::detect(
        super::bwrap_launch::ScopeLimits::probe(),
        std::time::Duration::from_secs(5),
    )
    .is_ok()
    {
        return true;
    }
    if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
        panic!("WEFTON_REQUIRE_REAL_BWRAP=1 but no systemd user scope for the prepare sandbox");
    }
    eprintln!("SKIP REAL-ISO: no systemd user scope for the prepare sandbox");
    false
}

static NEXT: AtomicU64 = AtomicU64::new(0);

fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wefton-prepared-test-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst),
        test
    ));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fake_binary(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

const FAKE_COPILOT: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  mkdir -p "$HOME/.cache/copilot/pkg/linux-x64/9.9.9"
  echo complete > "$HOME/.cache/copilot/pkg/linux-x64/9.9.9/.extraction-complete"
  head -c 1048576 /dev/zero > "$HOME/.cache/copilot/pkg/linux-x64/9.9.9/blob.bin"
  echo "GitHub Copilot CLI 9.9.9."
fi
"#;

const FAKE_GROK: &str = r#"#!/bin/sh
if [ "$1" = "agent" ]; then
  IFS= read -r line
  mkdir -p "$HOME/.grok/runtime/fakehash/sub"
  echo hello > "$HOME/.grok/runtime/fakehash/a.txt"
  echo world > "$HOME/.grok/runtime/fakehash/sub/b.txt"
  (cd "$HOME/.grok/runtime/fakehash" && sha256sum ./a.txt ./sub/b.txt > SHA256SUMS)
  echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
fi
"#;

const FAKE_GROK_TAMPERED: &str = r#"#!/bin/sh
if [ "$1" = "agent" ]; then
  IFS= read -r line
  mkdir -p "$HOME/.grok/runtime/fakehash"
  echo hello > "$HOME/.grok/runtime/fakehash/a.txt"
  (cd "$HOME/.grok/runtime/fakehash" && sha256sum ./a.txt > SHA256SUMS)
  echo tampered > "$HOME/.grok/runtime/fakehash/a.txt"
  echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
fi
"#;

const FAKE_QUIET: &str = "#!/bin/sh\necho 'quiet 0.0.1'\n";

const FAKE_FAILING: &str = r#"#!/bin/sh
echo "broken stdout line"
echo "broken stderr line" >&2
exit 3
"#;

const FAKE_SILENT: &str = r#"#!/bin/sh
if [ "$1" = "agent" ]; then
  IFS= read -r line
  mkdir -p "$HOME/.grok/runtime/fakehash"
  echo hello > "$HOME/.grok/runtime/fakehash/a.txt"
fi
"#;

fn marker_json(store: &Path) -> serde_json::Value {
    let bytes = std::fs::read(store.join("marker.json")).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn dir_bytes(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.is_symlink() {
                stack.push(path);
            } else if path.is_file() {
                total += std::fs::metadata(&path).unwrap().len();
            }
        }
    }
    total
}

#[test]
fn real_iso_copilot_prepare_copies_verified_payload_and_reuses_marker() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("copilot");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_COPILOT);
    let outcome = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    let prepared = match outcome {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(prepared.guest_suffix, PathBuf::from(".cache/copilot/pkg"));
    assert!(prepared.source.join("linux-x64/9.9.9/blob.bin").is_file());
    let marker = marker_json(&data.join("prepared-runtimes/github.copilot/9.9.9"));
    assert_eq!(marker["empty"], "false");
    assert!(marker["verified"].as_str().unwrap().starts_with("tree:"));
    // The marker hit never runs the binary again: remove it and the
    // same payload still resolves.
    std::fs::remove_file(&binary).unwrap();
    let again = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    assert_eq!(again, PrepareOutcome::Ready(prepared));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_grok_prepare_checks_sha256sums() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("grok");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "grok", FAKE_GROK);
    let outcome = ensure_prepared(
        &data,
        "xai.grok",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    let prepared = match outcome {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(
        prepared.guest_suffix,
        PathBuf::from(".grok/runtime/fakehash")
    );
    assert!(prepared.source.join("sub/b.txt").is_file());
    let marker = marker_json(&data.join("prepared-runtimes/xai.grok/9.9.9"));
    assert_eq!(marker["verified"], "sha256sums:2");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_grok_tampered_payload_is_refused() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("tampered");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "grok", FAKE_GROK_TAMPERED);
    let error = ensure_prepared(
        &data,
        "xai.grok",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap_err();
    assert_eq!(error.reason, "runtime_prepare_failed");
    assert!(error.detail.contains("SHA256SUMS"), "{}", error.detail);
    assert!(
        !data
            .join("prepared-runtimes/xai.grok/9.9.9/payload")
            .exists(),
        "no payload is stored on a failed check"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_quiet_binary_leaves_empty_marker() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("quiet");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_QUIET);
    let outcome = ensure_prepared(
        &data,
        "github.copilot",
        "1.0.0",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    assert_eq!(outcome, PrepareOutcome::Empty);
    let marker = marker_json(&data.join("prepared-runtimes/github.copilot/1.0.0"));
    assert_eq!(marker["empty"], "true");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unknown_runtime_is_not_applicable() {
    let dir = scratch("unknown");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "tool", FAKE_QUIET);
    let outcome = ensure_prepared(
        &data,
        "openai.codex",
        "1.0.0",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    assert_eq!(outcome, PrepareOutcome::NotApplicable);
    assert!(!data.join("prepared-runtimes").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn version_traversal_is_refused() {
    let dir = scratch("traversal");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_COPILOT);
    for version in ["../escape", "a/b", "", ".", "..", "a\\b"] {
        let error = ensure_prepared(
            &data,
            "github.copilot",
            version,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &binary,
            std::path::Path::new("/usr/bin/bwrap"),
        )
        .unwrap_err();
        assert_eq!(error.reason, "runtime_prepare_failed");
    }
    assert!(!data.join("escape").exists());
    assert!(!data.join("prepared-runtimes").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_verified_prepared_payload_bind_requires_verified_marker() {
    if !require_user_scope_or_skip() {
        return;
    }
    let root = scratch("verified-bind");
    let data = root.join("data");
    let binary = fake_binary(&root, "grok", FAKE_GROK_REALISTIC);
    let prepared = match ensure_prepared(
        &data,
        "xai.grok",
        "2.0.21",
        "exe-v",
        &binary,
        Path::new("/usr/bin/bwrap"),
    )
    .unwrap()
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    let bind = wefton_execution_ports::linux_launch_inputs::LinuxBind {
        source_identity: prepared.source.to_string_lossy().into_owned(),
        source: prepared.source.clone(),
        destination: PathBuf::from("/state/.grok/runtime/hash"),
        access: wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
    };
    assert!(verified_prepared_payload_bind(&data, &bind));
    std::fs::write(
        data.join("prepared-runtimes/xai.grok/2.0.21/marker.json"),
        r#"{"schema":"4","runtime":"xai.grok","version":"2.0.21","binary_identity":"exe-v","empty":"false","guest_suffix":".grok/runtime/hash","verified":""}"#,
    )
    .unwrap();
    assert!(!verified_prepared_payload_bind(&data, &bind));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn prepared_store_bind_accepts_only_the_payload() {
    let root = PathBuf::from("/data");
    let bind = |source: &str, access| LinuxBind {
        source_identity: "store".into(),
        source: PathBuf::from(source),
        destination: "/var/lib/wefton-state/x".into(),
        access,
    };
    assert!(prepared_store_bind(
        &root,
        &bind(
            "/data/prepared-runtimes/github.copilot/1.0.127/payload",
            LinuxMountAccess::ReadOnly
        )
    ));
    // Writable, elsewhere, deeper, shallower, or escaped: refused.
    for (source, access) in [
        (
            "/data/prepared-runtimes/github.copilot/1.0.127/payload",
            LinuxMountAccess::ReadWrite,
        ),
        (
            "/data/prepared-runtimes/github.copilot/1.0.127/marker.json",
            LinuxMountAccess::ReadOnly,
        ),
        (
            "/data/prepared-runtimes/github.copilot/1.0.127/payload/blob",
            LinuxMountAccess::ReadOnly,
        ),
        (
            "/data/prepared-runtimes/github.copilot/payload",
            LinuxMountAccess::ReadOnly,
        ),
        (
            "/data/prepared-runtimes/../escape/payload",
            LinuxMountAccess::ReadOnly,
        ),
        ("/data/other/payload", LinuxMountAccess::ReadOnly),
        ("/elsewhere/payload", LinuxMountAccess::ReadOnly),
    ] {
        assert!(
            !prepared_store_bind(&root, &bind(source, access)),
            "{source}"
        );
    }
}

#[test]
fn real_iso_three_agents_prepare_one_copy() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("three");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_COPILOT);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..3 {
            workers.push(scope.spawn(|| {
                ensure_prepared(
                    &data,
                    "github.copilot",
                    "9.9.9",
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    &binary,
                    std::path::Path::new("/usr/bin/bwrap"),
                )
                .unwrap()
            }));
        }
        for worker in workers {
            assert!(matches!(worker.join().unwrap(), PrepareOutcome::Ready(_)));
        }
    });
    // One 1 MiB blob, not three: the lock serializes, the marker shares.
    let store = data.join("prepared-runtimes/github.copilot/9.9.9");
    let bytes = dir_bytes(&store.join("payload"));
    assert!(
        bytes > 1_000_000 && bytes < 1_500_000,
        "one copy on disk, got {bytes} bytes"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_binary_identity_change_reprepares() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("identity");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_COPILOT);
    ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    let marker = marker_json(&data.join("prepared-runtimes/github.copilot/9.9.9"));
    assert_eq!(
        marker["binary_identity"],
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_nonzero_exit_writes_no_marker_and_keeps_stderr() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("exit-status");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_FAILING);
    let error = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap_err();
    assert_eq!(error.reason, "runtime_prepare_failed");
    assert!(error.detail.contains("exit status: 3"), "{}", error.detail);
    assert!(
        error.detail.contains("broken stderr line"),
        "bounded stderr lands in the error text: {}",
        error.detail
    );
    assert!(
        !error.detail.contains("broken stdout line"),
        "stdout is not kept: {}",
        error.detail
    );
    let store = data.join("prepared-runtimes/github.copilot/9.9.9");
    assert!(
        !store.join("marker.json").exists(),
        "a failure writes no marker"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_three_failures_degrade_and_success_resets() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("degraded");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_FAILING);
    let bwrap = std::path::Path::new("/usr/bin/bwrap");
    for attempt in 1..=2 {
        let error = ensure_prepared(
            &data,
            "github.copilot",
            "9.9.9",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &binary,
            bwrap,
        )
        .unwrap_err();
        assert_eq!(error.reason, "runtime_prepare_failed", "attempt {attempt}");
    }
    match ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        bwrap,
    )
    .unwrap()
    {
        PrepareOutcome::Degraded {
            failures,
            reason,
            detail,
        } => {
            assert_eq!(failures, 3);
            assert_eq!(reason, "runtime_prepare_failed");
            assert!(detail.contains("exit status: 3"), "{detail}");
        }
        other => panic!("expected Degraded after 3 failures, got {other:?}"),
    }
    let failures: serde_json::Value = serde_json::from_slice(
        &std::fs::read(data.join("prepared-runtimes/github.copilot/9.9.9/failures.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(failures["failures"], 3);
    // A success resets the count: the binary heals, the next start is Ready.
    std::fs::write(&binary, FAKE_COPILOT).unwrap();
    let outcome = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        bwrap,
    )
    .unwrap();
    assert!(matches!(outcome, PrepareOutcome::Ready(_)));
    assert!(
        !data
            .join("prepared-runtimes/github.copilot/9.9.9/failures.json")
            .exists(),
        "success clears the failure count"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_unanswered_initialize_is_a_failure_without_marker() {
    if !require_user_scope_or_skip() {
        return;
    }

    // The stand-in unpacks but never answers: not ready (the answer
    // must arrive before stdin closes), no marker either way.
    let dir = scratch("silent");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "grok", FAKE_SILENT);
    let error = ensure_prepared(
        &data,
        "xai.grok",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap_err();
    assert_eq!(error.reason, "runtime_prepare_failed");
    assert!(
        error.detail.contains("without an initialize answer"),
        "{}",
        error.detail
    );
    assert!(
        !data
            .join("prepared-runtimes/xai.grok/9.9.9/marker.json")
            .exists(),
        "a failure writes no marker"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn markers_without_schema_are_not_trusted() {
    // Rounds 1 and 2 wrote markers without a schema: ignored, the
    // version prepares again (here the binary is gone, so the retry
    // fails instead of resolving the stale marker).
    let dir = scratch("schema");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_COPILOT);
    let store = data.join("prepared-runtimes/github.copilot/9.9.9");
    std::fs::create_dir_all(store.join("payload")).unwrap();
    std::fs::write(
        store.join("marker.json"),
        r#"{"runtime":"github.copilot","version":"9.9.9","binary_identity":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","empty":"false","guest_suffix":".","verified":"tree:0:0"}"#,
    )
    .unwrap();
    std::fs::remove_file(&binary).unwrap();
    let error = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap_err();
    assert_eq!(error.reason, "runtime_prepare_failed");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_stale_lock_is_broken() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("stale");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "copilot", FAKE_COPILOT);
    let store = data.join("prepared-runtimes/github.copilot/9.9.9");
    std::fs::create_dir_all(store.join("lock")).unwrap();
    let mut holder = std::fs::File::create(store.join("lock/holder.json")).unwrap();
    holder.write_all(br#"{"pid":1,"started":1}"#).unwrap();
    drop(holder);
    let outcome = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    assert!(matches!(outcome, PrepareOutcome::Ready(_)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_a_partial_unpack_is_never_recorded_as_empty() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("partial");
    let data = dir.join("data");
    // A payload folder without the mark that says it is complete.
    let script = FAKE_COPILOT.replace(".extraction-complete", ".half-done");
    let binary = fake_binary(&dir, "copilot", &script);
    let outcome = ensure_prepared(
        &data,
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    );
    assert!(outcome.is_err(), "{outcome:?}");
    let store = data.join("prepared-runtimes/github.copilot/9.9.9");
    assert!(!store.join("marker.json").exists(), "nothing is recorded");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The preparation runs under the same syscall filter as every sandbox: the
/// stand-in unpacks only when all three key calls are refused.
#[cfg(target_arch = "x86_64")]
#[test]
fn real_iso_keyring_preparation_refuses_the_key_calls() {
    if !require_user_scope_or_skip() {
        return;
    }

    let dir = scratch("keys");
    let script = r#"#!/usr/bin/python3
CHECK
import os
pkg = os.environ["HOME"] + "/.cache/copilot/pkg/linux-x64/9.9.9"
os.makedirs(pkg)
open(pkg + "/.extraction-complete", "w").write("complete")
open(pkg + "/blob.bin", "wb").write(bytes(1048576))
print("GitHub Copilot CLI 9.9.9.")
"#
    .replace(
        "CHECK\n",
        r#"import ctypes, sys
libc = ctypes.CDLL(None, use_errno=True)
def refused(number, *args):
    ctypes.set_errno(0)
    return libc.syscall(number, *args) < 0 and ctypes.get_errno() == 1
# add_key, request_key and keyctl on x86_64: EPERM inside every sandbox.
if not (refused(250, 0, -3, 0) and refused(248, b"user", 0, 0, 0, -3)
        and refused(249, b"user", b"wefton-probe-absent", 0, 0)):
    sys.exit(3)
"#,
    );
    let binary = fake_binary(&dir, "copilot", &script);
    let outcome = ensure_prepared(
        &dir.join("data"),
        "github.copilot",
        "9.9.9",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        &binary,
        std::path::Path::new("/usr/bin/bwrap"),
    );
    assert!(
        matches!(outcome, Ok(PrepareOutcome::Ready(_))),
        "{outcome:?}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

const FAKE_GROK_REALISTIC: &str = r#"#!/usr/bin/python3
import hashlib, os, subprocess, sys

if len(sys.argv) < 2 or sys.argv[1] != "agent":
    sys.exit(0)

home = os.environ["HOME"]
rt_root = os.path.join(home, ".grok", "runtime")
os.makedirs(rt_root, exist_ok=True)
h = "realishhash"
open(os.path.join(rt_root, f".lock-{h}"), "a").close()
open(os.path.join(rt_root, f".host-{h}@linux"), "a").close()
target = os.path.join(rt_root, h)
stamp = os.path.join(target, ".unpacked")

def matches_unpacked():
    if not os.path.isfile(stamp):
        return False
    with open(stamp, "r", encoding="utf-8") as fh:
        lines = [line.strip() for line in fh if line.strip()]
    if not lines:
        return False
    for line in lines:
        size_s, mtime_s, rel = line.split(" ", 2)
        p = os.path.join(target, rel)
        try:
            st = os.lstat(p)
        except OSError:
            return False
        if st.st_size != int(size_s) or st.st_mtime_ns != int(mtime_s):
            return False
    return True

def unpack():
    if os.path.exists(target):
        try:
            os.rename(target, target + ".stale")
        except OSError as exc:
            sys.stderr.write(
                f"grok: unpack Grok's background service in {rt_root}: "
                f"set aside the stale {target}: {exc.strerror} (os error {exc.errno})\n"
            )
            sys.exit(1)
    os.makedirs(os.path.join(target, "sub"), exist_ok=True)
    os.makedirs(os.path.join(target, "cursor-worker"), exist_ok=True)
    with open(os.path.join(target, "a.txt"), "w") as fh:
        fh.write("hello\n")
    with open(os.path.join(target, "sub", "b.txt"), "w") as fh:
        fh.write("world\n")
    with open(os.path.join(target, "cursor-worker", ".npmrc"), "w") as fh:
        fh.write("ignore-scripts=true\n")
    svc = os.path.join(target, "service.sh")
    with open(svc, "w") as fh:
        fh.write(
            '#!/bin/sh\n'
            'IFS= read -r line\n'
            'echo \'{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"_meta":{"agentVersion":"2.0.21-standin"}}}\'\n'
        )
    os.chmod(svc, 0o755)
    rels = ["a.txt", "sub/b.txt", "cursor-worker/.npmrc", "service.sh"]
    with open(os.path.join(target, "SHA256SUMS"), "w") as sums:
        for rel in rels:
            with open(os.path.join(target, rel), "rb") as rf:
                d = hashlib.sha256(rf.read()).hexdigest()
            sums.write(f"{d}  ./{rel}\n")
    with open(stamp, "w") as sf:
        for rel in rels:
            st = os.lstat(os.path.join(target, rel))
            sf.write(f"{st.st_size} {st.st_mtime_ns} {rel}\n")

if not matches_unpacked():
    unpack()

os.execv(os.path.join(target, "service.sh"), [os.path.join(target, "service.sh")])
"#;

fn run_grok_initialize_in_sandbox(
    binary: &Path,
    prepared: &super::runtime_prepared::Prepared,
    home: &Path,
    work: &Path,
) -> std::process::Output {
    let lock = crate::run_lease_sync::start_installed(&crate::run_lease_sync::InstalledStart {
        data_dir: home.parent().unwrap().to_path_buf(),
        runtime: "xai.grok".into(),
        install: "host-fixture".into(),
    })
    .expect("the install's shared lock");
    let scope = super::bwrap_launch::Scope::detect(
        super::bwrap_launch::ScopeLimits::probe(),
        std::time::Duration::from_secs(30),
    )
    .expect("the user scope of the sandbox");
    let mut cmd = crate::reviewed_sandbox::command_scoped(
        &crate::reviewed_sandbox::ReviewedLaunch {
            bwrap: Path::new("/usr/bin/bwrap"),
            binary,
            guest_exe: "/opt/tool",
            argv: &["agent", "--no-leader", "stdio"],
            env: &[("GROK_DISABLE_AUTOUPDATER", "1")],
            home_src: Some(home),
            home_guest: "/var/lib/wefton-state",
            work_src: Some(work),
            chdir: "/work",
            payload: Some((&prepared.source, &prepared.guest_suffix)),
            networked: false,
        },
        &scope,
        &lock,
    )
    .expect("reviewed sandbox command");
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawn sandbox");
    let mut stdin = child.take_stdin().unwrap();
    stdin
        .write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{},\"clientInfo\":{\"name\":\"wefton-test\",\"version\":\"1\"}}}\n",
        )
        .unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

#[test]
fn real_iso_grok_prepare_preserves_mtimes_and_starts_in_ro_turn_sandbox() {
    if !require_user_scope_or_skip() {
        return;
    }
    let dir = scratch("grok-mtime-ok");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "grok", FAKE_GROK_REALISTIC);
    let prepared = match ensure_prepared(
        &data,
        "xai.grok",
        "2.0.21",
        "exe-realish",
        &binary,
        Path::new("/usr/bin/bwrap"),
    )
    .unwrap()
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    let marker = marker_json(&data.join("prepared-runtimes/xai.grok/2.0.21"));
    assert_eq!(marker["schema"], "4");
    let home = dir.join("turn-home");
    let work = dir.join("turn-work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let out = run_grok_initialize_in_sandbox(&binary, &prepared, &home, &work);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["id"], 1);
    assert_eq!(reply["result"]["protocolVersion"], 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[allow(unsafe_code)]
#[test]
fn real_iso_grok_standin_rejects_mangled_mtime_on_ro_mount() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    if !require_user_scope_or_skip() {
        return;
    }
    let dir = scratch("grok-mtime-bad");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "grok", FAKE_GROK_REALISTIC);
    let prepared = match ensure_prepared(
        &data,
        "xai.grok",
        "2.0.21",
        "exe-realish",
        &binary,
        Path::new("/usr/bin/bwrap"),
    )
    .unwrap()
    {
        PrepareOutcome::Ready(prepared) => prepared,
        other => panic!("expected Ready, got {other:?}"),
    };
    let a = prepared.source.join("a.txt");
    let c_a = CString::new(a.as_os_str().as_bytes()).unwrap();
    let times = [
        libc::timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 123,
        },
        libc::timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 123,
        },
    ];
    assert_eq!(
        unsafe { libc::utimensat(libc::AT_FDCWD, c_a.as_ptr(), times.as_ptr(), 0) },
        0
    );
    let home = dir.join("turn-home");
    let work = dir.join("turn-work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let out = run_grok_initialize_in_sandbox(&binary, &prepared, &home, &work);
    assert!(!out.status.success(), "mangled mtime must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("busy") || stderr.contains("Read-only"),
        "stderr={stderr}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn real_iso_schema_3_marker_reprepares_to_schema_4() {
    if !require_user_scope_or_skip() {
        return;
    }
    let dir = scratch("schema-3");
    let data = dir.join("data");
    let binary = fake_binary(&dir, "grok", FAKE_GROK);
    let store = data.join("prepared-runtimes/xai.grok/2.0.21");
    std::fs::create_dir_all(store.join("payload")).unwrap();
    std::fs::write(
        store.join("marker.json"),
        r#"{"schema":"3","runtime":"xai.grok","version":"2.0.21","binary_identity":"exe-1","empty":"false","guest_suffix":".grok/runtime/stale","verified":"sha256sums:1"}"#,
    )
    .unwrap();
    let outcome = ensure_prepared(
        &data,
        "xai.grok",
        "2.0.21",
        "exe-1",
        &binary,
        Path::new("/usr/bin/bwrap"),
    )
    .unwrap();
    assert!(matches!(outcome, PrepareOutcome::Ready(_)));
    let marker = marker_json(&store);
    assert_eq!(marker["schema"], "4");
    assert_eq!(marker["guest_suffix"], ".grok/runtime/fakehash");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The prepare trigger holds no fd-limit guard at all anymore
/// (nothing raises a limit, so nothing must lower one): the trigger
/// dialogue runs without touching any process limit, and concurrent
/// disk looks run whole beside it.
#[test]
fn prepare_trigger_changes_no_process_limit() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/runtime_prepared.rs"),
    )
    .unwrap();
    assert!(
        !src.contains("lowered_fd_limit_for_spawn"),
        "run_trigger still holds a lowered fd guard"
    );
    assert!(
        !src.contains("setrlimit"),
        "run_trigger still changes a process limit"
    );
}
