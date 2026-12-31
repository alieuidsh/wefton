//! A command called through `wefton mcp` never reads the protocol's input:
//! the server answers it, and the next request, in time.
#![cfg(target_os = "linux")]

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

/// Sends the frames and returns the replies that arrive within the limit.
fn replies(frames: &[serde_json::Value]) -> Vec<serde_json::Value> {
    let dir = tempfile::tempdir().unwrap();
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command
        .args(["mcp", "--data-dir"])
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "WEFTON_AGENT",
        "WEFTON_AGENT_ID",
        "WEFTON_PRINCIPAL",
        "META_API_KEY",
    ] {
        command.env_remove(name);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let _ = send.send(serde_json::from_str::<serde_json::Value>(&line).unwrap());
        }
    });
    for frame in frames {
        writeln!(input, "{frame}").unwrap();
    }
    let mut got = Vec::new();
    while got.len() < frames.len() {
        match receive.recv_timeout(Duration::from_secs(60)) {
            Ok(reply) => got.push(reply),
            Err(_) => break,
        }
    }
    drop(input);
    assert!(child.id() > 1);
    let _ = child.kill();
    let _ = child.wait();
    got
}

fn call(id: u32, name: &str, args: &[&str]) -> serde_json::Value {
    serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":name,"arguments":{"args":args}}})
}

#[test]
fn a_command_that_takes_a_payload_on_stdin_does_not_stop_the_server() {
    for (tool, args) in [
        ("batch", &["-"][..]),
        ("browser", &["batch", "-"][..]),
        (
            "task",
            &["precheck", "--json", "--project", "p", "--actor", "agent:a"][..],
        ),
        (
            "review",
            &[
                "integrate",
                "--json",
                "--project",
                "p",
                "--actor",
                "human:a",
            ][..],
        ),
    ] {
        let got = replies(&[
            call(1, tool, args),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
        ]);
        assert_eq!(got.len(), 2, "{tool} {args:?}: {got:?}");
        assert_eq!(got[1]["id"], 2);
        assert!(
            !got[0].to_string().contains("integrate_input_timeout"),
            "{tool}: waited for input that cannot come: {}",
            got[0]
        );
    }
}
