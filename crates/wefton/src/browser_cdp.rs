//! A small blocking Chrome DevTools Protocol client over the space
//! Unix socket. The holder's in-sandbox host forwards this byte stream
//! to the browser's debugging pipe, so no TCP listener exists anywhere
//! and the channel works the same in an isolated network namespace.
//! Messages are the usual CDP JSON frames, NUL-delimited on the pipe.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn engine_err(error: impl std::fmt::Display) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: wefton_cli::ui_text::pick(
            &format!("The browser engine is unavailable: {error}"),
            &format!("瀏覽器引擎無法使用：{error}"),
        )
        .to_owned(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("engine_unavailable".into()),
        )]
        .into(),
    }
}

impl Drop for CdpClient {
    fn drop(&mut self) {
        // Every command connection is short-lived: closing must shut
        // the socket down, or the holder waits on a clone held by the
        // reader thread and never serves the next command.
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

/// First line the client sends on the socket. The in-sandbox host
/// refuses any connection that does not carry the session token.
pub const HANDSHAKE_PREFIX: &str = "WEFTON-CDP ";

pub struct CdpClient {
    writer: UnixStream,
    incoming: Receiver<serde_json::Value>,
    next_id: u64,
    events: Vec<serde_json::Value>,
}

impl CdpClient {
    /// Connect to the space socket and present the session token. The
    /// socket directory is bound into the sandbox, so the socket is
    /// opened beneath it with no link followed and must be a socket: a
    /// link the guest planted can never redirect this connection to
    /// another host socket.
    pub fn connect(sock: &std::path::Path, token: &str) -> Result<Self, WeftonError> {
        let (Some(dir), Some(name)) = (sock.parent(), sock.file_name()) else {
            return Err(engine_err("the socket path has no directory"));
        };
        let mut stream =
            crate::space_fs::connect_socket(dir, std::path::Path::new(name)).map_err(engine_err)?;
        stream
            .write_all(format!("{HANDSHAKE_PREFIX}{token}\n").as_bytes())
            .map_err(engine_err)?;
        let reader = stream.try_clone().map_err(engine_err)?;
        let (sender, incoming) = channel();
        std::thread::spawn(move || pump(reader, sender));
        Ok(Self {
            writer: stream,
            incoming,
            next_id: 1,
            events: Vec::new(),
        })
    }

    /// One browser-level or session-level CDP call. Events received
    /// while waiting are buffered for `wait_event`.
    pub fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
        session: Option<&str>,
    ) -> Result<serde_json::Value, WeftonError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = serde_json::json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = serde_json::json!(session);
        }
        let mut frame = serde_json::to_vec(&request).map_err(engine_err)?;
        frame.push(0);
        self.writer.write_all(&frame).map_err(engine_err)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(engine_err(format!("timed out waiting for {method}")));
            }
            match self.incoming.recv_timeout(remaining) {
                Ok(message) => {
                    if message.get("id").and_then(|value| value.as_u64()) == Some(id) {
                        if let Some(error) = message.get("error") {
                            return Err(engine_err(error.to_string()));
                        }
                        return Ok(message
                            .get("result")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null));
                    }
                    self.events.push(message);
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(engine_err(format!("timed out waiting for {method}")));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(engine_err("the browser closed the debugging channel"));
                }
            }
        }
    }

    /// Wait for one CDP event on `session` (buffered events included).
    pub fn wait_event(&mut self, session: &str, method: &str, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(index) = self.events.iter().position(|event| {
                event.get("method").and_then(|value| value.as_str()) == Some(method)
                    && event.get("sessionId").and_then(|value| value.as_str()) == Some(session)
            }) {
                self.events.remove(index);
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            match self.incoming.recv_timeout(remaining) {
                Ok(message) => self.events.push(message),
                Err(_) => return false,
            }
        }
    }

    /// Attach to a target in flatten mode and return the session id.
    pub fn attach(&mut self, target_id: &str) -> Result<String, WeftonError> {
        let result = self.call(
            "Target.attachToTarget",
            serde_json::json!({"targetId": target_id, "flatten": true}),
            None,
        )?;
        result
            .get("sessionId")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .ok_or_else(|| engine_err("attach returned no session"))
    }

    /// Evaluate an expression on a session, expecting a string result.
    /// The result type is checked: a function object is not a string.
    pub fn eval_string(&mut self, session: &str, expression: &str) -> Result<String, WeftonError> {
        let result = self.call(
            "Runtime.evaluate",
            serde_json::json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
            }),
            Some(session),
        )?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(engine_err(exception.to_string()));
        }
        let object = result.get("result").cloned().unwrap_or_default();
        if object.get("type").and_then(|value| value.as_str()) == Some("function") {
            return Err(engine_err("evaluation returned no string"));
        }
        object
            .get("value")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .ok_or_else(|| engine_err("evaluation returned no string"))
    }

    /// Call a page function (`() => ...`) and expect its string result.
    /// The function is invoked, never merely evaluated: evaluating a
    /// function expression yields a function object, not its return.
    pub fn eval_fn_string(&mut self, session: &str, function: &str) -> Result<String, WeftonError> {
        self.eval_string(session, &format!("({function})()"))
    }

    /// Evaluate an expression for its side effects.
    pub fn eval_void(&mut self, session: &str, expression: &str) -> Result<(), WeftonError> {
        let result = self.call(
            "Runtime.evaluate",
            serde_json::json!({
                "expression": expression,
                "returnByValue": false,
                "awaitPromise": false,
            }),
            Some(session),
        )?;
        if result.get("exceptionDetails").is_some() {
            return Err(engine_err(
                result
                    .get("exceptionDetails")
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ));
        }
        Ok(())
    }
}

fn pump(mut reader: UnixStream, sender: Sender<serde_json::Value>) {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; 16384];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return,
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                while let Some(index) = buffer.iter().position(|byte| *byte == 0) {
                    let frame: Vec<u8> = buffer.drain(..=index).collect();
                    let text = String::from_utf8_lossy(&frame[..frame.len().saturating_sub(1)]);
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
                        && sender.send(value).is_err()
                    {
                        return;
                    }
                }
            }
            Err(_) => return,
        }
    }
}

/// Verify one handshake line (without the trailing newline). The line
/// must carry exactly the session token; anything else is refused.
pub fn handshake_ok(line: &str, token: &str) -> bool {
    !token.is_empty()
        && line
            .strip_prefix(HANDSHAKE_PREFIX)
            .is_some_and(|presented| presented == token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn unit_handshake_needs_the_session_token() {
        assert!(handshake_ok("WEFTON-CDP abc123", "abc123"));
        assert!(!handshake_ok("WEFTON-CDP wrong", "abc123"));
        assert!(!handshake_ok("GET /json/version", "abc123"));
        assert!(!handshake_ok("WEFTON-CDP abc123", ""));
    }

    #[test]
    fn unit_cdp_serves_short_lived_clients_in_a_row() {
        // The holder serves one client at a time until EOF; three
        // short-lived clients in a row must each get an answer (the
        // readiness probe is one of them in production).
        // A short directory removed on every path: the socket path must
        // stay under the Unix limit whatever TMPDIR is.
        let scratch = tempfile::Builder::new().prefix("wcdp-").tempdir().unwrap();
        let dir = scratch.path().to_path_buf();
        let sock = dir.join("cdp.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = Vec::new();
                let mut byte = [0_u8; 1];
                while !line.ends_with(b"\n") {
                    stream.read_exact(&mut byte).unwrap();
                    line.push(byte[0]);
                }
                let mut frame = Vec::new();
                loop {
                    stream.read_exact(&mut byte).unwrap();
                    if byte[0] == 0 {
                        break;
                    }
                    frame.push(byte[0]);
                }
                let request: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                let id = request["id"].as_u64().unwrap();
                let mut reply =
                    serde_json::to_vec(&serde_json::json!({"id": id, "result": {"ok": true}}))
                        .unwrap();
                reply.push(0);
                stream.write_all(&reply).unwrap();
                // One client at a time: wait for its EOF before the
                // next accept, like the in-sandbox host.
                let mut sink = [0_u8; 64];
                loop {
                    match stream.read(&mut sink) {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
        });
        for _ in 0..3 {
            let mut client = CdpClient::connect(&sock, "tok").unwrap();
            let result = client
                .call("Target.getTargets", serde_json::json!({}), None)
                .unwrap();
            assert_eq!(result["ok"], true);
            drop(client);
        }
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_cdp_functions_are_called_not_evaluated() {
        // Page scripts are functions; a real browser answers an
        // uninvoked function expression with a function object. The
        // client must invoke and return the string.
        // A short directory removed on every path: the socket path must
        // stay under the Unix limit whatever TMPDIR is.
        let scratch = tempfile::Builder::new().prefix("wcdp-").tempdir().unwrap();
        let dir = scratch.path().to_path_buf();
        let sock = dir.join("cdp.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::Read as _;
            let mut line = Vec::new();
            let mut byte = [0_u8; 1];
            while !line.ends_with(b"\n") {
                stream.read_exact(&mut byte).unwrap();
                line.push(byte[0]);
            }
            for _ in 0..2 {
                let mut frame = Vec::new();
                loop {
                    stream.read_exact(&mut byte).unwrap();
                    if byte[0] == 0 {
                        break;
                    }
                    frame.push(byte[0]);
                }
                let request: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                let id = request["id"].as_u64().unwrap();
                let expr = request["params"]["expression"].as_str().unwrap_or("");
                let result = if expr.starts_with("(() =>") && expr.ends_with(")()") {
                    serde_json::json!({"result": {"type": "string", "value": "page-data"}})
                } else {
                    serde_json::json!({"result": {"type": "function", "className": "Function"}})
                };
                let mut reply =
                    serde_json::to_vec(&serde_json::json!({"id": id, "result": result})).unwrap();
                reply.push(0);
                stream.write_all(&reply).unwrap();
            }
        });
        let mut client = CdpClient::connect(&sock, "tok").unwrap();
        // Merely evaluating the function yields no string.
        assert!(client.eval_string("s1", "() => { return 'x'; }").is_err());
        // Calling it returns the page data.
        assert_eq!(
            client
                .eval_fn_string("s1", "() => { return 'x'; }")
                .unwrap(),
            "page-data"
        );
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_cdp_round_trip_over_unix_socket() {
        // A stand-in endpoint answers one CDP call on the session, the
        // same bytes the in-sandbox host forwards from the browser pipe.
        // A short directory removed on every path: the socket path must
        // stay under the Unix limit whatever TMPDIR is.
        let scratch = tempfile::Builder::new().prefix("wcdp-").tempdir().unwrap();
        let dir = scratch.path().to_path_buf();
        let sock = dir.join("cdp.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = Vec::new();
            let mut byte = [0_u8; 1];
            while !line.ends_with(b"\n") {
                stream.read_exact(&mut byte).unwrap();
                line.push(byte[0]);
            }
            assert_eq!(String::from_utf8_lossy(&line).trim_end(), "WEFTON-CDP tok");
            let mut frame = Vec::new();
            loop {
                stream.read_exact(&mut byte).unwrap();
                if byte[0] == 0 {
                    break;
                }
                frame.push(byte[0]);
            }
            let request: serde_json::Value = serde_json::from_slice(&frame).unwrap();
            assert_eq!(request["method"], "Target.getTargets");
            let id = request["id"].as_u64().unwrap();
            let reply = serde_json::json!({"id": id, "result": {"targetInfos": []}});
            let mut bytes = serde_json::to_vec(&reply).unwrap();
            bytes.push(0);
            stream.write_all(&bytes).unwrap();
        });
        let mut client = CdpClient::connect(&sock, "tok").unwrap();
        let result = client
            .call("Target.getTargets", serde_json::json!({}), None)
            .unwrap();
        assert_eq!(result["targetInfos"], serde_json::json!([]));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_cdp_connect_refuses_planted_socket_link() {
        // The guest can replace cdp.sock (its directory is bound into
        // the sandbox) with a link to another host socket. The host
        // client must refuse the link and that socket must see nothing.
        // A short directory removed on every path: the socket path must
        // stay under the Unix limit whatever TMPDIR is.
        let scratch = tempfile::Builder::new().prefix("wcdp-").tempdir().unwrap();
        let dir = scratch.path().to_path_buf();
        std::fs::create_dir_all(dir.join("space")).unwrap();
        let victim = dir.join("victim.sock");
        let listener = std::os::unix::net::UnixListener::bind(&victim).unwrap();
        listener.set_nonblocking(true).unwrap();
        let planted = dir.join("space/cdp.sock");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        assert!(CdpClient::connect(&planted, "0123456789abcdef").is_err());
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            listener.accept().is_err(),
            "the linked host socket must receive no connection"
        );
        // A dangling link and a plain file are refused too.
        std::fs::remove_file(&planted).unwrap();
        std::os::unix::fs::symlink(dir.join("gone.sock"), &planted).unwrap();
        assert!(CdpClient::connect(&planted, "0123456789abcdef").is_err());
        std::fs::remove_file(&planted).unwrap();
        std::fs::write(&planted, b"not a socket").unwrap();
        assert!(CdpClient::connect(&planted, "0123456789abcdef").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
