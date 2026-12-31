use std::time::Duration;
use wefton_execution_ports::process::{LocalProbePort, LocalProbeRequest, ProbeLaunch};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::runtime_probe::{
    LocalExecutableProbe, default_probe_timeout, version_line_max_chars,
};

#[test]
fn probe_defaults_and_invalid_launch() {
    assert_eq!(default_probe_timeout(), Duration::from_secs(10));
    assert_eq!(version_line_max_chars(), 200);
    let request = LocalProbeRequest {
        name: "example".into(),
        version_args: vec![],
        help_args: vec![],
        documented_flags: vec![],
        env: Default::default(),
        timeout: Duration::from_secs(1),
        cleanup_timeout: Duration::from_secs(1),
        launch: Some(ProbeLaunch {
            command: String::new(),
            args: vec![],
        }),
    };
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&request),
        Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "launch needs a command string and an array of argument strings".into(),
            details: Default::default(),
        })
    );
    let mut invalid = request.clone();
    invalid.launch = Some(ProbeLaunch {
        command: "ok".into(),
        args: vec!["bad\0arg".into()],
    });
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&invalid),
        Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "launch needs a command string and an array of argument strings".into(),
            details: Default::default(),
        })
    );
}

#[cfg(target_os = "linux")]
fn request(script: &str) -> LocalProbeRequest {
    LocalProbeRequest {
        name: "fixture".into(),
        version_args: vec![],
        help_args: vec![],
        documented_flags: vec!["--flag".into()],
        env: Default::default(),
        timeout: Duration::from_secs(1),
        cleanup_timeout: Duration::from_secs(1),
        launch: Some(ProbeLaunch {
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        }),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn success_and_output_cap() {
    use wefton_execution_ports::process::{LocalProbeResult, LocalProbeStatus};
    let req = request("printf '%0201d\\n--flag\\n' 0");
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&req),
        Ok(LocalProbeResult {
            name: "fixture".into(),
            found: true,
            path: Some("/bin/sh".into()),
            version: Some("0".repeat(200)),
            help_flags_observed: vec!["--flag".into()],
            status: LocalProbeStatus::PresentUnverified,
            note: "local observation only; not validated".into(),
            reason: None,
        })
    );
}

#[cfg(target_os = "linux")]
#[test]
fn live_and_dead_pid() {
    assert_eq!(
        LocalExecutableProbe.is_pid_alive(std::process::id()),
        Ok(true)
    );
    assert_eq!(LocalExecutableProbe.is_pid_alive(u32::MAX), Ok(false));
    let mut cmd = std::process::Command::new("/bin/true");
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert_eq!(LocalExecutableProbe.is_pid_alive(pid), Ok(false));
}

#[cfg(target_os = "linux")]
#[test]
fn timeout_kills_and_reaps_child() {
    use wefton_execution_ports::process::{LocalProbeResult, LocalProbeStatus};
    let path = std::env::temp_dir().join(format!("wefton-probe-{}", std::process::id()));
    let mut req = request(&format!(
        "echo $$ > '{}'; exec /bin/sleep 30",
        path.display()
    ));
    req.timeout = Duration::from_millis(150);
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&req),
        Ok(LocalProbeResult {
            name: "fixture".into(),
            found: true,
            path: Some("/bin/sh".into()),
            version: None,
            help_flags_observed: vec![],
            status: LocalProbeStatus::ProbeTimeout,
            note: "version probe timed out".into(),
            reason: None,
        })
    );
    let pid: u32 = std::fs::read_to_string(&path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(LocalExecutableProbe.is_pid_alive(pid), Ok(false));
    std::fs::remove_file(path).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn help_flag_after_large_output() {
    use wefton_execution_ports::process::{LocalProbeResult, LocalProbeStatus};
    let mut req = request(
        "if [ \"$1\" = version ]; then echo v; else /usr/bin/head -c 1050000 /dev/zero; echo ' --flag'; fi",
    );
    req.launch.as_mut().unwrap().args.push("fixture".into());
    req.version_args.push("version".into());
    req.help_args.push("help".into());
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&req),
        Ok(LocalProbeResult {
            name: "fixture".into(),
            found: true,
            path: Some("/bin/sh".into()),
            version: Some("v".into()),
            help_flags_observed: vec!["--flag".into()],
            status: LocalProbeStatus::PresentUnverified,
            note: "local observation only; not validated".into(),
            reason: None,
        })
    );
}

#[cfg(target_os = "linux")]
#[test]
fn streaming_output_boundaries_and_large_discard() {
    use wefton_execution_ports::process::{LocalProbeResult, LocalProbeStatus};
    let mut req = request(
        "if [ \"$1\" = version ]; then printf '\\n\\n'; printf '%0201d\\n' 0; /usr/bin/head -c 1050000 /dev/zero; else /usr/bin/head -c 4091 /dev/zero; printf ' --flag '; /usr/bin/head -c 1050000 /dev/zero; fi",
    );
    req.timeout = Duration::from_secs(5);
    req.launch.as_mut().unwrap().args.push("fixture".into());
    req.version_args.push("version".into());
    req.help_args.push("help".into());
    let expected = LocalProbeResult {
        name: "fixture".into(),
        found: true,
        path: Some("/bin/sh".into()),
        version: Some("0".repeat(200)),
        help_flags_observed: vec!["--flag".into()],
        status: LocalProbeStatus::PresentUnverified,
        note: "local observation only; not validated".into(),
        reason: None,
    };
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&req),
        Ok(expected.clone())
    );
    req.documented_flags = vec!["--absent".into()];
    assert_eq!(
        LocalExecutableProbe.probe_local_executable(&req),
        Ok(LocalProbeResult {
            help_flags_observed: vec![],
            ..expected
        })
    );
}

/// D34: a flag completed across the stdout/stderr boundary must not count
/// as observed, while an intact token at either stream edge still counts.
#[cfg(target_os = "linux")]
#[test]
fn crprocess_08_stream_flags() {
    use wefton_execution_ports::process::{LocalProbeResult, LocalProbeStatus};
    fn help_probe(help_script: &str) -> LocalProbeResult {
        let mut req = request(&format!(
            "if [ \"$1\" = version ]; then echo 1.0; else {help_script}; fi"
        ));
        req.launch.as_mut().unwrap().args.push("fixture".into());
        req.version_args.push("version".into());
        req.help_args.push("help".into());
        LocalExecutableProbe
            .probe_local_executable(&req)
            .expect("probe must run")
    }
    // Stdout ends mid-token and stderr completes it: neither stream holds
    // the flag, so nothing may be reported.
    let joined = help_probe("printf ' --fl'; printf 'ag ' >&2");
    assert_eq!(joined.status, LocalProbeStatus::PresentUnverified);
    assert_eq!(
        joined.help_flags_observed,
        Vec::<String>::new(),
        "a cross-stream token is not an observed flag"
    );
    // An intact token at stdout EOF followed by unrelated stderr counts.
    let at_stdout_end = help_probe("printf 'use --flag'; printf 'noise' >&2");
    assert_eq!(
        at_stdout_end.help_flags_observed,
        vec!["--flag".to_string()]
    );
    // The reverse arrangement counts as well.
    let at_stderr_start = help_probe("printf 'noise'; printf -- '--flag tail' >&2");
    assert_eq!(
        at_stderr_start.help_flags_observed,
        vec!["--flag".to_string()]
    );
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

#[cfg(target_os = "linux")]
#[test]
fn pipe_held_by_grandchild_times_out_and_kills_it() {
    use wefton_execution_ports::process::LocalProbeStatus;
    let dir = std::env::temp_dir().join(format!("wefton-probe-pipe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grandchild");
    let script = format!("sleep 30 & echo $! > '{}'; exit 0", file.display());
    let result = LocalExecutableProbe
        .probe_local_executable(&request(&script))
        .unwrap();
    assert_eq!(result.status, LocalProbeStatus::ProbeTimeout);
    let pid: u32 = std::fs::read_to_string(&file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "grandchild {pid} survived"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(dir);
}
