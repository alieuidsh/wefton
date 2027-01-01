use super::*;
use crate::data_mark;

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn uninstall_explains_why_the_program_stays_in_the_selected_language() {
    use wefton_cli::cli_output::Language;
    let mut plan = Plan::default();
    plan.program(Path::new("/copy"), Path::new("/data"))
        .unwrap();
    for (language, expected) in [
        (
            Language::En,
            "Left alone: /copy (not recorded by install.sh, or changed since)",
        ),
        (
            Language::ZhTw,
            "保留不動： /copy (install.sh 未記錄此程式，或程式在安裝後已變更)",
        ),
    ] {
        let mut out = Vec::new();
        show_left(&plan, language, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap().trim(), expected);
    }
}

#[test]
fn a_moved_or_hand_made_mark_proves_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = home.join("data");
    std::fs::create_dir_all(&data).unwrap();
    put(&data.join("context.json"), "{}");
    data_mark::mark_if_made(&data, &home);
    assert!(data_mark::is_made_by_wefton(&data));
    let moved = home.join("moved");
    std::fs::rename(&data, &moved).unwrap();
    assert!(!data_mark::is_made_by_wefton(&moved));
    assert!(!data_mark::is_fresh(&moved));
}

#[test]
fn a_nameless_process_uses_the_data_folder_of_its_own_home() {
    let args = vec!["wefton".into(), "status".into()];
    let ours = b"HOME=/home/ours\0";
    let theirs = b"HOME=/home/theirs\0";
    assert_eq!(
        process_data_dir(&args, ours, Path::new("/")),
        Some(PathBuf::from("/home/ours/.local/share/wefton"))
    );
    assert_eq!(
        process_data_dir(&args, theirs, Path::new("/")),
        Some(PathBuf::from("/home/theirs/.local/share/wefton"))
    );
    let named = vec![
        "wefton".into(),
        "status".into(),
        "--data-dir".into(),
        "/data/picked".into(),
    ];
    assert_eq!(
        process_data_dir(&named, theirs, Path::new("/")),
        Some(PathBuf::from("/data/picked"))
    );
}

#[test]
fn a_process_names_its_data_folder_in_every_form() {
    let args = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    for (words, environment, expected) in [
        (
            &["wefton", "runner", "--data-dir", "/a"][..],
            "",
            Some("/a"),
        ),
        (&["wefton", "mcp", "--data-dir=/b"], "", Some("/b")),
        (
            &["wefton", "session"],
            "HOME=/h\0WEFTON_DATA_DIR=/c\0",
            Some("/c"),
        ),
        (
            &["wefton", "runner"],
            "HOME=/h\0",
            Some("/h/.local/share/wefton"),
        ),
    ] {
        assert_eq!(
            process_data_dir(&args(words), environment.as_bytes(), Path::new("/")),
            expected.map(PathBuf::from)
        );
    }
}

#[test]
fn a_process_with_no_data_folder_to_tell_yields_none() {
    let args = ["wefton".to_owned(), "runner".to_owned()];
    assert_eq!(process_data_dir(&args, b"", Path::new("/")), None);
    assert_eq!(process_data_dir(&args, b"HOME=\0", Path::new("/")), None);
}

/// A stand-in process reader: scripted answers per pid, replayed in order with
/// the last answer repeating. `None` is a pid that is gone.
struct ScriptedProc {
    pids: Vec<u32>,
    scripts: std::collections::HashMap<u32, Vec<Option<ProcSnapshot>>>,
}

impl ProcReader for ScriptedProc {
    fn pids(&mut self) -> Vec<u32> {
        self.pids.clone()
    }

    fn snapshot(&mut self, pid: u32) -> Option<ProcSnapshot> {
        let script = self.scripts.get_mut(&pid)?;
        if script.len() > 1 {
            script.remove(0)
        } else {
            script.first().cloned()?
        }
    }
}

fn wait_args(project: &str) -> [&str; 8] {
    [
        "wefton",
        "wait",
        "--project",
        project,
        "--actor",
        "human:you",
        "--timeout",
        "60",
    ]
}

fn wefton_snapshot(
    args: &[&str],
    environment: &[u8],
    state: char,
    namespaces: Option<Namespaces>,
) -> ProcSnapshot {
    ProcSnapshot {
        args: args.iter().map(|word| (*word).to_owned()).collect(),
        environment: environment.to_vec(),
        cwd: PathBuf::from("/"),
        state,
        namespaces,
    }
}

/// Namespaces as a scripted test spells them: ours, and a guest's that
/// differs in both links.
fn our_namespaces() -> Namespaces {
    Namespaces {
        mnt: "mnt:[400]".to_owned(),
        user: "user:[401]".to_owned(),
    }
}

fn guest_namespaces() -> Namespaces {
    Namespaces {
        mnt: "mnt:[500]".to_owned(),
        user: "user:[501]".to_owned(),
    }
}

#[test]
fn a_process_whose_environment_stays_unreadable_refuses_with_the_sentence() {
    // No waiting: a zero budget judges the standing answer at once. Its
    // namespaces are ours (and unreadable ones refuse the same way, below).
    let pid = 4_000_000;
    let ours = our_namespaces();
    let mut reader = ScriptedProc {
        pids: vec![pid],
        scripts: [(
            pid,
            vec![Some(wefton_snapshot(
                &["wefton", "runner"],
                b"",
                'R',
                Some(our_namespaces()),
            ))],
        )]
        .into(),
    };
    let data = PathBuf::from("/home/ours/.local/share/wefton");
    let (matched, unknown) = running_with(
        &mut reader,
        &data,
        Some(&ours),
        std::time::Duration::ZERO,
        std::time::Duration::ZERO,
    );
    assert!(matched.is_empty(), "{matched:?}");
    assert_eq!(unknown, vec![(pid, "wefton runner".to_owned())]);
    let refusal = unknown_in_use(&unknown);
    assert!(
        refusal.message.contains(
            "the data folder of the listed processes cannot be told; end them and run again"
        ),
        "{}",
        refusal.message
    );
    assert!(
        matches!(
            refusal.details.get("reason"),
            Some(JsonValue::String(reason)) if reason == "uninstall_in_use"
        ),
        "{refusal:?}"
    );
}

#[test]
fn a_process_that_takes_the_id_of_an_ended_one_is_a_new_process() {
    // Every pid is first seen untellable then, on the second look with no
    // waiting, is judged by what lives in the id now. All share our
    // namespaces, so none is a guest.
    let untellable = || {
        wefton_snapshot(
            &["wefton", "red-list", "add"],
            b"",
            'R',
            Some(our_namespaces()),
        )
    };
    let ours = wefton_snapshot(
        &["wefton", "runner", "--project", "p"],
        b"HOME=/home/ours\0",
        'R',
        Some(our_namespaces()),
    );
    let theirs = wefton_snapshot(
        &["wefton", "runner", "--project", "p"],
        b"HOME=/home/theirs\0",
        'R',
        Some(our_namespaces()),
    );
    let zombie = wefton_snapshot(
        &["wefton", "red-list", "add"],
        b"",
        'Z',
        Some(our_namespaces()),
    );
    let (reused_ours, reused_theirs, gone, dead) = (4_000_001, 4_000_002, 4_000_003, 4_000_004);
    let mut reader = ScriptedProc {
        pids: vec![reused_ours, reused_theirs, gone, dead],
        scripts: [
            (reused_ours, vec![Some(untellable()), Some(ours)]),
            (reused_theirs, vec![Some(untellable()), Some(theirs)]),
            (gone, vec![Some(untellable()), None]),
            (dead, vec![Some(untellable()), Some(zombie)]),
        ]
        .into(),
    };
    let data = PathBuf::from("/home/ours/.local/share/wefton");
    let ours = our_namespaces();
    let (matched, unknown) = running_with(
        &mut reader,
        &data,
        Some(&ours),
        std::time::Duration::from_secs(5),
        std::time::Duration::ZERO,
    );
    assert!(unknown.is_empty(), "{unknown:?}");
    // Only the new process that uses this folder matches, with its own command.
    assert_eq!(
        matched,
        vec![(reused_ours, "wefton runner --project p".to_owned())]
    );
}

/// A reader that counts looks per pid: a guest must be passed over on
/// its first look, with no second look (no waiting for it).
struct CountingProc {
    pids: Vec<u32>,
    snapshots: std::collections::HashMap<u32, ProcSnapshot>,
    looks: std::collections::HashMap<u32, usize>,
}

impl ProcReader for CountingProc {
    fn pids(&mut self) -> Vec<u32> {
        self.pids.clone()
    }

    fn snapshot(&mut self, pid: u32) -> Option<ProcSnapshot> {
        *self.looks.entry(pid).or_insert(0) += 1;
        self.snapshots.get(&pid).cloned()
    }
}

#[test]
fn a_guest_that_waits_is_passed_over_at_once() {
    // Long-lived `wait`s, all untellable (no home, like the real
    // seat-started one): only both namespaces differing skips, and the
    // seat variable decides nothing either way. The budget outlives every
    // look, so a guest that is looked at twice fails the count, not the
    // clock.
    let seat = crate::agent_facade::PROFILE_ENV;
    let mnt_only = || Namespaces {
        mnt: "mnt:[500]".to_owned(),
        user: "user:[401]".to_owned(),
    };
    // (pid, namespaces, seat value, still a guest): `None` namespaces are
    // unreadable links, `None` seat value is no seat variable.
    let cases: [(u32, Option<Namespaces>, Option<&str>, bool); 7] = [
        (4_000_100, Some(guest_namespaces()), Some("worker"), true),
        (4_000_101, Some(guest_namespaces()), None, true),
        (4_000_102, Some(our_namespaces()), Some("worker"), false),
        (4_000_103, Some(our_namespaces()), None, false),
        (4_000_104, Some(mnt_only()), Some("worker"), false),
        (4_000_105, None, Some("worker"), false),
        (4_000_106, None, None, false),
    ];
    let mut pids = Vec::new();
    let mut snapshots = std::collections::HashMap::new();
    for (pid, namespaces, value, _) in &cases {
        pids.push(*pid);
        let environment = match value {
            Some(role) => format!("PATH=/usr/bin:/bin\0{seat}={role}\0"),
            None => "PATH=/usr/bin:/bin\0".to_owned(),
        };
        snapshots.insert(
            *pid,
            wefton_snapshot(
                &wait_args("proj_x"),
                environment.as_bytes(),
                'R',
                namespaces.clone(),
            ),
        );
    }
    let mut reader = CountingProc {
        pids: pids.clone(),
        snapshots,
        looks: std::collections::HashMap::new(),
    };
    let data = PathBuf::from("/home/ours/.local/share/wefton");
    let ours = our_namespaces();
    let (matched, unknown) = running_with(
        &mut reader,
        &data,
        Some(&ours),
        std::time::Duration::from_millis(200),
        std::time::Duration::from_millis(50),
    );
    assert!(matched.is_empty(), "{matched:?}");
    // Only non-guests are unknown, in pid order; every guest was passed
    // over, at its first look.
    let line = wait_args("proj_x").join(" ");
    assert_eq!(
        unknown,
        cases
            .iter()
            .filter(|(_, _, _, guest)| !guest)
            .map(|(pid, _, _, _)| (*pid, line.clone()))
            .collect::<Vec<_>>()
    );
    for (pid, _, _, guest) in &cases {
        let looks = reader.looks.get(pid).copied().unwrap_or(0);
        if *guest {
            assert_eq!(looks, 1, "guest {pid} cost a second look");
        } else {
            assert!(looks > 1, "non-guest {pid} was settled with one look");
        }
    }
}

#[test]
fn a_guest_needs_both_namespaces_to_differ_and_both_sides_readable() {
    let ours = our_namespaces();
    let guest = guest_namespaces();
    assert!(is_guest(Some(&guest), Some(&ours)));
    // Ours, one side only, and anything unreadable: not a guest.
    assert!(!is_guest(Some(&ours), Some(&ours)));
    for theirs in [
        Namespaces {
            mnt: guest.mnt.clone(),
            user: ours.user.clone(),
        },
        Namespaces {
            mnt: ours.mnt.clone(),
            user: guest.user.clone(),
        },
    ] {
        assert!(!is_guest(Some(&theirs), Some(&ours)), "{theirs:?}");
    }
    assert!(!is_guest(None, Some(&ours)));
    assert!(!is_guest(Some(&guest), None));
    assert!(!is_guest(None, None));
    // A folder that is not a live process reads no namespaces.
    assert_eq!(namespaces_of(Path::new("/proc/0")), None);
    assert_eq!(namespaces_of(Path::new("/proc/4294967295")), None);
    // This test itself does.
    assert!(namespaces_of(Path::new("/proc/self")).is_some());
}

#[test]
fn a_seat_variable_with_our_namespaces_is_judged_like_its_host() {
    // The seat variable decides nothing: a wefton of the person started
    // from an agent's shell shares our namespaces, so it is judged by
    // its data folder like its host process, and both refuse. Only a
    // process really inside another sandbox is passed over (above).
    let (carried, host) = (4_000_300, 4_000_301);
    let seat = crate::agent_facade::PROFILE_ENV;
    let mut reader = ScriptedProc {
        pids: vec![carried, host],
        scripts: [
            (
                carried,
                vec![Some(wefton_snapshot(
                    &["wefton", "wait", "--project", "p", "--timeout", "60"],
                    format!("{seat}=worker\0HOME=/home/ours\0").as_bytes(),
                    'R',
                    Some(our_namespaces()),
                ))],
            ),
            (
                host,
                vec![Some(wefton_snapshot(
                    &["wefton", "runner", "--project", "p"],
                    b"HOME=/home/ours\0",
                    'R',
                    Some(our_namespaces()),
                ))],
            ),
        ]
        .into(),
    };
    let data = PathBuf::from("/home/ours/.local/share/wefton");
    let ours = our_namespaces();
    let (matched, unknown) = running_with(
        &mut reader,
        &data,
        Some(&ours),
        std::time::Duration::ZERO,
        std::time::Duration::ZERO,
    );
    assert!(unknown.is_empty(), "{unknown:?}");
    assert_eq!(
        matched,
        vec![
            (carried, "wefton wait --project p --timeout 60".to_owned()),
            (host, "wefton runner --project p".to_owned()),
        ]
    );
}

#[test]
fn a_wefton_whose_data_folder_cannot_be_told_is_listed_as_unknown() {
    // Live /proc: a wefton-named process with an empty environment is unknown.
    // A shell, not sleep, is copied: where sleep is a multicall binary it ends
    // at once under another name (`unknown program 'wefton'`), while a shell
    // pays its own name no mind and stays until it is killed below.
    let root = tempfile::tempdir().unwrap();
    let dummy = root.path().join("wefton");
    std::fs::copy("/bin/sh", &dummy).unwrap();
    // Blocked in `read`, not in a `sleep` grandchild (there is none to leak),
    // and ended right after its own verdict, so no beside uninstall can see it.
    // The environment is explicit and has no home in it: that is what makes
    // the plant untellable.
    let mut plant = wefton_testkit::command_from(&dummy);
    plant
        .args(["-c", "read x"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut bare = plant.spawn().unwrap();
    let bare_pid = bare.id();
    assert!(bare_pid > 1, "bare id {bare_pid}");
    let data = root.path().join("data");
    let (matched, unknown) = running(&data);
    if bare_pid > 1 {
        let _ = bare.kill();
    }
    let _ = bare.wait();
    assert!(
        unknown.iter().any(|(found, _)| *found == bare_pid),
        "pid {bare_pid} not in unknown {unknown:?} (matched {matched:?})"
    );
    assert!(!matched.iter().any(|(found, _)| *found == bare_pid));
}

#[test]
fn the_same_program_outside_with_the_seat_variable_still_refuses() {
    // The same wefton-named program, outside any sandbox, with
    // the seat variable and our home in its environment — a real wefton
    // of the person started from an agent's shell. The variable no
    // longer skips it: it is judged by its data folder and refuses.
    let root = tempfile::tempdir().unwrap();
    let dummy = root.path().join("wefton");
    std::fs::copy("/bin/sh", &dummy).unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let mut plant = wefton_testkit::command_from(&dummy);
    plant
        .args(["-c", "read x"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .env(crate::agent_facade::PROFILE_ENV, "worker")
        .env("HOME", &home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut carried = plant.spawn().unwrap();
    let carried_pid = carried.id();
    assert!(carried_pid > 1, "carried id {carried_pid}");
    let data = home.join(".local/share/wefton");
    let (matched, unknown) = running(&data);
    if carried_pid > 1 {
        let _ = carried.kill();
    }
    let _ = carried.wait();
    assert!(
        matched.iter().any(|(found, _)| *found == carried_pid),
        "pid {carried_pid} not in matched {matched:?} (unknown {unknown:?})"
    );
}

/// The pid of a `wefton`-named child of `parent`, waiting up to the
/// budget for it to appear. `None` when none shows.
fn wefton_child_of(parent: u32, budget: std::time::Duration) -> Option<u32> {
    let end = std::time::Instant::now() + budget;
    loop {
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten().take(PROC_LIST_CAP) {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.parse::<u32>().ok())
                else {
                    continue;
                };
                if pid <= 1 {
                    continue;
                }
                let dir = entry.path();
                let raw = std::fs::read(dir.join("cmdline")).unwrap_or_default();
                let is_wefton =
                    raw.split(|b| *b == 0)
                        .find(|a| !a.is_empty())
                        .is_some_and(|first| {
                            first.rsplit(|b| *b == b'/').next() == Some(b"wefton".as_slice())
                        });
                if !is_wefton {
                    continue;
                }
                let stat = std::fs::read(dir.join("stat")).unwrap_or_default();
                let ppid = String::from_utf8_lossy(&stat)
                    .rsplit_once(')')
                    .and_then(|(_, after)| after.split_whitespace().nth(1))
                    .and_then(|n| n.parse::<u32>().ok());
                if ppid == Some(parent) {
                    return Some(pid);
                }
            }
        }
        if std::time::Instant::now() >= end {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// A real sandboxed child: bwrap and the wefton-named process it runs.
/// Dropped (killed and waited) when the test ends, however it ends, so
/// a failure never leaks a blocked `read` into beside tests. The inner
/// process is only ever ended after its command line is re-read and
/// still equals this test's own program path.
struct Sandboxed {
    bwrap: Option<std::process::Child>,
    program: String,
}

impl Drop for Sandboxed {
    fn drop(&mut self) {
        let Some(child) = self.bwrap.as_mut() else {
            return;
        };
        let inner = wefton_child_of(child.id(), std::time::Duration::ZERO);
        if child.id() > 1 {
            let _ = child.kill();
        }
        let _ = child.wait();
        // `--die-with-parent` ends the inner process with bwrap; if it
        // somehow lingers, end exactly it, re-verified, never by name.
        if let Some(pid) = inner
            && pid > 1
        {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while std::fs::metadata(format!("/proc/{pid}")).is_ok()
                && std::time::Instant::now() < end
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let first = raw
                .split(|b| *b == 0)
                .find(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .unwrap_or_default();
            if first == self.program && pid > 1 {
                // Only this test's own re-verified child, and only a
                // positive pid: `unsafe` is denied in this target, so the
                // shell's kill ends it instead of kill(2).
                let _ = wefton_testkit::command_from("sh")
                    .arg("-c")
                    .arg(format!("kill -KILL {pid}"))
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        self.bwrap = None;
    }
}

/// Whether this host can run the sandboxed child below: bubblewrap
/// with a user namespace. Without it the test cannot sandbox, so it
/// ends green like the other isolation tests do.
fn sandbox_available() -> bool {
    std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--die-with-parent",
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "--clearenv",
            "--",
            "true",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn real_iso_a_sandboxed_child_is_passed_over() {
    // A real guest: the same wefton-named program inside a bubblewrap
    // sandbox (a new mount AND a new user namespace) with a stripped
    // environment. It is passed over: in neither list. The scan runs
    // against a folder nobody uses, so only this test's own child can
    // appear.
    if !sandbox_available() {
        eprintln!("SKIP: bubblewrap unavailable");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let dummy = root.path().join("wefton");
    std::fs::copy("/bin/sh", &dummy).unwrap();
    let program = dummy.to_str().unwrap().to_owned();
    let mut sandbox = wefton_testkit::command_from("/usr/bin/bwrap");
    sandbox
        .args([
            "--die-with-parent",
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "LANG",
            "en_US.UTF-8",
            "--",
            &program,
            "-c",
            "read x",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "en_US.UTF-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let child = sandbox.spawn().unwrap();
    let bwrap_pid = child.id();
    assert!(bwrap_pid > 1, "bwrap id {bwrap_pid}");
    let mut guest = Sandboxed {
        bwrap: Some(child),
        program: program.clone(),
    };
    let inner =
        wefton_child_of(bwrap_pid, std::time::Duration::from_secs(10)).unwrap_or_else(|| {
            let child = guest.bwrap.as_mut().unwrap();
            match child.try_wait().unwrap() {
                Some(status) => {
                    let child = guest.bwrap.take().unwrap();
                    let out = child.wait_with_output().unwrap();
                    panic!(
                        "bwrap exited {status} before its child showed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    )
                }
                None => panic!("no wefton child of bwrap {bwrap_pid} showed within 10 s"),
            }
        });
    // The test proves nothing unless the child really is sandboxed.
    let ours = namespaces_of(Path::new("/proc/self")).expect("our own namespaces read");
    let inner_ns =
        namespaces_of(Path::new(&format!("/proc/{inner}"))).expect("the child is still alive");
    assert!(
        inner_ns.mnt != ours.mnt && inner_ns.user != ours.user,
        "the child is not in another sandbox (ours {ours:?}, child {inner_ns:?})"
    );
    let data = root.path().join("data");
    let (matched, unknown) = running(&data);
    assert!(
        !matched.iter().any(|(found, _)| *found == inner),
        "guest {inner} is matched {matched:?}"
    );
    assert!(
        !unknown.iter().any(|(found, _)| *found == inner),
        "guest {inner} is unknown {unknown:?}"
    );
}

#[test]
fn the_two_size_lines_count_what_is_really_on_disk() {
    use wefton_process::space_disk::DiskStatus;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let big = vec![7u8; 3_000_000];
    std::fs::create_dir_all(data.join("runtimes/snapshots/x")).unwrap();
    std::fs::write(data.join("runtimes/snapshots/x/blob"), &big).unwrap();
    std::fs::create_dir_all(data.join("models")).unwrap();
    std::fs::write(data.join("models/m.bin"), vec![8u8; 1_000_000]).unwrap();
    put(&data.join("wefton.db"), "db");
    put(&data.join("projects/p/row"), "row");
    let sizes = data_sizes(&data);
    assert_eq!(sizes.status, DiskStatus::Complete);
    // 4.0 MB logical; allocated rounds up by blocks, never past 5.
    assert_eq!(sizes.downloads_mb, 4, "downloads {:?}", sizes.downloads_mb);
    assert_eq!(sizes.records_mb, 0);
    let lines = data_lines(&data, &sizes);
    assert_eq!(lines.len(), 3);
    assert!(
        lines[1].contains("Downloaded programs and models: 4 MB"),
        "{lines:?}"
    );
    assert!(
        lines[2].contains("Projects' records and sign-ins: 0 MB"),
        "{lines:?}"
    );
}

#[test]
fn missing_download_folders_count_as_zero_not_as_unreadable() {
    use wefton_process::space_disk::DiskStatus;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    put(&data.join("wefton.db"), "db");
    let sizes = data_sizes(&data);
    assert_eq!(sizes.status, DiskStatus::Complete);
    assert_eq!((sizes.downloads_mb, sizes.records_mb), (0, 0));
}

#[test]
fn the_printed_delete_command_quotes_and_covers_read_only_files() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("my data'x");
    std::fs::create_dir_all(data.join("runtimes/snapshots/x")).unwrap();
    put(&data.join("runtimes/snapshots/x/bin-codex"), "blob");
    let command = delete_command(&data);
    assert!(command.starts_with("chmod -R u+w -- "), "{command}");
    assert!(command.contains(" && rm -rf -- "), "{command}");
    // Typed as printed: the read-only copy below goes too.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        data.join("runtimes/snapshots/x/bin-codex"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    std::fs::set_permissions(
        data.join("runtimes/snapshots/x"),
        std::fs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&command)
        .output()
        .unwrap();
    assert!(out.status.success(), "{command}: {out:?}");
    assert!(!data.exists(), "the folder is gone");
}

#[test]
fn an_inactive_slice_is_named_by_nothing() {
    // A fresh fixture folder never has an active slice of its own.
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    assert!(slice_outcome(&data).is_none());
    let ended = SliceOutcome {
        name: "wefton-pool-0123456789abcdef.slice".to_owned(),
        ended: true,
    };
    assert!(
        slice_line(&ended).contains("is stopped"),
        "{}",
        slice_line(&ended)
    );
    let left = SliceOutcome {
        name: "wefton-pool-0123456789abcdef.slice".to_owned(),
        ended: false,
    };
    let line = slice_line(&left);
    assert!(line.contains("still active"), "{line}");
    assert!(
        line.contains("systemctl --user stop wefton-pool-0123456789abcdef.slice"),
        "{line}"
    );
}

#[test]
fn user_bus_points_at_a_bus_path() {
    let bus = user_bus();
    assert!(bus.is_absolute(), "{bus:?}");
    assert_eq!(bus.file_name().unwrap(), "bus");
}

#[test]
fn delete_command_quotes_hostile_names_and_names_no_command_past_a_line_break() {
    // Strange names paste as data: spaces, quotes, `$()`, backticks,
    // semicolons, globs, a leading dash, an embedded line break.
    let hostile = Path::new("/tmp/we 'ft\"on $(x) `y`; * --help\nnext");
    let line = delete_command(hostile);
    assert!(line.starts_with("chmod -R u+w -- "), "{line}");
    assert!(line.contains(" && rm -rf -- "), "{line}");
    // The embedded line break engages the hidden-character form: the
    // value travels single-quoted inside $(printf ...), where backticks,
    // $() and ; never run, with the break as octal and ' escaped.
    assert!(line.contains("\"$(printf '"), "{line}");
    assert!(line.contains("\\012"), "{line}");
    assert!(line.contains("'\\''"), "{line}");
    // A name that ends in a line break has no single-line quoting: no
    // command, one sentence, naming the folder it lies in.
    let broken = delete_command(Path::new("/tmp/wefton\n"));
    assert!(
        !broken.contains("chmod") && !broken.contains("rm -rf"),
        "{broken}"
    );
    assert_eq!(broken.lines().count(), 1, "{broken}");
    assert!(
        broken.contains("line break") && broken.contains("/tmp"),
        "{broken}"
    );
}

#[test]
fn the_printed_delete_command_works_for_a_non_utf8_folder() {
    // Typed as printed: the shell must delete exactly this folder, even
    // when its name is not valid UTF-8.
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp
        .path()
        .join(std::ffi::OsStr::from_bytes(b"my-\xff-data"));
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    put(&data.join("runtimes/blob"), "blob");
    let command = delete_command(&data);
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&command)
        .output()
        .unwrap();
    assert!(out.status.success(), "{command}: {out:?}");
    assert!(!data.exists(), "the folder is gone");
}
