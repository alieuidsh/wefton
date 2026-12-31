#![cfg(target_os = "linux")]
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;

#[test]
#[allow(unsafe_code)]
fn helper_reports_exec_failure_and_success() {
    for (program, failure) in [
        ("/nonexistent-wefton-executable", true),
        ("/bin/true", false),
    ] {
        let (mut reader, writer) = UnixStream::pair().unwrap();
        let fd = writer.as_raw_fd();
        let mut command = crate::harness::ext::wefton_command();
        command
            .arg("--wefton-bwrap-exec")
            .arg(fd.to_string())
            .arg("--")
            .arg(program);
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
        drop(writer);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(bytes[0], 1);
        if failure {
            assert_eq!(bytes.len(), 5);
            assert_eq!(
                i32::from_ne_bytes(bytes[1..5].try_into().unwrap()),
                libc::ENOENT
            );
            assert_eq!(status.code(), Some(127));
        } else {
            assert_eq!(bytes.len(), 1);
            assert!(status.success());
        }
    }
}

/// The helper's turn block: launcher-made turn arguments between the fd
/// and the `--` become the supervisor; `none` means no start pipe.
#[test]
#[allow(unsafe_code)]
fn helper_turn_block_becomes_supervisor() {
    use std::os::fd::AsRawFd as _;
    // Numeric fd with the production turn block: ready byte, agent status.
    let turndir = std::env::temp_dir().join(format!("wefton-helper-turn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&turndir);
    let (mut reader, writer) = UnixStream::pair().unwrap();
    let fd = writer.as_raw_fd();
    let guest = wefton_isolation_backends::bwrap_launch::supervised_guest_argv(
        std::path::Path::new("wefton"),
        &fd.to_string(),
        &wefton_isolation_backends::bwrap_launch::TurnOpts::new(
            turndir.to_string_lossy().into_owned(),
            1024,
            300,
        ),
        &["/bin/true".to_owned()],
    );
    let mut command = crate::harness::ext::wefton_command();
    command.args(&guest[1..]);
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
    drop(writer);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    let status = child.wait().unwrap();
    assert_eq!(bytes, vec![1], "the helper reports its start");
    assert_eq!(
        status.code(),
        Some(0),
        "the turn ends with the agent's status"
    );
    assert!(!turndir.exists(), "no turn folder is left behind");
    let _ = std::fs::remove_dir_all(&turndir);

    // `none` without a turn block: no pipe, the agent runs at once.
    let mut plain = crate::harness::ext::wefton_command();
    plain
        .arg("--wefton-bwrap-exec")
        .arg("none")
        .arg("--")
        .arg("/bin/true");
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut plain).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));

    // A malformed turn block is refused loudly, never run unsupervised.
    for words in [
        vec!["--wefton-turn-supervise", "--turn-dir"],
        vec!["--turn-dir", "/tmp/x"],
        vec!["--wefton-turn-supervise", "--turn-memory-mb", "much"],
        vec!["--wefton-turn-supervise", "--bogus", "x"],
    ] {
        let mut bad = crate::harness::ext::wefton_command();
        bad.arg("--wefton-bwrap-exec").arg("none");
        for word in words {
            bad.arg(word);
        }
        bad.arg("--").arg("/bin/true");
        let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut bad).unwrap();
        assert_eq!(
            child.wait().unwrap().code(),
            Some(127),
            "a malformed turn block is refused"
        );
    }
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}
