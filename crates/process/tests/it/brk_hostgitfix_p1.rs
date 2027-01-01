//! Repository isolation: each test asserts the CORRECT behavior.
//!
//! Classes 1-5 name real faults and FAIL on the tip. Classes 6-13 pin
//! behavior the suite otherwise leaves uncovered: green on the tip, red
//! under the TESTS-LIE mutation named in the finding. Every test is
//! hermetic: unique temp dirs, bounded waits, only own children ended,
//! no network past the machine, no sign-in.
//!
//! Linux-only: the closed-by-default refusal and the filling path are
//! Linux paths.
#![cfg(target_os = "linux")]
#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_execution_ports::process::{
    DIRECT_GIT_NEUTER_SETTINGS, direct_git_diff_family, git_subcommand_at, review_git_argv,
};
use wefton_foundation::git_repo::GitRepo;
use wefton_process::host_git::{DATA_STORE_FILE, bubblewrap_usable, filling, host_git};

/// A unique scratch folder under the system temp dir; removed on drop.
struct Temp {
    dir: PathBuf,
}

impl Temp {
    fn fresh(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("brk-p1-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp scratch");
        Self {
            dir: dir.canonicalize().expect("temp real path"),
        }
    }
}

impl Drop for Temp {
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

/// Direct git for fixture setup only: host `GIT_*` stripped, no repo
/// config of the product read.
fn direct(repo: &Path, args: &[&str]) {
    direct_out(repo, args);
}

fn direct_out(repo: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A hostile program: notes its run in `marker`, exits as told.
fn script(path: &Path, marker: &Path, exit: i32) {
    std::fs::write(
        path,
        format!(
            "#!/bin/sh\necho RAN >> '{}' 2>/dev/null\nexit {exit}\n",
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

/// A repository with one commit, ready for a hostile setting. The `tag`
/// keeps fixtures distinct: two repos committed in the same second with
/// the same content would share a SHA, and a fetch of a present SHA can
/// skip the connection entirely.
fn base_repo(dir: &Path, tag: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    direct(dir, &["init", "--quiet", "--template=", "-b", "main"]);
    direct(dir, &["config", "user.name", "Test"]);
    direct(dir, &["config", "user.email", "test@example.invalid"]);
    direct(dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("file.txt"), format!("base {tag}\n")).unwrap();
    direct(dir, &["add", "file.txt"]);
    direct(dir, &["commit", "--quiet", "-m", &format!("base {tag}")]);
    dir.to_path_buf()
}

/// Run `git` in `cwd` with a caller-built argv; bounded wait that ends
/// only this child on expiry. Returns (exit code, stderr).
fn run_bounded(cwd: &Path, argv: &[OsString], secs: u64) -> (Option<i32>, String) {
    let mut command = Command::new("git");
    command.current_dir(cwd);
    for (key, _) in std::env::vars_os() {
        if key
            .to_str()
            .is_some_and(|text| text.to_ascii_uppercase().starts_with("GIT_"))
        {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().expect("git must start");
    let start = std::time::Instant::now();
    loop {
        match child.try_wait().expect("git wait") {
            Some(status) => {
                let output = child.wait_with_output().expect("git output");
                return (
                    status.code(),
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                );
            }
            None => {
                if start.elapsed() > std::time::Duration::from_secs(secs) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("git did not finish within {secs}s");
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

/// The product's direct-path argv for a fetch, rebuilt from the one public
/// shared list exactly as `neuter_words` builds it for args without
/// leading options (`fetch` shows no diff): `-c` hooks, the shared `-c`
/// pins, `--no-pager`, then the fetch words. The product starts this with
/// the worktree as the start folder (no `-C` word), so callers pass `cwd`
/// to [`run_bounded`] the same way.
fn neutered_fetch_argv(source: &Path, sha: &str) -> Vec<OsString> {
    let mut argv: Vec<OsString> = vec!["-c".into(), "core.hooksPath=/dev/null".into()];
    for setting in DIRECT_GIT_NEUTER_SETTINGS {
        argv.extend(["-c".into(), OsString::from(setting)]);
    }
    argv.extend([
        "--no-pager".into(),
        "fetch".into(),
        "--quiet".into(),
        "--no-tags".into(),
        source.into(),
        sha.into(),
    ]);
    argv
}

/// Whether the prepared command took the `neutral()` filling way:
/// `GIT_TEMPLATE_DIR` is set only there (neither the sandbox nor the
/// test door sets it).
fn took_neutral(prepared: &wefton_process::host_git::HostGit) -> bool {
    prepared.env.contains_key("GIT_TEMPLATE_DIR")
}

/// the failure: a fill-fetch whose source path holds '=' must not take the
/// neutral filling way. `only_wefton_wrote` splits EVERY arg at '=' and
/// judges the tail, so an absolute in-data-folder source with '=' looks
/// relative and the fetch dodges the sandbox (neutral-direct with a
/// sandbox, the wrong direct arm without one).
#[test]
fn brk_p1_class_1_fill_fetch_equals_bypass() {
    let temp = Temp::fresh("equals");
    // The folder wefton fills: empty for the guard, a repository after.
    let fresh = temp.dir.join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    let _guard = filling(&fresh).expect("empty folder registers");
    std::fs::create_dir_all(fresh.join(".git")).unwrap();
    // A data folder: a path two levels below it with the store file counts.
    let data = temp.dir.join("data");
    std::fs::create_dir_all(data.join("seats").join("a")).unwrap();
    std::fs::write(data.join(DATA_STORE_FILE), "store\n").unwrap();
    let plain = data.join("seats").join("a");
    let tricky = data.join("we=ird").join("seat");
    std::fs::create_dir_all(&tricky).unwrap();
    let head = "0".repeat(40);
    let env = child_env(&temp.dir);
    let fetch = |source: &Path| {
        host_git(
            &fresh,
            [
                "fetch",
                "--quiet",
                "--no-tags",
                "--",
                source.to_str().unwrap(),
                head.as_str(),
            ],
            &env,
            &GitRepo::wefton_made(),
        )
    };
    // Control: the plain in-data-folder source never takes neutral: it is
    // refused without a sandbox (this it-build carries no test door), and
    // confined where a sandbox starts.
    match fetch(&plain) {
        Err(error) => assert!(
            error.to_string().starts_with("cannot run git in"),
            "control failed: unexpected error: {error}"
        ),
        Ok(prepared) => {
            assert!(
                !took_neutral(&prepared),
                "control failed: plain fill-fetch took neutral: {:?}",
                prepared.args
            );
            if bubblewrap_usable() {
                assert!(
                    prepared.confined,
                    "control failed: plain fill-fetch went direct: {:?}",
                    prepared.args
                );
            }
        }
    }
    // Fault: the '=' source must stay off neutral too.
    match fetch(&tricky) {
        Err(error) => assert!(
            error.to_string().starts_with("cannot run git in"),
            "unexpected error for '=' source: {error}"
        ),
        Ok(prepared) => {
            assert!(
                !took_neutral(&prepared),
                "P0: fill-fetch with '=' in the source path took the neutral filling way instead of the sandbox: {:?}",
                prepared.args
            );
            if bubblewrap_usable() {
                assert!(
                    prepared.confined,
                    "P0: fill-fetch with '=' in the source path went direct instead of confined: {:?}",
                    prepared.args
                );
            }
        }
    }
}

/// the failure: the shared neuter list must pin the fetch transport. A repo config
/// `url.*.insteadOf` rewrites a local-path remote to `git://`, and then
/// `core.gitProxy` runs — both survive the current list on every direct
/// path (Windows/macOS production; the Linux test door).
#[test]
fn brk_p1_class_2_direct_fetch_transport_pins() {
    assert!(
        DIRECT_GIT_NEUTER_SETTINGS.contains(&"protocol.git.allow=never"),
        "P0: shared neuter list has no protocol.git.allow=never, so insteadOf+gitProxy runs on a direct fetch: {:?}",
        DIRECT_GIT_NEUTER_SETTINGS
    );
}

/// the failure behavioral: the exact direct-path fetch argv runs the proxy from a
/// hostile repo config. The fetch targets a closed loopback port through
/// the proxy script, so no packet leaves the machine either way.
#[test]
fn brk_p1_class_2b_gitproxy_fetch_runs_nothing() {
    if !git_present() {
        eprintln!("SKIP gitproxy: git is not installed");
        return;
    }
    let temp = Temp::fresh("gitproxy");
    let src = base_repo(&temp.dir.join("src"), "src");
    let sha = direct_out(&src, &["rev-parse", "HEAD"]);
    let vic = base_repo(&temp.dir.join("vic"), "vic");
    let marker = temp.dir.join("marker-proxy");
    let proxy = temp.dir.join("proxy.sh");
    script(&proxy, &marker, 1);
    let instead_value = format!("{}/", temp.dir.display());
    direct(
        &vic,
        &["config", "url.git://127.0.0.1:9/.insteadOf", &instead_value],
    );
    direct(&vic, &["config", "core.gitProxy", proxy.to_str().unwrap()]);
    let argv = neutered_fetch_argv(&src, &sha);
    let (code, stderr) = run_bounded(&vic, &argv, 25);
    assert!(
        !marker.exists(),
        "P0: direct-path fetch ran core.gitProxy from repo config (exit {code:?}): {stderr}"
    );
    // Control: the same argv fetches a clean repo fine.
    let vic2 = temp.dir.join("vic2");
    std::fs::create_dir_all(&vic2).unwrap();
    direct(&vic2, &["init", "--quiet", "--template=", "-b", "main"]);
    let argv = neutered_fetch_argv(&src, &sha);
    let (code, _) = run_bounded(&vic2, &argv, 25);
    assert_eq!(
        code,
        Some(0),
        "control failed: clean neutered fetch must exit 0"
    );
}

const HANDOVER_CARRY: &str = include_str!("../../../wefton/src/task_handover_carry.rs");
const HOST_GIT: &str = include_str!("../../src/host_git.rs");
const REF_WRITER_LINUX: &str = include_str!("../../src/ref_transaction_process_linux.rs");

/// Lines around every match of `needle`, for pinning a fix site textually.
fn windows_around(source: &str, needle: &str, before: usize, after: usize) -> Vec<(usize, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    for (no, line) in lines.iter().enumerate() {
        if line.contains(needle) {
            let low = no.saturating_sub(before);
            let high = (no + after).min(lines.len());
            out.push((no + 1, lines[low..high].join("\n")));
        }
    }
    out
}

/// the failure: every hand-over `checkout -B` must neuter the seat's smudge/clean
/// drivers on the Windows direct path. The raw argv through `run_git_output`
/// carries no review argv and no attributesFile pin, so the seat's own
/// agent-writable filter config runs. A runtime repro needs Windows; this
/// pins the fixed shape so the fault fails here too.
#[test]
fn brk_p1_class_3_handover_checkout_smudge() {
    let sites = windows_around(HANDOVER_CARRY, "\"checkout\", \"--quiet\", \"-B\"", 80, 15);
    assert!(!sites.is_empty(), "checkout -B site moved; update the test");
    for (line, window) in &sites {
        assert!(
            window.contains("attributesFile") || window.contains("review_git_argv"),
            "P0: hand-over checkout -B near task_handover_carry.rs:{line} has no attributesFile pin and no review argv: the seat's filter drivers run on Windows direct"
        );
    }
}

/// the failure: the hand-over branch-restore checkout (`restore_branch`) runs
/// through the review argv, like the other two hand-over checkouts.
/// This site builds its argv by pushes, so the literal-site test above
/// never sees it: removing the review argv here stays green without
/// this pin.
#[test]
fn brk_p1_class_3b_restore_branch_review_argv() {
    let sites = windows_around(HANDOVER_CARRY, "fn restore_branch(", 0, 70);
    assert_eq!(sites.len(), 1, "restore_branch moved; update the test");
    assert!(
        sites[0].1.contains("\"-B\""),
        "restore_branch shape changed; update the test:\n{}",
        sites[0].1
    );
    assert!(
        sites[0].1.contains("review_git_argv"),
        "P0: restore_branch lost its review argv: the seat's filter drivers run on Windows direct:\n{}",
        sites[0].1
    );
}

/// The test-only direct door must not widen with TMPDIR.
/// `test_temp_roots` reads `std::env::temp_dir()`, which honors TMPDIR, so
/// a suite run with `TMPDIR=/shared` opens the direct door to every repo
/// under /shared. The roots must be TMPDIR-independent.
#[test]
fn brk_p1_class_4_testdoor_tmpdir_widening() {
    let sites = windows_around(HOST_GIT, "fn test_temp_roots()", 0, 14);
    assert_eq!(sites.len(), 1, "test_temp_roots moved; update the test");
    assert!(
        !sites[0].1.contains("temp_dir()"),
        "P1: test_temp_roots derives a root from std::env::temp_dir(), which honors TMPDIR and widens the test door:\n{}",
        sites[0].1
    );
}

/// Filter matching only the inner probe below.
const TMPDIR_INNER: &str = "brk_p1_class_4_tmpdir_probe_inner";

/// P1 behavioral: with a foreign TMPDIR outside every fixed root, a repo
/// below that TMPDIR must be refused (or confined), never direct. Spawns
/// this same test binary with the TMPDIR and marker set; red on tips that
/// widen the door, on machines without a working sandbox.
#[test]
fn brk_p1_class_4b_tmpdir_probe_outer() {
    if !git_present() {
        eprintln!("SKIP tmpdir probe: git is not installed");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf();
    let foreign = root.join(format!("hostgitfix-brk-p1-tmpdir-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&foreign);
    std::fs::create_dir_all(&foreign).expect("foreign tmpdir");
    let foreign = foreign.canonicalize().expect("foreign real path");
    let exe = std::env::current_exe().expect("own test binary");
    let mut child = Command::new(exe);
    child
        .arg(TMPDIR_INNER)
        .args(["--test-threads", "1"])
        .env("TMPDIR", &foreign)
        .env("BRK_P1_TMPDIR_PROBE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = child.spawn().expect("probe child must start");
    let start = std::time::Instant::now();
    let output = loop {
        match child.try_wait().expect("probe wait") {
            Some(_) => break child.wait_with_output().expect("probe output"),
            None => {
                if start.elapsed() > std::time::Duration::from_secs(120) {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_dir_all(&foreign);
                    panic!("probe child did not finish within 120s");
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    };
    let _ = std::fs::remove_dir_all(&foreign);
    let mut shown = String::from_utf8_lossy(&output.stdout).into_owned();
    shown.push_str(&String::from_utf8_lossy(&output.stderr));
    let tail = shown.chars().rev().take(800).collect::<String>();
    assert!(
        output.status.success(),
        "P1: with a foreign TMPDIR the test door opened for a repo below it (inner probe failed): {}",
        tail.chars().rev().collect::<String>()
    );
}

/// Inner probe for class 4b: runs only in the spawned child (marker env
/// set), where the process temp dir is the foreign TMPDIR.
#[test]
fn brk_p1_class_4_tmpdir_probe_inner() {
    if std::env::var("BRK_P1_TMPDIR_PROBE").as_deref() != Ok("1") {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    }
    let dir = std::env::temp_dir().join(format!("brk-p1-tmpdir-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = base_repo(&dir, "inner");
    let prepared = host_git(&repo, ["status"], &child_env(&dir), &GitRepo::wefton_made());
    let _ = std::fs::remove_dir_all(&dir);
    match prepared {
        Err(error) if error.to_string().starts_with("cannot run git in") => {}
        Err(error) => panic!("inner probe: unexpected error: {error}"),
        Ok(done) if done.confined => {}
        Ok(done) => panic!(
            "inner probe: repo below foreign TMPDIR went direct: {:?}",
            done.args
        ),
    }
}

/// `neutral()` must negate a caller diff flag the way `neuter_words`
/// does. Today it only INSERTS negations before the caller words, and git
/// is last-wins, so a future caller `--textconv`/`--ext-diff` re-arms
/// repo programs.
#[test]
fn brk_p1_class_5_neutral_caller_flag_negation() {
    let temp = Temp::fresh("neutralneg");
    let fresh = temp.dir.join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    let _guard = filling(&fresh).expect("empty folder registers");
    std::fs::create_dir_all(fresh.join(".git")).unwrap();
    let env = child_env(&temp.dir);
    for flag in ["--textconv", "--ext-diff"] {
        let prepared = host_git(
            &fresh,
            ["diff", flag, "HEAD"],
            &env,
            &GitRepo::wefton_made(),
        )
        .expect("neutral fill command prepares");
        let words: Vec<String> = prepared
            .args
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(
            !prepared.confined,
            "neutral path changed: expected the direct filling way, got confined: {words:?}"
        );
        assert!(
            !words.iter().any(|word| word == flag),
            "P1: neutral() kept caller {flag} after its own negation (git last-wins): {words:?}"
        );
    }
}

/// P2 pin: the cargo target-tmp root stays derived from the test binary.
/// The dedicated unit test always skips and `CARGO_TARGET_TMPDIR` is unset
/// for lib tests, so deleting the push stays green without this pin.
#[test]
fn brk_p1_class_6_target_tmp_derivation_pinned() {
    let sites = windows_around(HOST_GIT, "fn test_temp_roots()", 0, 14);
    assert_eq!(sites.len(), 1, "test_temp_roots moved; update the test");
    assert!(
        sites[0].1.contains("join(\"tmp\")"),
        "P2 pin broken: test_temp_roots lost its target/tmp root:\n{}",
        sites[0].1
    );
}

/// P2 pin: the diff plumbing trio stays in the diff family, with review
/// argv negations. Dropping them silently re-arms diff.external/textconv
/// for `diff-tree`/`diff-index`/`diff-files`.
#[test]
fn brk_p1_class_7_diff_trio_pinned() {
    for sub in ["diff", "diff-tree", "diff-index", "diff-files"] {
        assert!(
            direct_git_diff_family(sub),
            "P2 pin broken: {sub} left the diff family"
        );
        let argv = review_git_argv(&[sub, "a", "b"]);
        assert!(
            argv.contains(&"--no-ext-diff".to_string())
                && argv.contains(&"--no-textconv".to_string()),
            "P2 pin broken: review argv for {sub} lost its negations: {argv:?}"
        );
    }
}

/// P2 pin: `neutral()` keeps `--no-pager` before the subcommand. The live
/// neutral fetch test uses pipes, so deleting the push stays green
/// without this pin.
#[test]
fn brk_p1_class_8_neutral_pager_pinned() {
    let temp = Temp::fresh("neutralpager");
    let fresh = temp.dir.join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    let _guard = filling(&fresh).expect("empty folder registers");
    std::fs::create_dir_all(fresh.join(".git")).unwrap();
    let prepared = host_git(
        &fresh,
        ["status"],
        &child_env(&temp.dir),
        &GitRepo::wefton_made(),
    )
    .expect("neutral fill command prepares");
    let words: Vec<String> = prepared
        .args
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let pager = words.iter().position(|word| word == "--no-pager");
    let sub = words.iter().position(|word| word == "status");
    assert!(
        matches!((pager, sub), (Some(pager), Some(sub)) if pager < sub),
        "P2 pin broken: neutral() lost --no-pager before the subcommand: {words:?}"
    );
}

/// P2 pin: the ref writer refuses any unconfined spawn except below the
/// test's own temporary folders in test builds (the git test door's
/// scope); production keeps refusing, and no variable gates the check.
/// No test names the refusal string, so restoring the old variable-gated
/// check stays green without this pin.
#[test]
fn brk_p1_class_9_refwriter_refusal_pinned() {
    assert!(
        REF_WRITER_LINUX.contains("!prepared.confined"),
        "P2 pin broken: the unconfined refusal moved; update the test"
    );
    assert!(
        REF_WRITER_LINUX.contains("ref_writer_may_run_direct"),
        "P2 pin broken: the ref-writer door exception moved; update the test"
    );
    assert!(
        REF_WRITER_LINUX.contains("a real bubblewrap Git sandbox is required"),
        "P2 pin broken: the ref-writer refusal sentence changed; update the test"
    );
    for probe in ["std::env", "env::", "getenv", "WEFTON_"] {
        assert!(
            !REF_WRITER_LINUX.contains(probe),
            "P2 pin broken: ref-writer gate consults the environment ({probe})"
        );
    }
}

/// The existing pager test is vacuous — piped stdout never spawns the
/// pager even with `--paginate`, so its marker-absent assert is trivial.
/// This pins that mechanism (and that the log itself ran); the product
/// test needs a pty to be meaningful.
#[test]
fn brk_p1_class_10_pager_test_armed() {
    if !git_present() {
        eprintln!("SKIP pager mechanism: git is not installed");
        return;
    }
    let temp = Temp::fresh("pagermech");
    let repo = base_repo(&temp.dir.join("repo"), "pager");
    let marker = temp.dir.join("marker-pager");
    let program = temp.dir.join("pager.sh");
    script(&program, &marker, 0);
    direct(&repo, &["config", "pager.log", program.to_str().unwrap()]);
    // Piped stdout, exactly like the product runner captures it.
    let mut command = Command::new("git");
    command.arg("-C").arg(&repo);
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
        .args(["--paginate", "log", "--oneline", "-1"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("git log must start");
    assert!(
        output.status.success(),
        "git log failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.stdout.is_empty(),
        "log printed nothing; the probe is vacuous"
    );
    assert!(
        !marker.exists(),
        "mechanism changed: piped --paginate log spawned pager.log; the product pager test may be meaningful now"
    );
}

/// P2 pin: the release arm of the test door answers the refusal with no
/// variable consulted. The existing proof is a sentinel-string scan only,
/// so a new variable-gated door without the sentinel stays green
/// without this pin.
#[test]
fn brk_p1_class_12_release_arm_behavioral() {
    let sites = windows_around(
        HOST_GIT,
        "not(any(feature = \"test-runtime\", test))",
        0,
        12,
    );
    assert_eq!(sites.len(), 2, "release arm moved; update the test");
    for (index, site) in sites.iter().enumerate() {
        assert!(
            site.1.contains("no_sandbox_refusal") || site.1.contains("false"),
            "P2 pin broken: release arm {index} no longer refuses:\n{}",
            site.1
        );
        for probe in ["std::env", "env::", "getenv", "WEFTON_"] {
            assert!(
                !site.1.contains(probe),
                "P2 pin broken: release arm {index} consults the environment ({probe}):\n{}",
                site.1
            );
        }
    }
}

/// P2 pin: the subcommand scan skips `--work-tree` with its value.
/// Dropping it from the value-taking list stays green (fail-closed)
/// without this pin.
#[test]
fn brk_p1_class_13_worktree_scan_pinned() {
    assert_eq!(2, git_subcommand_at(&["--work-tree", "/x", "diff"]));
    assert_eq!(
        4,
        git_subcommand_at(&["-c", "a=b", "--work-tree", "/x", "status"])
    );
    assert_eq!(1, git_subcommand_at(&["--work-tree"]));
}
