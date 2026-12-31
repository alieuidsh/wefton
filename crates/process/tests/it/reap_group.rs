//! The wait for a child that leads its own group: the group ends first,
//! the root is reaped last.
#![cfg(target_os = "linux")]

use std::io::{BufRead, Read};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wefton_process::reap::{GROUP_END_LIMIT, GroupEnd, try_wait_group, wait_group};

fn sh(script: &str, own_group: bool) -> wefton_process::reap::Waited {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if own_group {
        command.process_group(0);
    }
    wefton_process::reap::Waited::spawn(&mut command).expect("spawn a shell")
}

fn printed_pid(child: &mut wefton_process::reap::Waited) -> u32 {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut line = String::new();
    let stdout = child.take_stdout().expect("piped");
    let timeout = Timespec {
        tv_sec: 60,
        tv_nsec: 0,
    };
    assert!(
        poll(&mut [PollFd::new(&stdout, PollFlags::IN)], Some(&timeout)).unwrap() > 0,
        "pid was not printed"
    );
    std::io::BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read the pid");
    let pid = line.trim().parse().expect("a pid");
    assert!(pid > 1);
    pid
}

fn watch(pid: u32) -> Result<OwnedFd, rustix::io::Errno> {
    assert!(pid > 1);
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).expect("pid fits"))
        .expect("positive pid");
    rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty())
}

fn has_exited(fd: &OwnedFd, seconds: i64) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let timeout = Timespec {
        tv_sec: seconds,
        tv_nsec: 0,
    };
    poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&timeout)).expect("poll pidfd") > 0
}

#[test]
fn a_grandchild_that_ignores_term_is_ended_before_the_reap() {
    let mut root = sh(
        "exec 3<&0; trap '' TERM; cat <&3 >/dev/null 2>&1 & echo $!",
        true,
    );
    let _hold = root.take_stdin().expect("hold the grandchild");
    let grandchild = printed_pid(&mut root);
    let grandchild_fd = watch(grandchild).expect("pin the held grandchild");
    assert!(
        !has_exited(&grandchild_fd, 0),
        "the grandchild must be held"
    );
    let reaped = wait_group(&mut root, GROUP_END_LIMIT).expect("wait");
    assert_eq!(reaped.status.code(), Some(0));
    assert_eq!(reaped.group, GroupEnd::Empty);
    assert!(has_exited(&grandchild_fd, 60), "{grandchild} survived");
}

#[test]
fn try_wait_does_not_block_on_a_running_root() {
    let mut root = sh(
        "exec 3<&0; cat <&3 >/dev/null 2>&1 & echo $!; exec cat <&3",
        true,
    );
    let _hold = root.take_stdin().expect("hold the group");
    let member = printed_pid(&mut root);
    let member_fd = watch(member).expect("pin the held member");
    assert!(
        try_wait_group(&mut root, GROUP_END_LIMIT)
            .expect("try_wait")
            .is_none()
    );
    assert!(
        !has_exited(&member_fd, 0),
        "a running root's group is left alone"
    );
    assert!(root.id_for_words() > 1);
    root.kill().expect("end our own root");
    let reaped = wait_group(&mut root, GROUP_END_LIMIT).expect("wait");
    assert_eq!(reaped.group, GroupEnd::Empty);
    assert!(has_exited(&member_fd, 60), "{member} survived");
}

#[test]
fn a_child_in_our_group_has_nothing_signalled() {
    let mut root = sh("exec 3<&0; cat <&3 >/dev/null 2>&1 & echo $!", false);
    let hold = root.take_stdin().expect("hold the member");
    let member = printed_pid(&mut root);
    let member_fd = watch(member).expect("pin the held member");
    let reaped = wait_group(&mut root, GROUP_END_LIMIT).expect("wait");
    assert!(matches!(reaped.group, GroupEnd::NotSignalled(_)));
    assert!(
        !has_exited(&member_fd, 0),
        "not our rule: {member} must live on"
    );
    drop(hold);
    assert!(
        has_exited(&member_fd, 60),
        "released member {member} survived"
    );
}

#[test]
fn a_process_with_its_own_session_lives_on() {
    let dir = tempfile::tempdir().expect("scratch");
    let file = dir.path().join("pid");
    let script = format!(
        "exec 3<&0; setsid sh -c 'echo $$ > \"{0}\"; exec cat <&3' <&3 >/dev/null 2>&1 & \
         n=0; while [ ! -s \"{0}\" ] && [ \"$n\" -lt 6000 ]; do sleep 0.01; n=$((n + 1)); done; test -s \"{0}\"",
        file.display()
    );
    let mut root = sh(&script, true);
    let hold = root.take_stdin().expect("hold the detached member");
    let reaped = wait_group(&mut root, GROUP_END_LIMIT).expect("wait");
    assert_eq!(reaped.group, GroupEnd::Empty);
    let detached: u32 = std::fs::read_to_string(&file)
        .expect("pid file")
        .trim()
        .parse()
        .expect("a pid");
    assert!(detached > 1);
    let detached_fd = watch(detached).expect("pin the held detached member");
    assert!(
        !has_exited(&detached_fd, 0),
        "{detached} has its own session"
    );
    drop(hold);
    assert!(
        has_exited(&detached_fd, 60),
        "released member {detached} survived"
    );
}

#[test]
fn past_the_limit_the_members_are_named_and_not_signalled() {
    let mut root = sh("exec 3<&0; cat <&3 >/dev/null 2>&1 & echo $!", true);
    let hold = root.take_stdin().expect("hold the member");
    let member = printed_pid(&mut root);
    let member_fd = watch(member).expect("pin the held member");
    let reaped = wait_group(&mut root, Duration::ZERO).expect("wait");
    let GroupEnd::Unproven { survivors, .. } = &reaped.group else {
        panic!("expected an unproven end, got {:?}", reaped.group);
    };
    assert!(survivors.iter().any(|one| one.pid == member));
    assert!(
        !has_exited(&member_fd, 0),
        "nothing is signalled past the limit"
    );
    // After the reap nobody signals the group, a second wait included.
    let again = wait_group(&mut root, GROUP_END_LIMIT).expect("wait again");
    assert!(matches!(again.group, GroupEnd::NotSignalled(_)));
    assert!(!has_exited(&member_fd, 0));
    drop(hold);
    assert!(
        has_exited(&member_fd, 60),
        "released member {member} survived"
    );
}

#[test]
fn a_root_exiting_as_the_wait_starts_ends_its_group_every_time() {
    let stop = Arc::new(AtomicBool::new(false));
    let churn: Vec<_> = (0..4)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let _ = Command::new("/bin/true").status();
                }
            })
        })
        .collect();
    let mut proven = 0;
    for _ in 0..200 {
        let mut root = sh("exec 3<&0; cat <&3 >/dev/null 2>&1 & echo $!", true);
        let _hold = root.take_stdin().expect("hold the member");
        // No pause: the root is still exiting when the wait starts.
        let reaped = wait_group(&mut root, GROUP_END_LIMIT).expect("wait");
        let mut text = String::new();
        root.take_stdout()
            .expect("piped")
            .read_to_string(&mut text)
            .expect("read the pid");
        let member: u32 = text.trim().parse().expect("a pid");
        let gone = match watch(member) {
            Ok(fd) => has_exited(&fd, 60),
            Err(rustix::io::Errno::SRCH) => true,
            Err(error) => panic!("could not pin member {member}: {error}"),
        };
        if reaped.group == GroupEnd::Empty && gone {
            proven += 1;
        }
    }
    stop.store(true, Ordering::SeqCst);
    for thread in churn {
        let _ = thread.join();
    }
    assert_eq!(proven, 200);
}
