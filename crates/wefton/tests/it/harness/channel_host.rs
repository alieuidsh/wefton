//! One worker-channel request hosted by a child of this test program, so a
//! test can bind the hosting process to another agent. No build of the
//! product has such an entry.

use std::path::Path;
use std::process::Output;
use wefton::worker_serve::{WorkerScope, serve_admitted_request_with_stdin};

const REQUEST: &str = "WEFTON_TESTING_CHANNEL_HOST";

/// Serves `args` for `scope` in a child bound as `binding` says. The child's
/// status says whether the request ran; `stdout` holds the answer.
pub fn serve(
    scope: &WorkerScope,
    binding: &[(&str, &str)],
    args: &[&str],
    stdin: Option<&str>,
) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("request.json");
    let request = serde_json::json!({"scope": scope, "args": args, "stdin": stdin});
    std::fs::write(&file, request.to_string()).unwrap();
    let mut cmd = wefton_testkit::command_from(std::env::current_exe().unwrap());
    cmd.args(["--exact", "harness::channel_host::child", "--nocapture"]);
    for key in ["WEFTON_AGENT_ID", "WEFTON_AGENT", "WEFTON_PRINCIPAL"] {
        cmd.env_remove(key);
    }
    cmd.envs(binding.iter().copied()).env(REQUEST, &file);
    let mut out = cmd.output().unwrap();
    out.stdout = std::fs::read(file.with_extension("answer"))
        .unwrap_or_else(|_| panic!("no answer: {}", String::from_utf8_lossy(&out.stdout)));
    out
}

/// The hosting child; does nothing in an ordinary run.
#[test]
fn child() {
    let Some(file) = std::env::var_os(REQUEST) else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let file = Path::new(&file);
    let request: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let scope: WorkerScope = serde_json::from_value(request["scope"].clone()).unwrap();
    let args: Vec<String> = serde_json::from_value(request["args"].clone()).unwrap();
    let stdin = request["stdin"].as_str().map(str::as_bytes);
    let (ran, bytes) = serve_admitted_request_with_stdin(&scope, &args, stdin);
    std::fs::write(file.with_extension("answer"), bytes).unwrap();
    assert!(ran, "the request did not run");
}
