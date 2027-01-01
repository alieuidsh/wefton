use super::*;

pub(super) fn pid_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}/stat")).exists()
        && !wefton_isolation_backends::bwrap_launch::wrapper_exited(pid)
}

/// Start tick of one process from `/proc`, used to tell a recorded PID
/// apart from a later process that reused the same number.
pub fn proc_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let tail = stat.rsplit_once(") ")?.1;
    tail.split_whitespace().nth(19)?.parse().ok()
}

/// Real memory of one process tree in MB: the root and every process
/// below it, each counted once. Bounded: at most 65536 `/proc` entries
/// are read. `None` when the root itself cannot be read. 0 and 1 never
/// name the root.
pub fn tree_resident_mb(root: u32) -> Option<u64> {
    tree_resident_mb_in(root, std::path::Path::new("/proc"))
}

/// [`tree_resident_mb`] against a chosen process table, so tests plant
/// their own.
pub fn tree_resident_mb_in(root: u32, proc: &std::path::Path) -> Option<u64> {
    fn rss_kb(proc: &std::path::Path, pid: u32) -> Option<u64> {
        let status = std::fs::read_to_string(proc.join(pid.to_string()).join("status")).ok()?;
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?;
        line.split_whitespace().next()?.parse().ok()
    }
    if root <= 1 {
        return None;
    }
    let mut kids: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    let mut live = std::collections::HashSet::new();
    for entry in std::fs::read_dir(proc).ok()?.flatten().take(65_536) {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(proc.join(entry.file_name()).join("stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        live.insert(pid);
        kids.entry(ppid).or_default().push(pid);
    }
    if !live.contains(&root) {
        return None;
    }
    let mut total_kb = rss_kb(proc, root)?;
    let mut stack = vec![root];
    let mut seen = std::collections::HashSet::from([root]);
    while let Some(pid) = stack.pop() {
        if let Some(more) = kids.get(&pid) {
            for child in more {
                if seen.insert(*child) {
                    total_kb += rss_kb(proc, *child).unwrap_or(0);
                    stack.push(*child);
                }
            }
        }
    }
    Some(total_kb / 1024)
}

/// Which boot of the machine this is: a recorded start time means
/// something only within the boot that recorded it.
pub(super) fn boot_id() -> Option<String> {
    let text = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(text.trim().to_owned())
}

/// The recorded root of one of this session's process trees, or `None`
/// when the record cannot name a process. A process is known by its number
/// and start time, never by its name: a number without a start time, or
/// one recorded before the last boot, is not signalled.
fn recorded_process(session: &serde_json::Value, key: &str) -> Option<(u32, u64)> {
    if let Some(boot) = session.get("boot_id").and_then(|value| value.as_str())
        && boot_id().is_some_and(|now| now != boot)
    {
        return None;
    }
    let pid = session.get(format!("{key}pid"))?.as_u64()?;
    let start = session.get(format!("{key}pid_start"))?.as_u64()?;
    Some((u32::try_from(pid).ok()?, start))
}

/// End the browser process tree of one session and remove its state.
/// It answers only when the recorded tree is gone; otherwise it says which
/// processes are left and keeps the record for another close.
pub fn close_session(lay: &BrowserSpacePaths) -> Result<bool, WeftonError> {
    let Some(session) = read_session(&lay.session_file) else {
        return Ok(false);
    };
    if let Some(browser) = recorded_process(&session, "") {
        end_tree(browser)?;
    }
    // The holder notices the end within a second and removes the
    // session's socket; wait for it, so a new session of this space
    // never shares the socket directory with an ending one.
    if let Some(holder) = session.get("holder_pid").and_then(|value| value.as_u64()) {
        let holder = holder as u32;
        let recorded = recorded_process(&session, "holder_");
        let running = || {
            pid_alive(holder)
                && recorded.is_none_or(|(pid, start)| proc_start_time(pid) == Some(start))
        };
        let begin = std::time::Instant::now();
        while running() && begin.elapsed() < std::time::Duration::from_secs(3) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Some(recorded) = recorded
            && running()
        {
            end_tree(recorded)?;
        }
    }
    // The session file is this call's record; the socket directory
    // belongs to whoever owns the worker (the holder, the supervisor),
    // so only they remove it. Ending the session never removes it here,
    // and the next open reuses the running worker.
    let _ = std::fs::remove_file(&lay.session_file);
    Ok(true)
}

pub(super) fn pipe_pair() -> Option<(std::fs::File, std::fs::File)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0_i32; 2];
    #[allow(unsafe_code)]
    let made = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if made == -1 {
        return None;
    }
    #[allow(unsafe_code)]
    unsafe {
        Some((
            std::fs::File::from_raw_fd(fds[0]),
            std::fs::File::from_raw_fd(fds[1]),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_tree_resident_counts_the_tree_once() {
        let dir = std::env::temp_dir().join(format!(
            "wefton-tree-rss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // 100 with 1000 kB, its child 101 with 2000 kB, grandchild 102
        // with 4000 kB; a stranger 200 with 99999 kB; a non-pid entry.
        for (pid, ppid, rss) in [
            (100, 1, 1000),
            (101, 100, 2000),
            (102, 101, 4000),
            (200, 1, 99999),
        ] {
            let proc = dir.join(pid.to_string());
            std::fs::create_dir_all(&proc).unwrap();
            std::fs::write(proc.join("stat"), format!("{pid} (test) S {ppid} 0 0")).unwrap();
            std::fs::write(
                proc.join("status"),
                format!("Name:\ttest\nVmRSS:\t{rss} kB\n"),
            )
            .unwrap();
        }
        std::fs::create_dir_all(dir.join("self")).unwrap();
        assert_eq!(
            tree_resident_mb_in(100, &dir),
            Some((1000 + 2000 + 4000) / 1024)
        );
        assert_eq!(tree_resident_mb_in(101, &dir), Some((2000 + 4000) / 1024));
        assert_eq!(tree_resident_mb_in(200, &dir), Some(99999 / 1024));
        assert_eq!(tree_resident_mb_in(999, &dir), None);
        assert_eq!(tree_resident_mb_in(1, &dir), None);
        assert_eq!(tree_resident_mb_in(0, &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_close_never_signals_an_unverified_pid() {
        // A recorded PID that is not the sandbox process of this space
        // must survive `browser close` untouched.
        let root =
            std::env::temp_dir().join(format!("wefton-browser-foreign-{}", std::process::id()));
        std::fs::create_dir_all(root.join("control")).unwrap();
        let mut sleeper = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        let session = serde_json::json!({"pid": sleeper.id(), "port": 0});
        write_session(&lay.session_file, &session).unwrap();
        assert!(close_session(&lay).unwrap());
        assert!(
            sleeper.try_wait().unwrap().is_none(),
            "close signalled a process it does not own"
        );
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A process that runs until it is signalled. The shell is started in
    /// place: a copied program may be busy while another test forks, and a
    /// copied multi-call program exits at once.
    fn start_shell(script: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        std::process::Command::new("sh")
            .args(["-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// A space whose session records `child` as its browser process.
    fn recorded(tag: &str, child: &std::process::Child, start: Option<u64>) -> BrowserSpacePaths {
        let root =
            std::env::temp_dir().join(format!("wefton-browser-{tag}-{}", std::process::id()));
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        let session = serde_json::json!({"pid": child.id(), "pid_start": start, "port": 0});
        write_session(&lay.session_file, &session).unwrap();
        lay
    }

    #[test]
    fn unit_close_ends_a_just_started_process() {
        // The kernel shows an empty command line for a moment after a
        // program starts. A close in that moment must still end its own
        // process, not report success and signal nothing.
        for _ in 0..200 {
            let mut child = start_shell("read line");
            let lay = recorded("new", &child, proc_start_time(child.id()));
            assert!(close_session(&lay).unwrap());
            let ended = child.try_wait().unwrap().is_some();
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&lay.root);
            assert!(ended, "close answered while the process was running");
        }
    }

    #[test]
    fn unit_close_kills_process_tree() {
        // Self-check: no browser process survives the session, one that
        // left the process group included. When close answers, the whole
        // tree is already gone.
        use std::io::BufRead as _;
        let mut child = start_shell("setsid sleep 60 & echo $!; read line");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let grandchild: u32 = line.trim().parse().unwrap();
        let grandchild_start = proc_start_time(grandchild);
        let lay = recorded("tree", &child, proc_start_time(child.id()));
        assert!(close_session(&lay).unwrap());
        let child_ended = child.try_wait().unwrap().is_some();
        let grandchild_ended =
            !pid_alive(grandchild) || proc_start_time(grandchild) != grandchild_start;
        let _ = child.kill();
        let _ = child.wait();
        if !grandchild_ended
            && let Ok(raw) = i32::try_from(grandchild)
            && raw > 1
        {
            #[allow(unsafe_code)]
            unsafe {
                libc::kill(raw, libc::SIGKILL);
            }
        }
        let _ = std::fs::remove_dir_all(&lay.root);
        assert!(child_ended, "sandbox process survived browser close");
        assert!(grandchild_ended, "a process of the tree survived close");
    }

    #[test]
    fn unit_close_never_signals_a_reused_number() {
        // The recorded start time belongs to an earlier holder of this
        // number: the process that has it now is a stranger.
        let mut child = start_shell("read line");
        let start = proc_start_time(child.id()).map(|tick| tick + 1);
        let lay = recorded("reused", &child, start);
        assert!(close_session(&lay).unwrap());
        let alive = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&lay.root);
        assert!(alive, "close signalled a process it does not own");
    }

    #[test]
    fn unit_close_unconfirmed_keeps_the_session() {
        // Our own pid is never signalled, so a session recording this
        // process must answer Err with browser_close_unconfirmed and keep
        // its session file for another close.
        let me = std::process::id();
        let start = proc_start_time(me);
        assert!(start.is_some(), "the test needs its own start time");
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch
            .path()
            .join(format!("wefton-browser-unconfirmed-{me}"));
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        let session = serde_json::json!({"pid": me, "pid_start": start, "port": 0});
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        write_session(&lay.session_file, &session).unwrap();
        let error = close_session(&lay).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("browser_close_unconfirmed".into())
        );
        assert!(
            lay.session_file.is_file(),
            "an unconfirmed close keeps the session file"
        );
    }

    #[test]
    fn unit_close_without_session_is_noop() {
        // Self-check: a browser process outliving the session starts here:
        // close with no session must succeed and leave no session file.
        let root =
            std::env::temp_dir().join(format!("wefton-browser-close-{}", std::process::id()));
        let lay = BrowserSpacePaths {
            root: root.clone(),
            profile: root.join("profile"),
            downloads: root.join("downloads"),
            shots: root.join("shots"),
            session_file: root.join("control/session.json"),
            control_dir: root.join("control"),
            sock: root.join("cdp.sock"),
        };
        assert!(!close_session(&lay).unwrap());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unit_close_names_the_strays_of_a_gone_browser() {
        use std::io::BufRead as _;
        use std::os::unix::process::CommandExt as _;
        // The root exits; the sleeper stays in its group and ends by itself.
        let mut root = std::process::Command::new("sh")
            .args([
                "-c",
                "sleep 5 </dev/null >/dev/null 2>&1 & echo $!; read go",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(root.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let stray: u32 = line.trim().parse().unwrap();
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", root.id())).unwrap();
        let start: u64 = stat
            .rsplit_once(") ")
            .unwrap()
            .1
            .split_whitespace()
            .nth(19)
            .unwrap()
            .parse()
            .unwrap();
        drop(root.stdin.take());
        let _ = root.wait();
        let error = end_tree((root.id(), start)).unwrap_err();
        assert!(
            error.message.contains(&stray.to_string()),
            "{}",
            error.message
        );
        assert!(
            Path::new(&format!("/proc/{stray}")).exists(),
            "never signalled"
        );
    }
}
