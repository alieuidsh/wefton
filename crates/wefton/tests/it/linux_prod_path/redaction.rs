//! A whole job with made-up secrets put in by every way in; afterwards no file
//! of the data folder, the project or a backup, and nothing printed, holds one
//! of them in any usual form.

use super::{AGENT, PROJECT, run, seed};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// One made-up secret per way in. `+`, `/` and `=` make the encoded forms differ.
fn secret(way: &str) -> String {
    // A body of its own per way, so that no two secrets share a half.
    let body = super::digest_bytes(way.as_bytes());
    ["sk-", "ant-api03-", &body[..40]].concat()
}

const ENV_VALUE: &str = "envheld+Qm9x/7Lr2Vt8Kd4=madeup";

fn base64(bytes: &[u8]) -> String {
    const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| {
            (n << 8) | u32::from(*chunk.get(i).unwrap_or(&0))
        });
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(SET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
    }
    out
}

/// The forms a secret usually takes: itself, base64 at the three offsets,
/// URL-encoded, JSON-escaped, and each half (a split stream).
fn forms(secret: &str) -> Vec<String> {
    let mut forms = vec![secret.to_owned()];
    for skip in 0..3 {
        let encoded = base64(&secret.as_bytes()[skip..]);
        let whole = (secret.len() - skip) / 3 * 4;
        forms.push(encoded[..whole].to_owned());
    }
    let percent: String = secret
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    forms.push(percent);
    forms.push(secret.replace('/', "\\/").replace('+', "\\u002b"));
    let half = secret.len() / 2;
    forms.push(secret[secret.len() - half..].to_owned());
    forms
}

fn files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files(&path, out),
            Ok(kind) if kind.is_file() => out.push(path),
            _ => {}
        }
    }
}

use crate::harness::keyring_guard::TestKeys;

struct Job {
    root: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    printed: String,
}

impl Job {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = crate::harness::ext::wefton_command();
        command
            .current_dir(&self.workspace)
            .env("HOME", &self.home)
            .env("EXAMPLE_API_KEY", ENV_VALUE)
            .env("WEFTON_ACTOR", "human:test")
            .env("WEFTON_DATA_DIR", &self.root)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env_remove("WEFTON_AGENT_ID")
            .args(args);
        command
    }

    fn keep(&mut self, args: &[&str], output: &Output) {
        // Only the command word: the arguments may hold a secret.
        self.printed.push_str(&format!(
            "## {} {:?}\n{}{}\n",
            if args[0].starts_with("sk-") {
                "word"
            } else {
                args[0]
            },
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    fn step(&mut self, args: &[&str]) {
        let output = self.command(args).stdin(Stdio::null()).output().unwrap();
        self.keep(args, &output);
    }

    fn feed(&mut self, args: &[&str], input: &str) {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).ok();
        let output = child.wait_with_output().unwrap();
        self.keep(args, &output);
    }
}

#[test]
fn real_iso_a_whole_job_leaves_no_secret_in_any_file_or_output() {
    let bwrap =
        fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    let _keys = TestKeys::of(&root);
    let workspace = root.join("repo");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("init.txt"), "init\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "fixture"],
        &["config", "user.email", "fixture@example.invalid"],
        &["add", "init.txt"],
        &["commit", "-qm", "init"],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&workspace)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    seed(&root, &workspace, &bwrap, true);
    let home = outside.path().join("home");
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::write(
        home.join(".codex/auth.json"),
        format!("{{\"token\":\"{}\"}}", secret("signin")),
    )
    .unwrap();
    // What the scripted tool answers and writes to its error output.
    fs::write(
        workspace.join("extra-reply"),
        format!("answer {} done", secret("answer")),
    )
    .unwrap();
    let mut job = Job {
        root: root.clone(),
        home,
        workspace: workspace.clone(),
        printed: String::new(),
    };
    let p = PROJECT;
    let brief = outside.path().join("brief.md");
    fs::write(
        &brief,
        format!(
            "goal: use {} and {ENV_VALUE}\nacceptance: test\nconstraints: local\n",
            secret("brief")
        ),
    )
    .unwrap();
    job.step(&[
        "task",
        "create",
        "--project",
        p,
        "--brief-file",
        brief.to_str().unwrap(),
    ]);
    job.step(&[
        "task",
        "create",
        "--project",
        p,
        "--brief-file",
        &secret("path"),
    ]);
    let created = job
        .printed
        .split_whitespace()
        .find(|word| word.starts_with("task_"))
        .expect("the brief created a task")
        .to_owned();
    job.step(&[
        "task",
        "close",
        &created,
        "--summary",
        &secret("closing"),
        "--reason",
        &secret("reason"),
        "--force",
    ]);
    job.step(&[
        "project",
        "memory",
        "add",
        &secret("memory"),
        "--project",
        p,
    ]);
    job.step(&[
        "agent",
        "ask",
        "--project",
        p,
        "--agent",
        AGENT,
        "--task",
        &secret("askid"),
        "--task-text",
        &format!("use {} now", secret("ask")),
    ]);
    job.step(&[
        "task",
        "report",
        &secret("report"),
        "--summary",
        &secret("summary"),
    ]);
    job.step(&[&secret("word")]);
    job.step(&[
        "project",
        "limits",
        "set",
        &format!("checks_run={}", secret("value")),
        "--project",
        p,
    ]);
    job.step(&[
        "project",
        "limits",
        "set",
        &format!("tokensave.pruning={}", secret("value2")),
        "--project",
        p,
    ]);
    job.step(&["task", "show", &secret("shown"), "--project", p]);
    job.feed(
        &["mcp"],
        &format!(
            "{}\n{}\n",
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project","arguments":{"args":["memory","add",secret("mcp"),"--project",p]}}}),
        ),
    );
    job.feed(
        &["setup", "--operation", "api-paste", "--runtime", "pi.pi"],
        &secret("route"),
    );
    TestKeys::all_end(&root);
    let session = run(&root, Some(&job.home));
    job.keep(&["session"], &session);
    for args in [
        &["status"][..],
        &["status", "--human"],
        &["doctor", "--no-canary"],
        &["project", "memory", "list", "--project", p],
        &["project", "limits", "show", "--project", p],
        &["session", "holds", "--project", p, "--json"],
    ] {
        job.step(args);
    }
    let backup = outside.path().join("backup");
    let key_file = outside.path().join("backup.key");
    fs::write(&key_file, [7u8; 32]).unwrap();
    job.step(&[
        "backup",
        "create",
        "--output",
        backup.to_str().unwrap(),
        "--key-file",
        key_file.to_str().unwrap(),
    ]);

    let secrets: Vec<(String, String)> = [
        "signin", "answer", "brief", "path", "memory", "askid", "ask", "report", "summary", "word",
        "value", "value2", "shown", "mcp", "route", "closing", "reason",
    ]
    .iter()
    .map(|way| ((*way).to_owned(), secret(way)))
    .chain([("environment".to_owned(), ENV_VALUE.to_owned())])
    .collect();
    let mut paths = Vec::new();
    files(&root, &mut paths);
    files(&backup, &mut paths);
    let mut found = Vec::new();
    let mut search = |place: &str, bytes: &[u8]| {
        for (way, secret) in &secrets {
            if forms(secret)
                .iter()
                .any(|form| bytes.windows(form.len()).any(|w| w == form.as_bytes()))
            {
                found.push(format!("{way}: {place}"));
            }
        }
    };
    search("printed", job.printed.as_bytes());
    for path in &paths {
        // The tool's own script and notes, and the store kept for saved keys.
        if *path == workspace.join("extra-reply")
            || *path == workspace.join(super::TRACE)
            || path.ends_with("credentials.json")
            || path.ends_with("runtimes/codex/bin/codex")
        {
            continue;
        }
        search(
            &path.display().to_string(),
            &fs::read(path).unwrap_or_default(),
        );
    }
    println!("{}", job.printed);
    for path in &paths {
        println!("FILE {}", path.display());
    }
    assert!(found.is_empty(), "secrets found:\n{}", found.join("\n"));
}
