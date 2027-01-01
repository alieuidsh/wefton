//! Sandbox limits part 1, red first: the runtime's own version and catalog
//! probes run in scoped sandboxes. A sleepy stand-in runtime makes the
//! probes live long enough to read their cgroup limits from /sys/fs/cgroup
//! while `runtime community add` runs through the installed binary.
#![cfg(target_os = "linux")]

use crate::sandbox_limits_cgroup as cg;
use std::collections::BTreeSet;
use std::fs;
use std::process::Child;
use std::time::{Duration, Instant};

const DEMO: &str = include_str!("fixtures/acp_demo.json");

fn digest_bytes(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Fixture {
    _temp: tempfile::TempDir,
    dir: std::path::PathBuf,
    home: std::path::PathBuf,
    data: std::path::PathBuf,
    bin: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let home = dir.join("home");
        let data = dir.join("data");
        for path in [&home, &data, &home.join(".demo")] {
            fs::create_dir(path).unwrap();
        }
        // The probed binary is a copy of the real fake: `community add`
        // snapshots it with exec permission and runs it in the sandbox,
        // while the pinned file stays pure data (staged read-only, never
        // executed). The observation window comes from the manifest below:
        // the fake sleeps through a real `sleep` child before printing its
        // version, so both the probe bwrap and the sleep sit in the scope.
        let bin = dir.join("demo");
        fs::copy(env!("CARGO_BIN_EXE_wefton-fake-acp"), &bin).unwrap();
        fs::write(dir.join("demo.bundle"), "bundle").unwrap();
        Self {
            _temp: temp,
            dir,
            home,
            data,
            bin,
        }
    }

    fn spawn_add(&self) -> Child {
        let bin = &self.bin;
        let path = self.dir.join("demo.json");
        // The observation window: the fake sleeps through a real `sleep`
        // child before printing its version (about twenty 100ms samples),
        // well under the probe's own timeout. Flows into the sandbox
        // through the manifest launch env, like every probe variable.
        let mut manifest: serde_json::Value = serde_json::from_str(DEMO).unwrap();
        manifest["launch"]["env"] = serde_json::json!({"FAKE_ACP_VERSION_SLEEP": "2"});
        fs::write(&path, serde_json::to_string(&manifest).unwrap()).unwrap();
        let mut cmd = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", "en")
            .current_dir(&self.dir)
            .args([
                "runtime",
                "community",
                "add",
                "--manifest",
                path.to_str().unwrap(),
                "--runtime-binary",
                bin.to_str().unwrap(),
                "--pin-sha256",
                &digest_bytes(&fs::read(bin).unwrap()),
                "--accept-unverified",
                "--actor",
                "human:tester",
                "--json",
                "--data-dir",
            ])
            .arg(&self.data)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        cmd.spawn().unwrap()
    }
}

/// All descendants of `root`, by parent pid walk.
fn descendants(root: u32) -> Vec<u32> {
    let mut children: std::collections::BTreeMap<u32, Vec<u32>> = Default::default();
    let mut all = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return all;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Ok(ppid) = stat.split_whitespace().nth(3).unwrap_or("0").parse::<u32>() else {
            continue;
        };
        children.entry(ppid).or_default().push(pid);
        all.push(pid);
    }
    let _ = all;
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen = BTreeSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(kids) = children.get(&pid) {
            for kid in kids {
                out.push(*kid);
                stack.push(*kid);
            }
        }
    }
    out
}

fn comm_of(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[test]
fn real_iso_sandbox_limits_runtime_probes_run_in_scoped_sandboxes() {
    if cg::skip_unmapped_root() || !cg::real_scoped_bwrap_or_skip("runtime probe") {
        eprintln!("SKIP: requires a usable user scope and mapped root");
        return;
    }
    struct KillOnDrop(Option<Child>);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let fixture = Fixture::new();
    let mut guard = KillOnDrop(Some(fixture.spawn_add()));
    let child = guard.0.as_mut().unwrap();
    let root = child.id();
    let end = Instant::now() + Duration::from_secs(120);
    let mut checked_bwrap = 0usize;
    let mut checked_sleep = 0usize;
    // Sample the whole add: every bwrap below it and every stand-in sleep
    // must sit in a sandbox scope with limits. A probe that exits between
    // the listing and the limit read proves nothing either way and is
    // skipped; a live one that fails the asserts fails the test, and the
    // final success assert below catches a probe that never ran at all.
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            panic!("community add did not finish in time");
        }
        for pid in descendants(root) {
            let stand_in = match comm_of(pid).as_str() {
                "bwrap" => false,
                "sleep" => true,
                _ => continue,
            };
            let what = if stand_in {
                "runtime probe stand-in"
            } else {
                "runtime probe bwrap"
            };
            let outcome = std::panic::catch_unwind(|| {
                cg::assert_own_scope(pid, what);
                cg::assert_scoped(pid, what);
            });
            match outcome {
                Ok(()) => {}
                Err(payload) => {
                    let gone = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
                        .is_ok_and(|cgroup| cgroup.contains("(deleted)"));
                    if !gone {
                        std::panic::resume_unwind(payload);
                    }
                    continue;
                }
            }
            if stand_in {
                checked_sleep += 1;
            } else {
                checked_bwrap += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let output = guard.0.take().unwrap().wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "community add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        checked_bwrap > 0,
        "no probe bwrap was ever observed below the add"
    );
    assert!(
        checked_sleep > 0,
        "no stand-in sleep was ever observed below the add"
    );
}
