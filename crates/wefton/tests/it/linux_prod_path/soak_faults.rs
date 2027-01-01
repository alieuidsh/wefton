//! A full disk, a read-only data folder, a jumping clock, a long sleep (SOAK).
//!
//! The disk is full at the syscall level (writes fail with EFBIG under a
//! tiny RLIMIT_FSIZE); the data folder goes read-only and back; the clock
//! jumps as backdated and future-dated records plus shifted lease heartbeats;
//! sleep is a real idle stretch with cpu measurement. In every case the
//! system must fail cleanly and work again right after.

use super::soak_common::*;
use super::*;
use std::time::Duration;

struct Fault {
    _folders: [tempfile::TempDir; 3],
    home: PathBuf,
    root: PathBuf,
    lead: Option<String>,
}

/// A fault that starts a runner stops it again on the way out, panics
/// included: a killed test must not leave a daemon behind.
impl Drop for Fault {
    fn drop(&mut self) {
        let Some(lead) = &self.lead else {
            return;
        };
        let _ = command_quiet(
            &self.root,
            &self.home,
            &[
                "runner",
                "stop",
                "--project",
                PROJECT,
                "--actor",
                &format!("agent:{lead}"),
            ],
        );
    }
}

fn setup() -> Fault {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let folders = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let [root, home, person] = folders
        .each_ref()
        .map(|folder| folder.path().canonicalize().unwrap());
    let workspace = person.join("repo");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("notes.txt"), "soak\n").unwrap();
    local_git(&workspace, &["init", "-q", "-b", "main"]);
    local_git(&workspace, &["add", "-A"]);
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    local_git(
        &workspace,
        &[&who[..], &["commit", "-qm", "start"]].concat(),
    );
    seed(&root, &workspace, &bwrap, true);
    let mut services = compose(&root);
    services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text("ACKNOWLEDGED"));
            Ok(None)
        })
        .unwrap();
    close(&mut services);
    Fault {
        _folders: folders,
        home,
        root,
        lead: None,
    }
}

fn brief(fault: &Fault, tag: &str) -> PathBuf {
    let path = fault.root.join(format!("brief-fault-{tag}.md"));
    fs::write(
        &path,
        format!("TIER: T1\nGOAL: Soak fault task {tag}.\nCHECKS: it completes.\nLIMITS: none.\nREPORT: done.\n"),
    )
    .unwrap();
    path
}

/// Writes fail like on a full disk: tiny RLIMIT_FSIZE, SIGXFSZ ignored so
/// the failures surface as errors instead of a signal death.
const FILL_WRAPPER: &str = r#"
import os, resource, signal, sys
signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
resource.setrlimit(resource.RLIMIT_FSIZE, (4096, 4096))
os.execvp(sys.argv[1], sys.argv[1:])
"#;

#[test]
fn real_iso_soak_fault_write_fails() {
    let fault = setup();
    // Grow the audit log past the 4 KiB file cap so every append fails.
    for index in 0..20 {
        let brief = brief(&fault, &format!("pad-{index}"));
        must(
            &fault.root,
            &fault.home,
            &[
                "task",
                "create",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
                "--brief-file",
                brief.to_str().unwrap(),
                "--request-id",
                &format!("soak-fault-pad-{index}"),
            ],
        );
    }
    assert!(
        fs::metadata(fault.root.join("audit.log")).unwrap().len() > 4096,
        "audit log must exceed the fault cap"
    );
    let brief = brief(&fault, "full");
    let denied = std::process::Command::new("python3")
        .args(["-c", FILL_WRAPPER, env!("CARGO_BIN_EXE_wefton")])
        .args([
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "soak-fault-full",
            "--data-dir",
            fault.root.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", fault.home.to_str().unwrap())
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_LANG", "en")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        !denied.status.success(),
        "writes must fail under the fault cap"
    );
    assert!(
        !denied.stderr.is_empty(),
        "the failure must say what went wrong"
    );
    eprintln!(
        "soak fault full-disk: {}",
        String::from_utf8_lossy(&denied.stderr)
            .lines()
            .next()
            .unwrap_or("")
    );
    // The disk is back: the same create works, the store is consistent.
    let out = must(
        &fault.root,
        &fault.home,
        &[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "soak-fault-full",
        ],
    );
    assert!(!id_in(&out, "task_").is_empty());
    must(&fault.root, &fault.home, &["status"]);
    assert_no_wefton_left(&fault.root);
}

/// Everything under the data folder loses write permission, then gets it back.
struct PermGuard<'a> {
    root: &'a Path,
}

impl Drop for PermGuard<'_> {
    fn drop(&mut self) {
        restore_write(self.root);
    }
}

fn set_write(path: &Path, on: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mut stack = vec![path.to_path_buf()];
    while let Some(top) = stack.pop() {
        if let Ok(meta) = fs::symlink_metadata(&top) {
            // A link is left alone: chmod would follow it out of the tree.
            if !meta.file_type().is_symlink() {
                let mut mode = meta.permissions().mode();
                if on {
                    mode |= 0o200;
                } else {
                    mode &= !0o222;
                }
                let _ = fs::set_permissions(&top, fs::Permissions::from_mode(mode));
            }
            if meta.is_dir()
                && !meta.file_type().is_symlink()
                && let Ok(entries) = fs::read_dir(&top)
            {
                for entry in entries.flatten() {
                    stack.push(entry.path());
                }
            }
        }
    }
}

fn restore_write(path: &Path) {
    set_write(path, true);
}

#[test]
fn real_iso_soak_fault_read_only() {
    let fault = setup();
    let _guard = PermGuard { root: &fault.root };
    set_write(&fault.root, false);
    // The brief itself lives outside the frozen tree.
    let outside = std::env::temp_dir().join(format!("soak-ro-{}.md", std::process::id()));
    fs::write(
        &outside,
        "TIER: T1\nGOAL: read-only probe.\nCHECKS: none.\nLIMITS: none.\nREPORT: none.\n",
    )
    .unwrap();
    let (ok, out) = command_quiet(
        &fault.root,
        &fault.home,
        &[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            outside.to_str().unwrap(),
            "--request-id",
            "soak-fault-ro",
        ],
    );
    assert!(!ok, "writes must fail on a read-only data folder: {out}");
    assert!(!out.is_empty(), "the failure must say what went wrong");
    eprintln!("soak fault read-only: {}", out.lines().next().unwrap_or(""));
    restore_write(&fault.root);
    let out = must(
        &fault.root,
        &fault.home,
        &[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            outside.to_str().unwrap(),
            "--request-id",
            "soak-fault-ro",
        ],
    );
    assert!(!id_in(&out, "task_").is_empty());
    must(&fault.root, &fault.home, &["status"]);
    let _ = fs::remove_file(&outside);
    assert_no_wefton_left(&fault.root);
}

fn rfc3339_days(now: std::time::SystemTime, days: i64) -> String {
    let shifted = if days >= 0 {
        now + Duration::from_secs(days as u64 * 86_400)
    } else {
        now - Duration::from_secs((-days) as u64 * 86_400)
    };
    let millis = shifted
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |span| span.as_millis().min(i64::MAX as u128) as i64);
    let days = millis.div_euclid(86_400_000);
    let rem = millis.rem_euclid(86_400_000);
    let seconds = (rem / 1000) as u64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        (rem % 1000) as u64,
    )
}

/// The clock jumps a day back and forth: old rows are pruned, future rows are
/// kept (no mass delete), and the system works right after.
#[test]
fn real_iso_soak_fault_clock_jump() {
    let fault = setup();
    seed_retention(&fault.root, &fault.home, PROJECT);
    let now = std::time::SystemTime::now();
    let old = rfc3339_days(now, -30);
    let future = rfc3339_days(now, 2);
    let mut services = compose(&fault.root);
    let state = services.state_inputs().unwrap().state.clone();
    let project = state.project_store(PROJECT).unwrap();
    for (id, stamp) in [("task-old", &old), ("task-future", &future)] {
        project
            .insert(
                "tasks",
                &wefton_state_ports::store::InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("state".into(), text("DONE")),
                        ("updatedAt".into(), text(stamp)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    close(&mut services);
    must(
        &fault.root,
        &fault.home,
        &["maintenance", "--project", PROJECT, "--actor", "human:test"],
    );
    let tasks = rows(&fault.root, PROJECT, "tasks");
    assert!(
        tasks.iter().all(|row| row["id"] != "task-old"),
        "old task survives maintenance"
    );
    assert!(
        tasks.iter().any(|row| row["id"] == "task-future"),
        "future task pruned by a forward jump"
    );
    let brief = brief(&fault, "jump");
    let out = must(
        &fault.root,
        &fault.home,
        &[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "soak-fault-jump",
        ],
    );
    assert!(!id_in(&out, "task_").is_empty());
    assert_no_wefton_left(&fault.root);
}

/// The machine sleeps: an idle runner burns near zero cpu, and a lease that
/// expired during the sleep is taken over cleanly on wake.
#[test]
fn real_iso_soak_fault_sleep() {
    let mut fault = setup();
    let reference_work = super::soak_sampler::cpu_work_ns().expect("baseline CPU work");
    let agents = spawn_agents(&fault.root, &fault.home, PROJECT);
    fault.lead = Some(agents.lead.clone());
    runner_start(&fault.root, &fault.home, PROJECT, &agents.lead);
    // Keep startup out of the measurement and average over many rounds.
    // Hold one proc handle so a replacement PID cannot count as this runner.
    use std::io::{Read, Seek};
    let pid = holder_pid(&fault.root, PROJECT).expect("runner has a holder");
    assert!(pid > 1, "runner PID must name the child");
    let mut stat = fs::File::open(format!("/proc/{pid}/stat")).expect("open runner stat");
    let mut observe = || {
        stat.rewind().expect("rewind runner stat");
        let mut line = String::new();
        (&mut stat)
            .take(4096)
            .read_to_string(&mut line)
            .expect("read runner stat");
        let state = line
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next());
        assert!(
            !matches!(state, None | Some('Z' | 'X' | 'x')),
            "runner left the observation"
        );
    };
    // Two completed rounds put the initial maintenance and the first
    // idle interval behind us. Keep measuring a whole minute after that.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let store = project_reader(&fault.root);
    loop {
        observe();
        let control = store
            .get("runner-control", PROJECT)
            .unwrap()
            .expect("holder");
        assert_eq!(control.fields["holder_pid"], number(u64::from(pid)));
        if matches!(control.fields.get("holder_rounds_done"),
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n >= 2)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "runner did not warm up: {control:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let cpu_before = wefton_cpu_ms(&fault.root);
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        observe();
        std::thread::sleep(Duration::from_secs(1));
    }
    observe();
    let cpu_ms = wefton_cpu_ms(&fault.root).saturating_sub(cpu_before);
    let observed = started.elapsed().as_secs_f64();
    let work = super::soak_sampler::cpu_work_ns().expect("measured CPU work");
    let correction = (work as f64 / reference_work as f64).clamp(1.0, 2.0);
    let per_hour = cpu_ms as f64 * 3_600.0 / observed / correction;
    eprintln!(
        "soak fault sleep: idle runner burns {cpu_ms} ms over {observed:.2} s (correction {correction:.2}, {per_hour:.0} ms/h)"
    );
    // A 1 s round here costs ten times the default 10 s cadence. A busy
    // loop would burn 3.6M ms/h; typical idle is 50-160 s/h depending on
    // the host (5-16 s/h at default cadence). The gate catches a busy
    // loop twelve times over; the exact number goes in the report.
    assert!(
        per_hour < 300_000.0,
        "idle runner burns too much: {per_hour:.0} ms/h"
    );
    // Eight hours pass on the wall with a live owner: a contender is
    // refused cleanly and the owner's heartbeat resumes after the gap.
    use wefton_state_ports::store::object_lease::ObjectLeasePort;
    let leases = wefton::store_lease::open_store_lease_service(&fault.root);
    let held = leases.take("soak-sleep").unwrap();
    let record = fault.root.join("object-leases/soak-sleep.lease");
    let shift = |heartbeat_ms: u64, pid: Option<u32>| {
        let mut lease: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
        lease["heartbeat_ms"] = heartbeat_ms.into();
        if let Some(pid) = pid {
            lease["pid"] = pid.into();
        }
        fs::write(&record, serde_json::to_string(&lease).unwrap()).unwrap();
    };
    let heartbeat: u64 = serde_json::from_str::<serde_json::Value>(
        &fs::read_to_string(&record).unwrap(),
    )
    .unwrap()["heartbeat_ms"]
        .as_u64()
        .unwrap();
    shift(heartbeat - 8 * 3_600_000, None);
    let leases2 = wefton::store_lease::open_store_lease_service(&fault.root);
    assert!(leases2.take("soak-sleep").is_err(), "live owner evicted");
    held.heartbeat().unwrap();
    drop(held);
    // The owner died during the sleep: the contender takes over on wake.
    shift(heartbeat - 8 * 3_600_000, Some(u32::MAX));
    let _wake = leases2.take("soak-sleep").unwrap();
    drop(_wake);
    // And back: a heartbeat from the future stays live, nothing corrupts.
    shift(heartbeat + 8 * 3_600_000, Some(u32::MAX));
    assert!(
        leases2.take("soak-sleep").is_err(),
        "future lease taken over"
    );
    runner_stop(&fault.root, &fault.home, PROJECT, &agents.lead);
    must(&fault.root, &fault.home, &["status"]);
    assert_no_wefton_left(&fault.root);
}
