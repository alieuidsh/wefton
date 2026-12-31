//! ACCEPTANCE:
#![cfg(windows)]

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::windows::io::AsRawHandle as _;
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_process::win_process::{
    JobLimits, JobObject, JobVerification, OwnedProcessHandle, create_job_with_limits,
    owned_process_id, spawn_in_job_checked, verify_job, wait_process_bounded,
};
use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, HANDLE};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::core::HRESULT;

#[allow(unsafe_code)]
fn pipe_bytes(stream: &File) -> windows::core::Result<Option<u32>> {
    let mut bytes = 0;
    // SAFETY: the file owns the handle and PeekNamedPipe only writes the stack counter.
    match unsafe {
        PeekNamedPipe(
            HANDLE(stream.as_raw_handle()),
            None,
            0,
            None,
            Some(&mut bytes),
            None,
        )
    } {
        Ok(()) => Ok(Some(bytes)),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_BROKEN_PIPE.0) => Ok(None),
        Err(error) => Err(error),
    }
}

fn capture(mut stream: File, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0; 256];
    while Instant::now() < deadline {
        match pipe_bytes(&stream).map_err(io::Error::other)? {
            None => return Ok(output),
            Some(0) => std::thread::sleep(Duration::from_millis(1)),
            Some(bytes) if bytes as usize <= buffer.len() - output.len() => {
                // This fixture owns the only reader, so the available bytes cannot be consumed
                // between the peek and the read.
                stream.read_exact(&mut buffer[..bytes as usize])?;
                output.extend_from_slice(&buffer[..bytes as usize]);
            }
            Some(_) => return Err(io::Error::other("echo capture exceeded 256 bytes")),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

pub(super) fn assert_echo(
    job: &JobObject,
    child: &OwnedProcessHandle,
    deadline: Instant,
    text: &[u8],
) {
    let mut input = child.take_stdin().expect("stdin writer");
    assert!(
        child.take_stdin().is_none(),
        "stdin writer must be single-take"
    );
    // The fixture writes a single small payload into the initially empty 64 KiB pipe.
    input.write_all(text).expect("write stdin");
    drop(input);

    let stdout = child.take_stdout().expect("stdout reader");
    let stderr = child.take_stderr().expect("stderr reader");
    let exit = wait_process_bounded(child, deadline).unwrap_or_else(|error| {
        panic!(
            "child did not exit after stdin closed: {error:?}; root PID: {}; Job members: {:?}; stdout: {:?}; stderr: {:?}",
            owned_process_id(child),
            job.member_pids(),
            pipe_bytes(&stdout),
            pipe_bytes(&stderr),
        )
    });
    assert_eq!(exit, 0, "child exit code");
    assert_eq!(capture(stdout, deadline).expect("stdout reaches EOF"), text);
    let stderr = capture(stderr, deadline).expect("stderr reaches EOF");
    assert!(stderr.is_empty(), "unexpected stderr: {stderr:?}");
}

#[test]
fn shell_descendant_drains_piped_stdin_and_releases_capture_handles() {
    let job = create_job_with_limits(&JobLimits {
        max_active_processes: 2,
        ..JobLimits::retained_defaults()
    })
    .expect("create Job sized for cmd and findstr");
    let deadline = Instant::now() + Duration::from_secs(60);
    let root = wefton_process::win_process::windows_system_root().expect("Windows directory");
    let command = format!(r"{root}\System32\cmd.exe");
    let request = ProcessSpawnRequest {
        command,
        argv: vec!["/D".into(), "/C".into(), "findstr .".into()],
        cwd: std::env::temp_dir(),
        environment: [
            ("SystemRoot".into(), root.clone()),
            ("PATH".into(), format!(r"{root}\System32")),
        ]
        .into_iter()
        .collect(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "winsw-stdin".into(),
            phase: "spawn".into(),
            remaining_ms: deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let child = spawn_in_job_checked(&job, &request, None).expect("start checked shell");
    assert_echo(&job, &child, deadline, b"first line\r\nsecond line\r\n");
    assert_eq!(
        verify_job(&job).expect("query Job"),
        JobVerification::ActiveProcesses(0),
    );
}

/// D19: a file stdin must reach the child from its current offset, not be
/// dropped as EOF. `type con` echoes stdin verbatim.
#[test]
fn crprocess_05_file_stdin() {
    use std::io::{Seek as _, SeekFrom};
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
    const M: &[u8] = b"<<WEFTON_STDIN>>";
    if std::env::var_os("WEFTON_STDIN_ECHO").is_some() {
        let mut b = Vec::new();
        io::stdin().read_to_end(&mut b).unwrap();
        let _ = io::stdout().write_all(&[M, &b[..], M].concat());
        return;
    }
    fn e(o: &[u8]) -> &[u8] {
        let p = |x: &[u8]| x.windows(M.len()).position(|w| w == M).unwrap();
        let s = p(o) + M.len();
        &o[s..s + p(&o[s..])]
    }
    let root = wefton_process::win_process::windows_system_root().expect("Windows directory");
    let dir = std::env::temp_dir().join(format!(
        "wefton-file-stdin-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir must exist");
    let env: wefton_contracts::child_env::ChildEnvironment = [
        ("SystemRoot".to_string(), root.clone()),
        ("PATH".to_string(), format!(r"{root}\System32")),
        ("WEFTON_STDIN_ECHO".to_string(), "1".to_string()),
    ]
    .into_iter()
    .collect();
    let spec = |stdin: BoundedStdin| BoundedSpec {
        program: std::env::current_exe().unwrap().to_string_lossy().into(),
        args: vec![
            "--exact".into(),
            "winsw_stdin_acceptance::crprocess_05_file_stdin".into(),
            "--nocapture".into(),
        ],
        env: env.clone(),
        cwd: dir.clone(),
        stdin,
        timeout: Duration::from_secs(15),
        cleanup: Duration::from_secs(5),
        appcontainer_sid: None,
        max_output: 1 << 20,
        stdout_cap: 1 << 20,
        stderr_cap: 1 << 20,
    };
    // Binary payload with a NUL and a non-UTF-8 byte, read from a nonzero
    // offset: the child must see every remaining byte and then EOF.
    let full: Vec<u8> = b"0123456789ABCDEF\x00\xffBINARY".to_vec();
    let input_path = dir.join("input.bin");
    std::fs::write(&input_path, &full).expect("fixture must be writable");
    let mut input = File::open(&input_path).expect("fixture must open");
    input
        .seek(SeekFrom::Start(3))
        .expect("seek to nonzero offset");
    let outcome = run_bounded(spec(BoundedStdin::File(input)));
    assert_eq!(outcome.exit_code(), Some(0), "echo exit: {outcome:?}");
    assert_eq!(e(&outcome.stdout), &full[3..]);
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    // Controls: an empty file, Null and Bytes each behave as before.
    let empty_path = dir.join("empty.bin");
    std::fs::write(&empty_path, b"").expect("empty");
    let outcome = run_bounded(spec(BoundedStdin::File(File::open(&empty_path).unwrap())));
    assert!(e(&outcome.stdout).is_empty(), "empty file echoes nothing");
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    let outcome = run_bounded(spec(BoundedStdin::Null));
    assert!(e(&outcome.stdout).is_empty(), "null stdin echoes nothing");
    let outcome = run_bounded(spec(BoundedStdin::Bytes(b"direct".to_vec())));
    assert_eq!(outcome.exit_code(), Some(0));
    assert_eq!(e(&outcome.stdout), b"direct");
    let _ = std::fs::remove_dir_all(&dir);
}
