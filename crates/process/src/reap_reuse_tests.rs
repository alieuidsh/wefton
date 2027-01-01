//! A child that was reaped, and its number given to somebody else: whatever
//! is still done with the old handle must not reach the new holder.
//!
//! The kernel gives a number again only after a whole round of them. In a pid
//! namespace of our own we may say which number comes next, so the test runs
//! inside one and never touches the numbers of the host.

use crate::reap::Waited;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const INNER: &str = "WEFTON_REAP_REUSE_PIDNS";
const REFUSED: &str = "SKIP reused number: this host lets no sandbox choose the next number";

fn pid_namespace() -> String {
    let link = std::fs::read_link("/proc/self/ns/pid").expect("own pid namespace");
    link.to_string_lossy().into_owned()
}

/// Our own view of the namespace's table, where the next number is written.
#[allow(unsafe_code)]
fn numbers() -> Option<std::path::PathBuf> {
    let at = std::path::Path::new("/tmp/numbers");
    std::fs::create_dir_all(at).unwrap();
    // SAFETY: four valid strings and no data; it adds a mount to this sandbox.
    let mounted = unsafe {
        libc::mount(
            c"proc".as_ptr(),
            c"/tmp/numbers".as_ptr(),
            c"proc".as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    if mounted != 0 {
        let error = std::io::Error::last_os_error();
        // Some hosts let no sandbox of a plain user mount anything.
        assert_eq!(error.raw_os_error(), Some(libc::EPERM), "{error}");
        return None;
    }
    Some(at.join("sys/kernel/ns_last_pid"))
}

/// An unrelated live group under the number `pid`: a shell and its child.
fn stranger(last: &std::path::Path, pid: u32) -> Waited {
    for _ in 0..200 {
        std::fs::write(last, (pid - 1).to_string()).unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "sleep 120 & wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let mut child = crate::process_group::spawn_grouped(&mut command).unwrap();
        if child.id_for_words() == pid {
            return child;
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    panic!("the number {pid} was not given again");
}

fn reaped() -> Waited {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 0"]).process_group(0);
    let mut child = Waited::spawn(&mut command).unwrap();
    child.wait().unwrap();
    child
}

fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

fn members(root: &Waited) -> usize {
    let alive = root
        .unreaped()
        .expect("stranger root unreaped while counted");
    crate::group_look::candidates(
        std::path::Path::new("/proc"),
        &crate::group_look::GroupKey::from_alive(&alive),
    )
    .unwrap()
    .into_iter()
    .filter(|&member| running(member))
    .count()
}

type Door = (&'static str, fn(Waited));

const LIMIT: Duration = Duration::from_millis(500);

fn end_tree(child: &mut Waited, reap_root: bool) -> crate::kill_tree::TreeEndVerdict {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndOptions, end_contained_tree};
    let prior = CompleteTreeMembers::default();
    let options = TreeEndOptions {
        prior: &prior,
        cgroup: None,
        mode: TreeEndMode::Kill,
        reap_root,
        deadline: Instant::now() + LIMIT,
        proc_root: None,
    };
    end_contained_tree(child, &options)
}

/// The only other live process in the group `number`: the stranger's
/// surviving member once its root is dead and reaped.
fn member_of(number: u32) -> u32 {
    let want = number.to_string();
    for _ in 0..200 {
        let mut found = None;
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let pid: u32 = match entry
                    .file_name()
                    .to_str()
                    .and_then(|text| text.parse().ok())
                {
                    Some(pid) => pid,
                    None => continue,
                };
                if pid == number {
                    continue;
                }
                let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                    continue;
                };
                let Some((_, rest)) = stat.rsplit_once(") ") else {
                    continue;
                };
                let mut fields = rest.split_whitespace();
                let (state, pgid) = match (fields.next(), fields.nth(1)) {
                    (Some(state), Some(pgid)) => (state, pgid),
                    _ => continue,
                };
                if pgid == want && !state.starts_with('Z') {
                    found = Some(pid);
                    break;
                }
            }
        }
        if let Some(pid) = found {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the stranger's member is gone");
}

fn doors() -> Vec<Door> {
    use crate::kill_tree::kill_tree;
    use wefton_contracts::platform_tree_records::TreeCloseMode;
    vec![
        ("drop", drop),
        ("wait_group", |mut child| {
            let _ = crate::reap::wait_group(&mut child, LIMIT);
        }),
        ("try_wait_group", |mut child| {
            let _ = crate::reap::try_wait_group(&mut child, LIMIT);
        }),
        ("close_group", |mut child| {
            let end = Instant::now() + LIMIT;
            let _ = crate::process_group::close_group(&mut child, TreeCloseMode::Cancel, end);
        }),
        ("kill_tree", |mut child| {
            kill_tree(Some(&mut child), true);
        }),
        ("end_contained_tree", |mut child| {
            end_tree(&mut child, true);
        }),
        ("end_contained_tree without a reap", |mut child| {
            end_tree(&mut child, false);
        }),
        ("bounded", |child| crate::bounded::leave(child, None)),
    ]
}

/// Runs only inside the sandbox of the test below.
#[test]
fn reuse_inner() {
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    let Some(last) = numbers() else {
        println!("{REFUSED}");
        return;
    };
    let mut hit = Vec::new();
    for (name, door) in doors() {
        let old = reaped();
        let mut new = stranger(&last, old.id_for_words());
        while members(&new) < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let begun = Instant::now();
        door(old);
        // What was handed on is tried after two seconds and again after four.
        let end = Instant::now() + Duration::from_secs(8);
        while members(&new) == 2 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        if members(&new) != 2 {
            hit.push((name, begun.elapsed()));
        }
        kill_tree_of(&mut new);
    }
    // The stranger ends by itself after two minutes: a time near that means
    // that the door waited for it as if it were its own child.
    assert!(hit.is_empty(), "a stranger was hit through: {hit:?}");
}

fn kill_tree_of(child: &mut Waited) {
    crate::kill_tree::kill_tree(Some(child), true);
    let _ = child.wait();
}

/// Reproduction of the failure, inside the sandbox of the test
/// below: the stranger's root is dead and reaped, its member lives on in
/// the group under the recycled number. Ending the reaped old handle must
/// name nothing and hit nothing, on the first call and on a second call
/// with the first call's set.
#[test]
fn reuse_recycled_group_inner() {
    use crate::kill_tree::TreeEndVerdict;
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    let Some(last) = numbers() else {
        println!("{REFUSED}");
        return;
    };
    let mut old = reaped();
    let number = old.id_for_words();
    let mut new = stranger(&last, number);
    while members(&new) < 2 {
        std::thread::sleep(Duration::from_millis(5));
    }
    new.kill().unwrap();
    new.wait().unwrap();
    let sleep = member_of(number);
    assert!(running(sleep), "the member must outlive its root");
    let first = end_tree(&mut old, false);
    assert_eq!(first, TreeEndVerdict::ProvenEmpty);
    assert!(running(sleep), "the first call hit the stranger's member");
    let second = end_tree(&mut old, false);
    assert_eq!(second, TreeEndVerdict::ProvenEmpty);
    assert!(running(sleep), "the second call hit the stranger's member");
    if let Some(target) = crate::proc_ref::Signallable::adopt_current_holder(sleep) {
        target.signal(rustix::process::Signal::KILL);
    }
}

/// Reproduction: a member's number recycled to a
/// stranger while `left_behind` looks must never be adopted into the
/// leftovers and never be signalled, on the first end call or on a retry
/// with the first call's set. Runs only inside the sandbox below.
#[allow(unsafe_code)]
#[test]
fn reuse_left_behind_recycle_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndOptions, TreeEndVerdict};
    use std::sync::mpsc::channel;
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    let Some(last) = numbers() else {
        println!("{REFUSED}");
        return;
    };
    // Dummies widen the candidates() scan window so the recycle lands
    // inside the member's getpgid-to-stat gap. They take high numbers
    // so the trial processes scan first (/proc reads pid-ascending).
    // Plain children, not handles: two thousand pins would fill the
    // descriptor table.
    std::fs::write(&last, "3000").unwrap();
    let mut dummies = Vec::new();
    for _ in 0..2000 {
        let mut command = Command::new("/bin/sleep");
        command
            .arg("240")
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        dummies.push(command.spawn().unwrap());
    }
    let end_with = |child: &mut Waited, prior: &CompleteTreeMembers| {
        crate::kill_tree::end_contained_tree(
            child,
            &TreeEndOptions {
                prior,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: false,
                deadline: Instant::now() + LIMIT,
                proc_root: None,
            },
        )
    };
    let mut trials = 0u32;
    let mut recycled = 0u32;
    for _ in 0..12 {
        trials += 1;
        // Sweep the recycle across the snapshot window.
        let delay = Duration::from_millis((trials % 2) as u64);
        // The trial takes low numbers (freed by the last trial's cleanup)
        // so the member scans before the dummies.
        std::fs::write(&last, "100").unwrap();
        // The root spawns the member (which inherits its group) and exits
        // at once, unreaped: the member is reparented away but stays in
        // the group. The killer recycles the member's number mid-look.
        let mut root_command = Command::new("/bin/sh");
        root_command
            .args(["-c", "sleep 60 & echo $!; exit 0"])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(std::process::Stdio::piped());
        let mut root = Waited::spawn(&mut root_command).unwrap();
        let root_pid = root.id_for_words();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(root.take_stdout().unwrap()),
            &mut line,
        )
        .unwrap();
        let member_pid: u32 = line.trim().parse().unwrap();
        assert_ne!(member_pid, root_pid);
        for _ in 0..200 {
            let zombie =
                std::fs::read_to_string(format!("/proc/{root_pid}/stat")).is_ok_and(|stat| {
                    stat.rsplit_once(") ")
                        .is_some_and(|(_, r)| r.starts_with('Z'))
                });
            if zombie {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            running(member_pid),
            "trial {trials}: the member must outlive its root"
        );
        let last = last.clone();
        let (ready, go) = channel::<()>();
        let killer = std::thread::spawn(move || {
            let _ = go.recv();
            std::thread::sleep(delay);
            if let Some(target) = crate::proc_ref::Signallable::adopt_current_holder(member_pid) {
                target.signal(rustix::process::Signal::KILL);
            }
            // The member is reparented away: either namespace init
            // reaps it, or it lands on us and we reap it ourselves.
            // Spun tight, not slept: the recycle must land mid-scan.
            // SAFETY: waitpid names only the member this trial started.
            for _ in 0..200_000 {
                if std::fs::metadata(format!("/proc/{member_pid}")).is_err() {
                    break;
                }
                let mut status = 0;
                if unsafe { libc::waitpid(member_pid as libc::pid_t, &mut status, libc::WNOHANG) }
                    == member_pid as libc::pid_t
                {
                    break;
                }
            }
            // Recycle the member's number to an unrelated stranger in its
            // own group (never the root's): the failure shape.
            for _ in 0..200 {
                std::fs::write(&last, (member_pid - 1).to_string()).unwrap();
                let mut command = Command::new("/bin/sleep");
                command.arg("120").process_group(0).stdin(Stdio::null());
                let fresh = Waited::spawn(&mut command).unwrap();
                if fresh.id_for_words() == member_pid {
                    return Some(fresh);
                }
                let mut fresh = fresh;
                let _ = fresh.kill();
                let _ = fresh.wait();
            }
            None
        });
        let _ = ready.send(());
        root.wait().unwrap();
        let stranger = killer.join().unwrap();
        // The proof is the stranger's life, not the leftover list: only an
        // adopted stranger is signalled by the retry (nothing else links
        // our own child to the dead root).
        if let Some(mut stranger) = stranger {
            recycled += 1;
            let stranger_pid = stranger.id_for_words();
            assert_eq!(stranger_pid, member_pid);
            let stranger_group =
                std::fs::read_to_string(format!("/proc/{stranger_pid}/stat")).unwrap();
            let stranger_pgid = stranger_group
                .rsplit_once(") ")
                .and_then(|(_, r)| r.split_whitespace().nth(2))
                .unwrap()
                .to_owned();
            assert_ne!(
                stranger_pgid,
                root_pid.to_string(),
                "trial {trials}: the stranger must not be in the root's group"
            );
            let first = end_with(&mut root, &CompleteTreeMembers::default());
            if let TreeEndVerdict::StillAlive(prior) = first {
                let _ = end_with(&mut root, &prior);
            }
            assert!(
                running(stranger_pid),
                "trial {trials}: the stranger under the recycled number was hit"
            );
            stranger.kill().unwrap();
            let _ = stranger.wait();
        }
    }
    for dummy in dummies.iter_mut() {
        let _ = dummy.kill();
    }
    for dummy in dummies.iter_mut() {
        let _ = dummy.wait();
    }
    println!("recycled-member trials={trials} recycled={recycled}");
    assert!(
        recycled > 0,
        "no trial recycled the number; the proof never ran"
    );
}

/// A member that leaves by setsid around the reap look: left before the
/// look it is never adopted and never signalled; adopted while still a
/// member it is still ours after it leaves — named as still alive, and
/// the retry ends it. The race is swept across the look; each trial
/// asserts the shape the reap actually saw. Runs only in the sandbox.
#[allow(unsafe_code)]
#[test]
fn reuse_setsid_leaver_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndOptions, TreeEndVerdict};
    use std::sync::mpsc::channel;
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    let mut dummies = Vec::new();
    for _ in 0..300 {
        let mut command = Command::new("/bin/sleep");
        command.arg("120").process_group(0).stdin(Stdio::null());
        dummies.push(Waited::spawn(&mut command).unwrap());
    }
    let end_with = |child: &mut Waited, prior: &CompleteTreeMembers| {
        crate::kill_tree::end_contained_tree(
            child,
            &TreeEndOptions {
                prior,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: false,
                deadline: Instant::now() + LIMIT,
                proc_root: None,
            },
        )
    };
    let mut trials = 0u32;
    let mut adopted_trials = 0u32;
    let mut left_trials = 0u32;
    for _ in 0..16 {
        trials += 1;
        let delay = Duration::from_millis((trials % 4) as u64);
        // The member blocks reading a fifo by path (an async shell gets
        // stdin from /dev/null, so a plain pipe never reaches it), then
        // execs into its own session (same number, still our descendant).
        // The root exits at once, unreaped.
        // /tmp is the sandbox tmpfs; TMPDIR points at a read-only bind.
        let fifo =
            std::path::PathBuf::from(format!("/tmp/wefton-r5-go-{}-{trials}", std::process::id()));
        let _ = std::fs::remove_file(&fifo);
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo on a path this trial owns.
        let made = unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) };
        assert_eq!(
            made,
            0,
            "mkfifo {}: {}",
            fifo.display(),
            std::io::Error::last_os_error()
        );
        let mut write = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&fifo)
            .unwrap();
        // Held to the trial's end: the member's open must never wait for
        // a writer, however late it starts.
        let hold = write.try_clone().unwrap();
        let mut root_command = Command::new("/bin/sh");
        root_command
            .args([
                "-c",
                &format!(
                    "sh -c 'read x <{}; exec setsid sleep 60' & echo $!; exit 0",
                    fifo.display()
                ),
            ])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(std::process::Stdio::piped());
        let mut root = Waited::spawn(&mut root_command).unwrap();
        let root_pid = root.id_for_words();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(root.take_stdout().unwrap()),
            &mut line,
        )
        .unwrap();
        let leaver: u32 = line.trim().parse().unwrap();
        assert_ne!(leaver, root_pid);
        for _ in 0..200 {
            let zombie =
                std::fs::read_to_string(format!("/proc/{root_pid}/stat")).is_ok_and(|stat| {
                    stat.rsplit_once(") ")
                        .is_some_and(|(_, r)| r.starts_with('Z'))
                });
            if zombie {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let before = std::fs::read_to_string(format!("/proc/{leaver}/stat")).unwrap();
        let before_pgid = before
            .rsplit_once(") ")
            .and_then(|(_, r)| r.split_whitespace().nth(2))
            .unwrap()
            .to_owned();
        if before_pgid != root_pid.to_string() {
            let cmdline = std::fs::read_to_string(format!("/proc/{leaver}/cmdline"))
                .unwrap_or_default()
                .replace('\0', " ");
            panic!(
                "trial {trials}: leaver={leaver} root={root_pid} pgid={before_pgid} stat={before:?} cmd={cmdline:?}"
            );
        }
        let (ready, go) = channel::<()>();
        let killer = std::thread::spawn(move || {
            let _ = go.recv();
            std::thread::sleep(delay);
            use std::io::Write;
            write.write_all(b"x\n").unwrap();
            write.flush().unwrap();
        });
        let _ = ready.send(());
        root.wait().unwrap();
        killer.join().unwrap();
        // Whether the reap look saw the leaver while it was still a
        // member: adopted then, it is still ours after it leaves.
        let adopted = root
            .leftovers_after_reap()
            .is_some_and(|left| left.iter().any(|one| one.pid() == leaver));
        if adopted {
            adopted_trials += 1;
        } else {
            left_trials += 1;
        }
        // Wait until the leaver is out: its own session and group.
        for _ in 0..200 {
            let row = std::fs::read_to_string(format!("/proc/{leaver}/stat")).unwrap();
            let pgid = row
                .rsplit_once(") ")
                .and_then(|(_, r)| r.split_whitespace().nth(2))
                .unwrap()
                .to_owned();
            if pgid == leaver.to_string() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let row = std::fs::read_to_string(format!("/proc/{leaver}/stat")).unwrap();
        let rest = row.rsplit_once(") ").unwrap().1.to_owned();
        let fields: Vec<&str> = rest.split_whitespace().collect();
        assert_eq!(
            fields[2],
            leaver.to_string(),
            "trial {trials}: the leaver leads its group now"
        );
        let first = end_with(&mut root, &CompleteTreeMembers::default());
        if adopted {
            // Still ours: named as still alive, and the retry ends it.
            let TreeEndVerdict::StillAlive(prior) = first else {
                panic!("trial {trials}: the adopted leaver must be named, got {first:?}");
            };
            assert!(
                prior.contains_key(&leaver),
                "trial {trials}: the adopted leaver must be named"
            );
            let second = end_with(&mut root, &prior);
            assert_eq!(
                second,
                TreeEndVerdict::ProvenEmpty,
                "trial {trials}: the retry must end the adopted leaver, got {second:?}"
            );
            assert!(
                !running(leaver),
                "trial {trials}: the adopted leaver was not ended"
            );
        } else {
            // Left before the look: never adopted, never signalled.
            assert_eq!(
                first,
                TreeEndVerdict::ProvenEmpty,
                "trial {trials}: nothing was adopted, got {first:?}"
            );
            assert!(
                running(leaver),
                "trial {trials}: the leaver that was never adopted was hit"
            );
            if let Some(target) = crate::proc_ref::Signallable::adopt_current_holder(leaver) {
                target.signal(rustix::process::Signal::KILL);
            }
        }
        drop(hold);
        let _ = std::fs::remove_file(&fifo);
    }
    for mut dummy in dummies {
        let _ = dummy.kill();
        let _ = dummy.wait();
    }
    println!("setsid-leaver trials={trials} adopted={adopted_trials} left={left_trials}");
}

/// The deterministic half of the leaver race: the member leaves before the
/// reap look runs, so it is never adopted and never signalled, on the
/// first end call or on a retry. Runs only in the sandbox.
#[allow(unsafe_code)]
#[test]
fn reuse_setsid_left_before_look_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndOptions, TreeEndVerdict};
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    // /tmp is the sandbox tmpfs; TMPDIR points at a read-only bind.
    let fifo = std::path::PathBuf::from(format!("/tmp/wefton-r7-go-{}", std::process::id()));
    let _ = std::fs::remove_file(&fifo);
    let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: mkfifo on a path this trial owns.
    let made = unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) };
    assert_eq!(
        made,
        0,
        "mkfifo {}: {}",
        fifo.display(),
        std::io::Error::last_os_error()
    );
    let mut write = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo)
        .unwrap();
    let mut root_command = Command::new("/bin/sh");
    root_command
        .args([
            "-c",
            &format!(
                "sh -c 'read x <{}; exec setsid sleep 60' & echo $!; exit 0",
                fifo.display()
            ),
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(std::process::Stdio::piped());
    let mut root = Waited::spawn(&mut root_command).unwrap();
    let root_pid = root.id_for_words();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(root.take_stdout().unwrap()),
        &mut line,
    )
    .unwrap();
    let leaver: u32 = line.trim().parse().unwrap();
    assert_ne!(leaver, root_pid);
    // Release the member and wait until it leads its own group — all
    // before the reap look below runs.
    use std::io::Write;
    write.write_all(b"x\n").unwrap();
    write.flush().unwrap();
    for _ in 0..200 {
        let row = std::fs::read_to_string(format!("/proc/{leaver}/stat")).unwrap();
        let pgid = row
            .rsplit_once(") ")
            .and_then(|(_, r)| r.split_whitespace().nth(2))
            .unwrap()
            .to_owned();
        if pgid == leaver.to_string() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let row = rv_row(leaver);
    println!("RV-L left row={row}");
    assert!(rv_left(&row, leaver), "the setsid must have happened");
    root.wait().unwrap();
    assert!(
        root.leftovers_after_reap()
            .is_none_or(|left| left.iter().all(|one| one.pid() != leaver)),
        "the leaver that left before the look must not be adopted"
    );
    let end_with = |child: &mut Waited, prior: &CompleteTreeMembers| {
        crate::kill_tree::end_contained_tree(
            child,
            &TreeEndOptions {
                prior,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: false,
                deadline: Instant::now() + LIMIT,
                proc_root: None,
            },
        )
    };
    let first = end_with(&mut root, &CompleteTreeMembers::default());
    if let TreeEndVerdict::StillAlive(prior) = first {
        let _ = end_with(&mut root, &prior);
    }
    assert!(running(leaver), "the leaver that was never adopted was hit");
    if let Some(target) = crate::proc_ref::Signallable::adopt_current_holder(leaver) {
        target.signal(rustix::process::Signal::KILL);
    }
    let _ = std::fs::remove_file(&fifo);
}

#[test]
fn real_iso_a_number_given_again_is_never_hit() {
    run_inner("reap_reuse_tests::reuse_inner");
}

#[test]
fn real_iso_a_recycled_group_is_not_named_and_not_hit() {
    run_inner("reap_reuse_tests::reuse_recycled_group_inner");
}

/// A stranger that takes an adopted number between the open and the
/// signal is never hit: the held pidfd pins the dead member, so the
/// re-proof fails even where the stranger shares group, session and
/// start tick. Runs only in the sandbox.
#[test]
fn reuse_signal_after_recycle_inner() {
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    let Some(last) = numbers() else {
        println!("{REFUSED}");
        return;
    };
    let start_of = |pid: u32| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|row| row.rsplit_once(") ").map(|(_, rest)| rest.to_owned()))
            .and_then(|rest| rest.split_whitespace().nth(19)?.parse::<u64>().ok())
    };
    // Our own child in our own group and session: the stranger below is
    // spawned the same way, so only the held pidfd tells them apart.
    let mut member_command = Command::new("/bin/sleep");
    member_command.arg("60").stdin(Stdio::null());
    let mut member = Waited::spawn(&mut member_command).unwrap();
    let number = member.id_for_words();
    let member_start = start_of(number).expect("the member shows");
    let held = crate::proc_ref::Signallable::adopt_recorded(number, member_start)
        .expect("the live member adopts");
    member.kill().unwrap();
    member.wait().unwrap();
    let mut stranger = None;
    for _ in 0..200 {
        std::fs::write(&last, (number - 1).to_string()).unwrap();
        let mut command = Command::new("/bin/sleep");
        command.arg("120").stdin(Stdio::null());
        let mut fresh = Waited::spawn(&mut command).unwrap();
        if fresh.id_for_words() == number {
            stranger = Some(fresh);
            break;
        }
        let _ = fresh.kill();
        let _ = fresh.wait();
    }
    let Some(mut stranger) = stranger else {
        panic!("the number {number} was never recycled");
    };
    let stranger_start = start_of(number).expect("the stranger shows");
    println!("signal-after-recycle member={member_start} stranger={stranger_start}");
    assert!(
        !held.signal(rustix::process::Signal::KILL),
        "a signal to the recycled number must be refused"
    );
    assert!(running(number), "the stranger under {number} was hit");
    stranger.kill().unwrap();
    let _ = stranger.wait();
}

/// A reaped root's number taken by a stranger below a tracked process is
/// adopted with the stranger's own identity, never the root's old one.
/// The live replacement of the fake-view seed test. Runs only in the
/// sandbox.
#[allow(unsafe_code)]
#[test]
fn reuse_recycled_below_tracked_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndOptions, TreeEndVerdict};
    use std::collections::BTreeMap;
    let Ok(outside) = std::env::var(INNER) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    assert_ne!(pid_namespace(), outside, "needs a pid namespace of its own");
    let Some(last) = numbers() else {
        println!("{REFUSED}");
        return;
    };
    let start_of = |pid: u32| {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|row| row.rsplit_once(") ").map(|(_, rest)| rest.to_owned()))
            .and_then(|rest| rest.split_whitespace().nth(19)?.parse::<u64>().ok())
    };
    // The tracked process spawns one sleeper per line we feed it and
    // prints its number; it stays their parent.
    // SAFETY: a pipe this test owns; both ends are closed by owners.
    use std::os::fd::FromRawFd;
    let mut ends = [0; 2];
    assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
    let (read, mut write) = unsafe {
        (
            std::os::fd::OwnedFd::from_raw_fd(ends[0]),
            std::fs::File::from_raw_fd(ends[1]),
        )
    };
    let mut tracked_command = Command::new("/bin/sh");
    tracked_command
        .args(["-c", "while read x; do sleep 60 & echo $!; done"])
        .process_group(0)
        .stdin(Stdio::from(read))
        .stdout(std::process::Stdio::piped());
    let mut tracked = Waited::spawn(&mut tracked_command).unwrap();
    let tracked_pid = tracked.id_for_words();
    let tracked_start = start_of(tracked_pid).expect("the tracked shows");
    let mut output = std::io::BufReader::new(tracked.take_stdout().unwrap());
    // The root exits and is reaped; its number is free.
    let mut root_command = Command::new("/bin/sh");
    root_command
        .args(["-c", "exit 0"])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let mut root = Waited::spawn(&mut root_command).unwrap();
    let root_pid = root.id_for_words();
    for _ in 0..200 {
        if start_of(root_pid).is_some()
            && std::fs::read_to_string(format!("/proc/{root_pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, r)| r.starts_with('Z'))
            })
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let root_start = start_of(root_pid).expect("the zombie root shows");
    root.wait().unwrap();
    // Recycle the root's number to a stranger below the tracked process.
    let mut siblings = Vec::new();
    let mut found = None;
    for _ in 0..50 {
        std::fs::write(&last, (root_pid - 1).to_string()).unwrap();
        use std::io::Write;
        write.write_all(b"x\n").unwrap();
        write.flush().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut output, &mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();
        siblings.push(child);
        if child == root_pid {
            found = Some(child);
            break;
        }
    }
    let stranger = found.expect("the root's number is recycled below the tracked");
    let stranger_start = start_of(stranger).expect("the stranger shows");
    println!("below-tracked root={root_start} stranger={stranger_start}");
    // Drain only looks: the number is tracked with the stranger's own
    // identity, never the root's old one.
    let prior =
        CompleteTreeMembers::from_test_entries(BTreeMap::from([(tracked_pid, tracked_start)]));
    assert!(prior.contains_key(&tracked_pid));
    let verdict = crate::kill_tree::end_contained_tree(
        &mut root,
        &TreeEndOptions {
            prior: &prior,
            cgroup: None,
            mode: TreeEndMode::Drain,
            reap_root: false,
            deadline: Instant::now() + LIMIT,
            proc_root: None,
        },
    );
    let TreeEndVerdict::StillAlive(alive) = verdict else {
        panic!("the live tree must be named, got {verdict:?}");
    };
    assert!(alive.contains_key(&tracked_pid));
    assert_eq!(
        alive.get(&stranger).copied(),
        Some(stranger_start),
        "the recycled number is tracked with the new identity"
    );
    for sibling in siblings {
        if let Some(target) = crate::proc_ref::Signallable::adopt_current_holder(sibling) {
            target.signal(rustix::process::Signal::KILL);
        }
    }
    tracked.kill().unwrap();
    let _ = tracked.wait();
}

#[test]
fn real_iso_a_recycled_member_is_never_adopted_or_hit() {
    run_inner("reap_reuse_tests::reuse_left_behind_recycle_inner");
}

#[test]
fn real_iso_a_setsid_leaver_is_never_adopted_or_hit() {
    run_inner("reap_reuse_tests::reuse_setsid_leaver_inner");
}

#[test]
fn real_iso_a_stranger_between_open_and_signal_is_never_hit() {
    run_inner("reap_reuse_tests::reuse_signal_after_recycle_inner");
}

#[test]
fn real_iso_a_recycled_number_below_tracked_is_adopted_new() {
    run_inner("reap_reuse_tests::reuse_recycled_below_tracked_inner");
}

fn run_inner(inner: &str) {
    if std::env::var_os(INNER).is_some() {
        return;
    }
    let output = Command::new("bwrap")
        .args(["--die-with-parent", "--unshare-user", "--unshare-pid"])
        .args(["--cap-add", "ALL", "--ro-bind", "/", "/"])
        .args(["--proc", "/proc", "--dev-bind", "/dev", "/dev"])
        .args(["--tmpfs", "/tmp", "--"])
        .arg(std::env::current_exe().expect("own test program"))
        .args(["--exact", inner])
        .args(["--nocapture", "--test-threads=1"])
        .env(INNER, pid_namespace())
        .stdin(Stdio::null())
        .output()
        .expect("bwrap");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{said}"
    );
    if said.contains(REFUSED) {
        eprintln!("{REFUSED} (not run)");
    }
}

// ---- the reviewer's r5 reproductions, as tests of the tree ----

/// A root in its own group that starts `script` detached, prints the
/// member's number, and exits (A) or sleeps (B).
fn rv_sh(script: &str) -> (Waited, u32) {
    let mut root = Command::new("/bin/sh")
        .args(["-c", script])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map(Waited::of_new)
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(root.take_stdout().unwrap()),
        &mut line,
    )
    .unwrap();
    (root, line.trim().parse().unwrap())
}

/// "state ppid pgrp sid" of `pid`, or "gone".
fn rv_row(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|s| {
            let rest = &s[s.rfind(')').unwrap() + 2..];
            rest.split(' ').take(4).collect::<Vec<_>>().join(" ")
        })
        .unwrap_or_else(|_| "gone".into())
}

fn rv_opts(
    prior: &crate::kill_tree::CompleteTreeMembers,
    mode: crate::kill_tree::TreeEndMode,
    reap: bool,
    ms: u64,
) -> crate::kill_tree::TreeEndOptions<'_> {
    crate::kill_tree::TreeEndOptions {
        prior,
        cgroup: None,
        mode,
        reap_root: reap,
        deadline: Instant::now() + Duration::from_millis(ms),
        proc_root: None,
    }
}

/// Whether the row shows `pid` leading its own group and session.
fn rv_left(row: &str, pid: u32) -> bool {
    let fields: Vec<&str> = row.split(' ').collect();
    let want = pid.to_string();
    fields.len() == 4 && fields[2] == want && fields[3] == want
}

/// Shape A: a member taken into the leftovers at the
/// reap that calls setsid afterwards is still ours: the end names it as
/// still alive (never a false ProvenEmpty with it running), and the retry
/// ends it. Runs only in the sandbox.
#[test]
fn reuse_rv_leftover_setsid_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndVerdict, end_contained_tree};
    if std::env::var_os(INNER).is_none() {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let (mut root, child) = rv_sh("(sleep 1; exec setsid sleep 30) >/dev/null & echo $!; exit 0");
    std::thread::sleep(Duration::from_millis(200));
    let reaped = root.wait();
    println!(
        "RV-A wait_group={reaped:?} row(state ppid pgrp sid)={}",
        rv_row(child)
    );
    assert!(reaped.is_ok());
    // Adopted while still a member: the look ran before the setsid.
    assert!(
        root.leftovers_after_reap()
            .is_some_and(|left| left.iter().any(|one| one.pid() == child)),
        "the member must be adopted before it leaves"
    );
    std::thread::sleep(Duration::from_millis(1600));
    let row = rv_row(child);
    println!("RV-A after setsid row={row}");
    assert!(rv_left(&row, child), "the setsid must have happened");
    let none = CompleteTreeMembers::default();
    let verdict = end_contained_tree(&mut root, &rv_opts(&none, TreeEndMode::Kill, true, 5000));
    std::thread::sleep(Duration::from_millis(300));
    println!(
        "RV-A verdict={verdict:?} child_running={} row={}",
        running(child),
        rv_row(child)
    );
    let TreeEndVerdict::StillAlive(prior) = verdict else {
        panic!("the adopted member after setsid must be named, got {verdict:?}");
    };
    assert!(prior.contains_key(&child));
    assert!(running(child));
    let second = end_contained_tree(&mut root, &rv_opts(&prior, TreeEndMode::Kill, true, 5000));
    assert_eq!(
        second,
        TreeEndVerdict::ProvenEmpty,
        "the retry must end the adopted member, got {second:?}"
    );
    assert!(!running(child), "the adopted member was not ended");
}

/// Shape B: a member held in `prior` that calls
/// setsid between two end attempts (the shape of close and drop) is
/// still signalled by the retry: no false ProvenEmpty with it running.
/// Runs only in the sandbox.
#[test]
fn reuse_rv_prior_setsid_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndVerdict, end_contained_tree};
    if std::env::var_os(INNER).is_none() {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let (mut root, child) = rv_sh("(sleep 1; exec setsid sleep 30) >/dev/null & echo $!; sleep 2");
    let none = CompleteTreeMembers::default();
    let first = end_contained_tree(&mut root, &rv_opts(&none, TreeEndMode::Drain, false, 300));
    println!(
        "RV-B first={first:?} row(state ppid pgrp sid)={}",
        rv_row(child)
    );
    let TreeEndVerdict::StillAlive(prior) = first else {
        panic!("unexpected {first:?}");
    };
    assert!(prior.contains_key(&child));
    std::thread::sleep(Duration::from_millis(2500));
    let row = rv_row(child);
    println!("RV-B before retry row={row}");
    assert!(rv_left(&row, child), "the setsid must have happened");
    let second = end_contained_tree(&mut root, &rv_opts(&prior, TreeEndMode::Kill, true, 5000));
    std::thread::sleep(Duration::from_millis(300));
    println!(
        "RV-B second={second:?} child_running={} row={}",
        running(child),
        rv_row(child)
    );
    assert_eq!(
        second,
        TreeEndVerdict::ProvenEmpty,
        "the retry must end the adopted member, got {second:?}"
    );
    assert!(!running(child), "the adopted member was not ended");
}

/// Follow-up: more members than descriptors (120 members,
/// a table of 64): the end works through them in portions instead of
/// holding a pin for every member, ends them all, and never reports an
/// empty tree with members alive. Runs only in the sandbox.
#[test]
fn reuse_rv_fd_limit_inner() {
    use crate::kill_tree::{CompleteTreeMembers, TreeEndMode, TreeEndVerdict, end_contained_tree};
    if std::env::var_os(INNER).is_none() {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let (mut root, _) = rv_sh(
        "i=0; while [ $i -lt 120 ]; do sleep 30 >/dev/null & i=$((i+1)); done; echo $$; exit 0",
    );
    let id = root.id_for_words();
    std::thread::sleep(Duration::from_millis(500));
    // Live members of the root's group, counted with the table
    // restored: counting itself needs descriptors.
    let count = || {
        let lim = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        rustix::process::setrlimit(
            rustix::process::Resource::Nofile,
            rustix::process::Rlimit {
                current: lim.maximum,
                maximum: lim.maximum,
            },
        )
        .unwrap();
        let n = {
            std::fs::read_dir("/proc")
                .unwrap()
                .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
                .filter(|&p| {
                    p != id && {
                        let row = rv_row(p);
                        let f: Vec<&str> = row.split(' ').collect();
                        f.len() == 4 && f[2] == id.to_string() && f[0] != "Z"
                    }
                })
                .count()
        };
        rustix::process::setrlimit(rustix::process::Resource::Nofile, lim).unwrap();
        n
    };
    // All 120 spawn before the root exits (the wait below only returns
    // then), so the pressure is real.
    assert_eq!(count(), 120, "the trial needs its 120 members");
    let old = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    rustix::process::setrlimit(
        rustix::process::Resource::Nofile,
        rustix::process::Rlimit {
            current: Some(64),
            maximum: old.maximum,
        },
    )
    .unwrap();
    let reaped = root.wait();
    assert!(reaped.is_ok());
    let mut prior = CompleteTreeMembers::default();
    let mut verdict = TreeEndVerdict::NotProvable("no round ran".to_owned());
    for round in 0..4 {
        verdict = end_contained_tree(&mut root, &rv_opts(&prior, TreeEndMode::Kill, true, 5000));
        std::thread::sleep(Duration::from_millis(300));
        match &verdict {
            TreeEndVerdict::StillAlive(held) => {
                println!(
                    "RV-C round {round}: StillAlive({}) alive={}",
                    held.len(),
                    count()
                );
                prior = held.clone();
            }
            other => {
                println!("RV-C round {round}: {other:?} alive={}", count());
                break;
            }
        }
    }
    assert_eq!(
        verdict,
        TreeEndVerdict::ProvenEmpty,
        "the portions must end all 120 members, got {verdict:?}"
    );
    assert_eq!(count(), 0, "no member may survive the portions");
}

#[test]
fn real_iso_a_setsid_leaver_before_the_look_is_never_hit() {
    run_inner("reap_reuse_tests::reuse_setsid_left_before_look_inner");
}

#[test]
fn real_iso_rv_leftover_setsid() {
    run_inner("reap_reuse_tests::reuse_rv_leftover_setsid_inner");
}

#[test]
fn real_iso_rv_prior_setsid() {
    run_inner("reap_reuse_tests::reuse_rv_prior_setsid_inner");
}

#[test]
fn real_iso_rv_fd_limit_portions() {
    run_inner("reap_reuse_tests::reuse_rv_fd_limit_inner");
}
