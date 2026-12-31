use std::io::BufRead;
use std::process::Command;

pub fn installed_stdout(argv: &[&str], root: &std::path::Path, data: &std::path::Path) -> String {
    let output = isolated_command(root, data)
        .args(argv)
        .output()
        .expect("run installed wefton");
    assert!(
        output.status.success(),
        "wefton {argv:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("installed CLI output is UTF-8")
}
pub fn isolated_command(root: &std::path::Path, data: &std::path::Path) -> Command {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("WEFTON_DATA_DIR", data)
        .env("TZ", "UTC")
        .env("LANG", "C")
        .current_dir(root);
    command
}
pub fn reply_lines(child_stdout: &mut impl BufRead, count: usize) -> Vec<serde_json::Value> {
    let mut frames = Vec::new();
    for _ in 0..count {
        let mut line = String::new();
        let read = child_stdout.read_line(&mut line).expect("read mcp reply");
        assert!(read > 0, "mcp server closed stdout early");
        frames.push(serde_json::from_str(line.trim_end()).expect("reply is one JSON frame"));
    }
    frames
}
