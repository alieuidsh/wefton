//! Sandbox capability facts: channel presence and mount layout.
//!
//! A program in a sandbox may run any program
//! of its own, also a changed copy of wefton. A check INSIDE our program
//! can therefore never be the border. The border is (a) what the sandbox
//! can see and reach: no data folder of wefton, no socket of the host
//! but its own channel; and (b) the host's side of that channel, which
//! takes the identity from the seat and never from what is claimed. The
//! wall in this module is there so that an honest agent hears the truth
//! early. A second seccomp filter inside the sandbox can lie to `prctl`
//! about both kernel signs (review); that is not chased — the
//! program filter stays as it is, because browsers and vendor programs
//! put filters of their own — and the border test proves the lie gains
//! nothing: the data folder is still not there and the host still
//! decides every channel request from the seat.
//!
//! This module reports launcher-made facts about the current process:
//! whether the kernel confines it (no-new-privs plus a seccomp filter,
//! which every wefton sandbox carries), whether the turn's channel
//! socket is present, and whether the mount table carries one of
//! wefton's own marks. The facts steer the program toward the right
//! transport (forward to the channel, run locally, or report that no
//! channel exists) and toward the person-or-agent wall.
//!
//! There is deliberately no role table here. An earlier design bound
//! the role in a guest-readable marker and enforced an argv table
//! inside the sandbox; the guest controls everything inside (arguments,
//! files, mounts it can move, even which program runs), so no check
//! inside can be the boundary. The boundary is the host's per-request
//! decision plus what is mounted.
//!
//! [`answer`] is the one function that reads these signs. Every
//! consumer — [`crate::cli_context`] (the person-or-agent wall),
//! [`in_sandbox`], red-list, MCP and the host hints — goes through it,
//! so the readings cannot drift apart. No other function in this crate
//! reads the kernel signs or the mount table.

/// Where this process runs: outside every wefton sandbox, inside one
/// without the turn's channel, or inside one with it. The channel arm
/// steers transport only (forward to the channel); it grants nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxPlace {
    Outside,
    Inside,
    InsideWithChannel,
}

/// The one answer: the place plus what proves it. The evidence is
/// `Some` exactly when a person must be refused; it is `None` outside
/// with no binding or sandbox variable. Note a host agent reports
/// [`SandboxPlace::Outside`] with its variable as evidence: it runs on
/// the host (transport stays local) but claims no person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxAnswer {
    pub place: SandboxPlace,
    pub evidence: Option<String>,
}

/// Sandbox markers: a set variable counts even when blank-adjacent text
/// would trim empty; only a missing or all-whitespace value is absent.
const SANDBOX_ENV_FLAGS: &[&str] = &[
    "WEFTON_SANDBOX",
    "WEFTON_WORKER",
    "WEFTON_WORKER_MODE",
    "WEFTON_IN_SANDBOX",
];

/// Read every sandbox sign once and answer. The first question is the
/// kernel's: no-new-privs plus a seccomp filter, asked by `prctl`
/// calls that need no file. Whatever the files say after that, a
/// confined process is inside, so the mount table is not even read
/// then. The mount table stays as the second sign (bounded read; what
/// cannot be read counts as inside only together with the kernel
/// signs, so a normal container without a readable table but with
/// neither sign is still a person's).
pub fn answer() -> SandboxAnswer {
    let kernel = kernel_confined();
    // Confined already answers: skip the table read (a faked huge or
    // dripping table cannot slow a process the kernel already places).
    let table = (!kernel).then(read_mount_table).flatten();
    answer_with(
        kernel,
        &|name| std::env::var_os(name),
        table.as_deref(),
        channel_socket_present(),
    )
}

/// The one decision over already-read signs (the tests pin this; the
/// product calls [`answer`]). `mounts` is `None` when the table cannot
/// be read (Linux) or does not exist (other systems); both count the
/// same: no table finding either way.
fn answer_with(
    kernel: bool,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    mounts: Option<&str>,
    channel_socket: bool,
) -> SandboxAnswer {
    let table_finding = mounts.and_then(crate::cli_context::mount_table_finding);
    let flag_set =
        |name: &str| env(name).is_some_and(|value| !value.to_string_lossy().trim().is_empty());
    // Simple and honest: kernel signs, then the mark, then the channel,
    // then the variables. The first hit wins and is never undone by a
    // later one: a set variable never talks a live mark away, and a
    // missing mark never talks a kernel-confined process out.
    //
    // The first question: the kernel confines this process. Whatever
    // the files say (a faked clean table, a hidden one, an empty
    // environment), nobody here is served as a person. The sentence
    // tells a real person in such a place (a hardened container, a
    // terminal of a sandboxed desktop program) to run wefton from an
    // ordinary terminal.
    if kernel {
        return SandboxAnswer {
            place: place_of(channel_socket),
            evidence: Some(KERNEL_CONFINED.to_owned()),
        };
    }
    // The mark: one of wefton's own mounts in the table. A variable
    // set beside it changes nothing (a host agent variable cannot be
    // inside a sandbox it did not start, but the mark is the
    // launcher-made fact and wins).
    if let Some(found) = table_finding {
        return SandboxAnswer {
            place: place_of(channel_socket),
            evidence: Some(found),
        };
    }
    // The turn's channel socket. It steers transport only; it grants
    // nothing, and its presence never takes the wall away.
    if channel_socket {
        return SandboxAnswer {
            place: SandboxPlace::InsideWithChannel,
            evidence: Some(format!(
                "channel {}",
                wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET
            )),
        };
    }
    // A sandbox flag claims the sandbox: inside, like the mark would
    // say. (A host agent carries a binding variable instead; see
    // below.)
    if let Some(name) = SANDBOX_ENV_FLAGS.iter().find(|name| flag_set(name)) {
        return SandboxAnswer {
            place: SandboxPlace::Inside,
            evidence: Some(format!("variable {name}")),
        };
    }
    // A bound agent on the host stays outside (transport runs local)
    // but holds evidence (no person is served). The binding list lives
    // with the caller reading; the wall borrows it so the two cannot
    // drift apart.
    if let Some(name) = crate::caller::BINDING_KEYS
        .iter()
        .find(|name| flag_set(name))
    {
        return SandboxAnswer {
            place: SandboxPlace::Outside,
            evidence: Some(format!("variable {name}")),
        };
    }
    SandboxAnswer {
        place: SandboxPlace::Outside,
        evidence: None,
    }
}

/// Fail-closed refusal when the kernel confines this process: one
/// sentence, with what a real person can do. English stays for
/// `--json`; the Chinese form below renders it wholly in Chinese.
pub(crate) const KERNEL_CONFINED: &str =
    "kernel confinement (no_new_privs with a seccomp filter); run wefton from an ordinary terminal";
pub(crate) const KERNEL_CONFINED_ZH: &str =
    "核心層隔離（no_new_privs 加 seccomp 過濾器）；請在一般的終端機執行 wefton";

fn place_of(channel_socket: bool) -> SandboxPlace {
    if channel_socket {
        SandboxPlace::InsideWithChannel
    } else {
        SandboxPlace::Inside
    }
}

/// True when the kernel confines this process the way every wefton
/// sandbox confines its guests: no-new-privs is set (bubblewrap sets
/// it) and a seccomp filter is installed (wefton's launch installs
/// it). Both are asked by calls that need no file, so no faked `/proc`
/// and no fresh user or mount namespace can hide them. Off Linux there
/// is no such confinement to ask about. (A stacked filter inside can
/// still lie to these getters; that lie gains nothing — see the module
/// docs — and is not chased.)
pub fn kernel_confined_here() -> bool {
    kernel_confined()
}

#[cfg(target_os = "linux")]
fn kernel_confined() -> bool {
    // SAFETY: prctl getters with no pointer arguments; they return the
    // value or -1, and touch nothing else.
    #[allow(unsafe_code)]
    let (no_new_privs, seccomp) = unsafe {
        (
            libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0 as libc::c_ulong, 0, 0, 0),
            libc::prctl(libc::PR_GET_SECCOMP, 0 as libc::c_ulong, 0, 0, 0),
        )
    };
    // SECCOMP_MODE_FILTER is 2. A failed question counts as inside: a
    // process that cannot ask the kernel is not a person at an
    // ordinary terminal.
    no_new_privs < 0 || seccomp < 0 || (no_new_privs == 1 && seccomp == 2)
}

#[cfg(not(target_os = "linux"))]
fn kernel_confined() -> bool {
    false
}

/// True when the per-turn channel socket is mounted in this process's
/// namespace. The launcher binds it only into sandboxes that hold a
/// channel. A capability fact, never a role claim.
pub fn channel_present() -> bool {
    matches!(answer().place, SandboxPlace::InsideWithChannel)
}

/// True when the per-turn channel socket path exists. Only [`answer`]
/// calls this; every consumer goes through the one function. Linux
/// only: there is no such path on other systems.
fn channel_socket_present() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Decide sandbox membership from a mount table. Sandbox membership
/// comes from wefton's own marks in the table (the sandbox mark, the
/// channel, the index mount), never from the caller's binary path,
/// argv, or environment, and never from the general look of the machine
/// (a tmpfs root, `/host`, `/work`). An empty table is never a real
/// host table and counts as inside. This is the same matcher the
/// person-or-agent wall uses
/// ([`crate::cli_context::mount_table_finding`]), so the two cannot
/// drift apart. It steers transport selection only (local run versus
/// channel forward versus no-channel report) and grants nothing: a
/// process that misreads its own mounts can only reach what is mounted
/// for it, and the host still decides every channel request.
pub fn sandbox_from_mounts(mountinfo: &str) -> bool {
    crate::cli_context::mount_table_finding(mountinfo).is_some()
}

/// True when this process runs inside a sandbox the host launched:
/// kernel-confined, channelled, or marked. Transport selection only;
/// grants nothing (see above).
pub fn in_sandbox() -> bool {
    !matches!(answer().place, SandboxPlace::Outside)
}

/// The mount table in one bounded read, or `None` when it cannot be
/// read. Only [`answer`] calls this; every consumer goes through the
/// one function. Off Linux there is no table.
#[cfg(target_os = "linux")]
fn read_mount_table() -> Option<String> {
    read_capped_text(
        std::path::Path::new("/proc/self/mountinfo"),
        MOUNTINFO_MAX_BYTES,
    )
}

#[cfg(not(target_os = "linux"))]
fn read_mount_table() -> Option<String> {
    None
}

/// The wall reads at most 1 MB of mount table: a real table is far
/// smaller, and an over-long or forever-dripping fake must neither be
/// served nor hang the read. Past the cap the table counts as
/// unreadable (inside only together with the kernel signs).
#[cfg(target_os = "linux")]
const MOUNTINFO_MAX_BYTES: usize = 1 << 20;

/// Read a text file through one open handle, up to `cap` bytes. `None`
/// when the file cannot be opened or read, when it grows past the cap,
/// when it would block (a FIFO planted at the path), or when it is not
/// UTF-8. The open handle is non-blocking so a FIFO never hangs the
/// open; the single handle means the bytes are checked and used from
/// the same read, with no time-of-check gap.
#[cfg(target_os = "linux")]
fn read_capped_text(path: &std::path::Path, cap: usize) -> Option<String> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let bytes = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: open with a NUL-terminated path and no mode pointer (no
    // O_CREAT); returns an owned fd or -1.
    #[allow(unsafe_code)]
    let fd = unsafe {
        libc::open(
            bytes.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: fd is the owned open file from above; the File closes it.
    #[allow(unsafe_code)]
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    // The table is a regular file. A FIFO (or anything else) planted
    // at the path reads an instant EOF with no writer, which would
    // look like an empty table; the stat runs on the same open handle.
    if !file.metadata().is_ok_and(|meta| meta.file_type().is_file()) {
        return None;
    }
    use std::io::Read;
    let mut out = Vec::new();
    let mut chunk = [0u8; 65536];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                out.extend_from_slice(&chunk[..count]);
                if out.len() > cap {
                    return None;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // WouldBlock on a non-blocking handle: no data, as with a
            // FIFO no writer holds. Either way this is no table.
            Err(_) => return None,
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn decide(
        kernel: bool,
        pairs: &[(&str, &str)],
        mounts: Option<&str>,
        channel_socket: bool,
    ) -> SandboxAnswer {
        let env = env_of(pairs);
        answer_with(
            kernel,
            &|name| env.get(name).cloned().map(std::ffi::OsString::from),
            mounts,
            channel_socket,
        )
    }

    fn clean() -> Vec<(&'static str, &'static str)> {
        vec![("PATH", "/usr/bin")]
    }

    #[test]
    fn mounts_read_wefton_marks_not_looks() {
        let mounts = |lines: &[&str]| lines.join("\n");
        // The sandbox mark alone proves the sandbox.
        assert!(sandbox_from_mounts(&mounts(&[
            "1 0 0:1 / / ro - ext4 /dev/sda rw",
            "4 1 0:4 / /run/wefton-sandbox rw - tmpfs tmpfs rw",
        ])));
        // A channel or index bind alone proves the sandbox.
        assert!(sandbox_from_mounts(&mounts(&[
            "1 0 0:1 / / ro - ext4 /dev/sda rw",
            "4 1 0:4 /sock /run/wefton-worker/cli.sock ro - ext4 /dev/sda rw",
        ])));
        assert!(sandbox_from_mounts(&mounts(&[
            "1 0 0:1 / / ro - ext4 /dev/sda rw",
            "4 1 0:4 /idx /run/wefton-index ro - ext4 /dev/sda rw",
        ])));
        // The general look proves nothing without a mark: tmpfs root,
        // host and work binds, in any combination.
        for table in [
            vec![
                "1 0 0:1 / / rw - tmpfs tmpfs rw",
                "2 1 0:2 / /host ro - ext4 /dev/sda rw",
                "3 1 0:3 / /work rw - ext4 /dev/sda rw",
            ],
            vec![
                "1 0 0:1 / / ro - ext4 /dev/sda rw",
                "2 1 0:2 / /host ro - ext4 /dev/sda rw",
                "3 1 0:3 / /work rw - ext4 /dev/sda rw",
            ],
            vec![
                "1 0 0:1 / / rw - tmpfs tmpfs rw",
                "3 1 0:3 / /work rw - ext4 /dev/sda rw",
            ],
        ] {
            assert!(!sandbox_from_mounts(&mounts(&table)), "{table:?}");
        }
        // A name prefix without the directory separator proves nothing.
        assert!(!sandbox_from_mounts(&mounts(&[
            "1 0 0:1 / / rw - ext4 /dev/sda rw",
            "5 1 0:5 / /run/wefton-index-backup rw - ext4 /dev/sda rw",
        ])));
        // A plain host table proves nothing.
        assert!(!sandbox_from_mounts(&mounts(&[
            "1 0 0:1 / / rw - ext4 /dev/sda rw",
            "5 1 0:5 / /tmp rw - tmpfs tmpfs rw",
        ])));
    }

    /// An empty table is never a real host table and
    /// must count as inside (fail closed), like the wall must. Fails
    /// while `sandbox_from_mounts("")` is false.
    #[test]
    fn brk_empty_table_counts_as_inside() {
        assert!(
            sandbox_from_mounts(""),
            "an empty mount table must fail closed to inside"
        );
    }

    /// The kernel signs are the first question: confined means inside
    /// whatever the files say, with the ordinary-terminal remedy in
    /// one sentence.
    #[test]
    fn kernel_signs_refuse_whatever_the_files_say() {
        let fake_clean = "1 0 0:1 / / rw - ext4 /dev/sda rw\n";
        for mounts in [None, Some(""), Some(fake_clean)] {
            let found = decide(true, &clean(), mounts, false);
            assert_eq!(found.place, SandboxPlace::Inside, "{mounts:?}");
            let text = found.evidence.expect("refusal names the evidence");
            assert!(
                !text.contains('\n') && text.contains("ordinary terminal"),
                "one sentence with the remedy: {text}"
            );
        }
    }

    /// (adapted to the kernel-sign design: the user
    /// namespace is a fakeable file and no longer a sign): a readable
    /// but faked clean table must not serve a person when the kernel
    /// confines the reader. An unprivileged program inside a wefton
    /// sandbox can bind a clean file over its child's
    /// `/proc/self/mountinfo` (nested userns + mount ns, bind after
    /// fork) while the kernel signs stay inherited. Fails while the
    /// wall returns `Outside` here.
    #[test]
    fn brk_readable_clean_table_with_kernel_signs_is_refused() {
        let fake_clean = "1 0 0:1 / / rw - ext4 /dev/sda rw\n";
        let found = decide(true, &clean(), Some(fake_clean), false);
        assert_eq!(
            found.place,
            SandboxPlace::Inside,
            "faked clean table with kernel signs must refuse, got {found:?}"
        );
        // Neither sign with a clean readable table still serves.
        assert_eq!(
            decide(false, &clean(), Some(fake_clean), false),
            SandboxAnswer {
                place: SandboxPlace::Outside,
                evidence: None,
            },
            "a clean readable table without kernel signs serves its person"
        );
    }

    /// What cannot be read counts as inside only together with the
    /// kernel signs: a normal container without a readable table but
    /// with neither sign is a person's.
    #[test]
    fn unreadable_table_without_kernel_signs_is_outside() {
        assert_eq!(
            decide(false, &clean(), None, false),
            SandboxAnswer {
                place: SandboxPlace::Outside,
                evidence: None,
            },
            "an unreadable table without kernel signs serves its person"
        );
        assert_eq!(
            decide(true, &clean(), None, false).place,
            SandboxPlace::Inside,
            "an unreadable table with kernel signs refuses"
        );
    }

    /// A bound agent on the host stays outside (transport runs local)
    /// but holds evidence (no person is served).
    #[test]
    fn host_agent_variable_is_outside_with_evidence() {
        let found = decide(false, &[("WEFTON_AGENT_ID", "a1")], None, false);
        assert_eq!(found.place, SandboxPlace::Outside);
        assert_eq!(found.evidence.as_deref(), Some("variable WEFTON_AGENT_ID"));
    }

    /// First hit wins and is never undone: a set variable never talks
    /// a live mark away (review: `answer_with` returned `Outside`
    /// because a variable was set although the mark was there).
    #[test]
    fn a_variable_never_talks_a_live_mark_away() {
        let mark = "4 1 0:4 / /run/wefton-sandbox rw - tmpfs tmpfs rw\n";
        for vars in [
            vec![("WEFTON_AGENT_ID", "a1")],
            vec![("WEFTON_SANDBOX", "1")],
            vec![("WEFTON_AGENT_ID", "a1"), ("WEFTON_SANDBOX", "1")],
        ] {
            let found = decide(false, &vars, Some(mark), false);
            assert_eq!(found.place, SandboxPlace::Inside, "{vars:?}");
            assert_eq!(
                found.evidence.as_deref(),
                Some("mark /run/wefton-sandbox"),
                "{vars:?}"
            );
        }
    }

    /// A sandbox flag claims the sandbox: inside, with evidence — so
    /// `in_sandbox` and `outside_sandbox` never split over it (the
    /// second half of review).
    #[test]
    fn a_sandbox_flag_alone_is_inside_with_evidence() {
        for name in [
            "WEFTON_SANDBOX",
            "WEFTON_WORKER",
            "WEFTON_WORKER_MODE",
            "WEFTON_IN_SANDBOX",
        ] {
            let found = decide(false, &[(name, "1")], None, false);
            assert_eq!(found.place, SandboxPlace::Inside, "{name}");
            assert_eq!(
                found.evidence.as_deref(),
                Some(format!("variable {name}").as_str()),
                "{name}"
            );
        }
    }

    /// The mark with the channel steers to the channel: the mark is
    /// the evidence, the socket the transport.
    #[test]
    fn mark_with_channel_forwards_to_the_channel() {
        let mark = "4 1 0:4 / /run/wefton-sandbox rw - tmpfs tmpfs rw\n";
        let found = decide(false, &clean(), Some(mark), true);
        assert_eq!(found.place, SandboxPlace::InsideWithChannel);
        assert_eq!(found.evidence.as_deref(), Some("mark /run/wefton-sandbox"));
    }

    /// The wall assumes its test hosts run unconfined: a host that
    /// set no-new-privs and installed a seccomp filter would refuse
    /// every person claim, including the suite's own. This pins the
    /// assumption loudly instead of failing mysteriously elsewhere.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_host_is_not_kernel_confined() {
        assert!(
            !super::kernel_confined(),
            "the test host itself is kernel-confined; the suite cannot run here"
        );
    }

    /// The channel socket alone steers to the channel, as before.
    #[test]
    fn channel_socket_steers_to_the_channel() {
        let found = decide(false, &clean(), None, true);
        assert_eq!(found.place, SandboxPlace::InsideWithChannel);
        assert_eq!(
            found.evidence.as_deref(),
            Some("channel /run/wefton-worker/cli.sock")
        );
    }

    #[cfg(target_os = "linux")]
    mod capped_read_tests {
        use super::read_capped_text;

        fn scratch(name: &str) -> std::path::PathBuf {
            let dir =
                std::env::temp_dir().join(format!("wefton-wallread-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("scratch dir");
            dir
        }

        #[test]
        fn short_file_reads() {
            let dir = scratch("short");
            let file = dir.join("table");
            std::fs::write(&file, "1 0 0:1 / / rw - ext4 /dev/sda rw\n").expect("write");
            assert_eq!(
                read_capped_text(&file, 1 << 20).as_deref(),
                Some("1 0 0:1 / / rw - ext4 /dev/sda rw\n")
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn over_cap_counts_as_unreadable() {
            let dir = scratch("huge");
            let file = dir.join("table");
            let line = "1 0 0:1 / / rw - ext4 /dev/sda rw\n";
            let mut text = String::new();
            while text.len() <= (1 << 20) + 64 {
                text.push_str(line);
            }
            std::fs::write(&file, &text).expect("write");
            assert_eq!(read_capped_text(&file, 1 << 20), None);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn missing_file_counts_as_unreadable() {
            let dir = scratch("missing");
            assert_eq!(read_capped_text(&dir.join("nope"), 1 << 20), None);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn fifo_never_hangs_the_read() {
            let dir = scratch("fifo");
            let fifo = dir.join("table");
            // SAFETY: mkfifo with a NUL-terminated path creates the node
            // or fails; nothing else runs.
            #[allow(unsafe_code)]
            let made = unsafe {
                let bytes = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes().to_vec())
                    .expect("fifo path");
                libc::mkfifo(bytes.as_ptr(), 0o600)
            };
            assert_eq!(made, 0, "mkfifo runs");
            let start = std::time::Instant::now();
            assert_eq!(read_capped_text(&fifo, 1 << 20), None);
            assert!(
                start.elapsed() < std::time::Duration::from_secs(60),
                "a FIFO at the table path must not hang the wall"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn real_mount_table_reads_on_a_host() {
            let table = super::read_mount_table();
            assert!(
                table.is_some_and(|text| !text.trim().is_empty()),
                "the test host has a readable non-empty mount table"
            );
        }
    }
}
