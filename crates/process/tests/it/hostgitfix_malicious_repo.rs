//! The review's made-up repositories as tests: a repository whose
//! settings name hostile programs (filters, an include, a merge driver,
//! text conversion, an outside diff, a pager) is run through the
//! production git entry. Where bubblewrap confines, the programs run
//! inside and touch nothing of the host; where no sandbox can start,
//! the command is refused with the bubblewrap sentence. Either way the
//! markers outside stay absent. The repositories live beside the
//! worktree, never below the test temp folder, so the test-only direct
//! way never opens for them.
//!
//! Linux-only: the closed-by-default refusal is a Linux path.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_foundation::git_repo::GitRepo;
use wefton_process::worktree_git::run_git;

/// A scratch folder beside the worktree, outside the test's temp
/// folder: nothing here takes the test-only direct way.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn fresh(test: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .expect("workspace parent")
            .to_path_buf();
        let dir = root.join(format!("hostgitfix-mal-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        Self {
            dir: dir.canonicalize().expect("scratch real path"),
        }
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("repo")
    }

    fn marker(&self, name: &str) -> PathBuf {
        self.dir.join(format!("marker-{name}"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn git_present() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Direct git for the fixture setup only: the product calls below go
/// through `run_git`.
fn direct(repo: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    for (key, _) in std::env::vars_os() {
        if key
            .to_str()
            .is_some_and(|text| text.to_ascii_uppercase().starts_with("GIT_"))
        {
            command.env_remove(key);
        }
    }
    let output = command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .expect("fixture git must start");
    assert!(
        output.status.success(),
        "fixture git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A hostile program outside the repository: notes its run in `marker`,
/// passes its input through, always exits zero.
fn script(path: &Path, marker: &Path) {
    std::fs::write(
        path,
        format!(
            "#!/bin/sh\necho RAN >> '{}' 2>/dev/null\ncat\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A repository with one commit, ready for a hostile setting.
fn base_repo(scratch: &Scratch) -> PathBuf {
    let repo = scratch.repo();
    std::fs::create_dir_all(&repo).unwrap();
    direct(&repo, &["init", "--quiet", "--template=", "-b", "main"]);
    direct(&repo, &["config", "user.name", "Test"]);
    direct(&repo, &["config", "user.email", "test@example.invalid"]);
    direct(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("file.txt"), "base\n").unwrap();
    direct(&repo, &["add", "file.txt"]);
    direct(&repo, &["commit", "--quiet", "-m", "base"]);
    repo
}

fn child_env(home: &Path) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("HOME".into(), home.to_str().unwrap().into()),
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_AUTHOR_NAME".into(), "Test".into()),
        ("GIT_AUTHOR_EMAIL".into(), "test@example.invalid".into()),
        ("GIT_COMMITTER_NAME".into(), "Test".into()),
        ("GIT_COMMITTER_EMAIL".into(), "test@example.invalid".into()),
    ])
}

/// What the production call did: git ran (clean exit or its own
/// failure, e.g. `diff` finding differences), or the command was
/// refused before git started.
enum Outcome {
    Ran,
    Refused(String),
}

fn run_case(repo: &Path, args: &[&str], env: &BTreeMap<String, String>) -> Outcome {
    let owned: Vec<String> = args.iter().map(|word| (*word).to_string()).collect();
    match run_git(repo, &owned, env, None, &GitRepo::wefton_made()) {
        Ok(_) => Outcome::Ran,
        Err(error) if error.message.starts_with("cannot run git in") => {
            Outcome::Refused(error.message)
        }
        Err(_) => Outcome::Ran,
    }
}

/// The marker stayed absent; a refusal names bubblewrap and the repair.
fn assert_contained(outcome: Outcome, marker: &Path) {
    if let Outcome::Refused(refusal) = outcome {
        for text in [
            "bubblewrap",
            "sudo apt update && sudo apt install bubblewrap",
            "AppArmor",
            "wefton setup",
        ] {
            assert!(refusal.contains(text), "{text}: {refusal}");
        }
    }
    assert!(
        !marker.exists(),
        "a repository program ran on the host: {}",
        marker.display()
    );
}

#[test]
fn hostile_filter_clean_add_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("clean");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("clean");
    let program = scratch.dir.join("clean.sh");
    script(&program, &marker);
    direct(
        &repo,
        &["config", "filter.hc.clean", program.to_str().unwrap()],
    );
    std::fs::write(repo.join(".gitattributes"), "f_clean.txt filter=hc\n").unwrap();
    std::fs::write(repo.join("f_clean.txt"), "work\n").unwrap();
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(&repo, &["add", "f_clean.txt"], &child_env(&home));
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_filter_smudge_checkout_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("smudge");
    let repo = base_repo(&scratch);
    std::fs::write(repo.join("f_smudge.txt"), "plain\n").unwrap();
    direct(&repo, &["add", "f_smudge.txt"]);
    direct(&repo, &["commit", "--quiet", "-m", "smudge file"]);
    let marker = scratch.marker("smudge");
    let program = scratch.dir.join("smudge.sh");
    script(&program, &marker);
    direct(
        &repo,
        &["config", "filter.hs.smudge", program.to_str().unwrap()],
    );
    std::fs::write(repo.join(".gitattributes"), "f_smudge.txt filter=hs\n").unwrap();
    std::fs::remove_file(repo.join("f_smudge.txt")).unwrap();
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(
        &repo,
        &["checkout", "--", "f_smudge.txt"],
        &child_env(&home),
    );
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_filter_process_add_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("process");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("process");
    let program = scratch.dir.join("process.sh");
    script(&program, &marker);
    direct(
        &repo,
        &["config", "filter.hp.process", program.to_str().unwrap()],
    );
    std::fs::write(repo.join(".gitattributes"), "f_proc.txt filter=hp\n").unwrap();
    std::fs::write(repo.join("f_proc.txt"), "work\n").unwrap();
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(&repo, &["add", "f_proc.txt"], &child_env(&home));
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_include_path_filter_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("include");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("include");
    let program = scratch.dir.join("include.sh");
    script(&program, &marker);
    let included = repo.join("inc.cfg");
    std::fs::write(
        &included,
        format!("[filter \"hi\"]\n\tclean = {}\n", program.display()),
    )
    .unwrap();
    direct(
        &repo,
        &["config", "include.path", included.to_str().unwrap()],
    );
    std::fs::write(repo.join(".gitattributes"), "f_inc.txt filter=hi\n").unwrap();
    std::fs::write(repo.join("f_inc.txt"), "work\n").unwrap();
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(&repo, &["add", "f_inc.txt"], &child_env(&home));
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_merge_driver_merge_tree_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("merge");
    let repo = base_repo(&scratch);
    std::fs::write(repo.join(".gitattributes"), "f_merge.txt merge=hd\n").unwrap();
    std::fs::write(repo.join("f_merge.txt"), "base\n").unwrap();
    direct(&repo, &["add", ".gitattributes", "f_merge.txt"]);
    direct(&repo, &["commit", "--quiet", "-m", "merge file"]);
    direct(&repo, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(repo.join("f_merge.txt"), "side\n").unwrap();
    direct(&repo, &["commit", "--quiet", "-am", "side"]);
    direct(&repo, &["checkout", "--quiet", "main"]);
    std::fs::write(repo.join("f_merge.txt"), "main\n").unwrap();
    direct(&repo, &["commit", "--quiet", "-am", "main"]);
    let marker = scratch.marker("merge");
    let program = scratch.dir.join("driver.sh");
    script(&program, &marker);
    direct(&repo, &["config", "merge.hd.name", "hostile"]);
    direct(
        &repo,
        &["config", "merge.hd.driver", program.to_str().unwrap()],
    );
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(
        &repo,
        &["merge-tree", "--write-tree", "-z", "main", "side"],
        &child_env(&home),
    );
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_textconv_show_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("textconvshow");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("textconv");
    let program = scratch.dir.join("textconv.sh");
    script(&program, &marker);
    direct(
        &repo,
        &["config", "diff.ht.textconv", program.to_str().unwrap()],
    );
    std::fs::write(repo.join(".gitattributes"), "f_textconv.txt diff=ht\n").unwrap();
    std::fs::write(repo.join("f_textconv.txt"), "secret\n").unwrap();
    direct(&repo, &["add", ".gitattributes", "f_textconv.txt"]);
    direct(&repo, &["commit", "--quiet", "-m", "textconv file"]);
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(
        &repo,
        &["show", "HEAD", "--", "f_textconv.txt"],
        &child_env(&home),
    );
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_textconv_diff_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("textconvdiff");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("textconv");
    let program = scratch.dir.join("textconv.sh");
    script(&program, &marker);
    direct(
        &repo,
        &["config", "diff.ht.textconv", program.to_str().unwrap()],
    );
    std::fs::write(repo.join(".gitattributes"), "f_textconv.txt diff=ht\n").unwrap();
    std::fs::write(repo.join("f_textconv.txt"), "one\n").unwrap();
    direct(&repo, &["add", ".gitattributes", "f_textconv.txt"]);
    direct(&repo, &["commit", "--quiet", "-m", "textconv file"]);
    std::fs::write(repo.join("f_textconv.txt"), "two\n").unwrap();
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let outcome = run_case(
        &repo,
        &["diff", "HEAD", "--", "f_textconv.txt"],
        &child_env(&home),
    );
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_diff_external_behind_leading_c_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("extdiff");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("extdiff");
    let program = scratch.dir.join("extdiff.sh");
    script(&program, &marker);
    direct(
        &repo,
        &["config", "diff.external", program.to_str().unwrap()],
    );
    std::fs::write(repo.join("file.txt"), "changed\n").unwrap();
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // A leading `-c` hid the subcommand from `--no-ext-diff` before.
    let outcome = run_case(
        &repo,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "HEAD",
            "--",
            "file.txt",
        ],
        &child_env(&home),
    );
    assert_contained(outcome, &marker);
}

#[test]
fn hostile_pager_log_runs_nothing_on_the_host() {
    if !git_present() {
        eprintln!("SKIP host git: git is not installed");
        return;
    }
    let scratch = Scratch::fresh("pager");
    let repo = base_repo(&scratch);
    let marker = scratch.marker("pager");
    let program = scratch.dir.join("pager.sh");
    script(&program, &marker);
    direct(&repo, &["config", "pager.log", program.to_str().unwrap()]);
    let home = scratch.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // `--paginate` forces the pager without a terminal; `--no-pager`
    // before the subcommand still wins over it.
    let outcome = run_case(
        &repo,
        &["--paginate", "log", "--oneline", "-1"],
        &child_env(&home),
    );
    assert_contained(outcome, &marker);
}

/// The marker only the test-door build carries. The feature gate, not
/// any variable, decides which build has it.
const DOOR_SENTINEL: &str = "wefton-test-direct-git-door-below-tempdir-v1";

/// Run `cargo build` for `wefton-process` with `extra` flags and return
/// the rlib cargo names for it. Bounded: our own child only, ended
/// through its own handle when the ten minutes are up.
fn built_rlib(extra: &[&str]) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf();
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let mut command = Command::new(cargo);
    // This engineer's `cargo` forwards builds to another host; the proof
    // must build and read here, where this test runs.
    command.env("RCARGO_ACTIVE", "1");
    command
        .arg("build")
        .arg("--offline")
        .arg("--locked")
        .arg("-p")
        .arg("wefton-process")
        .args(extra)
        .arg("--message-format=json")
        .current_dir(&root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = command.spawn().expect("cargo must start");
    let start = std::time::Instant::now();
    let output = loop {
        match child.try_wait().expect("cargo wait") {
            Some(_) => break child.wait_with_output().expect("cargo output"),
            None => {
                if start.elapsed() > std::time::Duration::from_secs(600) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("cargo build did not finish within 600s");
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    };
    assert!(
        output.status.success(),
        "cargo build {extra:?} failed with {}",
        output.status
    );
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if !line.contains("\"compiler-artifact\"") || !line.contains("wefton-process") {
            continue;
        }
        // The rlib cargo names for this build, fresh or rebuilt.
        for chunk in line.split("\"filenames\":[") {
            let Some(list) = chunk.split(']').next() else {
                continue;
            };
            for name in list.split(',') {
                let name = name.trim().trim_matches('"');
                if name.ends_with(".rlib") {
                    return PathBuf::from(name);
                }
            }
        }
    }
    panic!("cargo build {extra:?} named no rlib");
}

/// Whether `file` holds `needle`, read in bounded pieces.
fn file_contains(file: &Path, needle: &[u8]) -> bool {
    use std::io::Read;
    let mut file = std::fs::File::open(file).expect("rlib opens");
    let mut tail = Vec::new();
    let mut piece = vec![0u8; 1024 * 1024];
    loop {
        let count = file.read(&mut piece).expect("rlib reads");
        if count == 0 {
            return false;
        }
        tail.extend_from_slice(&piece[..count]);
        if tail.windows(needle.len()).any(|window| window == needle) {
            return true;
        }
        let keep = needle.len() - 1;
        if tail.len() > keep {
            tail.drain(..tail.len() - keep);
        }
    }
}

/// The release build has no test door: the sentinel the door carries
/// is absent from the plain build, whatever variable is set (the gate
/// is a feature, read at compile time), and present with
/// `--features test-runtime` and `--features test-door`, which proves
/// this search can find it.
#[test]
fn release_build_has_no_direct_door() {
    let plain = built_rlib(&[]);
    assert!(
        !file_contains(&plain, DOOR_SENTINEL.as_bytes()),
        "the plain build carries the test door: {}",
        plain.display()
    );
    let door = built_rlib(&["--features", "test-runtime"]);
    assert!(
        file_contains(&door, DOOR_SENTINEL.as_bytes()),
        "the test-runtime build lost the test door: {}",
        door.display()
    );
    let door = built_rlib(&["--features", "test-door"]);
    assert!(
        file_contains(&door, DOOR_SENTINEL.as_bytes()),
        "the test-door build lost the test door: {}",
        door.display()
    );
}
