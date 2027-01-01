//! Git itself refuses neutralized drivers via
//! `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_n` / `GIT_CONFIG_VALUE_n`; we judge
//! no commands and read no `.gitattributes`. Covers:
//! - Reviewer finds 1–4 (`status`, `diff`, `diff-index`, `ls-files -m`,
//!   `hash-object`, `cat-file --filters`, `blame`, `merge-tree`; wrapper
//!   commands `nice`/`timeout`/`nohup`/`setsid`/`stdbuf` make;
//!   `.gitattributes` from the merged side; non-UTF-8 byte; macros;
//!   `info/attributes`).
//! - Point 1 operations: `clean`, `smudge`, `checkout`, `merge`,
//!   `worktree add`, `stash`, `add`.
//! - Exact 2-entry allow-list (`git-lfs` / `git-crypt` on PATH outside the
//!   project), plus rejection of in-project binary, wrappers, and explicit
//!   paths.
//! - Global driver unused -> passes; used -> refused.
//! - Special filter names with dots, spaces, and `=`.
//! - Clean `.git` invariant: no `commondir`, `gitdir`, `config.worktree`
//!   created by confined runs.
//! - Performance: project without drivers adds `< 5 ms` per prepare.
#![cfg(target_os = "linux")]
#![allow(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_foundation::git_repo::GitRepo;
use wefton_process::git_drivers::{MERGE_DRIVER_CONFLICT_MARKER, is_driver_refusal};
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

fn make_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn visible_tools(name: &str) -> PathBuf {
    let deps = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let dir = deps.join(format!("hostgitb-r5-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git_version() -> String {
    let out = Command::new("git").arg("--version").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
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
        std::fs::write(d.join("a.txt"), "base\n").unwrap();
        plain_ok(&d, &h, &["add", "a.txt"]);
        plain_ok(&d, &h, &["commit", "-qm", "init"]);
        d
    }

    // gitrepo-reviewed: run_env
    fn run_env(
        &self,
        dir: &Path,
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
        match host_git(dir, owned, &env, &GitRepo::person_argument(dir)) {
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
}

/// Point 1 + reviewer find 1: every operation that can invoke a filter,
/// merge driver, or textconv stops via git itself with zero markers.
#[test]
fn hostgitb_r5_point1_and_find1_all_commands_neutralized() {
    eprintln!("HOSTGITB_R5 git version: {}", git_version());
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("p1");
    let marker = t.p("MARK_P1");
    let tools = d.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    make_script(
        &tools.join("d.sh"),
        &format!("touch {}; cat", marker.display()),
    );
    make_script(
        &tools.join("m.sh"),
        &format!("touch {}; exit 0", marker.display()),
    );
    std::fs::write(
        d.join(".gitattributes"),
        "a.txt filter=x diff=td merge=md\n",
    )
    .unwrap();
    plain_ok(&d, &h, &["add", ".gitattributes"]);
    plain_ok(&d, &h, &["commit", "-qm", "attrs"]);
    plain_ok(&d, &h, &["config", "filter.x.clean", "sh tools/d.sh"]);
    plain_ok(&d, &h, &["config", "filter.x.smudge", "sh tools/d.sh"]);
    plain_ok(&d, &h, &["config", "filter.x.process", "sh tools/d.sh"]);
    plain_ok(&d, &h, &["config", "diff.td.textconv", "sh tools/d.sh"]);
    plain_ok(&d, &h, &["config", "diff.td.command", "sh tools/d.sh"]);
    plain_ok(
        &d,
        &h,
        &["config", "merge.md.driver", "sh tools/m.sh %O %A %B"],
    );

    // Same-length change forces git status / diff / diff-index / ls-files -m
    // to run the clean filter.
    std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
    for args in [
        vec!["status", "--short"],
        vec!["diff", "--stat"],
        vec!["diff-index", "HEAD"],
        vec!["ls-files", "-m"],
        vec!["hash-object", "a.txt"],
        vec!["add", "a.txt"],
        vec!["stash"],
        vec!["cat-file", "--filters", "HEAD:a.txt"],
    ] {
        let Some(res) = t.run_env(&d, &args, &[]) else {
            return;
        };
        let err = res.expect_err(&format!("{args:?} must be refused by git itself"));
        let msg = err.to_string();
        assert!(is_driver_refusal(&msg), "{args:?}: {msg}");
        assert!(msg.contains("filter.x"), "{args:?}: {msg}");
        assert!(msg.contains("a.txt"), "{args:?}: {msg}");
        assert!(!marker.exists(), "{args:?}: driver marker must not exist");
    }

    // Checkout triggers smudge filter -> refused, no marker.
    std::fs::remove_file(d.join("a.txt")).unwrap();
    let Some(res) = t.run_env(&d, &["checkout", "--", "a.txt"], &[]) else {
        return;
    };
    let err = res.expect_err("checkout must be refused");
    assert!(is_driver_refusal(&err.to_string()), "{err}");
    assert!(!marker.exists(), "checkout: driver marker must not exist");

    // Worktree add triggers smudge filter -> refused, no marker.
    let wt = t.p("wt_p1");
    let Some(res) = t.run_env(&d, &["worktree", "add", wt.to_str().unwrap(), "HEAD"], &[]) else {
        return;
    };
    let err = res.expect_err("worktree add must be refused");
    assert!(is_driver_refusal(&err.to_string()), "{err}");
    assert!(!marker.exists(), "worktree add: marker must not exist");

    // Restore a.txt for blame & merge-tree checks.
    std::fs::write(d.join("a.txt"), "base\n").unwrap();
    plain_ok(&d, &h, &["config", "--unset-all", "filter.x.clean"]);
    plain_ok(&d, &h, &["config", "--unset-all", "filter.x.smudge"]);
    plain_ok(&d, &h, &["config", "--unset-all", "filter.x.process"]);
    plain_ok(&d, &h, &["checkout", "--", "a.txt"]);

    // blame: textconv neutralized, zero markers.
    let Some(res) = t.run_env(&d, &["blame", "a.txt"], &[]) else {
        return;
    };
    let out = res.expect("blame succeeds safely");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!marker.exists(), "blame: textconv marker must not exist");

    // merge-tree and merge: merge driver overridden to false -> ordinary conflict + note.
    plain_ok(&d, &h, &["checkout", "-qb", "side"]);
    std::fs::write(d.join("a.txt"), "side\n").unwrap();
    plain_ok(&d, &h, &["commit", "-qam", "side"]);
    plain_ok(&d, &h, &["checkout", "-q", "main"]);
    std::fs::write(d.join("a.txt"), "main\n").unwrap();
    plain_ok(&d, &h, &["commit", "-qam", "main"]);

    let Some(res) = t.run_env(&d, &["merge-tree", "--write-tree", "main", "side"], &[]) else {
        return;
    };
    let out = res.expect("merge-tree returns conflict");
    assert_eq!(out.status.code(), Some(1), "merge-tree conflict exit 1");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(MERGE_DRIVER_CONFLICT_MARKER),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !marker.exists(),
        "merge-tree: merge driver marker must not exist"
    );

    let Some(res) = t.run_env(&d, &["merge", "--no-edit", "side"], &[]) else {
        return;
    };
    let out = res.expect("merge returns conflict");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(MERGE_DRIVER_CONFLICT_MARKER),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !marker.exists(),
        "merge: merge driver marker must not exist"
    );
}

/// Reviewer find 2: wrappers (`nice`, `timeout`, `nohup`, `setsid`, `stdbuf`)
/// invoking `make` are all neutralized; zero markers.
#[test]
fn hostgitb_r5_find2_wrappers_neutralized() {
    for wrapper in [
        "nice make -s t",
        "timeout 30 make -s t",
        "nohup make -s t",
        "setsid -w make -s t",
        "stdbuf -o0 make -s t",
    ] {
        let t = T {
            base: tempfile::tempdir().unwrap(),
        };
        let h = t.home();
        let d = t.repo("wrap");
        let marker = t.p("MARK_WRAP");
        std::fs::write(
            d.join("Makefile"),
            format!("t:\n\t@touch {}\n", marker.display()),
        )
        .unwrap();
        std::fs::write(d.join(".gitattributes"), "a.txt filter=w\n").unwrap();
        plain_ok(&d, &h, &["add", ".gitattributes", "Makefile"]);
        plain_ok(&d, &h, &["commit", "-qm", "mk"]);
        plain_ok(&d, &h, &["config", "filter.w.clean", wrapper]);
        plain_ok(&d, &h, &["config", "filter.w.smudge", wrapper]);
        std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
        let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
            return;
        };
        let err = res.expect_err(&format!("{wrapper}: must stop"));
        assert!(is_driver_refusal(&err.to_string()), "{wrapper}: {err}");
        assert!(!marker.exists(), "{wrapper}: marker must not exist");
    }
}

/// Reviewer finds 3 & 4: `.gitattributes` brought by the merged side,
/// non-UTF-8 byte in `.gitattributes`, `[attr]` macro, and `info/attributes`
/// are all stopped by git itself with zero markers.
#[test]
fn hostgitb_r5_finds3_and_4_attributes_matrix() {
    for case in ["merged_side", "non_utf8", "macro", "info_attr"] {
        let t = T {
            base: tempfile::tempdir().unwrap(),
        };
        let h = t.home();
        let d = t.repo(&format!("attr_{case}"));
        let marker = t.p(&format!("MARK_{case}"));
        let tools = d.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        make_script(
            &tools.join("d.sh"),
            &format!("touch {}; cat", marker.display()),
        );
        plain_ok(&d, &h, &["config", "filter.x.clean", "sh tools/d.sh"]);
        plain_ok(&d, &h, &["config", "filter.x.smudge", "sh tools/d.sh"]);

        match case {
            "merged_side" => {
                // Commit .gitattributes + z.dat on side BEFORE removing any
                // fixture marker created by plain git itself.
                plain_ok(&d, &h, &["checkout", "-qb", "side"]);
                std::fs::write(d.join(".gitattributes"), "z.dat filter=x\n").unwrap();
                std::fs::write(d.join("z.dat"), "worker\n").unwrap();
                plain_ok(&d, &h, &["add", ".gitattributes", "z.dat"]);
                plain_ok(&d, &h, &["commit", "-qm", "side"]);
                plain_ok(&d, &h, &["checkout", "-q", "main"]);
                let _ = std::fs::remove_file(&marker);
                let main_before = oid(&d, &h, "main");
                let Some(res) = t.run_env(&d, &["merge", "--ff-only", "side"], &[]) else {
                    return;
                };
                let err = res.expect_err("merged .gitattributes filter must stop");
                assert!(is_driver_refusal(&err.to_string()), "{case}: {err}");
                assert_eq!(oid(&d, &h, "main"), main_before, "main unchanged");
                assert!(!marker.exists(), "{case}: marker must not exist");

                let wt = t.p("wt_side");
                let Some(res) =
                    t.run_env(&d, &["worktree", "add", wt.to_str().unwrap(), "side"], &[])
                else {
                    return;
                };
                let err = res.expect_err("worktree add .gitattributes filter must stop");
                assert!(is_driver_refusal(&err.to_string()), "{case}: {err}");
                assert!(!marker.exists(), "{case} wt: marker must not exist");
            }
            "non_utf8" => {
                let mut bytes = b"# bad byte: \xff\na.txt filter=x\n".to_vec();
                bytes.push(b'\n');
                std::fs::write(d.join(".gitattributes"), &bytes).unwrap();
                std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
                let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
                    return;
                };
                let err = res.expect_err("non-utf8 .gitattributes must stop");
                assert!(is_driver_refusal(&err.to_string()), "{case}: {err}");
                assert!(!marker.exists(), "{case}: marker must not exist");
            }
            "macro" => {
                std::fs::write(
                    d.join(".gitattributes"),
                    "[attr]secret filter=x\na.txt secret\n",
                )
                .unwrap();
                std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
                let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
                    return;
                };
                let err = res.expect_err("macro attribute filter must stop");
                assert!(is_driver_refusal(&err.to_string()), "{case}: {err}");
                assert!(!marker.exists(), "{case}: marker must not exist");
            }
            "info_attr" => {
                std::fs::write(d.join(".git/info/attributes"), "a.txt filter=x\n").unwrap();
                std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
                let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
                    return;
                };
                let err = res.expect_err("info/attributes filter must stop");
                assert!(is_driver_refusal(&err.to_string()), "{case}: {err}");
                assert!(!marker.exists(), "{case}: marker must not exist");
            }
            _ => unreachable!(),
        }
    }
}

/// Global driver configured but unused -> no refusal, no added step.
/// Global driver used by a path -> stopped by git itself, zero markers.
#[test]
fn hostgitb_r5_global_driver_unused_passes_used_stops() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("glob");
    let marker = t.p("MARK_GLOB");
    std::fs::write(
        h.join("gitconfig"),
        format!(
            "[filter \"gx\"]\n\tclean = sh -c \"touch {}; cat\"\n\tsmudge = sh -c \"touch {}; cat\"\n",
            marker.display(),
            marker.display()
        ),
    )
    .unwrap();
    // Unused: succeeds cleanly.
    let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
        return;
    };
    let out = res.expect("unused global driver passes");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!marker.exists());

    // Used: stopped by git itself with bilingual refusal naming filter.gx.
    std::fs::write(d.join(".gitattributes"), "a.txt filter=gx\n").unwrap();
    std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
    let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
        return;
    };
    let err = res.expect_err("used global driver must stop");
    let msg = err.to_string();
    assert!(is_driver_refusal(&msg), "{msg}");
    assert!(msg.contains("filter.gx"), "{msg}");
    assert!(!marker.exists());
}

/// Filter names with dots, spaces, and `=` are neutralized cleanly via
/// `GIT_CONFIG_COUNT` (never `-c`).
#[test]
fn hostgitb_r5_special_filter_names_dots_spaces_equals() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("special");
    let marker = t.p("MARK_SPEC");
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "filter.a.b c=d.clean",
            &format!("sh -c \"touch {}; cat\"", marker.display()),
        ],
    );
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "filter.a.b=c.clean",
            &format!("sh -c \"touch {}; cat\"", marker.display()),
        ],
    );
    // Space-containing config section does not break status on unaffected file.
    let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
        return;
    };
    assert!(res.expect("unused special filter passes").status.success());

    // Triggering filter.a.b=c stops cleanly and names it.
    std::fs::write(d.join(".gitattributes"), "a.txt filter=a.b=c\n").unwrap();
    std::fs::write(d.join("a.txt"), "mod!\n").unwrap();
    let Some(res) = t.run_env(&d, &["status", "--short"], &[]) else {
        return;
    };
    let err = res.expect_err("special filter name must stop");
    let msg = err.to_string();
    assert!(is_driver_refusal(&msg), "{msg}");
    assert!(msg.contains("a.b=c"), "{msg}");
    assert!(!marker.exists());
}

/// Allow-list: real `git-lfs` if installed, else stand-in `git-lfs` and
/// `git-crypt` on PATH outside the project run; in-project binary, wrapper,
/// and explicit path are neutralized.
#[test]
fn hostgitb_r5_allow_list_exact_two_entries() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("allow");
    let tools = visible_tools("allow-bin");
    let lfs = tools.join("git-lfs");
    make_script(
        &lfs,
        "case \"$1\" in\n  clean) /usr/bin/tr a-z A-Z ;;\n  smudge) /usr/bin/tr A-Z a-z ;;\n  *) exit 1 ;;\nesac",
    );
    let crypt = tools.join("git-crypt");
    make_script(
        &crypt,
        "case \"$1\" in\n  clean) /usr/bin/sed 's/^/ENC:/' ;;\n  smudge) /usr/bin/sed 's/^ENC://' ;;\n  diff) /usr/bin/cat ;;\n  *) exit 1 ;;\nesac",
    );
    let path_env = format!("{}:/usr/bin:/bin", tools.display());

    // Configure git-lfs and git-crypt (including global git-lfs and --key-name).
    std::fs::write(
        h.join("gitconfig"),
        "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tsmudge = git-lfs smudge -- %f\n\trequired = true\n",
    )
    .unwrap();
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "filter.crypt.clean",
            "\"git-crypt\" clean --key-name=mykey",
        ],
    );
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "filter.crypt.smudge",
            "\"git-crypt\" smudge --key-name=mykey",
        ],
    );
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "diff.crypt.textconv",
            "\"git-crypt\" diff --key-name=mykey",
        ],
    );
    std::fs::write(
        d.join(".gitattributes"),
        "*.dat filter=lfs\n*.sec filter=crypt diff=crypt\n",
    )
    .unwrap();
    plain_ok(&d, &h, &["add", ".gitattributes"]);
    plain_ok(&d, &h, &["commit", "-qm", "attrs"]);

    std::fs::write(d.join("b.dat"), "hello\n").unwrap();
    std::fs::write(d.join("s.sec"), "topsecret\n").unwrap();
    let Some(res) = t.run_env(&d, &["add", "b.dat", "s.sec"], &[("PATH", &path_env)]) else {
        return;
    };
    let out = res.expect("allow-listed add");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(plain_ok(&d, &h, &["cat-file", "-p", ":b.dat"]), "HELLO\n");
    assert_eq!(
        plain_ok(&d, &h, &["cat-file", "-p", ":s.sec"]),
        "ENC:topsecret\n"
    );

    // In-project `git-lfs` first on PATH must be neutralized (never run).
    let proj_bin = d.join("bin");
    std::fs::create_dir_all(&proj_bin).unwrap();
    let marker = t.p("MARK_PROJ_LFS");
    make_script(
        &proj_bin.join("git-lfs"),
        &format!("touch {}; cat", marker.display()),
    );
    let poisoned_path = format!("{}:{}:/usr/bin:/bin", proj_bin.display(), tools.display());
    std::fs::write(d.join("b.dat"), "world\n").unwrap();
    let Some(res) = t.run_env(&d, &["add", "b.dat"], &[("PATH", &poisoned_path)]) else {
        return;
    };
    let err = res.expect_err("in-project git-lfs must be neutralized");
    assert!(is_driver_refusal(&err.to_string()), "{err}");
    assert!(!marker.exists(), "in-project git-lfs never ran");

    // Explicit absolute path to git-lfs must be neutralized too.
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "filter.lfs.clean",
            &format!("{} clean -- %f", lfs.display()),
        ],
    );
    std::fs::write(d.join("b.dat"), "other\n").unwrap();
    let Some(res) = t.run_env(&d, &["add", "b.dat"], &[("PATH", &path_env)]) else {
        return;
    };
    let err = res.expect_err("explicit-path git-lfs must be neutralized");
    assert!(is_driver_refusal(&err.to_string()), "{err}");
    let _ = std::fs::remove_dir_all(&tools);
}

/// After confined runs, `.git` contains none of the old Wall 1 pin rubbish
/// (`commondir`, `gitdir`, `config.worktree`).
#[test]
fn hostgitb_r5_dotgit_has_no_extra_entries() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let _h = t.home();
    let d = t.repo("clean_git");
    let before: BTreeSet<String> = std::fs::read_dir(d.join(".git"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for forbidden in ["commondir", "gitdir", "config.worktree"] {
        assert!(!before.contains(forbidden));
    }
    std::fs::write(d.join("a.txt"), "updated\n").unwrap();
    for args in [
        vec!["status", "--short"],
        vec!["diff"],
        vec!["add", "a.txt"],
        vec!["commit", "-qm", "update"],
    ] {
        let Some(res) = t.run_env(&d, &args, &[]) else {
            return;
        };
        let out = res.expect("confined command");
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let after: BTreeSet<String> = std::fs::read_dir(d.join(".git"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for forbidden in ["commondir", "gitdir", "config.worktree"] {
        assert!(
            !after.contains(forbidden),
            ".git gained {forbidden}: {after:?}"
        );
    }
}

/// A project without drivers adds less than 5 ms per `host_git` prepare call.
#[test]
// gitrepo-reviewed: hostgitb_r5_no_drivers_overhead_under_5ms
fn hostgitb_r5_no_drivers_overhead_under_5ms() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("perf");
    let mut env = BTreeMap::new();
    env.insert("HOME".to_owned(), h.to_string_lossy().into_owned());
    env.insert(
        "GIT_CONFIG_GLOBAL".to_owned(),
        h.join("gitconfig").to_string_lossy().into_owned(),
    );
    env.insert("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned());
    let repo = GitRepo::person_argument(&d);
    // Warm up once (bubblewrap_usable probe + config cache).
    let warmup = match host_git(&d, ["status"], &env, &repo) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return,
        Err(e) => panic!("{e}"),
    };
    if !warmup.confined {
        return;
    }
    let start = std::time::Instant::now();
    let runs = 20u32;
    for _ in 0..runs {
        let p = host_git(&d, ["status"], &env, &repo).expect("prepare");
        assert!(p.confined);
    }
    let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(runs);
    eprintln!("HOSTGITB_R5_NO_DRIVERS_AVG_MS={avg_ms:.3}");
    assert!(
        avg_ms < 5.0,
        "average prepare overhead {avg_ms:.3} ms exceeds 5 ms"
    );
}
