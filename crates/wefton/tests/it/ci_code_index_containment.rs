//! ACCEPTANCE: production parser containment across renamed executables, live structural.
//! queries on untracked/changed files, and fail-closed refusal when containment is unavailable).

#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_git(repo: &Path, args: &[&str]) {
    let out = wefton_testkit::git::command()
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "G15 Containment")
        .env("GIT_AUTHOR_EMAIL", "g15-contain@example.test")
        .env("GIT_COMMITTER_NAME", "G15 Containment")
        .env("GIT_COMMITTER_EMAIL", "g15-contain@example.test")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn real_iso_renamed_binary_and_live_find_require_isolated_parser_containment() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let tmp = crate::ci_code_index_scratch::ScratchDir::new("ci10-contain");
    let root = tmp.path.canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn committed_fn() -> u32 { 1 }\n",
    )
    .unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);

    // Untracked Rust file for live structural query check.
    fs::write(
        repo.join("src/live_probe.rs"),
        "pub fn live_marker_part5() -> u32 { 7 }\n",
    )
    .unwrap();

    // Copy installed `wefton` binary under a different executable stem (`renamed-wefton`).
    let wefton_bin = PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
        .canonicalize()
        .unwrap();
    let renamed_bin = root.join("renamed-wefton");
    fs::copy(&wefton_bin, &renamed_bin).unwrap();
    fs::set_permissions(&renamed_bin, fs::Permissions::from_mode(0o755)).unwrap();

    // 1. `renamed-wefton index build` WITH containment succeeds and extracts symbols via isolated child.
    let build_ok = crate::harness::ext::wefton_command_from(&renamed_bin)
        .env_remove("META_API_KEY")
        .args([
            "index",
            "build",
            "--repo",
            "p5-ok",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .expect("run renamed-wefton index build");
    assert!(
        build_ok.status.success(),
        "renamed-wefton index build must succeed when containment is available: {}",
        String::from_utf8_lossy(&build_ok.stdout)
    );
    let build_json: serde_json::Value = serde_json::from_slice(&build_ok.stdout).unwrap();
    assert_eq!(build_json["ok"], true);
    assert_eq!(build_json["data"]["structure"], "extracted");
    assert_eq!(build_json["data"]["symbol_count"], 1);

    // 2. `renamed-wefton find symbol` on untracked file (NO index) extracts via isolated child.
    let find_ok = crate::harness::ext::wefton_command_from(&renamed_bin)
        .env_remove("META_API_KEY")
        .args([
            "find",
            "symbol",
            "live_marker_part5",
            "--repo",
            "p5-no-index",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .expect("run renamed-wefton find symbol");
    assert!(
        find_ok.status.success(),
        "live find symbol must succeed when containment is available: {}",
        String::from_utf8_lossy(&find_ok.stdout)
    );
    let find_json: serde_json::Value = serde_json::from_slice(&find_ok.stdout).unwrap();
    assert_eq!(find_json["ok"], true);
    assert_eq!(find_json["index"], "absent");
    assert_eq!(
        find_json["data"]["results"][0]["name"],
        "src::live_probe::live_marker_part5"
    );
    assert_eq!(find_json["data"]["results"][0]["source"], "live");
    assert_eq!(find_json["data"]["results"][0]["confidence"], "high");

    // 3. Mask `/usr/bin/bwrap` with `/dev/null` -> BOTH `renamed-wefton index build` AND
    //    `renamed-wefton find symbol` (live untracked file) MUST fail closed with `containment_unavailable`!
    let build_fail = Command::new("/usr/bin/bwrap")
        .env_remove("META_API_KEY")
        .args([
            "--bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--dev-bind",
            "/dev/null",
            "/usr/bin/bwrap",
            "--",
            renamed_bin.to_str().unwrap(),
            "index",
            "build",
            "--repo",
            "p5-fail",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .expect("run renamed-wefton build without bwrap");
    assert!(
        !build_fail.status.success(),
        "renamed-wefton index build MUST fail closed when bwrap is unavailable: {}",
        String::from_utf8_lossy(&build_fail.stdout)
    );
    let bf_json: serde_json::Value = serde_json::from_slice(&build_fail.stdout).unwrap();
    assert_eq!(bf_json["ok"], false);
    assert_eq!(bf_json["reason"], "containment_unavailable");

    let find_fail = Command::new("/usr/bin/bwrap")
        .env_remove("META_API_KEY")
        .args([
            "--bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--dev-bind",
            "/dev/null",
            "/usr/bin/bwrap",
            "--",
            renamed_bin.to_str().unwrap(),
            "find",
            "symbol",
            "live_marker_part5",
            "--repo",
            "p5-no-index",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .expect("run renamed-wefton live find without bwrap");
    assert!(
        !find_fail.status.success(),
        "live find symbol MUST fail closed when bwrap is unavailable: {}",
        String::from_utf8_lossy(&find_fail.stdout)
    );
    let ff_json: serde_json::Value = serde_json::from_slice(&find_fail.stdout).unwrap();
    assert_eq!(ff_json["ok"], false);
    assert_eq!(ff_json["reason"], "containment_unavailable");
}

#[test]
fn installed_wefton_find_bounds_slow_git_discovery_and_large_absent_tree_with_working_cursor() {
    use std::collections::BTreeSet;
    use std::time::{Duration, Instant};

    if std::env::var_os("WEFTON_TEST_DISCOVERY_CHILD").is_none() {
        let home = tempfile::tempdir().unwrap();
        let mut child = wefton_testkit::command_from(std::env::current_exe().unwrap());
        child.args(["--exact", "ci_code_index_containment::installed_wefton_find_bounds_slow_git_discovery_and_large_absent_tree_with_working_cursor", "--nocapture"])
            .env("WEFTON_TEST_DISCOVERY_CHILD", "1")
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"));
        let out =
            crate::harness::ext::run_command_timeout(&mut child, Duration::from_secs(45)).unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let tmp = crate::ci_code_index_scratch::ScratchDir::new("ci10-discovery-dl");
    let root = tmp.path.canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    let fake_bin = root.join("fake-git-bin");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&fake_bin).unwrap();

    run_git(&repo, &["init", "-b", "main"]);
    for d in 0..5usize {
        let dir = repo.join(format!("pkg_{d:02}"));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..50usize {
            fs::write(
                dir.join(format!("item_{f:02}.rs")),
                format!("pub fn f_{d}_{f}() -> u32 {{ 1 }}\n"),
            )
            .unwrap();
        }
    }
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "250 files"]);

    // Derive the expected discovery checkpoint using the query clock.
    // The installed binary must produce the same checkpoint with a blocked
    // Git process. SIGSTOP cannot finish early on a slow host.
    use wefton_code_index::generations::RepoIndexPaths;
    use wefton_code_index::query::{FindRequest, FindSubcommand, execute_find_with_manual_clock};
    use wefton_code_index::query_cursor::QueryStage;
    let paths = RepoIndexPaths::new(&data, "deadline-cli-probe").unwrap();
    let mut req = FindRequest::for_paths(FindSubcommand::Files, "item_", &paths);
    req.worktree_root = Some(repo.clone());
    req.data_dir = Some(data.clone());
    req.max_query_live_ms = Some(1);
    let clock = std::cell::Cell::new(Instant::now());
    let expected = execute_find_with_manual_clock(
        &req,
        &clock,
        &mut |stage, name| {
            assert_eq!((stage, name), (QueryStage::Discovery, "head"));
            clock.set(clock.get() + Duration::from_millis(1));
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    let git_wrapper = fake_bin.join("git");
    // Let the sandbox verify the wrapper before blocking discovery. The
    // sandbox binds the executable alone, so put the marker in the repo.
    fs::write(
        &git_wrapper,
        r#"#!/bin/sh
if [ "${1-}" = --version ]; then
    exec /usr/bin/git --version
fi
test "$$" -gt 1 || exit 1
printf '%s\n' "$$" > .git/wefton-discovery-probe.pid || exit 1
kill -STOP "$$"
exit 1
"#,
    )
    .unwrap();
    fs::set_permissions(&git_wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let wefton_bin = PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
        .canonicalize()
        .unwrap();
    let base_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
    let slow_path = format!("{}:{base_path}", fake_bin.display());

    // Both the manual clock and the installed program must expand the
    // same protected paths. The test launcher normally removes XDG paths.
    let find = || {
        let mut cmd = crate::harness::ext::wefton_command_from(&wefton_bin);
        cmd.env_remove("META_API_KEY");
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            } else {
                cmd.env_remove(key);
            }
        }
        cmd
    };
    let slow_out = find()
        .env("PATH", &slow_path)
        .args([
            "find",
            "files",
            "item_",
            "--repo",
            "deadline-cli-probe",
            "--worktree",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .expect("run wefton find with slow git");
    assert!(
        slow_out.status.success(),
        "slow discovery must return partial ok envelope: {}",
        String::from_utf8_lossy(&slow_out.stdout)
    );
    let _pid: u32 = fs::read_to_string(repo.join(".git/wefton-discovery-probe.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The record above proves the stand-in ran; its process id is
    // meaningful only inside the sandbox's process-number space, so
    // the reap check scans for leftovers scoped to this fixture, by
    // command line and by start folder, as the space tests do.
    let marker = root.to_string_lossy().into_owned();
    let mut leftovers = Vec::new();
    for entry in fs::read_dir("/proc").unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let ours = fs::read(entry.path().join("cmdline"))
            .ok()
            .is_some_and(|cmdline| String::from_utf8_lossy(&cmdline).contains(&marker))
            || entry
                .path()
                .join("cwd")
                .read_link()
                .is_ok_and(|cwd| cwd.to_string_lossy().contains(&marker));
        if ours {
            leftovers.push(name.to_string_lossy().into_owned());
        }
    }
    assert!(
        leftovers.is_empty(),
        "blocked Git was not reaped: {leftovers:?}"
    );
    let slow_json: serde_json::Value = serde_json::from_slice(&slow_out.stdout).unwrap();
    assert_eq!(slow_json["ok"], true);
    assert_eq!(slow_json["partial"], true);
    assert_eq!(slow_json["data"]["results"], serde_json::json!([]));
    assert_eq!(slow_json["next_cursor"], expected.envelope["next_cursor"]);
    let mut cursor = slow_json["next_cursor"]
        .as_str()
        .expect("slow-discovery partial response must emit non-null next_cursor")
        .to_owned();

    // 2. Resume with normal PATH through the 250-file absent-index tree (>200 live file cap):
    //    must recover ALL 250 files across pages with ZERO duplicates and finish partial=false!
    let mut seen: Vec<String> = Vec::new();
    let mut pages = 0usize;
    loop {
        let out = find()
            .args([
                "find",
                "files",
                "item_",
                "--repo",
                "deadline-cli-probe",
                "--worktree",
                repo.to_str().unwrap(),
                "--data-dir",
                data.to_str().unwrap(),
                "--byte-budget",
                "64000",
                "--cursor",
                &cursor,
            ])
            .output()
            .expect("run resumed wefton find");
        assert!(
            out.status.success(),
            "resumed find failed: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let j: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let arr = j["data"]["results"].as_array().unwrap();
        assert!(
            !arr.is_empty() && arr.len() <= 200,
            "absent-index CLI page must be bounded by 200 live files, got {}",
            arr.len()
        );
        for item in arr {
            seen.push(item["path"].as_str().unwrap().to_owned());
        }
        pages += 1;
        match j["next_cursor"].as_str() {
            Some(next) => {
                assert_eq!(j["partial"], true);
                assert_ne!(next, cursor);
                cursor = next.to_owned();
            }
            None => {
                assert_eq!(j["partial"], false);
                break;
            }
        }
        assert!(pages < 20, "CLI pagination did not terminate");
    }
    let unique: BTreeSet<_> = seen.iter().cloned().collect();
    assert!(
        pages >= 2,
        "250 files with 200-file cap must span >=2 pages"
    );
    assert_eq!(seen.len(), 250, "must recover all 250 files via CLI cursor");
    let expected_paths = (0..5)
        .flat_map(|d| (0..50).map(move |f| format!("pkg_{d:02}/item_{f:02}.rs")))
        .collect::<BTreeSet<_>>();
    assert_eq!(unique, expected_paths);
}

#[test]
fn real_iso_parser_launcher_exits_before_startup() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let tmp = crate::ci_code_index_scratch::ScratchDir::new("launcher");
    let repo = tmp.path.join("repo");
    let data = tmp.path.join("data");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("lib.rs"), "pub fn launch_probe() {}\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "source"]);
    let exe = env!("CARGO_BIN_EXE_wefton");
    // The launcher exists and spawn succeeds, just as on a host denying user namespaces.
    for args in [
        &["index", "build", "--repo-root"][..],
        &["find", "symbol", "launch_probe", "--worktree"],
        &["find", "refs", "launch_probe", "--worktree"],
    ] {
        let output = Command::new("/usr/bin/bwrap")
            .args([
                "--bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--ro-bind",
                "/bin/false",
                "/usr/bin/bwrap",
                "--",
                exe,
            ])
            .args(args)
            .arg(&repo)
            .args(["--repo", "probe", "--data-dir"])
            .arg(&data)
            .output()
            .unwrap();
        let result: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        assert!(!output.status.success(), "{args:?}: {result}");
        assert_eq!(result["ok"], false);
        assert_eq!(result["reason"], "containment_unavailable");
        assert!(!data.join("index/probe/CURRENT").exists());
    }
}

// A key copied into the worktree under a harmless name,
// uncommitted, is not returned by live find; committed history stays as it
// is (the same content already sits in git history, readable by git show).
#[test]
fn real_iso_live_find_hides_uncommitted_key_under_harmless_name() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let tmp = crate::ci_code_index_scratch::ScratchDir::new("safeopen-livekey");
    let root = tmp.path.canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("base.txt"), "base marker SAFEOPEN-LIVE-BASE\n").unwrap();
    // Committed history, classified as before: still found.
    fs::write(
        repo.join("fixture-key.txt"),
        concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\nSAFEOPEN-LIVE-HISTORY-KEY\n"
        ),
    )
    .unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);
    // Uncommitted: a key under a harmless name, and a plain note to prove
    // live find still sees ordinary uncommitted files.
    fs::write(
        repo.join("innocent.txt"),
        concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\nSAFEOPEN-LIVE-KEY-MARKER\n"
        ),
    )
    .unwrap();
    fs::write(repo.join("note.txt"), "plain note SAFEOPEN-LIVE-NOTE\n").unwrap();

    let build = crate::harness::ext::wefton_command()
        .args([
            "index",
            "build",
            "--repo",
            "livekey",
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .expect("run wefton index build");
    assert!(
        build.status.success(),
        "index build: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let find = |needle: &str| {
        let found = crate::harness::ext::wefton_command()
            .args([
                "find",
                "text",
                needle,
                "--repo",
                "livekey",
                "--worktree",
                repo.to_str().unwrap(),
                "--data-dir",
                data.to_str().unwrap(),
            ])
            .output()
            .expect("run wefton find text");
        assert!(
            found.status.success(),
            "find text {needle}: {}",
            String::from_utf8_lossy(&found.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&found.stdout).unwrap()
    };
    let paths = |found: &serde_json::Value| {
        found["data"]["results"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|item| item["path"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let keyed = find("SAFEOPEN-LIVE-KEY-MARKER");
    assert!(
        !paths(&keyed).iter().any(|path| path == "innocent.txt"),
        "an uncommitted key under a harmless name is not returned: {keyed}"
    );
    let noted = find("SAFEOPEN-LIVE-NOTE");
    assert!(
        paths(&noted).iter().any(|path| path == "note.txt"),
        "ordinary uncommitted files are still found live: {noted}"
    );
    assert!(
        noted["data"]["results"]
            .as_array()
            .map(|results| results.iter().any(|item| item["source"] == "live"))
            .unwrap_or(false),
        "the note comes from the live layer: {noted}"
    );
    let based = find("SAFEOPEN-LIVE-BASE");
    assert!(
        paths(&based).iter().any(|path| path == "base.txt"),
        "committed files are still found: {based}"
    );
    let history = find("SAFEOPEN-LIVE-HISTORY-KEY");
    assert!(
        paths(&history).iter().any(|path| path == "fixture-key.txt"),
        "committed history stays as it is: {history}"
    );
}

// Building a second repository under a taken id names
// the way out (another repository id), not a git range failure.
#[test]
fn real_iso_index_build_second_repository_names_repository_id_way_out() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let tmp = crate::ci_code_index_scratch::ScratchDir::new("safeopen-secondrepo");
    let root = tmp.path.canonicalize().unwrap();
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    for name in ["alpha", "beta"] {
        let repo = root.join(name);
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("file.txt"), format!("{name}\n")).unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "init"]);
    }
    let build = |repo: &Path| {
        crate::harness::ext::wefton_command()
            .args([
                "index",
                "build",
                "--repo",
                "taken",
                "--repo-root",
                repo.to_str().unwrap(),
                "--data-dir",
                data.to_str().unwrap(),
            ])
            .output()
            .expect("run wefton index build")
    };
    let first = build(&root.join("alpha"));
    assert!(
        first.status.success(),
        "first build: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = build(&root.join("beta"));
    assert!(
        !second.status.success(),
        "a second repository under the same id must fail"
    );
    let failed: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(failed["reason"], "index_repo_id_taken", "{failed}");
    let message = failed["message"].as_str().unwrap_or("");
    assert!(
        message.contains("already holds another repository"),
        "names the cause: {message}"
    );
    assert!(message.contains("--repo"), "names the way out: {message}");
}
