//! Real Git holds its prepared locks inside an actual PID namespace.
use super::*;

fn sandbox_available() -> bool {
    let usable = wefton_process::host_git::bubblewrap_usable();
    assert!(
        usable || std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Some("1".as_ref())
    );
    usable
}

fn prepared(checked_out: bool) -> (Fixture, String, String) {
    let f = Fixture::seeded(None);
    let base = f.base.clone();
    fs::write(f.repo.join("published.txt"), "from-tip").unwrap();
    let tip = f.tip(&base, INTEGRATION, "approved");
    f.approve(TASK, Some(&tip));
    if checked_out {
        f.git(&["switch", "main"]);
    } else {
        f.git(&["switch", "--detach", &base]);
    }
    (f, base, tip)
}

#[test]
fn real_iso_ref_transaction_bare_retries_after_killed_writer() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let (f, base, tip) = prepared(false);
    f.git(&["symbolic-ref", "HEAD", MAIN]);
    f.git(&["config", "core.bare", "true"]);
    let killed = f
        .promote(TASK, INTEGRATION, &base, HUMAN)
        .env("WEFTON_TEST_PROMOTE_KILL_TXN", "1")
        .output()
        .unwrap();
    assert!(!killed.status.success(), "{}", transcript(&killed));
    f.main_is(&base);
    for name in ["HEAD", MAIN, INTEGRATION] {
        assert!(
            !f.repo.join(format!(".git/{name}.lock")).exists(),
            "{name}: {}",
            transcript(&killed)
        );
    }
    for reason in ["promote_succeeded", "already_promoted"] {
        let retry = f
            .command("promote", &["--task", TASK, "--expect-main", &base], HUMAN)
            .output()
            .unwrap();
        let output = transcript(&retry);
        assert!(
            retry.status.success() && output.contains(reason),
            "{reason}: {output}"
        );
        f.main_is(&tip);
    }
}

#[test]
fn real_iso_ref_transaction_bare_reports_all_foreign_locks() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let (f, base, _) = prepared(false);
    f.git(&["symbolic-ref", "HEAD", MAIN]);
    f.git(&["config", "core.bare", "true"]);
    let paths = ["HEAD", MAIN, INTEGRATION].map(|name| f.repo.join(format!(".git/{name}.lock")));
    for path in &paths {
        fs::write(path, "foreign").unwrap();
    }
    let refused = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    let message = transcript(&refused);
    assert!(!refused.status.success(), "{message}");
    assert!(
        message.contains("after confirming no Git process is running"),
        "{message}"
    );
    for path in paths {
        // Git can report a relative git directory. The CLI joins it to the
        // repository, potentially retaining a "." path component.
        assert!(
            message.contains(path.strip_prefix(&f.repo).unwrap().to_str().unwrap()),
            "{message}"
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "foreign");
    }
    f.main_is(&base);
}

#[test]
fn real_iso_ref_transaction_status_reports_promotion_running() {
    use std::io::Write as _;

    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let (f, base, tip) = prepared(true);
    let (mut command, markers) = controlled(&f, &base, "pending");
    let publisher = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(wait_for_marker(
        &markers.join("commit-sent"),
        Duration::from_secs(8),
    ));
    let mut status = f.command("integrate", &["--json"], HUMAN);
    let mut status = status
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    status
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"v":1,"op":"status","batch":"first"}"#)
        .unwrap();
    let status = status.wait_with_output().unwrap();
    assert!(status.status.success(), "{}", transcript(&status));
    let body: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(body["reason"], "batch_promoting", "{body}");
    assert_eq!(body["en"], "A promotion is running.", "{body}");
    f.main_is(&base);
    fs::write(markers.join("resume"), "").unwrap();
    let published = publisher.wait_with_output().unwrap();
    assert!(published.status.success(), "{}", transcript(&published));
    f.main_is(&tip);
}

fn controlled(f: &Fixture, base: &str, mode: &str) -> (Command, PathBuf) {
    let bin = f.data.join("git-transaction-fixture");
    fs::create_dir(&bin).unwrap();
    let repo_real = f.repo.canonicalize().unwrap();
    let gitdir = repo_real.join(".git");
    // Placed under `.git/objects/tmp_objdir-*`: writable inside the sandbox,
    // invisible to `git status`, skipped by `checked_objects`, and plain git
    // object scratch under Wall 2.
    let markers = gitdir.join("objects/tmp_objdir-transaction-fixture");
    fs::create_dir(&markers).unwrap();
    let host_namespace = fs::read_link("/proc/self/ns/pid").unwrap();
    let script = format!(
        r#"#!/usr/bin/python3 -I
import os, pathlib, signal, subprocess, sys, time
args = sys.argv[1:]
git = "/usr/bin/git"
if args[-3:] != ["update-ref", "--no-deref", "--stdin"]:
    os.execv(git, [git, *args])
assert os.readlink("/proc/self/ns/pid") != {host_namespace:?}
markers = pathlib.Path({markers:?})
gitdir = pathlib.Path({gitdir:?})
mode = {mode:?}
with subprocess.Popen([git, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
    assert child.pid > 1
    for line in sys.stdin.buffer:
        if line == b"commit\n" and not mode.startswith("lost-reply"):
            os.kill(child.pid, signal.SIGSTOP)
            if mode == "foreign-lock":
                lock = gitdir / "refs/heads/main.lock"
                lock.rename(markers / "owned-lock")
                lock.write_bytes((markers / "owned-lock").read_bytes())
        child.stdin.write(line)
        child.stdin.flush()
        if line == b"prepare\n":
            for expected in [b"start: ok\n", b"prepare: ok\n"]:
                answer = child.stdout.readline(128)
                assert answer == expected, answer
                sys.stdout.buffer.write(answer)
            sys.stdout.buffer.flush()
        if line == b"commit\n":
            (markers / "commit-sent").touch()
            if not mode.startswith("lost-reply"):
                until = time.monotonic() + 120
                while time.monotonic() < until and not (markers / "resume").exists():
                    time.sleep(0.02)
                if not (markers / "resume").exists():
                    # No resume came (the replay test never writes one; the
                    # owner is gone and recovery ends this writer): die
                    # without waking Git, so the abandoned transaction can
                    # never publish on its own. os._exit: the child is
                    # still stopped, and leaving here any other way would
                    # wait for it for ever.
                    os._exit(1)
                os.kill(child.pid, signal.SIGCONT)
            assert child.stdout.readline(128) == b"commit: ok\n"
            if mode == "lost-reply-head-lock":
                (gitdir / "HEAD.lock").touch(exist_ok=False)
            (markers / "git-committed").touch()
            break
    child.stdin.close()
    child.wait(timeout=2)
"#,
        host_namespace = host_namespace.to_str().unwrap(),
        markers = markers.to_str().unwrap(),
        gitdir = gitdir.to_str().unwrap(),
    );
    wefton_testkit::exec_fixture::write_executable(&bin.join("git"), script.as_bytes(), 0o755)
        .unwrap();
    let mut command = f.promote(TASK, INTEGRATION, base, HUMAN);
    command
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("WEFTON_REQUIRE_REAL_BWRAP", "1");
    (command, markers)
}

fn wait_for_marker(marker: &Path, timeout: Duration) -> bool {
    let end = std::time::Instant::now() + timeout;
    loop {
        if marker.exists() {
            return true;
        }
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn real_iso_ref_transaction_timeout_cannot_publish_after_unchanged() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let (f, base, _) = prepared(true);
    let (mut command, markers) = controlled(&f, &base, "pending");
    let result = command.output().unwrap();
    assert!(
        markers.join("commit-sent").exists(),
        "{}",
        transcript(&result)
    );
    expect(
        &result,
        false,
        "promote_worktree_failed",
        "ref unchanged",
        "參照未變動",
    );
    fs::write(markers.join("resume"), []).unwrap();
    let published = wait_for_marker(&markers.join("git-committed"), Duration::from_secs(2));
    assert!(
        !published,
        "Git published after wefton reported the ref unchanged"
    );
    f.main_is(&base);
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
    assert_eq!(f.git(&["status", "--porcelain"]), "");
    for name in [MAIN, INTEGRATION] {
        assert!(!f.repo.join(format!(".git/{name}.lock")).exists());
    }
}

#[test]
fn real_iso_ref_transaction_lost_commit_reply_is_success() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    for checked_out in [true, false] {
        let (f, base, tip) = prepared(checked_out);
        let (mut command, markers) = controlled(&f, &base, "lost-reply");
        let result = command.output().unwrap();
        assert!(
            markers.join("git-committed").exists(),
            "{}",
            transcript(&result)
        );
        expect(
            &result,
            true,
            "promote_succeeded",
            "Promoted main",
            "已推進主分支",
        );
        f.main_is(&tip);
        if checked_out {
            assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
            assert_eq!(f.git(&["status", "--porcelain"]), "");
        }
    }
}

#[test]
fn real_iso_ref_transaction_published_checkout_replays_after_head_lock() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let (f, base, tip) = prepared(true);
    let (mut command, markers) = controlled(&f, &base, "lost-reply-head-lock");
    let result = command.output().unwrap();
    assert!(
        markers.join("git-committed").exists(),
        "{}",
        transcript(&result)
    );
    expect(
        &result,
        false,
        "promote_checkout_pending",
        "was published",
        "已推進",
    );
    f.main_is(&tip);
    assert_eq!(f.git(&["branch", "--show-current"]), "");
    assert_eq!(f.git(&["rev-parse", "HEAD"]), tip);

    fs::remove_file(f.repo.join(".git/HEAD.lock")).unwrap();
    let retry = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
    expect(
        &retry,
        true,
        "promote_succeeded",
        "Promoted main",
        "已推進主分支",
    );
    assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
    assert_eq!(f.git(&["status", "--porcelain"]), "");
}

#[test]
fn real_iso_ref_transaction_preserves_replaced_lock() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let (f, base, _) = prepared(true);
    let (mut command, markers) = controlled(&f, &base, "foreign-lock");
    let result = command.output().unwrap();
    assert!(
        markers.join("commit-sent").exists(),
        "{}",
        transcript(&result)
    );
    expect(
        &result,
        false,
        "promote_main_moved",
        "refs/heads/main.lock",
        "確認無 Git",
    );
    f.main_is(&base);
    let lock = f.repo.join(".git/refs/heads/main.lock");
    assert_eq!(
        fs::read(lock).unwrap(),
        fs::read(markers.join("owned-lock")).unwrap()
    );
    assert!(
        !f.repo
            .join(".git/refs/heads/integration/first.lock")
            .exists()
    );
}

#[test]
fn real_iso_ref_transaction_replay_settles_unknown_outcome() {
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    for kill_owner in [false, true] {
        let (f, base, tip) = prepared(true);
        let (mut command, markers) = controlled(&f, &base, "pending");
        if kill_owner {
            let mut owner = command
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            // The marker needs a sandboxed Git (bwrap, the fixture,
            // five protocol round trips) behind the suite's serialized
            // spawn gate: about a second idle, tens of seconds on a
            // loaded gate host. 60 s is the suite's standard startup
            // bound; the marker, not the time, is what is waited for.
            assert!(wait_for_marker(
                &markers.join("commit-sent"),
                Duration::from_secs(60)
            ));
            assert!(owner.id() > 1);
            owner.kill().unwrap();
            owner.wait().unwrap();
        } else {
            let result = command
                .env("WEFTON_TEST_PROMOTE_UNPROVEN_TXN", "1")
                .output()
                .unwrap();
            expect(
                &result,
                false,
                "publication_uncertain",
                "outcome is unknown",
                "無法確認",
            );
        }
        assert_eq!(f.git(&["branch", "--show-current"]), "");
        assert_eq!(f.git(&["rev-parse", "HEAD"]), tip);
        f.main_is(&base);
        let recorded = f
            .project
            .get("integration-batches", "first")
            .unwrap()
            .unwrap();
        assert_eq!(
            recorded.fields["state"],
            JsonValue::String("publishing".into())
        );
        for _ in 0..2 {
            let result = f.promote(TASK, INTEGRATION, &base, HUMAN).output().unwrap();
            if result.status.success() {
                break;
            }
        }
        f.main_is(&tip);
        assert_eq!(f.git(&["symbolic-ref", "HEAD"]), MAIN);
        assert_eq!(f.git(&["status", "--porcelain"]), "");
        assert!(!markers.join("git-committed").exists());
    }
}
