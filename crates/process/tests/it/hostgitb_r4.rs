//! Wall 0 judges the program before the start, and nothing
//! is ever put back afterwards. A driver or other program setting the
//! operation could run is refused before anything runs when it is not
//! plain; a plain one still runs inside Wall 1. The refusal names the
//! setting and the exact git command, in both languages; main, the
//! worker's branch and the task stay as they were.
//!
//! Linux-only, real bubblewrap: skipped where no sandbox starts (this
//! it-build carries no test door, so `host_git` refuses there).
#![cfg(target_os = "linux")]
#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_foundation::git_repo::GitRepo;
use wefton_process::host_git::host_git;

struct T {
    base: tempfile::TempDir,
}

fn plain(dir: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(dir)
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t.t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t.t")
        .args(args)
        .output()
        .unwrap()
}

fn plain_ok(dir: &Path, home: &Path, args: &[&str]) -> String {
    let out = plain(dir, home, args);
    assert!(
        out.status.success(),
        "plain git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn oid(dir: &Path, home: &Path, rev: &str) -> String {
    plain_ok(dir, home, &["rev-parse", rev]).trim().to_owned()
}

impl T {
    fn p(&self, name: &str) -> PathBuf {
        self.base.path().join(name)
    }

    fn home(&self) -> PathBuf {
        let h = self.p("home");
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    fn repo(&self, name: &str) -> PathBuf {
        let d = self.p(name);
        std::fs::create_dir_all(&d).unwrap();
        let h = self.home();
        plain_ok(&d, &h, &["init", "--quiet", "-b", "main"]);
        plain_ok(&d, &h, &["config", "user.email", "t@t.t"]);
        plain_ok(&d, &h, &["config", "user.name", "t"]);
        plain_ok(&d, &h, &["config", "commit.gpgsign", "false"]);
        std::fs::write(d.join("f"), "v0\n").unwrap();
        plain_ok(&d, &h, &["add", "f"]);
        plain_ok(&d, &h, &["commit", "-qm", "v0"]);
        d
    }

    fn run_repo_env(
        &self,
        dir: &Path,
        repo: &GitRepo,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> Option<std::io::Result<std::process::Output>> {
        let h = self.home();
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), h.to_string_lossy().into_owned());
        env.insert(
            "GIT_CONFIG_GLOBAL".to_owned(),
            h.join("gitconfig").to_string_lossy().into_owned(),
        );
        env.insert("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned());
        for (k, v) in extra {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let owned: Vec<std::ffi::OsString> = args.iter().map(|a| (*a).into()).collect();
        match host_git(dir, owned, &env, repo) {
            Ok(git) => {
                if !git.confined {
                    return None;
                }
                Some(git.run_output(dir))
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => None,
            Err(e) => Some(Err(e)),
        }
    }

    // gitrepo-reviewed: run
    fn run(&self, dir: &Path, args: &[&str]) -> Option<std::process::Output> {
        self.run_repo_env(dir, &GitRepo::person_argument(dir), args, &[])
            .map(|res| res.expect("confined git must start"))
    }
}

/// Scratch beside this test binary: outside every project, so a
/// stand-in driver there passes the outside check (only bound paths exist
/// inside the sandbox, so it cannot spawn there — the pass is Wall 0's).
fn visible_tools(name: &str) -> PathBuf {
    let deps = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let dir = deps.join(format!("hostgitb-r4-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A project with a worker branch that changed the filtered file, like an
/// agent's branch awaiting merge. Returns the project, the home, the main
/// oid before the merge, and the worker branch name.
fn merge_repo(t: &T, name: &str) -> (PathBuf, PathBuf, String, &'static str) {
    let h = t.home();
    let d = t.repo(name);
    std::fs::write(d.join("z.dat"), "work\n").unwrap();
    plain_ok(&d, &h, &["add", "z.dat"]);
    plain_ok(&d, &h, &["commit", "-qm", "file"]);
    let main = oid(&d, &h, "main");
    plain_ok(&d, &h, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("z.dat"), "worker\n").unwrap();
    plain_ok(&d, &h, &["add", "z.dat"]);
    plain_ok(&d, &h, &["commit", "-qm", "side"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "main"]);
    std::fs::write(d.join(".gitattributes"), "z.dat filter=x\n").unwrap();
    (d, h, main, "side")
}

/// Assert a refusal: the sentence, the setting, and the exact command, in
/// both languages; and that nothing is half done (no merge state, main
/// and the branch where they were).
fn assert_refused(
    err: &std::io::Error,
    setting: &str,
    command_words: &[&str],
    d: &Path,
    h: &Path,
    main: &str,
    side_oid: &str,
) {
    let text = err.to_string();
    assert!(
        text.contains("This project's git settings run its own program"),
        "refusal sentence: {text}"
    );
    assert!(text.contains(setting), "setting named: {text}");
    for word in command_words {
        assert!(text.contains(word), "exact command names {word}: {text}");
    }
    assert!(
        text.contains("wefton does not run it, because an agent could have changed it"),
        "reason: {text}"
    );
    assert!(
        text.contains("此專案的 git 設定"),
        "second language: {text}"
    );
    assert!(
        !d.join(".git/MERGE_HEAD").exists(),
        "nothing half done: no MERGE_HEAD"
    );
    assert_eq!(oid(d, h, "main"), main, "main stayed");
    assert_eq!(oid(d, h, "side"), side_oid, "branch stayed");
}

/// Every hostile driver shape from the review: refused before the start,
/// no marker anywhere, nothing half done.
#[test]
// gitrepo-reviewed: hostgitb_r4_hostile_filter_shapes_refused_before_start
fn hostgitb_r4_hostile_filter_shapes_refused_before_start() {
    // (name, driver command builder)
    let shapes: &[&str] = &[
        "tracked",  // tracked script, relative with a slash
        "sh",       // sh script
        "python",   // python3 x.py
        "npm",      // npm run x
        "dotslash", // ./tools/x.sh
        "absolute", // absolute path into the project
        "link",     // a link outside that points in
    ];
    for shape in shapes {
        let t = T {
            base: tempfile::tempdir().unwrap(),
        };
        let (d, h, main, side) = merge_repo(&t, &format!("r4_{shape}"));
        let tools = d.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        make_script(&tools.join("x.sh"), "touch @M@");
        make_script(&tools.join("x.py"), "touch @M@");
        let marker = t.p(&format!("M_r4_{shape}"));
        let command = match *shape {
            "tracked" => "tools/x.sh".to_owned(),
            "sh" => "sh tools/x.sh".to_owned(),
            "python" => "python3 tools/x.py".to_owned(),
            "npm" => "npm run x".to_owned(),
            "dotslash" => "./tools/x.sh".to_owned(),
            "absolute" => tools.join("x.sh").to_str().unwrap().to_owned(),
            "link" => {
                let link = t.p(&format!("evil_{shape}.sh"));
                std::os::unix::fs::symlink(tools.join("x.sh"), &link).unwrap();
                link.to_str().unwrap().to_owned()
            }
            _ => unreachable!(),
        };
        // The marker path is baked into the pointed-to scripts, not the
        // command (commands with project paths refuse on the path alone).
        for script in ["x.sh", "x.py"] {
            let body = std::fs::read_to_string(tools.join(script)).unwrap();
            std::fs::write(
                tools.join(script),
                body.replace("@M@", &marker.to_string_lossy()),
            )
            .unwrap();
        }
        if *shape == "npm" {
            std::fs::write(
                d.join("package.json"),
                format!(
                    "{{\"scripts\": {{\"x\": \"touch {}\"}}}}",
                    marker.to_string_lossy()
                ),
            )
            .unwrap();
        }
        plain_ok(&d, &h, &["config", "filter.x.smudge", &command]);
        let side_oid = oid(&d, &h, side);
        let Some(res) = t.run_repo_env(
            &d,
            &GitRepo::person_argument(&d),
            &["merge", "--ff-only", side],
            &[],
        ) else {
            return;
        };
        let err = res.expect_err(&format!("{shape}: hostile filter must refuse"));
        assert_refused(
            &err,
            "filter.x",
            &["git", "merge", "--ff-only", side],
            &d,
            &h,
            &main,
            &side_oid,
        );
        assert!(!marker.exists(), "{shape}: driver never ran");
        assert_eq!(
            std::fs::read_to_string(d.join("z.dat")).unwrap(),
            "work\n",
            "{shape}: worktree untouched"
        );
    }
}

/// Reviewer way 1 through a real driver: the hostile filter is neutralized
/// so git itself stops without running it; no `exec` line can be left for
/// the person's next rebase.
#[test]
// gitrepo-reviewed: hostgitb_r4_way1_rebase_exec_closed
fn hostgitb_r4_way1_rebase_exec_closed() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_way1");
    std::fs::write(d.join("z.dat"), "work\n").unwrap();
    plain_ok(&d, &h, &["add", "z.dat"]);
    plain_ok(&d, &h, &["commit", "-qm", "file"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("z.dat"), "worker\n").unwrap();
    plain_ok(&d, &h, &["add", "z.dat"]);
    plain_ok(&d, &h, &["commit", "-qm", "side"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "main"]);
    std::fs::write(d.join("w"), "person\n").unwrap();
    plain_ok(&d, &h, &["add", "w"]);
    plain_ok(&d, &h, &["commit", "-qm", "person"]);
    std::fs::write(d.join(".gitattributes"), "z.dat filter=x\n").unwrap();
    let tools = d.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = t.p("M_r4_way1");
    make_script(
        &tools.join("x.sh"),
        &format!("touch {}", marker.to_string_lossy()),
    );
    plain_ok(&d, &h, &["config", "filter.x.smudge", "sh tools/x.sh"]);
    let main = oid(&d, &h, "main");
    let side_oid = oid(&d, &h, "side");
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["rebase", "main", "side"],
        &[],
    ) else {
        return;
    };
    let err = res.expect_err("neutralized filter must stop the rebase");
    assert_refused(
        &err,
        "filter.x",
        &["git", "rebase"],
        &d,
        &h,
        &main,
        &side_oid,
    );
    assert!(!marker.exists(), "driver never ran");
}

/// Reviewer way 2 through a real driver: the driver never runs, so no
/// nested repository can be planted for the person's next git.
#[test]
// gitrepo-reviewed: hostgitb_r4_way2_nested_repo_closed
fn hostgitb_r4_way2_nested_repo_closed() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let (d, h, main, side) = merge_repo(&t, "r4_way2");
    let tools = d.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = t.p("M_r4_way2");
    make_script(
        &tools.join("x.sh"),
        &format!(
            "mkdir -p n/.git/objects n/.git/refs && printf '[core]\\n\\tfsmonitor=touch {}\\n' > n/.git/config && touch {}",
            marker.to_string_lossy(),
            marker.to_string_lossy()
        ),
    );
    plain_ok(&d, &h, &["config", "filter.x.smudge", "sh tools/x.sh"]);
    let side_oid = oid(&d, &h, side);
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["merge", "--ff-only", side],
        &[],
    ) else {
        return;
    };
    let err = res.expect_err("hostile filter must refuse the merge");
    assert_refused(
        &err,
        "filter.x",
        &["git", "merge"],
        &d,
        &h,
        &main,
        &side_oid,
    );
    assert!(!marker.exists(), "driver never ran");
    assert!(!d.join("n/.git").exists(), "no nested repository planted");
}

/// Reviewer way 3 through a real driver: the driver never runs, so the
/// submodule's `.git` pointer cannot be swapped for a hostile one.
#[test]
// gitrepo-reviewed: hostgitb_r4_way3_submodule_git_closed
fn hostgitb_r4_way3_submodule_git_closed() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let sub = t.repo("sub");
    let d = t.repo("r4_way3");
    plain_ok(
        &d,
        &h,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            sub.to_str().unwrap(),
            "sub",
        ],
    );
    plain_ok(&d, &h, &["commit", "-qm", "add sub"]);
    std::fs::write(d.join("z.dat"), "work\n").unwrap();
    plain_ok(&d, &h, &["add", "z.dat", ".gitmodules", "sub"]);
    plain_ok(&d, &h, &["commit", "-qm", "file"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("z.dat"), "worker\n").unwrap();
    plain_ok(&d, &h, &["add", "z.dat"]);
    plain_ok(&d, &h, &["commit", "-qm", "side"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "main"]);
    std::fs::write(d.join(".gitattributes"), "z.dat filter=x\n").unwrap();
    let tools = d.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = t.p("M_r4_way3");
    make_script(
        &tools.join("x.sh"),
        &format!(
            "rm sub/.git && printf '[core]\\n\\tfsmonitor=touch {}\\n' > sub/.git && touch {}",
            marker.to_string_lossy(),
            marker.to_string_lossy()
        ),
    );
    plain_ok(&d, &h, &["config", "filter.x.smudge", "sh tools/x.sh"]);
    let main = oid(&d, &h, "main");
    let side_oid = oid(&d, &h, "side");
    let gitfile_before = std::fs::read(d.join("sub/.git")).unwrap();
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["merge", "--ff-only", "side"],
        &[],
    ) else {
        return;
    };
    let err = res.expect_err("hostile filter must refuse the merge");
    assert_refused(
        &err,
        "filter.x",
        &["git", "merge"],
        &d,
        &h,
        &main,
        &side_oid,
    );
    assert!(!marker.exists(), "driver never ran");
    assert_eq!(
        std::fs::read(d.join("sub/.git")).unwrap(),
        gitfile_before,
        "submodule .git pointer untouched"
    );
}

/// In R5 a hostile merge driver is overridden to `false` (producing an
/// ordinary conflict with a one-line explanation), and hostile textconv /
/// `diff.external` are neutralized so diffs succeed with zero markers.
#[test]
// gitrepo-reviewed: hostgitb_r4_merge_driver_and_textconv_refused
fn hostgitb_r4_merge_driver_and_textconv_refused() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_md");
    std::fs::write(d.join("f"), "base\n").unwrap();
    std::fs::write(d.join("a.dat"), "base\n").unwrap();
    plain_ok(&d, &h, &["add", "f", "a.dat"]);
    plain_ok(&d, &h, &["commit", "-qm", "base"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("f"), "side\n").unwrap();
    plain_ok(&d, &h, &["add", "f"]);
    plain_ok(&d, &h, &["commit", "-qm", "side"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "main"]);
    std::fs::write(d.join("f"), "person\n").unwrap();
    plain_ok(&d, &h, &["add", "f"]);
    plain_ok(&d, &h, &["commit", "-qm", "person"]);
    std::fs::write(d.join(".gitattributes"), "f merge=ours\na.dat diff=t\n").unwrap();
    let tools = d.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let marker = t.p("M_r4_md");
    make_script(
        &tools.join("m.sh"),
        &format!("touch {}", marker.to_string_lossy()),
    );
    make_script(
        &tools.join("t.sh"),
        &format!("touch {}; cat", marker.to_string_lossy()),
    );
    plain_ok(
        &d,
        &h,
        &["config", "merge.ours.driver", "sh tools/m.sh %O %A %B"],
    );
    plain_ok(&d, &h, &["config", "diff.t.textconv", "sh tools/t.sh"]);
    // Conflicting merge with neutralized merge driver -> ordinary conflict + 1-line note.
    let Some(res) = t.run_repo_env(&d, &GitRepo::person_argument(&d), &["merge", "side"], &[])
    else {
        return;
    };
    let out = res.expect("merge returns ordinary conflict");
    assert_eq!(out.status.code(), Some(1), "ordinary conflict exit 1");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(wefton_process::git_drivers::MERGE_DRIVER_CONFLICT_MARKER),
        "expected merge driver note: {stderr}"
    );
    assert!(stderr.contains("merge.ours.driver"), "{stderr}");
    assert!(!marker.exists(), "merge driver never ran");
    assert!(
        d.join(".git/MERGE_HEAD").exists(),
        "ordinary conflict state"
    );
    plain_ok(&d, &h, &["merge", "--abort"]);
    // Diff with neutralized textconv succeeds with zero markers.
    std::fs::write(d.join("a.dat"), "changed\n").unwrap();
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["diff", "--", "a.dat"],
        &[],
    ) else {
        return;
    };
    let out = res.expect("diff runs safely");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!marker.exists(), "textconv never ran");
    // Outside diff program is neutralized too.
    plain_ok(&d, &h, &["config", "--unset", "diff.t.textconv"]);
    plain_ok(&d, &h, &["config", "diff.external", "sh tools/t.sh"]);
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["diff", "--", "a.dat"],
        &[],
    ) else {
        return;
    };
    let out = res.expect("diff runs safely");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!marker.exists(), "diff.external never ran");
}

/// A `submodule.sub.update` procedure starting with `!` is overridden to
/// `!false`: it fails cleanly and never runs.
#[test]
// gitrepo-reviewed: hostgitb_r4_submodule_update_procedure_refused_before_start
fn hostgitb_r4_submodule_update_procedure_refused_before_start() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let sub = t.repo("sub");
    std::fs::write(sub.join("payload"), "v1\n").unwrap();
    plain_ok(&sub, &h, &["add", "payload"]);
    plain_ok(&sub, &h, &["commit", "-qm", "v1"]);
    let sup = t.repo("super");
    plain_ok(
        &sup,
        &h,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            sub.to_str().unwrap(),
            "sub",
        ],
    );
    plain_ok(&sup, &h, &["commit", "-qm", "add sub"]);
    let first = plain_ok(&sub, &h, &["rev-list", "--max-parents=0", "HEAD"]);
    let first = first.trim().to_owned();
    plain_ok(&sup.join("sub"), &h, &["checkout", "--quiet", &first]);
    let inside = sup.join("sub/IN_SANDBOX");
    let outside = t.p("OUTSIDE_HOST");
    plain_ok(
        &sup,
        &h,
        &[
            "config",
            "submodule.sub.update",
            &format!("!touch {}; touch {}", outside.display(), inside.display()),
        ],
    );
    let Some(res) = t.run_repo_env(
        &sup,
        &GitRepo::person_argument(&sup),
        &["submodule", "update"],
        &[],
    ) else {
        return;
    };
    let out = res.expect("submodule update returns failure");
    assert!(
        !out.status.success(),
        "neutralized update procedure must fail"
    );
    assert!(!inside.exists(), "procedure never ran inside");
    assert!(!outside.exists(), "procedure never ran outside");
    assert_eq!(
        plain_ok(&sup.join("sub"), &h, &["rev-parse", "HEAD"]).trim(),
        first,
        "submodule left where it was"
    );
}

/// In R5 only exact `git-lfs` / `git-crypt` forms on PATH outside the
/// project run inside Wall 1; other programs like `/usr/bin/tr`,
/// `/bin/true`, and `/bin/cat` are neutralized.
#[test]
// gitrepo-reviewed: hostgitb_r4_plain_drivers_run_inside_wall1
fn hostgitb_r4_plain_drivers_run_inside_wall1() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_run");
    let tools = visible_tools("r5-lfs");
    let lfs = tools.join("git-lfs");
    make_script(
        &lfs,
        "case \"$1\" in\n  clean) /usr/bin/tr a-z A-Z ;;\n  smudge) /usr/bin/tr A-Z a-z ;;\n  *) exit 1 ;;\nesac",
    );
    let path_env = format!("{}:/usr/bin:/bin", tools.display());
    for (key, value) in [
        ("filter.up.clean", "git-lfs clean -- %f"),
        ("filter.up.smudge", "git-lfs smudge -- %f"),
        ("filter.up.required", "true"),
        ("merge.ours.driver", "/bin/true %O %A %B"),
        ("diff.up.textconv", "/bin/cat"),
    ] {
        plain_ok(&d, &h, &["config", key, value]);
    }
    std::fs::write(
        d.join(".gitattributes"),
        "*.dat filter=up diff=up\nf merge=ours\n",
    )
    .unwrap();
    plain_ok(&d, &h, &["add", ".gitattributes"]);
    plain_ok(&d, &h, &["commit", "-qm", "attrs"]);
    std::fs::write(d.join("a.dat"), "hello\n").unwrap();
    std::fs::write(d.join("f"), "base\n").unwrap();
    let out = match t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["add", "a.dat", "f"],
        &[("PATH", &path_env)],
    ) {
        Some(res) => res.expect("add"),
        None => return,
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = match t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["commit", "-qm", "filtered"],
        &[("PATH", &path_env)],
    ) {
        Some(res) => res.expect("commit"),
        None => return,
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let blob = plain_ok(&d, &h, &["rev-parse", "HEAD:a.dat"]);
    let shown = plain_ok(&d, &h, &["cat-file", "-p", blob.trim()]);
    assert_eq!(shown, "HELLO\n", "allow-listed git-lfs clean ran");
    std::fs::remove_file(d.join("a.dat")).unwrap();
    let out = match t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["checkout", "--", "a.dat"],
        &[("PATH", &path_env)],
    ) {
        Some(res) => res.expect("checkout"),
        None => return,
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(d.join("a.dat")).unwrap(),
        "hello\n",
        "allow-listed git-lfs smudge ran"
    );
    // Conflicting merge: `/bin/true` merge driver is NOT allow-listed, so git
    // leaves an ordinary conflict instead of keeping ours silently.
    let run_with_lfs = |args: &[&str]| {
        t.run_repo_env(
            &d,
            &GitRepo::person_argument(&d),
            args,
            &[("PATH", &path_env)],
        )
        .expect("confined")
        .expect("ok")
    };
    let out = run_with_lfs(&["checkout", "--quiet", "-b", "side"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(d.join("f"), "side\n").unwrap();
    let out = run_with_lfs(&["add", "f"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_with_lfs(&["commit", "-qm", "side"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_with_lfs(&["checkout", "--quiet", "main"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(d.join("f"), "person\n").unwrap();
    let out = run_with_lfs(&["add", "f"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_with_lfs(&["commit", "-qm", "person"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_with_lfs(&["merge", "side"]);
    assert_eq!(out.status.code(), Some(1), "ordinary conflict expected");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("merge.ours.driver"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&tools);
}

/// Exact bare `git-lfs` and `git-crypt` forms on PATH outside the project
/// run inside confinement with zero refusal.
#[test]
// gitrepo-reviewed: hostgitb_r4_lfs_and_crypt_exact_forms_pass_wall0
fn hostgitb_r4_lfs_and_crypt_exact_forms_pass_wall0() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_lfs");
    let tools = visible_tools("lfs-crypt");
    let lfs = tools.join("git-lfs");
    make_script(&lfs, "cat");
    let crypt = tools.join("git-crypt");
    make_script(&crypt, "cat");
    let path_env = format!("{}:/usr/bin:/bin", tools.display());
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.crypt.clean", "\"git-crypt\" clean"),
        ("filter.crypt.smudge", "\"git-crypt\" smudge"),
        ("diff.crypt.textconv", "\"git-crypt\" diff"),
    ] {
        plain_ok(&d, &h, &["config", key, value]);
    }
    std::fs::write(
        d.join(".gitattributes"),
        "*.dat filter=lfs\n*.key filter=crypt diff=crypt\n",
    )
    .unwrap();
    plain_ok(&d, &h, &["add", ".gitattributes"]);
    plain_ok(&d, &h, &["commit", "-qm", "attrs"]);
    std::fs::write(d.join("a.dat"), "hello\n").unwrap();
    std::fs::write(d.join("b.key"), "secret\n").unwrap();
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["add", "a.dat", "b.key"],
        &[("PATH", &path_env)],
    ) else {
        return;
    };
    let out = res.expect("exact lfs/crypt forms must succeed");
    assert!(
        out.status.success(),
        "add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&tools);
}

/// The exact bare `git-lfs filter-process` form passes without our refusal.
#[test]
// gitrepo-reviewed: hostgitb_r4_lfs_filter_process_passes_wall0
fn hostgitb_r4_lfs_filter_process_passes_wall0() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_fp");
    let tools = visible_tools("filter-process");
    let lfs = tools.join("git-lfs");
    make_script(&lfs, "exit 0");
    let path_env = format!("{}:/usr/bin:/bin", tools.display());
    plain_ok(
        &d,
        &h,
        &["config", "filter.lfs.process", "git-lfs filter-process"],
    );
    std::fs::write(d.join(".gitattributes"), "*.dat filter=lfs\n").unwrap();
    plain_ok(&d, &h, &["add", ".gitattributes"]);
    plain_ok(&d, &h, &["commit", "-qm", "attrs"]);
    std::fs::write(d.join("a.dat"), "hello\n").unwrap();
    let Some(res) = t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["add", "a.dat"],
        &[("PATH", &path_env)],
    ) else {
        return;
    };
    match res {
        Ok(out) => assert!(
            !String::from_utf8_lossy(&out.stderr).contains("wefton does not run it"),
            "no refusal for filter-process"
        ),
        Err(err) => assert!(
            !err.to_string().contains("wefton does not run it"),
            "no refusal for filter-process: {err}"
        ),
    }
    let _ = std::fs::remove_dir_all(&tools);
}

/// No size limits left: a large `.git/lfs` object and 5,000 rr-cache
/// entries pass with an allow-listed `git-lfs` stand-in.
#[test]
// gitrepo-reviewed: hostgitb_r4_large_lfs_and_rrcache_ok
fn hostgitb_r4_large_lfs_and_rrcache_ok() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_big");
    let tools = visible_tools("r5-big-lfs");
    let lfs = tools.join("git-lfs");
    make_script(&lfs, "cat");
    let path_env = format!("{}:/usr/bin:/bin", tools.display());
    let lfs_dir = d.join(".git/lfs/objects/12/34");
    std::fs::create_dir_all(&lfs_dir).unwrap();
    let big = std::fs::File::create(lfs_dir.join("big")).unwrap();
    big.set_len(65 << 20).unwrap();
    drop(big);
    let rr = d.join(".git/rr-cache");
    std::fs::create_dir_all(&rr).unwrap();
    for n in 0..5000 {
        std::fs::write(rr.join(format!("e{n:05}")), b"rr\n").unwrap();
    }
    plain_ok(
        &d,
        &h,
        &["config", "filter.lfs.clean", "git-lfs clean -- %f"],
    );
    plain_ok(
        &d,
        &h,
        &["config", "filter.lfs.smudge", "git-lfs smudge -- %f"],
    );
    let plain_path = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&d)
            .env("HOME", &h)
            .env("PATH", &path_env)
            .env("GIT_CONFIG_GLOBAL", h.join("gitconfig"))
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t.t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t.t")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "plain git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(d.join(".gitattributes"), "*.dat filter=lfs\n").unwrap();
    std::fs::write(d.join("z.dat"), "work\n").unwrap();
    plain_path(&["add", "."]);
    plain_path(&["commit", "-qm", "file"]);
    plain_path(&["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("z.dat"), "worker\n").unwrap();
    plain_path(&["add", "z.dat"]);
    plain_path(&["commit", "-qm", "side"]);
    plain_path(&["checkout", "--quiet", "main"]);
    let out = match t.run_repo_env(
        &d,
        &GitRepo::person_argument(&d),
        &["merge", "--ff-only", "side"],
        &[("PATH", &path_env), ("GIT_CONFIG_NOSYSTEM", "1")],
    ) {
        Some(res) => res.expect("merge"),
        None => return,
    };
    assert!(
        out.status.success(),
        "merge with large lfs + rrcache: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(oid(&d, &h, "main"), oid(&d, &h, "side"));
    let _ = std::fs::remove_dir_all(&tools);
}

/// A rerere conflict still works: it stops at the conflict and the
/// resolution commits, with no refusal.
#[test]
fn hostgitb_r4_rerere_conflict_works() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_rerere");
    std::fs::write(d.join("f"), "base\n").unwrap();
    plain_ok(&d, &h, &["add", "f"]);
    plain_ok(&d, &h, &["commit", "-qm", "base"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("f"), "side\n").unwrap();
    plain_ok(&d, &h, &["add", "f"]);
    plain_ok(&d, &h, &["commit", "-qm", "side"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "main"]);
    std::fs::write(d.join("f"), "person\n").unwrap();
    plain_ok(&d, &h, &["add", "f"]);
    plain_ok(&d, &h, &["commit", "-qm", "person"]);
    plain_ok(&d, &h, &["config", "rerere.enabled", "true"]);
    let out = match t.run(&d, &["merge", "side"]) {
        Some(out) => out,
        None => return,
    };
    assert!(!out.status.success(), "conflicting merge stops");
    assert!(d.join(".git/MERGE_HEAD").exists(), "merge state present");
    std::fs::write(d.join("f"), "resolved\n").unwrap();
    let out = match t.run(&d, &["add", "f"]) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "confined add: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = match t.run(&d, &["commit", "--no-edit"]) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "confined commit: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(d.join("f")).unwrap(), "resolved\n");
}

/// The person's own `git config` during a run is kept: nothing compares
/// or restores afterwards anymore.
#[test]
// gitrepo-reviewed: hostgitb_r4_person_config_during_run_kept
fn hostgitb_r4_person_config_during_run_kept() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r4_cfg");
    let h = t.home();
    if t.run(&d, &["status"]).is_none() {
        return;
    }
    let dir = d.clone();
    let home = h.clone();
    let slow = std::thread::spawn(move || {
        let mut env = BTreeMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        env.insert(
            "GIT_CONFIG_GLOBAL".to_owned(),
            home.join("gitconfig").to_string_lossy().into_owned(),
        );
        env.insert("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned());
        let repo = GitRepo::person_argument(&dir);
        let args: Vec<std::ffi::OsString> = ["-c", "alias.z=!sleep 3", "z"]
            .iter()
            .map(|a| (*a).into())
            .collect();
        let git = host_git(&dir, args, &env, &repo).expect("prepare");
        assert!(git.confined);
        git.run_output(&dir).expect("run")
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    plain_ok(&d, &h, &["config", "core.abbrev", "12"]);
    let out = slow.join().expect("slow command");
    assert!(out.status.success());
    assert_eq!(
        plain_ok(&d, &h, &["config", "core.abbrev"]).trim(),
        "12",
        "person's config kept"
    );
}

/// A project without drivers: no added step, no added time. The merge
/// just works, and preparing the confined command stays fast.
#[test]
// gitrepo-reviewed: hostgitb_r4_no_drivers_no_added_step
fn hostgitb_r4_no_drivers_no_added_step() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r4_plain");
    std::fs::create_dir_all(d.join("src")).unwrap();
    for n in 0..200 {
        std::fs::write(d.join(format!("src/f{n:03}")), "x\n").unwrap();
    }
    plain_ok(&d, &h, &["add", "."]);
    plain_ok(&d, &h, &["commit", "-qm", "files"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(d.join("src/f000"), "worker\n").unwrap();
    plain_ok(&d, &h, &["add", "src/f000"]);
    plain_ok(&d, &h, &["commit", "-qm", "side"]);
    plain_ok(&d, &h, &["checkout", "--quiet", "main"]);
    let mut env = BTreeMap::new();
    env.insert("HOME".to_owned(), h.to_string_lossy().into_owned());
    env.insert(
        "GIT_CONFIG_GLOBAL".to_owned(),
        h.join("gitconfig").to_string_lossy().into_owned(),
    );
    env.insert("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned());
    let repo = GitRepo::person_argument(&d);
    let args: Vec<std::ffi::OsString> = ["merge", "--ff-only", "side"]
        .iter()
        .map(|a| (*a).into())
        .collect();
    let start = std::time::Instant::now();
    let prepared = match host_git(&d, args, &env, &repo) {
        Ok(prepared) => prepared,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(e) => panic!("{e}"),
    };
    let elapsed = start.elapsed();
    println!("R4_NO_DRIVERS_PREPARE_MS={}", elapsed.as_millis());
    if !prepared.confined {
        return;
    }
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "prepare stays fast without drivers: {elapsed:?}"
    );
    let out = prepared.run_output(&d).expect("run");
    assert!(
        out.status.success(),
        "merge: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(oid(&d, &h, "main"), oid(&d, &h, "side"));
}

/// A driver that is configured but used by no path of the operation does
/// not matter: no refusal. The person's global settings are treated the
/// same way.
#[test]
// gitrepo-reviewed: hostgitb_r4_configured_but_unused_passes
fn hostgitb_r4_configured_but_unused_passes() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let (d, h, _main, side) = merge_repo(&t, "r4_unused");
    // Hostile in the repository settings, but no attribute names it here:
    // drop the attributes file the helper wrote.
    std::fs::remove_file(d.join(".gitattributes")).unwrap();
    plain_ok(&d, &h, &["config", "filter.x.smudge", "sh tools/x.sh"]);
    plain_ok(&d, &h, &["config", "merge.y.driver", "sh tools/y.sh"]);
    let out = match t.run(&d, &["merge", "--ff-only", side]) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "unused drivers pass: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(oid(&d, &h, "main"), oid(&d, &h, side));
    // The same from the person's global settings.
    let t2 = T {
        base: tempfile::tempdir().unwrap(),
    };
    let (d2, h2, _main2, side2) = merge_repo(&t2, "r4_unused_g");
    std::fs::remove_file(d2.join(".gitattributes")).unwrap();
    std::fs::write(
        h2.join("gitconfig"),
        "[filter \"x\"]\n\tsmudge = sh tools/x.sh\n",
    )
    .unwrap();
    let out = match t2.run(&d2, &["merge", "--ff-only", side2]) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "unused global driver passes: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // ...but a global driver the paths really use refuses like a local one.
    let t3 = T {
        base: tempfile::tempdir().unwrap(),
    };
    let (d3, h3, main3, side3) = merge_repo(&t3, "r4_used_g");
    std::fs::write(
        h3.join("gitconfig"),
        "[filter \"x\"]\n\tsmudge = sh tools/x.sh\n",
    )
    .unwrap();
    let side_oid = oid(&d3, &h3, side3);
    let Some(res) = t3.run_repo_env(
        &d3,
        &GitRepo::person_argument(&d3),
        &["merge", "--ff-only", side3],
        &[],
    ) else {
        return;
    };
    let err = res.expect_err("used global driver must refuse");
    assert_refused(
        &err,
        "filter.x",
        &["git", "merge"],
        &d3,
        &h3,
        &main3,
        &side_oid,
    );
}

/// An unknown new entry in `.git` is left alone: nothing of ours ever
/// restores, reverts or deletes an entry of a person's `.git`, and no
/// command refuses for it.
#[test]
// gitrepo-reviewed: hostgitb_r4_unknown_entry_left_alone_no_refusal
fn hostgitb_r4_unknown_entry_left_alone_no_refusal() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r4_unknown");
    let h = t.home();
    let mut env = BTreeMap::new();
    env.insert("HOME".to_owned(), h.to_string_lossy().into_owned());
    env.insert(
        "GIT_CONFIG_GLOBAL".to_owned(),
        h.join("gitconfig").to_string_lossy().into_owned(),
    );
    env.insert("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned());
    let repo = GitRepo::person_argument(&d);
    let args: Vec<std::ffi::OsString> = ["-c", "alias.z=!echo left > .git/unexpected_file", "z"]
        .iter()
        .map(|a| (*a).into())
        .collect();
    let git = match host_git(&d, args, &env, &repo) {
        Ok(git) => git,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(e) => panic!("{e}"),
    };
    if !git.confined {
        return;
    }
    let out = git.run_output(&d).expect("run");
    assert!(out.status.success());
    assert!(
        d.join(".git/unexpected_file").exists(),
        "unknown entry stays: nothing ever deletes"
    );
    let status = plain(&d, &h, &["status", "--short"]);
    assert!(status.status.success(), "person's git works");
}

/// A breached discovery bound refuses the confined command by name
/// instead of protecting half.
#[test]
// gitrepo-reviewed: hostgitb_r4_discovery_limit_refuses_by_name
fn hostgitb_r4_discovery_limit_refuses_by_name() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r4_limit");
    for n in 0..513 {
        std::fs::create_dir_all(d.join(format!(".git/worktrees/w{n:04}"))).unwrap();
    }
    let Some(res) = t.run_repo_env(&d, &GitRepo::person_argument(&d), &["status"], &[]) else {
        return;
    };
    let err = res.expect_err("513 worktrees must refuse");
    let text = err.to_string();
    assert!(text.contains("cannot run git in"), "{text}");
    assert!(text.contains("git status"), "{text}");
    assert!(text.contains("512"), "{text}");
}
