use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sign_in::signin_flow::PtyOwner;
use wefton_sign_in::signin_login::{drive_login_pty, project_login_rpc};

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}
fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}
fn reason(err: &WeftonError) -> String {
    match err.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}
fn expect_reason<T>(result: Result<T, WeftonError>, code: ErrorCode, why: &str) {
    let err = match result {
        Ok(_) => panic!("{why} returned Ok"),
        Err(err) => err,
    };
    assert_eq!(err.code, code, "{err:?}");
    assert_eq!(reason(&err), why, "{err:?}");
    assert!(
        !format!("{err:?}").contains("sign-in-191-secret"),
        "{err:?}"
    );
}

fn rpc_spec(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    obj(fields)
}

#[test]
fn project_login_rpc_projects_true_false_and_unknown() {
    let spec = rpc_spec(vec![
        ("framing", s("ndjson")),
        ("method", s("status")),
        ("path", JsonValue::Array(vec![s("authenticated")])),
        ("equals", JsonValue::Bool(true)),
        ("absent", JsonValue::Array(vec![JsonValue::Bool(false)])),
    ]);
    let yes = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"authenticated\":true}}\n",
    )
    .expect("yes");
    assert_eq!(yes.exit_code, 0);
    assert!(
        yes.stdout.contains("{\"authenticated\":true}\n"),
        "{}",
        yes.stdout
    );
    let no = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"authenticated\":false}}\n",
    )
    .expect("no");
    assert_eq!(no.exit_code, 0);
    assert!(no.stdout.contains("\"authenticated\":false"));
    let unknown = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"authenticated\":\"maybe\"}}\n",
    )
    .expect("unknown");
    assert_eq!(unknown.exit_code, 2);
    assert!(unknown.stdout.contains("\"authenticated\":null"));
    assert!(!unknown.stdout.contains("maybe"));
    let empty = project_login_rpc(&spec, b"").expect("empty");
    assert_eq!(empty.exit_code, 2);
    assert!(empty.stdout.contains("\"authenticated\":null"));
    let malformed = project_login_rpc(&spec, b"{").expect("malformed");
    assert_eq!(malformed.exit_code, 2);
}
#[test]
fn project_login_rpc_filters_public_urls() {
    let spec = rpc_spec(vec![
        ("framing", s("ndjson")),
        ("loginMethod", s("start")),
        ("method", s("poll")),
        ("path", JsonValue::Array(vec![s("state")])),
        ("equals", s("ready")),
        ("absent", JsonValue::Array(vec![s("wait")])),
    ]);
    let good = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"verificationUrl\":\"https://login.example/device?code=abcd\",\"userCode\":\"ABCD\"}}\n{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"state\":\"ready\"}}\n";
    let projected = project_login_rpc(&spec, good).expect("public");
    assert_eq!(projected.exit_code, 0, "{}", projected.stdout);
    assert!(projected.stdout.contains("WEFTON_LOGIN_PUBLIC "));
    assert!(
        projected
            .stdout
            .contains("https://login.example/device?code=abcd")
    );
    assert!(projected.stdout.contains("\"authenticated\":true"));
    let bad = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"verificationUrl\":\"https://user@login.example/secret\",\"userCode\":\"ABCD\"}}\n";
    let hidden = project_login_rpc(&spec, bad).expect("hidden");
    assert_eq!(hidden.exit_code, 2);
    assert!(!hidden.stdout.contains("user@login.example"));
    assert!(!hidden.stdout.contains("secret"));
    assert!(hidden.stdout.contains("\"authenticated\":null"));
}
#[test]
fn project_login_rpc_reports_msp_unsupported() {
    let spec = rpc_spec(vec![
        ("framing", s("ndjson")),
        ("loginMethod", s("start")),
        ("method", s("poll")),
    ]);
    let unsupported = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-32601}}\n",
    )
    .expect("msp");
    assert_eq!(unsupported.exit_code, 2);
    assert!(
        unsupported
            .stdout
            .contains("WEFTON_LOGIN_ERROR login_msp_unsupported")
    );
    let other = project_login_rpc(
        &spec,
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-32000}}\n",
    )
    .expect("other");
    assert_eq!(other.exit_code, 2);
    assert!(!other.stdout.contains("login_msp_unsupported"));
    let init = rpc_spec(vec![("framing", s("ndjson")), ("method", s("status"))]);
    let plain = project_login_rpc(
        &init,
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32601}}\n",
    )
    .expect("init");
    assert!(!plain.stdout.contains("login_msp_unsupported"));
}
#[test]
fn project_login_rpc_reads_content_length_frames() {
    let spec = rpc_spec(vec![
        ("method", s("status")),
        ("path", JsonValue::Array(vec![s("authenticated")])),
        ("equals", JsonValue::Bool(true)),
        ("absent", JsonValue::Array(vec![JsonValue::Bool(false)])),
    ]);
    let body = b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"authenticated\":true}}";
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(body);
    let projected = project_login_rpc(&spec, &frame).expect("framed");
    assert_eq!(projected.exit_code, 0, "{}", projected.stdout);
    assert!(projected.stdout.contains("\"authenticated\":true"));
}

struct PipeChild {
    child: Option<std::process::Child>,
}
impl Drop for PipeChild {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl PtyOwner for PipeChild {
    fn start(&mut self, argv: &[String]) -> Result<(), WeftonError> {
        let mut cmd = std::process::Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        self.child = Some(cmd.spawn().map_err(|_| WeftonError {
            code: ErrorCode::IoError,
            message: "pty child unavailable".into(),
            details: BTreeMap::new(),
        })?);
        Ok(())
    }
    fn write_stdin(&mut self, bytes: &[u8]) -> Result<(), WeftonError> {
        use std::io::Write;
        self.child
            .as_mut()
            .expect("child")
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(bytes)
            .map_err(|_| WeftonError {
                code: ErrorCode::IoError,
                message: "stdin".into(),
                details: BTreeMap::new(),
            })
    }
    fn close_stdin(&mut self) -> Result<(), WeftonError> {
        self.child.as_mut().expect("child").stdin.take();
        Ok(())
    }
    fn read_stdout(&mut self, buf: &mut [u8]) -> Result<usize, WeftonError> {
        use std::io::Read;
        self.child
            .as_mut()
            .expect("child")
            .stdout
            .as_mut()
            .expect("stdout")
            .read(buf)
            .map_err(|_| WeftonError {
                code: ErrorCode::IoError,
                message: "stdout".into(),
                details: BTreeMap::new(),
            })
    }
    fn try_wait(&mut self) -> Result<Option<i32>, WeftonError> {
        Ok(self
            .child
            .as_mut()
            .expect("child")
            .try_wait()
            .map_err(|_| WeftonError {
                code: ErrorCode::IoError,
                message: "wait".into(),
                details: BTreeMap::new(),
            })?
            .map(|status| status.code().unwrap_or(1)))
    }
    fn terminate(&mut self) -> Result<(), WeftonError> {
        self.kill()
    }
    fn kill(&mut self) -> Result<(), WeftonError> {
        self.child
            .as_mut()
            .expect("child")
            .kill()
            .map_err(|_| WeftonError {
                code: ErrorCode::IoError,
                message: "kill".into(),
                details: BTreeMap::new(),
            })
    }
}
struct BoundIo {
    started: bool,
    terminated: bool,
    killed: bool,
    fill: bool,
    fail: Option<&'static str>,
    kill_fails: bool,
    exit_after_terminate: Option<i32>,
}
fn bound_io() -> BoundIo {
    BoundIo {
        started: false,
        terminated: false,
        killed: false,
        fill: false,
        fail: None,
        kill_fails: false,
        exit_after_terminate: None,
    }
}
fn pty_error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "pty boundary failed".into(),
        details: BTreeMap::from([("reason".into(), s(reason))]),
    }
}
impl PtyOwner for BoundIo {
    fn start(&mut self, _: &[String]) -> Result<(), WeftonError> {
        if self.fail == Some("start") {
            return Err(pty_error("login_pty_start_failed"));
        }
        self.started = true;
        Ok(())
    }
    fn write_stdin(&mut self, _: &[u8]) -> Result<(), WeftonError> {
        if self.fail == Some("write") {
            return Err(pty_error("login_pty_write_failed"));
        }
        Ok(())
    }
    fn close_stdin(&mut self) -> Result<(), WeftonError> {
        if self.fail == Some("close") {
            return Err(pty_error("login_pty_close_failed"));
        }
        Ok(())
    }
    fn read_stdout(&mut self, buf: &mut [u8]) -> Result<usize, WeftonError> {
        if self.fail == Some("read") {
            return Err(pty_error("login_pty_read_failed"));
        }
        if self.fill {
            buf.fill(b'x');
            Ok(buf.len())
        } else {
            Ok(0)
        }
    }
    fn try_wait(&mut self) -> Result<Option<i32>, WeftonError> {
        if self.fail == Some("wait") {
            return Err(pty_error("login_pty_wait_failed"));
        }
        if self.terminated {
            Ok(self.exit_after_terminate)
        } else {
            Ok(None)
        }
    }
    fn terminate(&mut self) -> Result<(), WeftonError> {
        if self.fail == Some("stop") {
            return Err(pty_error("login_pty_stop_failed"));
        }
        self.terminated = true;
        Ok(())
    }
    fn kill(&mut self) -> Result<(), WeftonError> {
        if self.kill_fails || self.fail == Some("kill") {
            return Err(pty_error("login_pty_kill_failed"));
        }
        self.killed = true;
        Ok(())
    }
}

#[test]
fn drive_login_pty_refuses_empty_argv() {
    let mut io = bound_io();
    expect_reason(
        drive_login_pty(&[], b"", 500, &mut io, &mut || 0),
        ErrorCode::InvalidInput,
        "login_pty_argv_empty",
    );
    assert!(!io.started);
}
#[test]
fn drive_login_pty_preserves_input_and_exit() {
    let mut io = PipeChild { child: None };
    let mut elapsed = || 0;
    #[cfg(windows)]
    let argv = [
        "powershell.exe",
        "-NoProfile",
        "-Command",
        "[Console]::OpenStandardInput().CopyTo([Console]::OpenStandardOutput())",
    ]
    .map(String::from)
    .to_vec();
    #[cfg(not(windows))]
    let argv = vec!["cat".into()];
    let output = drive_login_pty(&argv, b"hello-191\n", 5_000, &mut io, &mut elapsed).expect("pty");
    assert_eq!(output.exit_code, 0, "{}", output.stdout);
    assert_eq!(output.stdout, "hello-191\n");
}
#[test]
fn drive_login_pty_kills_when_the_bound_expires() {
    let mut io = bound_io();
    let output = drive_login_pty(
        &["codex".into(), "login".into()],
        b"x",
        10,
        &mut io,
        &mut || 50,
    )
    .expect("bound");
    assert_eq!(output.exit_code, 124);
    assert!(io.started && io.terminated && io.killed);
}
#[test]
fn drive_login_pty_fails_closed_on_oversized_output() {
    let mut io = bound_io();
    io.fill = true;
    let output = drive_login_pty(&["codex".into()], b"", 60_000, &mut io, &mut || 0).expect("cap");
    assert_eq!(output.exit_code, 2);
    assert!(output.stdout.is_empty());
    assert!(io.terminated && io.killed);
}
#[test]
fn drive_login_pty_refuses_start_failure_without_a_stop() {
    let mut io = bound_io();
    io.fail = Some("start");
    expect_reason(
        drive_login_pty(&["codex".into()], b"x", 500, &mut io, &mut || 0),
        ErrorCode::IoError,
        "login_pty_start_failed",
    );
    assert!(!io.started && !io.terminated && !io.killed);
}
#[test]
fn drive_login_pty_stop_cases() {
    for (name, fail, input, reason) in [
        (
            "drive_login_pty_stops_when_stdin_write_fails",
            "write",
            "x".as_bytes(),
            "login_pty_write_failed",
        ),
        (
            "drive_login_pty_stops_when_stdin_close_fails",
            "close",
            "".as_bytes(),
            "login_pty_close_failed",
        ),
        (
            "drive_login_pty_stops_when_read_fails",
            "read",
            "".as_bytes(),
            "login_pty_read_failed",
        ),
        (
            "drive_login_pty_stops_when_wait_fails",
            "wait",
            "".as_bytes(),
            "login_pty_wait_failed",
        ),
    ] {
        let _case_on_panic = crate::case_on_panic::CaseOnPanic(name);
        let mut io = bound_io();
        io.fail = Some(fail);
        expect_reason(
            drive_login_pty(&["codex".into()], input, 500, &mut io, &mut || 0),
            ErrorCode::IoError,
            reason,
        );
        assert!(io.started && io.terminated && io.killed, "{name}");
    }
}
#[test]
fn drive_login_pty_reports_kill_failure_after_a_read_failure() {
    let mut io = bound_io();
    io.fail = Some("read");
    io.kill_fails = true;
    expect_reason(
        drive_login_pty(&["codex".into()], b"", 500, &mut io, &mut || 0),
        ErrorCode::IoError,
        "login_pty_kill_failed",
    );
    assert!(io.started && io.terminated && !io.killed);
}
#[test]
fn drive_login_pty_returns_the_child_code_when_terminate_reaps_it() {
    let mut io = bound_io();
    io.exit_after_terminate = Some(7);
    let output = drive_login_pty(&["codex".into()], b"", 10, &mut io, &mut || 50).expect("reap");
    assert_eq!(output.exit_code, 7);
    assert!(io.started && io.terminated && !io.killed);
}
#[test]
fn drive_login_pty_returns_stop_failure_when_the_bound_cannot_terminate() {
    let mut io = bound_io();
    io.fail = Some("stop");
    expect_reason(
        drive_login_pty(&["codex".into()], b"", 10, &mut io, &mut || 50),
        ErrorCode::IoError,
        "login_pty_stop_failed",
    );
    assert!(io.started && !io.terminated && io.killed);
}
#[test]
fn drive_login_pty_returns_kill_failure_when_the_bound_cannot_kill() {
    let mut io = bound_io();
    io.kill_fails = true;
    expect_reason(
        drive_login_pty(&["codex".into()], b"", 10, &mut io, &mut || 50),
        ErrorCode::IoError,
        "login_pty_kill_failed",
    );
    assert!(io.started && io.terminated && !io.killed);
}
