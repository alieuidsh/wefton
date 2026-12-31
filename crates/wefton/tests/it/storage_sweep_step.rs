//! Pinned crash-leftover sweep (SOAK B): every removal below `tmp/`
//! and `logs/verify/` goes through file descriptors, never through path
//! strings. The sweep only deletes names wefton itself writes, judges the
//! opened file, and re-compares device and inode directly before
//! `unlinkat`. A link in any component leaves that branch alone and names
//! it once; a file of a living run stays whatever its age.
#![cfg(target_os = "linux")]

use super::dg_msglog_step::{
    Fixture, PROJECT, days, field, record_check_log, retention_limits, u64_field,
};
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::JsonValue as V;

struct Holder(std::process::Child);

impl Drop for Holder {
    fn drop(&mut self) {
        if self.0.id() > 1 {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait_for_holder(holder: &mut Holder) {
    use std::io::BufRead;
    let stdout = holder.0.stdout.take().expect("holder stdout");
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = std::io::BufReader::new(stdout).read_line(&mut line);
        let _ = send.send((result, line));
    });
    let (result, line) = recv
        .recv_timeout(Duration::from_secs(60))
        .expect("holder did not report readiness");
    result.expect("read holder readiness");
    assert_eq!(line.trim(), "ready");
}

#[test]
fn soak_storage_step_sweep_leaves_a_linked_logs_folder() {
    // `data/logs` is a link to an outside folder holding an old owned
    // file. The old code followed the intermediate link, enumerated the
    // outside folder and removed the file; the pinned sweep leaves the
    // branch alone and names it once.
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let outside = tempfile::Builder::new()
        .prefix("soak-outside-")
        .tempdir()
        .unwrap();
    let verify = outside.path().join("verify");
    std::fs::create_dir_all(&verify).unwrap();
    let precious = verify.join("check-9.log");
    std::fs::write(&precious, b"do not touch").unwrap();
    let logs = fixture.dir.join("logs");
    if logs.exists() {
        std::fs::remove_dir_all(&logs).unwrap();
    }
    std::os::unix::fs::symlink(outside.path(), &logs).unwrap();
    // A stale entry elsewhere proves the sweep ran.
    let stale_tmp = fixture.dir.join("tmp/wefton-owed-stale");
    std::fs::create_dir_all(&stale_tmp).unwrap();
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 1, "{files:?}");
    let skipped = field(files, "skipped");
    assert!(
        matches!(skipped, V::String(note) if note.contains("logs/verify is a symlink")),
        "{files:?}"
    );
    assert!(!stale_tmp.exists());
    assert!(precious.exists());
    assert!(std::fs::read(&precious).unwrap() == b"do not touch");
}

#[test]
fn soak_storage_step_sweep_survives_a_link_flipped_mid_run() {
    // `logs` flips between a real folder and a link
    // to an outside folder for the whole sweep, with no timing coordination.
    // Every interleave keeps the outside file: the sweep judges opened
    // files and re-compares device and inode directly before `unlinkat`.
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let outside = tempfile::Builder::new()
        .prefix("soak-outside-")
        .tempdir()
        .unwrap();
    let outside_verify = outside.path().join("verify");
    std::fs::create_dir_all(&outside_verify).unwrap();
    // An allowed, old, owned name outside: a path-string sweep deletes it
    // whenever the link is in place at its single look.
    let precious = outside_verify.join("check-9.log");
    std::fs::write(&precious, b"do not touch").unwrap();
    let real = fixture.dir.join("logs.real");
    std::fs::create_dir_all(real.join("verify")).unwrap();
    let ours = real.join("verify").join("check-old.log");
    std::fs::write(&ours, b"old check output").unwrap();
    record_check_log(&fixture, "task-9", "check-old", &ours);
    record_check_log(&fixture, "task-8", "check-9", &precious);
    // Enough stale entries that the sweep spans the whole flip window.
    let tmp = fixture.dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    for index in 0..400 {
        std::fs::create_dir_all(tmp.join(format!("wefton-owed-stale-{index}"))).unwrap();
    }
    let logs = fixture.dir.join("logs");
    std::fs::rename(real.join("verify"), logs.join("verify")).unwrap_or_else(|_| {
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::rename(real.join("verify"), logs.join("verify")).unwrap();
    });
    let _ = std::fs::remove_dir_all(&real);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flipper = {
        let stop = stop.clone();
        let dir = fixture.dir.clone();
        let outside = outside.path().to_path_buf();
        std::thread::spawn(move || {
            let mut linked = false;
            // Biased to the link: a path-string sweep almost surely looks
            // while the outside folder is in place.
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let logs = dir.join("logs");
                if linked {
                    let _ = std::fs::remove_file(&logs);
                    let _ = std::fs::rename(dir.join("logs.saved"), &logs);
                } else {
                    let _ = std::fs::rename(&logs, dir.join("logs.saved"));
                    let _ = std::os::unix::fs::symlink(&outside, &logs);
                }
                linked = !linked;
                if linked {
                    for _ in 0..50 {
                        std::thread::yield_now();
                    }
                }
            }
            let logs = dir.join("logs");
            let _ = std::fs::remove_file(&logs);
            let _ = std::fs::rename(dir.join("logs.saved"), &logs);
            let _ = std::fs::remove_file(dir.join("logs.saved"));
        })
    };
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = flipper.join();
    assert!(outcome.ok, "{:?}", outcome.fields);
    // Whatever the interleave, nothing outside changed. Our own old log is
    // either gone (swept while real) or named as skipped (swept while
    // linked); both are the safe answer.
    assert!(precious.exists(), "{:?}", outcome.fields);
    assert!(std::fs::read(&precious).unwrap() == b"do not touch");
    if ours.exists() {
        let files = outcome
            .fields
            .get("files")
            .expect("storage step reports files");
        let skipped = field(files, "skipped");
        assert!(
            matches!(skipped, V::String(note) if note.contains("logs/verify")),
            "our log stayed but no branch was named: {files:?}"
        );
    }
}

#[test]
fn soak_storage_step_sweep_keeps_a_hard_link() {
    // A link count of 2 stays, whatever its age. Removing one name of
    // a shared file is not ours to do.
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let shared = fixture.dir.join("logs/verify/check-hard.log");
    std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
    std::fs::write(&shared, b"shared").unwrap();
    let twin = fixture.dir.join("twin.log");
    std::fs::hard_link(&shared, &twin).unwrap();
    record_check_log(&fixture, "task-hard", "check-hard", &shared);
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 0, "{files:?}");
    assert!(shared.exists() && twin.exists());
    assert!(std::fs::read(&shared).unwrap() == b"shared");
}

#[test]
fn soak_storage_step_sweep_keeps_a_foreign_notes_log() {
    // `notes.log` matches `*.log` but no run record names it: it stays and
    // is not even counted as ours, while the recorded check log goes.
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let foreign = fixture.dir.join("logs/verify/notes.log");
    std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    std::fs::write(&foreign, b"not ours").unwrap();
    let ours = fixture.dir.join("logs/verify/check-2.log");
    std::fs::write(&ours, b"old check output").unwrap();
    record_check_log(&fixture, "task-2", "check-2", &ours);
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 1, "{files:?}");
    assert_eq!(u64_field(files, "foreign"), 1, "{files:?}");
    assert!(!ours.exists());
    assert!(foreign.exists());
    assert!(std::fs::read(&foreign).unwrap() == b"not ours");
}

#[test]
fn soak_storage_step_sweep_keeps_a_locked_live_file() {
    // A file of a living run stays, whatever its age: its lock is held.
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let live = fixture.dir.join("logs/verify/check-live.log");
    std::fs::create_dir_all(live.parent().unwrap()).unwrap();
    std::fs::write(&live, b"live check output").unwrap();
    record_check_log(&fixture, "task-live", "check-live", &live);
    // The holder names no data-folder path, so only the held lock (not the
    // open-file scan) can keep this file.
    let mut holder = Holder(std::process::Command::new("python3")
        .args([
            "-c",
            "import fcntl, time, sys; f = open(sys.argv[1]); fcntl.flock(f, fcntl.LOCK_EX); print('ready', flush=True); time.sleep(3600)",
            "check-live.log",
        ])
        .current_dir(live.parent().unwrap())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap());
    assert!(holder.0.id() > 1);
    wait_for_holder(&mut holder);
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    drop(holder);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 0, "{files:?}");
    assert!(live.exists());
    assert!(std::fs::read(&live).unwrap() == b"live check output");
}

#[test]
fn soak_storage_step_sweep_keeps_a_file_open_in_a_live_run() {
    // A file of a living run stays, whatever its age: its run record is
    // open in a live process of this run (its command line names the data
    // folder). The holder carries the fixture folder in its own argv.
    let now = SystemTime::now();
    let limits = retention_limits(&[("run_log_days", days(14)), ("temp_days", days(7))]);
    let fixture = Fixture::new(limits, vec![]);
    let live = fixture.dir.join("logs/verify/check-open.log");
    std::fs::create_dir_all(live.parent().unwrap()).unwrap();
    std::fs::write(&live, b"live check output").unwrap();
    record_check_log(&fixture, "task-open", "check-open", &live);
    let marker = fixture.dir.to_string_lossy().into_owned();
    let mut holder = Holder(std::process::Command::new("python3")
        .args([
            "-c",
            "import time, sys; f = open(sys.argv[1], 'rb'); print('ready', flush=True); time.sleep(3600)",
            live.to_str().unwrap(),
            marker.as_str(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap());
    assert!(holder.0.id() > 1);
    wait_for_holder(&mut holder);
    let later = now + Duration::from_secs(30 * 86400);
    let outcome = fixture.run(Some(PROJECT), later);
    drop(holder);
    assert!(outcome.ok, "{:?}", outcome.fields);
    let files = outcome
        .fields
        .get("files")
        .expect("storage step reports files");
    assert_eq!(u64_field(files, "removed"), 0, "{files:?}");
    assert!(live.exists());
    assert!(std::fs::read(&live).unwrap() == b"live check output");
}

pub(super) fn assert_telemetry_reads_pruned_journal(dir: &std::path::Path) {
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["dispatch", "telemetry", "--json", "--data-dir"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let read: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(read["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(read["lifetime"]["attempts"], 3);
}

#[test]
fn soak_storage_step_leaves_linked_journal_index_and_audit_branches() {
    let fixture = Fixture::new(retention_limits(&[]), vec![]);
    let outside = tempfile::tempdir().unwrap();
    let preserve = outside.path().join("telemetry.jsonl");
    std::fs::write(
        &preserve,
        b"{\"attempt_id\":\"outside\",\"recorded_at_ms\":1}\n",
    )
    .unwrap();
    for branch in ["dispatcher", "index", "audit-segments"] {
        std::os::unix::fs::symlink(outside.path(), fixture.dir.join(branch)).unwrap();
    }
    std::fs::write(fixture.dir.join("audit.log"), b"").unwrap();
    let at = SystemTime::now() + Duration::from_secs(30 * 86_400);
    let result = fixture.run(Some(PROJECT), at);
    for part in ["dispatcher", "index", "audit_segments"] {
        let output = result.fields.get(part).expect("branch is reported");
        assert!(
            format!("{output:?}").contains("symlink"),
            "{part}: {output:?}"
        );
    }
    assert_eq!(
        std::fs::read(&preserve).unwrap(),
        b"{\"attempt_id\":\"outside\",\"recorded_at_ms\":1}\n"
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
}

#[test]
fn soak_storage_step_prunes_an_expired_unleased_index_generation() {
    use wefton_code_index::generations::{
        GenerationPublisher, PublishSpec, ReaderLease, RepoIndexPaths,
    };
    let fixture = Fixture::new(retention_limits(&[]), vec![]);
    let paths = RepoIndexPaths::new(&fixture.dir, "repo-soak").unwrap();
    let publish = |digit: &str, time| {
        let mut spec = PublishSpec::base(&paths.repo_id, &digit.repeat(40));
        spec.published_at_ms = Some(time);
        GenerationPublisher::publish(&paths, &spec, |_| Ok(()))
            .unwrap()
            .filename
    };
    let old = publish("a", 1_000);
    let protected = publish("b", 2_000);
    let previous = publish("c", 3_000);
    let current = publish("d", 4_000);
    let reader = ReaderLease::acquire(&paths, &protected, 120_000).unwrap();
    let result = fixture.run(Some(PROJECT), SystemTime::now());
    assert!(result.ok, "{:?}", result.fields);
    assert_eq!(u64_field(&result.fields["index"], "pruned"), 1);
    assert!(!paths.repo_dir.join(old).exists());
    for name in [protected, previous, current] {
        assert!(paths.repo_dir.join(name).is_file());
    }
    drop(reader);
}
