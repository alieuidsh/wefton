//! What `setup` and the commands after it do on a disk that is full or read-only, after an
//! interrupted run, and when two setups start at once; all through the installed program.
#![cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Fresh {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    data: PathBuf,
}

const SETUP: [&str; 6] = [
    "setup",
    "--defaults",
    "--no-project",
    "--machine",
    "--confirm",
    "--json",
];

impl Fresh {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        let data = home.join(".local/share/wefton");
        std::fs::create_dir_all(data.parent().unwrap()).unwrap();
        Self {
            _temp: temp,
            root,
            home,
            data,
        }
    }

    fn prepare(&self, mut command: Command) -> Command {
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .current_dir(&self.root)
            .stdin(Stdio::null());
        command
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.prepare(wefton_testkit::wefton_command_from(env!(
            "CARGO_BIN_EXE_wefton"
        )));
        command.args(args);
        command
    }

    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs `script` where the data folder is what `mount` makes of it (no root needed).
    fn mounted(&self, mount: &[&str], script: &str) -> String {
        std::fs::create_dir_all(&self.data).unwrap();
        let mut command = self.prepare(Command::new("/usr/bin/bwrap"));
        command
            .args(["--dev-bind", "/", "/"])
            .args(mount)
            .arg(&self.data)
            .args(["--", "sh", "-c", script, "sh"])
            .arg(env!("CARGO_BIN_EXE_wefton"));
        let out = command.output().unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn sandbox_done(out: &str) -> bool {
    out.contains("[setup] sandbox: done") || out.contains("[setup] sandbox: already done")
}

#[test]
fn real_iso_setup_after_a_full_disk_works_once_there_is_room() {
    let fresh = Fresh::new();
    let data = fresh.data.display();
    let left = fresh.root.join("left");
    let setup = SETUP.join(" ");
    // A file system of 4 MiB, filled; what the failed setup leaves on it is copied out,
    // and the second setup runs on that outside, where the system's owners are the real ones.
    let said = fresh.mounted(
        &["--size", "4194304", "--tmpfs"],
        &format!(
            "chmod 700 '{data}'
             dd if=/dev/zero of='{data}/filler' bs=4096 2>/dev/null
             \"$1\" {setup}
             echo \"empty=$(find '{data}' -name '*.json' -empty | wc -l)\"
             rm '{data}/filler'
             cp -a '{data}' '{left}'",
            left = left.display()
        ),
    );
    assert!(said.contains("empty=0"), "{said}");
    assert!(said.contains("is full") && said.contains("已滿"), "{said}");
    std::fs::remove_dir(&fresh.data).unwrap();
    std::fs::rename(&left, &fresh.data).unwrap();
    let after = text(&fresh.output(&SETUP));
    assert!(sandbox_done(&after), "{said}\n---\n{after}");
}

#[test]
fn real_iso_setup_writes_an_empty_or_cut_file_again_and_refuses_a_broken_one() {
    let fresh = Fresh::new();
    assert!(sandbox_done(&text(&fresh.output(&SETUP))));
    let config = fresh.data.join("sandbox.json");
    for (index, left) in [&b""[..], b"{\"kind\": \"contai"].into_iter().enumerate() {
        std::fs::write(&config, left).unwrap();
        let said = text(&fresh.output(&SETUP));
        assert!(
            said.contains("kept as") && said.contains("sandbox.json.cut") && sandbox_done(&said),
            "{said}"
        );
        assert!(std::fs::read_to_string(&config).unwrap().ends_with('}'));
        let saved = if index == 0 {
            "sandbox.json.cut"
        } else {
            "sandbox.json.cut.1"
        };
        assert_eq!(std::fs::read(fresh.data.join(saved)).unwrap(), left);
        assert_eq!(
            std::fs::read(fresh.data.join("sandbox.json.cut")).unwrap(),
            b""
        );
    }
    let changed = "{\n  \"kind\": container\n}\n";
    std::fs::write(&config, changed).unwrap();
    let said = text(&fresh.output(&SETUP));
    assert!(
        said.contains("sandbox.json line 2") && said.contains("第 2 行"),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(&config).unwrap(), changed);
}

#[test]
fn real_iso_two_first_setups_at_once_both_end_the_same() {
    for round in 0..4 {
        let fresh = Fresh::new();
        let start = || {
            fresh
                .command(&SETUP)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let (first, second) = (start(), start());
        let first = first.wait_with_output().unwrap();
        let second = second.wait_with_output().unwrap();
        let said = format!("{}\n---\n{}", text(&first), text(&second));
        assert_eq!(first.status.code(), second.status.code(), "{round}: {said}");
        assert!(!said.contains("os error"), "{round}: {said}");
        assert!(
            sandbox_done(&text(&first)) && sandbox_done(&text(&second)),
            "{said}"
        );
    }
}

#[test]
fn real_iso_a_setup_that_cannot_wait_longer_changes_nothing() {
    let fresh = Fresh::new();
    std::fs::create_dir_all(&fresh.data).unwrap();
    let held = std::fs::File::open(&fresh.data).unwrap();
    held.lock().unwrap();
    let mut command = fresh.command(&SETUP);
    // Jump only after this exact directory lock blocks. Leave the last
    // second of setup's 20 s deadline for real retries under contention.
    #[cfg(target_env = "gnu")]
    let clock = {
        let clock = crate::lock_clock::inject(&mut command, &fresh.data);
        command.env("WEFTON_TEST_CLOCK_JUMP", "19");
        clock
    };
    let out = crate::harness::ext::run_command_timeout_without_pins(
        &mut command,
        std::time::Duration::from_secs(35),
    )
    .unwrap();
    #[cfg(target_env = "gnu")]
    clock.assert_triggered();
    let said = text(&out);
    assert!(
        !out.status.success()
            && said.contains("another setup is running")
            && said.contains("nothing was changed")
            && said.contains("另一個 setup"),
        "{said}"
    );
    assert_eq!(std::fs::read_dir(&fresh.data).unwrap().count(), 0, "{said}");
    drop(held);
}

#[test]
fn real_iso_a_read_only_data_folder_is_said_in_plain_words() {
    let fresh = Fresh::new();
    assert!(sandbox_done(&text(&fresh.output(&SETUP))));
    let repo: &Path = &fresh.root;
    let said = fresh.mounted(
        &["--ro-bind", fresh.data.to_str().unwrap()],
        &format!(
            "\"$1\" project open --name p --repo '{}' --actor human:tester",
            repo.display()
        ),
    );
    assert!(
        said.contains("read-only file system") && said.contains("唯讀"),
        "{said}"
    );
}
