use super::{PROJECT, RedTeam, Value, close, compose};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StoredRecord;

fn fixture() -> RedTeam {
    RedTeam::new("bigpack", "none", &|_| {}, &|_| "echo copy".into())
}

fn args(red: &RedTeam) -> Vec<&str> {
    vec![
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--name",
        "long-seat",
        "--runtime",
        &red.runtime,
        "--model",
        "m-a",
        "--effort",
        "high",
        "--seat",
        "--from",
        &red.leader,
    ]
}

fn json(red: &RedTeam, args: &[&str], mode: Option<&str>) -> Value {
    let extra = mode.map(|mode| [("WEFTON_TEST_WORKER_COPY", mode)]);
    let mut command = red.command_with_env(args, extra.as_ref().map_or(&[], |value| &value[..]));
    let out = command_output(&mut command, Duration::from_secs(18));
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(out.stdout.trim_ascii()).unwrap()
}

fn wait_owned(child: &mut std::process::Child, timeout: Duration) -> std::process::ExitStatus {
    let end = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= end {
            assert!(child.id() > 1);
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("fixture child timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn command_output(command: &mut Command, timeout: Duration) -> std::process::Output {
    wefton_testkit::test_lang::pin_child_lang(command);
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    let status = wait_owned(&mut child, timeout);
    let bounded_read = |file: &mut std::fs::File| {
        use std::io::Seek;
        file.rewind().unwrap();
        let mut result = Vec::new();
        file.take(256 << 10).read_to_end(&mut result).unwrap();
        result
    };
    std::process::Output {
        status,
        stdout: bounded_read(&mut stdout),
        stderr: bounded_read(&mut stderr),
    }
}

fn seat(red: &RedTeam) -> Option<(String, PathBuf)> {
    let mut services = compose(&red.data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let field = |row: &StoredRecord, key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    };
    let mut agents = store
        .list("agents", &|row| {
            field(row, "name").as_deref() == Some("long-seat")
        })
        .unwrap();
    assert!(agents.len() <= 1);
    let registered = agents
        .pop()
        .and_then(|row| Some((row.id.clone(), PathBuf::from(field(&row, "worktree")?))));
    close(&mut services);
    registered
}

fn status(red: &RedTeam) -> Value {
    let result = json(red, &["runner", "status", "--project", PROJECT], None);
    result["workerCopies"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "long-seat").cloned())
        .unwrap_or(Value::Null)
}

fn until<T>(timeout: Duration, mut read: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + timeout;
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(
            Instant::now() < end,
            "worker copy did not reach the expected state"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    let out = command_output(&mut command, Duration::from_secs(45));
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn import(red: &RedTeam, commits: u32, blob_bytes: u64) {
    let mut input = tempfile::tempfile_in(&red.dir).unwrap();
    let mut stream = BufWriter::new(&mut input);
    let blobs = blob_bytes.div_ceil(100_000_000);
    let mut random = std::fs::File::open("/dev/urandom").unwrap();
    let mut buffer = vec![0; 1 << 20];
    for blob in 1..=blobs {
        let size = (blob_bytes - (blob - 1) * 100_000_000).min(100_000_000);
        writeln!(stream, "blob\nmark :{blob}\ndata {size}").unwrap();
        let mut remaining = size;
        while remaining > 0 {
            let take = buffer.len().min(remaining as usize);
            random.read_exact(&mut buffer[..take]).unwrap();
            stream.write_all(&buffer[..take]).unwrap();
            remaining -= take as u64;
        }
        writeln!(stream).unwrap();
    }
    let first = git(&red.repo, &["rev-parse", "HEAD"]);
    for commit in 1..=commits {
        writeln!(
            stream,
            "commit refs/heads/main\ncommitter Fixture <fixture@example.test> {commit} +0000\ndata 1\nx"
        ).unwrap();
        match commit {
            1 => {
                writeln!(stream, "from {first}").unwrap();
                for blob in 1..=blobs {
                    writeln!(stream, "M 100644 :{blob} blob-{blob}").unwrap();
                }
            }
            2 if blobs != 0 => writeln!(stream, "deleteall").unwrap(),
            _ => {}
        }
        writeln!(stream).unwrap();
    }
    writeln!(stream, "done").unwrap();
    drop(stream);
    use std::io::Seek;
    input.rewind().unwrap();
    let mut child = Command::new("git")
        .args([
            "-c",
            "core.compression=0",
            "fast-import",
            "--quiet",
            "--done",
        ])
        .current_dir(&red.repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::from(input))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let status = wait_owned(&mut child, Duration::from_secs(600));
    assert!(status.success(), "fast-import: {status}");
}

fn ready(red: &RedTeam, timeout: Duration) -> PathBuf {
    let (_, path) = until(timeout, || seat(red));
    until(Duration::from_secs(15), || {
        status(red).is_null().then_some(())
    });
    assert_eq!(
        git(&path, &["rev-parse", "HEAD"]),
        git(&red.repo, &["rev-parse", "HEAD"])
    );
    assert!(!path.join(".git/objects/info/alternates").exists());
    path
}

#[cfg(not(feature = "stall-zero-a"))]
#[test]
fn real_iso_worker_copy_seat_needs_no_sender_before_the_first_turn() {
    let red = fixture();
    let retired = json(
        &red,
        &["agent", "retire", &red.leader, "--project", PROJECT],
        None,
    );
    assert_eq!(retired["status"], "RETIRED");
    import(&red, 4500, 0);
    let mut seat_only = args(&red);
    assert_eq!(seat_only.pop(), Some(red.leader.as_str()));
    assert_eq!(seat_only.pop(), Some("--from"));
    let accepted = json(&red, &seat_only, None);
    assert_eq!(accepted["status"], "copying");
    ready(&red, Duration::from_secs(45));
}

#[test]
fn real_iso_worker_copy_rechecks_unicode_seat_name_after_copy() {
    let red = fixture();
    import(&red, 4500, 0);
    let mut held = args(&red);
    let name = held.iter().position(|arg| *arg == "long-seat").unwrap();
    held[name] = "雙Ü";
    let mut other = held.clone();
    other[name] = "雙ü";
    let copying = || {
        let result = json(&red, &["runner", "status", "--project", PROJECT], None);
        result["workerCopies"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["name"] == "雙Ü").cloned())
            .unwrap_or(Value::Null)
    };
    let agents = || json(&red, &["agent", "list", "--project", PROJECT], None);
    assert_eq!(json(&red, &held, Some("hold"))["status"], "copying");
    until(Duration::from_secs(20), || {
        (copying()["percent"].as_u64().unwrap_or(0) > 0).then_some(())
    });
    assert_eq!(json(&red, &other, None)["status"], "copying");
    until(Duration::from_secs(25), || {
        agents()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|agent| agent["name"] == "雙ü")
            .then_some(())
    });
    std::fs::write(red.data.join("test-release-worker-copy"), b"resume").unwrap();
    until(Duration::from_secs(20), || {
        (copying()["status"] != "copying").then_some(())
    });
    let list = agents();
    let names = list["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["name"].as_str())
        .filter(|name| name.to_lowercase() == "雙ü")
        .collect::<Vec<_>>();
    assert_eq!(names, ["雙ü"]);
}

#[test]
fn real_iso_worker_copy_can_be_seen_and_retried_after_interruption() {
    let red = fixture();
    // Several thousand small commits are enough to exercise the detached
    // path even if the repository packs to much less than the byte cutoff.
    import(&red, 4500, 0);
    let original = json(&red, &args(&red), Some("interrupt"));
    assert_eq!(original["status"], "copying");
    let interrupted = until(Duration::from_secs(25), || {
        let row = status(&red);
        (row["status"] == "copy_interrupted").then_some(row)
    });
    assert!(interrupted["percent"].as_u64().unwrap() > 0);
    assert!(seat(&red).is_none());
    let target = red.data.join("worktrees").join(PROJECT).join("long-seat");
    assert!(!target.exists());
    let staging = target.with_file_name(wefton_foundation::core_path_key::worker_copy_journal(
        target.file_name().unwrap(),
    ));
    assert!(staging.join("work/.git").is_dir());

    let published = json(&red, &args(&red), Some("publish"));
    assert_eq!(published["requestId"], original["requestId"]);
    until(Duration::from_secs(25), || {
        let row = status(&red);
        (row["status"] == "copy_interrupted" && row["percent"] == 100).then_some(())
    });
    assert!(seat(&red).is_none());
    assert!(target.join(".git").is_dir());
    assert!(!staging.join("work").exists());
    assert!(staging.join("publication").is_file());

    let retry = json(&red, &args(&red), Some("hold"));
    assert_eq!(retry["requestId"], original["requestId"]);
    let copying = until(Duration::from_secs(20), || {
        let row = status(&red);
        (row["status"] == "copying" && row["percent"].as_u64().unwrap_or(0) > 0).then_some(row)
    });
    assert!(seat(&red).is_none());
    // The same kernel lock guards leader renewal and project mutations.
    // Both can go ahead while the host is still copying this seat.
    let mut services = compose(&red.data);
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire_within(
        services.state_inputs().unwrap().state.store(),
        PROJECT,
        Duration::ZERO,
    )
    .expect("a worker copy must leave the project lock available");
    lock.release().unwrap();
    close(&mut services);
    let list = json(&red, &["status"], None);
    assert!(
        list["workerCopies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["requestId"] == copying["requestId"] && row["status"] == "copying" })
    );
    let mut command = wefton_testkit::command_from(red.cli());
    command
        .env_clear()
        .env("HOME", &red.home)
        .env("PATH", "/usr/bin:/bin")
        .args([
            "project",
            "limits",
            "spaces",
            "--project",
            PROJECT,
            "--json",
            "--data-dir",
        ])
        .arg(&red.data);
    let list = command_output(&mut command, Duration::from_secs(10));
    assert!(list.status.success(), "{list:?}");
    let list: Value = serde_json::from_slice(list.stdout.trim_ascii()).unwrap();
    assert!(
        list["workerCopies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| { row["requestId"] == copying["requestId"] && row["status"] == "copying" })
    );
    assert_eq!(
        json(&red, &args(&red), None)["requestId"],
        retry["requestId"]
    );
    std::fs::write(red.data.join("test-release-worker-copy"), b"resume").unwrap();
    assert_eq!(ready(&red, Duration::from_secs(45)), target);
    assert!(!staging.exists());
}

#[test]
#[ignore = "allocates a 3 GB history on the test host for a before/after measurement"]
fn real_iso_worker_copy_measures_three_gb_and_three_hundred_thousand_commits() {
    let red = fixture();
    println!("BIGPACK binary: {}", red.cli().display());
    let began = Instant::now();
    import(&red, 299_999, 3_000_000_000);
    let base = git(&red.repo, &["rev-parse", "HEAD"]);
    let commits = git(&red.repo, &["rev-list", "--count", "HEAD"]);
    assert_eq!(commits, "300000");
    println!(
        "BIGPACK fixture: {commits} commits, {}, built in {:.2}s",
        git(&red.repo, &["count-objects", "-v"]).replace('\n', ", "),
        began.elapsed().as_secs_f64()
    );

    let temporary = tempfile::tempdir_in(&red.dir).unwrap();
    let started = Instant::now();
    git(temporary.path(), &["init", "-q", "--template="]);
    // The three commands and shared 60-second budget from main's Linux
    // worker allocator, with the same host Git runner as production.
    use wefton_execution_ports::process::GitCopyTiming;
    let repo = red.repo.to_str().unwrap();
    let env = [
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_ALLOW_PROTOCOL".into(), "file".into()),
    ]
    .into();
    let mut before = "ready";
    for args in [
        vec![
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--",
            repo,
            &base,
        ],
        vec!["checkout", "--quiet", "-b", "bench", &base],
    ] {
        let remaining = Duration::from_secs(60).saturating_sub(started.elapsed());
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        let prepared =
            wefton_process::host_git::host_git(temporary.path(), args, &env, &made).unwrap();
        let timing = GitCopyTiming {
            idle: remaining,
            remaining,
            max_file_bytes: 4 << 30,
        };
        if remaining.is_zero()
            || !wefton_process::bounded::watched::run(
                prepared.command(temporary.path()),
                timing,
                &mut |_| false,
            )
            .is_ok_and(|out| out.exit == Some(0) && out.cleanup_verified)
        {
            before = "stopped";
            break;
        }
    }
    println!(
        "BIGPACK before: {before} in {:.2}s",
        started.elapsed().as_secs_f64()
    );
    drop(temporary);

    let new = Instant::now();
    let request = json(&red, &args(&red), None);
    assert_eq!(request["status"], "copying");
    let response = new.elapsed().as_secs_f64();
    let path = ready(&red, Duration::from_secs(1200));
    let stored = git(&path, &["count-objects", "-v"]).replace('\n', ", ");
    println!(
        "BIGPACK after: accepted in {response:.2}s, ready in {:.2}s, {stored}",
        new.elapsed().as_secs_f64()
    );
}
