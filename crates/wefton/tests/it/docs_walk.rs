//! Rehearse the published setup commands against the installed entry point.

use std::io::{Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::docs_common as docs;

struct Walk {
    _scratch: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    bin: PathBuf,
    repo: PathBuf,
}

/// The program in a network of its own. A system that lets no unprivileged
/// user namespace be made (Ubuntu 24.04) runs it as it is: the walk needs no
/// network, and its environment lets it reach no download address.
fn without_network(program: &str) -> Command {
    static OWN_NETWORK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let unshare = ["--user", "--map-current-user", "--net", "--"];
    let own = *OWN_NETWORK.get_or_init(|| {
        Command::new("/usr/bin/unshare")
            .args(unshare)
            .arg("/bin/true")
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    if own {
        let mut command = Command::new("/usr/bin/unshare");
        command.args(unshare).arg(program);
        return command;
    }
    wefton_testkit::wefton_command_from(program)
}

impl Walk {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let data = home.join(".local/share/wefton");
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let codex = bin.join("codex");
        std::fs::write(&codex, "#!/bin/sh\nprintf '%s\\n' 0.171.0\n").unwrap();
        std::fs::set_permissions(codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = scratch.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let walk = Self {
            _scratch: scratch,
            home,
            data,
            bin,
            repo,
        };
        for args in [
            &["init", "--quiet", "--template=", "-b", "main"][..],
            &["commit", "--quiet", "--allow-empty", "-m", "Fixture"][..],
        ] {
            let (code, text) = walk.run("/usr/bin/git", args);
            assert_eq!(code, 0, "git {args:?}: {text}");
        }
        walk
    }

    fn run(&self, program: &str, args: &[&str]) -> (i32, String) {
        // Use the same open file for capture and reading. A pipe to a
        // descendant must not extend this command's deadline.
        let mut output = tempfile::tempfile().unwrap();
        let mut command = without_network(program);
        command
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("HOME", &self.home)
            .env("WEFTON_DATA_DIR", &self.data)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Docs fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Docs fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output.try_clone().unwrap());
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(75);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                assert!(child.id() > 1);
                let _ = child.kill();
                let _ = child.wait();
                panic!("{program} {args:?} exceeded its deadline");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        output.rewind().unwrap();
        let mut bytes = Vec::new();
        output.take(256 * 1024).read_to_end(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let code = status.code().expect("wefton exited normally");
        println!("WALK {program} {} | exit={code}", args.join(" "));
        (code, text)
    }

    fn command(&self, args: &[&str]) -> (i32, String) {
        self.run(env!("CARGO_BIN_EXE_wefton"), args)
    }
}

fn published_setup(file: &str) -> Vec<String> {
    let list: Vec<_> = docs::runnable_commands()
        .into_iter()
        .filter(|command| command.file == file && command.fenced)
        .filter(|command| command.raw.starts_with("wefton setup"))
        .collect();
    assert_eq!(list.len(), 1, "{file} must have one setup command block");
    docs::tokenize(&list[0].raw)
}

#[test]
fn real_iso_readme_setup_walk_with_stubs() {
    for page in ["README.md", "README.zh-TW.md"] {
        let command = published_setup(page);
        assert_eq!(command, ["wefton", "setup"], "{page}");
        let args: Vec<_> = command[1..].iter().map(String::as_str).collect();
        let walk = Walk::new();
        let (_, text) = walk.command(&args);
        assert!(text.contains("setup") || text.contains("設定"), "{text}");
        assert!(!text.contains("Usage: wefton"), "{text}");
    }
}

#[test]
fn real_iso_install_setup_prefix_walk_with_stubs() {
    let command = published_setup("INSTALL_FOR_AGENTS.md");
    assert_eq!(command, ["wefton", "setup", "--json"]);
    let args: Vec<_> = command[1..].iter().map(String::as_str).collect();
    let walk = Walk::new();
    let (_, text) = walk.command(&args);
    let report = text
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .unwrap_or_else(|| panic!("setup did not emit a JSON result: {text}"));
    assert!(report.get("steps").is_some(), "{report}");
    assert!(report.get("platform_faults").is_some(), "{report}");
    assert_eq!(
        report.get("ok").and_then(serde_json::Value::as_bool),
        Some(false),
        "{report}"
    );
    let (_, text) = walk.command(&["status", "--json"]);
    assert!(text.contains("ready"), "{text}");
}
