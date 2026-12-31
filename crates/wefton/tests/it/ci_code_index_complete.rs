//! ACCEPTANCE: complete answers through the real `wefton` binary.
//! a `find` answer is complete, or it says that it is not.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::harness::mcp_cmd::{installed_stdout, isolated_command};

struct Fixture {
    _temp: crate::ci_code_index_scratch::ScratchDir,
    root: PathBuf,
    data: PathBuf,
    repo: PathBuf,
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Complete Test")
        .env("GIT_AUTHOR_EMAIL", "complete@example.test")
        .env("GIT_COMMITTER_NAME", "Complete Test")
        .env("GIT_COMMITTER_EMAIL", "complete@example.test")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, body) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        std::fs::write(path, body).expect("write fixture file");
    }
}

/// A repository with one commit of `files` and its base index.
fn fixture(label: &str, files: &[(&str, &str)]) -> Fixture {
    let temp = crate::ci_code_index_scratch::ScratchDir::new(label);
    let root = temp.path.canonicalize().expect("canonical root");
    let (data, repo) = (root.join("data"), root.join("repo"));
    for dir in [&data, &repo, &root.join("home")] {
        std::fs::create_dir_all(dir).expect("create dir");
    }
    git(&repo, &["init", "-q", "-b", "main"]);
    write(&repo, files);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let fixture = Fixture {
        _temp: temp,
        root,
        data,
        repo,
    };
    fixture.build(&fixture.repo, None);
    fixture
}

impl Fixture {
    fn build(&self, checkout: &Path, space: Option<&str>) {
        let checkout = format!("--repo-root={}", checkout.display());
        let mut args = vec!["index", "build", "--repo=demo", &checkout];
        let space = space.map(|s| format!("--space={s}"));
        args.extend(space.as_deref());
        let out = installed_stdout(&args, &self.root, &self.data);
        assert!(out.contains("\"ok\":true"), "index build: {out}");
    }

    /// `wefton find` in `checkout`, with `path` as the search path for git.
    fn find_with(&self, checkout: &Path, args: &[&str], path: &str) -> Value {
        let out = isolated_command(&self.root, &self.data)
            .env("PATH", path)
            .arg("find")
            .args(args)
            .arg("--repo=demo")
            .arg(format!("--worktree={}", checkout.display()))
            .output()
            .expect("run wefton find");
        assert!(
            out.status.success(),
            "find {args:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        serde_json::from_slice(&out.stdout).expect("find JSON")
    }

    fn find(&self, checkout: &Path, args: &[&str]) -> Value {
        self.find_with(checkout, args, "/usr/bin:/bin")
    }

    /// A search path whose `git status` first runs `script`.
    fn git_shim(&self, script: &str) -> String {
        let dir = self.root.join("shim");
        std::fs::create_dir_all(&dir).expect("create shim dir");
        let shim = dir.join("git");
        std::fs::write(
            &shim,
            format!("#!/bin/sh\ncase \" $* \" in *\" status \"*) {script};; esac\nexec /usr/bin/git \"$@\"\n"),
        )
        .expect("write git shim");
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755))
            .expect("make shim executable");
        format!("{}:/usr/bin:/bin", dir.display())
    }
}

fn names(answer: &Value) -> Vec<String> {
    answer["data"]["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|row| {
            let name = row["name"].as_str().unwrap_or_default();
            name.rsplit("::").next().unwrap_or_default().to_owned()
        })
        .collect()
}

fn incomplete_with(answer: &Value, next_step: &str) {
    assert_eq!(answer["partial"], true, "not marked: {answer}");
    let notice = answer["notice"].as_str().unwrap_or_default();
    assert!(
        notice.starts_with("INCOMPLETE: ") && notice.contains(next_step),
        "no `{next_step}` in the notice: {answer}"
    );
}

#[test]
fn real_iso_find_callees_uses_the_import_in_the_callers_scope() {
    assert!(
        crate::bwrap_probe::available(),
        "index build needs bubblewrap"
    );
    let f = fixture(
        "find-import-scope",
        &[
            ("crates/x/src/a/b.rs", "pub fn c() {}\n"),
            ("crates/y/src/a/b.rs", "pub fn c() {}\n"),
            (
                "crates/y/src/lib.rs",
                "mod one { use x::a; pub fn first() { a::b::c(); } }\nmod two { use y::a; pub fn second() { a::b::c(); } }\nmod three { use z::a; pub fn missing() { a::b::c(); } }\n",
            ),
        ],
    );
    for (caller, path) in [
        ("first", "crates/x/src/a/b.rs"),
        ("second", "crates/y/src/a/b.rs"),
    ] {
        let answer = f.find(&f.repo, &["callees", caller]);
        let rows = answer["data"]["results"].as_array().expect("callees");
        assert_eq!(rows.len(), 1, "{answer}");
        assert_eq!(rows[0]["path"], path, "{answer}");
    }
    let missing = f.find(&f.repo, &["callees", "missing"]);
    assert!(
        missing["data"]["results"].as_array().unwrap().is_empty(),
        "{missing}"
    );
}

#[test]
fn real_iso_find_callees_does_not_claim_ambiguous_imports_are_certain() {
    assert!(
        crate::bwrap_probe::available(),
        "index build needs bubblewrap"
    );
    let f = fixture(
        "find-ambiguous-imports",
        &[
            ("a/b.rs", "pub fn c() {}\n"),
            ("crates/x/src/a/b.rs", "pub fn c() {}\n"),
            ("crates/y/src/a/b.rs", "pub fn c() {}\n"),
            (
                "crates/z/src/lib.rs",
                "mod one { use x::a; use y::a; pub fn qualified() { a::b::c(); } }\nmod two { use x::a::b::c; use y::a::b::c; pub fn bare() { c(); } }\n",
            ),
        ],
    );
    for caller in ["qualified", "bare"] {
        let answer = f.find(&f.repo, &["callees", caller]);
        let rows = answer["data"]["results"].as_array().expect("callees");
        let mut paths: Vec<_> = rows
            .iter()
            .map(|row| row["path"].as_str().unwrap())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            ["crates/x/src/a/b.rs", "crates/y/src/a/b.rs"],
            "{answer}"
        );
        assert!(
            rows.iter().all(|row| row["confidence"] == "medium"),
            "{answer}"
        );
    }
}

#[test]
fn real_iso_branch_queries_see_calls_between_changed_and_unchanged_files() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-branch",
        &[
            (
                "src/a.rs",
                "pub fn stays_fn() {}\npub fn gone_fn() {}\npub fn old_name_fn() {}\npub fn extra_fn() {\n    top_fn();\n}\n",
            ),
            ("src/fixed.rs", "pub fn target_fn() {}\n"),
            (
                "src/user.rs",
                "pub fn keeps_calling() {\n    stays_fn();\n    gone_fn();\n    old_name_fn();\n}\n",
            ),
            ("src/caller.rs", "pub fn middle_fn() {}\n"),
            ("src/top.rs", "pub fn top_fn() {\n    middle_fn();\n}\n"),
        ],
    );
    let wt = f.root.join("wt");
    // A full clone, not a linked worktree: ad-hoc indexing names no project, so a
    // worktree file cannot verify against a known folder. The branch content is the same.
    git(
        &f.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "-q",
            f.repo.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    git(&wt, &["checkout", "-q", "-b", "side"]);
    write(
        &wt,
        &[
            (
                "src/a.rs",
                "pub fn stays_fn() {}\npub fn new_name_fn() {}\n",
            ),
            (
                "src/caller.rs",
                "pub fn middle_fn() {\n    target_fn();\n}\n",
            ),
        ],
    );
    git(&wt, &["commit", "-q", "-am", "branch"]);
    f.build(&wt, Some("s1"));
    let find = |sub: &str, name: &str| f.find(&wt, &[sub, name, "--space=s1"]);

    // A changed file calls an unchanged definition, and the chain goes on into
    // an unchanged file.
    let callers = find("callers", "target_fn");
    assert_eq!(names(&callers), ["middle_fn"], "{callers}");
    let impact = find("impact", "target_fn");
    let mut reached = names(&impact);
    reached.sort();
    assert_eq!(reached, ["middle_fn", "top_fn"], "{impact}");
    // The stale base row of the removed extra_fn -> top_fn call must not mark
    // the answer: nothing lies beyond the two levels anymore.
    assert_eq!(impact["partial"], false, "{impact}");
    let callees = find("callees", "middle_fn");
    assert_eq!(names(&callees), ["target_fn"], "{callees}");
    // An unchanged file calls a definition of a changed file.
    let stays = find("callers", "stays_fn");
    assert_eq!(names(&stays), ["keeps_calling"], "{stays}");
    assert_eq!(stays["data"]["results"][0]["source"], "base", "{stays}");
    assert!(stays.get("unresolved").is_none(), "{stays}");

    // Deleted and renamed definitions are not reported as called: the sites
    // that still use the old names are listed as unresolved.
    for name in ["gone_fn", "old_name_fn"] {
        let answer = find("callers", name);
        assert_eq!(names(&answer), Vec::<String>::new(), "{answer}");
        assert_eq!(answer["unresolved"]["count"], 1, "{answer}");
        let site = answer["unresolved"]["sites"][0]
            .as_str()
            .unwrap_or_default();
        assert!(site.starts_with("src/user.rs:"), "{answer}");
        incomplete_with(&answer, "unresolved");
    }

    // Definitions of unchanged files are listed once.
    let symbol = find("symbol", "top_fn");
    assert_eq!(names(&symbol), ["top_fn"], "{symbol}");
    assert_eq!(symbol["partial"], false, "{symbol}");
}

#[test]
fn real_iso_cut_and_unchecked_answers_say_so() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-cut",
        &[
            ("src/a.rs", "pub fn lvl_zero() {}\n"),
            ("src/b.rs", "pub fn lvl_one() {\n    lvl_zero();\n}\n"),
            ("src/c.rs", "pub fn lvl_two() {\n    lvl_one();\n}\n"),
            ("src/d.rs", "pub fn lvl_three() {\n    lvl_two();\n}\n"),
        ],
    );

    let whole = f.find(&f.repo, &["files", "src/"]);
    assert_eq!(whole["partial"], false, "{whole}");
    assert!(whole.get("notice").is_none(), "{whole}");

    // A starved host: git does not answer within the time limit.
    let slow = f.git_shim("exec sleep 300");
    for sub in [
        ["files", "src/"],
        ["text", "lvl_zero"],
        ["callers", "lvl_zero"],
    ] {
        let cut = f.find_with(&f.repo, &[sub[0], sub[1], "--byte-budget=512"], &slow);
        assert!(!names(&cut).is_empty(), "nothing returned: {cut}");
        incomplete_with(&cut, "cut after");
    }

    // The index is read by nearness when git is late: the answer says how much it holds.
    let cut = f.find_with(&f.repo, &["refs", "lvl_zero"], &slow);
    assert!(names(&cut).contains(&"lvl_zero".to_owned()), "{cut}");
    incomplete_with(&cut, "of about 1, narrow it with --path or --kind");

    // `--path` and `--kind` narrow an answer.
    let narrow = f.find(&f.repo, &["symbol", "lvl_one", "--path=src/b.rs"]);
    assert_eq!(names(&narrow), ["lvl_one"], "{narrow}");
    for other in ["--path=src/a.rs", "--path=sr", "--kind=type"] {
        let none = f.find(&f.repo, &["symbol", "lvl_one", other]);
        assert_eq!(names(&none), Vec::<String>::new(), "{other}: {none}");
    }
    let calls = f.find(&f.repo, &["refs", "lvl_zero", "--path=src", "--kind=call"]);
    assert_eq!(names(&calls), ["lvl_zero"], "{calls}");

    // git fails: the uncommitted call is not seen, and the answer says so.
    write(
        &f.repo,
        &[("src/e.rs", "pub fn late() {\n    lvl_zero();\n}\n")],
    );
    let broken = f.git_shim("exit 128");
    let unchecked = f.find_with(&f.repo, &["callers", "lvl_zero"], &broken);
    incomplete_with(&unchecked, "git status");

    // More pages, and a chain deeper than impact follows.
    let page = f.find(&f.repo, &["files", "src/", "--byte-budget=600"]);
    if page["next_cursor"].is_string() {
        incomplete_with(&page, "--cursor");
    }
    let impact = f.find(&f.repo, &["impact", "lvl_zero"]);
    incomplete_with(&impact, "2 levels");
    let shallow = f.find(&f.repo, &["impact", "lvl_two"]);
    assert!(
        !shallow["notice"]
            .as_str()
            .unwrap_or_default()
            .contains("2 levels"),
        "{shallow}"
    );
}

#[test]
fn real_iso_changed_worktree_files_answer_from_the_graph_of_the_tree() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-dirty",
        &[
            ("src/leaf.rs", "pub fn old_leaf() {}\n"),
            ("src/mid.rs", "pub fn mid_fn() {\n    old_leaf();\n}\n"),
            ("src/top.rs", "pub fn top_fn() {\n    mid_fn();\n}\n"),
            ("src/user.rs", "pub fn user_fn() {\n    moved_fn();\n}\n"),
            ("src/moved.rs", "pub fn moved_fn() {}\n"),
        ],
    );
    // Uncommitted: mid_fn calls another function and gains a caller, old_leaf
    // is deleted, moved_fn moves down.
    write(
        &f.repo,
        &[
            ("src/leaf.rs", "pub fn new_leaf() {}\n"),
            (
                "src/mid.rs",
                "pub fn mid_fn() {\n    new_leaf();\n}\npub fn second_fn() {\n    mid_fn();\n}\n",
            ),
            ("src/moved.rs", "\n\npub fn moved_fn() {}\n"),
        ],
    );
    let sorted = |answer: &Value| {
        let mut all = names(answer);
        all.sort();
        all
    };

    // A changed definition: its callees, not the places that call it.
    let callees = f.find(&f.repo, &["callees", "mid_fn"]);
    assert_eq!(names(&callees), ["new_leaf"], "{callees}");
    assert_eq!(
        callees["data"]["results"][0]["path"], "src/leaf.rs",
        "{callees}"
    );
    assert_eq!(callees["data"]["results"][0]["line"], 1, "{callees}");
    // An unchanged definition that calls into a changed file.
    let into = f.find(&f.repo, &["callees", "user_fn"]);
    assert_eq!(names(&into), ["moved_fn"], "{into}");
    assert_eq!(into["data"]["results"][0]["line"], 3, "{into}");
    assert_eq!(into["partial"], false, "{into}");

    // impact goes on through the changed file.
    let impact = f.find(&f.repo, &["impact", "new_leaf"]);
    assert_eq!(
        sorted(&impact),
        ["mid_fn", "second_fn", "top_fn"],
        "{impact}"
    );
    let gone = f.find(&f.repo, &["callers", "old_leaf"]);
    assert_eq!(names(&gone), Vec::<String>::new(), "{gone}");
}

#[test]
fn library_search_says_what_it_left_out() {
    let temp = crate::ci_code_index_scratch::ScratchDir::new("find-library");
    let root = temp.path.canonicalize().expect("canonical root");
    let (data, docs) = (root.join("data"), root.join("docs"));
    for dir in [&data, &docs, &root.join("home")] {
        std::fs::create_dir_all(dir).expect("create dir");
    }
    write(
        &docs,
        &[("note.md", "# Title\n\nthe quartz marker sentence\n")],
    );
    let run = |args: &[&str]| -> Value {
        serde_json::from_str(installed_stdout(args, &root, &data).trim()).expect("library JSON")
    };
    let docs_arg = docs.to_str().unwrap();
    run(&["library", "add", "--root", docs_arg, "--id", "done"]);
    run(&["library", "index", "done"]);

    let cut = run(&["library", "find", "quartz", "--byte-budget", "4"]);
    let notice = cut["notice"].as_str().unwrap_or_default();
    assert!(
        notice.contains("INCOMPLETE") && notice.contains("--byte-budget"),
        "{cut}"
    );

    let more = root.join("more");
    write(&more, &[("other.md", "quartz again\n")]);
    run(&[
        "library",
        "add",
        "--root",
        more.to_str().unwrap(),
        "--id",
        "later",
    ]);
    let skipped = run(&["library", "find", "quartz"]);
    let notice = skipped["notice"].as_str().unwrap_or_default();
    assert!(
        notice.contains("later") && notice.contains("wefton library index"),
        "{skipped}"
    );
}

#[test]
fn real_iso_calls_through_crate_paths_and_renamed_imports_are_resolved() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-paths",
        &[
            (
                "crates/store-one/src/schema.rs",
                "pub fn set_meta() {}\npub fn digest() {}\npub fn open_db() {}\n",
            ),
            (
                "crates/store-one/src/lib.rs",
                "pub mod limits;\npub mod launch;\npub mod schema;\npub mod digest_of;\npub use digest_of::digest_of;\n\
                 pub use schema::digest;\n\
                 pub fn inside() {\n    crate::schema::set_meta();\n}\n",
            ),
            (
                "crates/store-one/src/digest_of.rs",
                "pub fn digest_of() {}\n",
            ),
            (
                "crates/store-one/src/limits.rs",
                "pub struct Limits;\nimpl Limits {\n    pub fn standard() {}\n}\n",
            ),
            (
                "crates/store-one/src/launch.rs",
                "pub use crate::limits::Limits;\npub fn start() {\n    super::launch::Limits::standard();\n}\n",
            ),
            (
                "crates/app/tests/uses.rs",
                "fn from_a_test() {\n    demo_store_one::digest_of();\n}\n",
            ),
            (
                "crates/other/src/schema.rs",
                "pub fn set_meta() {}\npub fn open_db() {}\n",
            ),
            (
                "crates/app/src/lib.rs",
                "use demo_store_one::schema;\nuse demo_store_one::schema::open_db as connect;\n\n\
                 pub fn whole_path() {\n    demo_store_one::schema::set_meta();\n}\n\
                 pub fn re_exported() {\n    demo_store_one::digest();\n}\n\
                 pub fn by_module() {\n    schema::set_meta();\n}\n\
                 pub fn renamed() {\n    connect();\n}\n\
                 pub fn unknown_crate() {\n    serde_json::digest();\n}\n",
            ),
        ],
    );
    let callers = |name: &str| {
        let answer = f.find(&f.repo, &["callers", name]);
        let mut found = names(&answer);
        found.sort();
        (found, answer)
    };
    let (found, answer) = callers("set_meta");
    assert_eq!(found, ["by_module", "inside", "whole_path"], "{answer}");
    assert!(
        answer.get("unresolved_count").is_none_or(|n| n == 0),
        "{answer}"
    );
    let (found, answer) = callers("digest");
    assert_eq!(found, ["re_exported"], "{answer}");
    let (found, answer) = callers("open_db");
    assert_eq!(found, ["renamed"], "{answer}");
    let (found, answer) = callers("standard");
    assert_eq!(found, ["start"], "{answer}");
    let (found, answer) = callers("digest_of");
    assert_eq!(found, ["from_a_test"], "{answer}");
}

#[test]
fn real_iso_git_status_is_refreshed_once_and_still_sees_every_change() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-status",
        &[
            ("src/a.rs", "pub fn base_fn() {}\n"),
            ("src/b.rs", "pub fn user() {\n    base_fn();\n}\n"),
        ],
    );
    let index = f.repo.join(".git/index");
    let persons = || {
        (
            std::fs::read(&index).expect("index"),
            std::fs::metadata(&index)
                .and_then(|m| m.modified())
                .expect("time"),
        )
    };
    // Out-of-date stat data, as after a checkout: the same content, a new time.
    write(&f.repo, &[("src/a.rs", "pub fn base_fn() {}\n")]);
    let before = persons();
    let kept = || {
        std::fs::read_dir(f.data.join("index/demo"))
            .expect("index dir")
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "index"))
            .count()
    };
    let callers = || {
        let mut found = names(&f.find(&f.repo, &["callers", "base_fn"]));
        found.sort();
        found
    };
    assert_eq!(callers(), ["user"]);
    assert_eq!(kept(), 1);
    assert_eq!(
        before,
        persons(),
        "a query must not write the person's index"
    );

    // An edit, an added file and a staged change after the copy was taken are all seen.
    write(
        &f.repo,
        &[(
            "src/b.rs",
            "pub fn user() {}\npub fn second() {\n    base_fn();\n}\n",
        )],
    );
    assert_eq!(callers(), ["second"]);
    write(
        &f.repo,
        &[("src/c.rs", "pub fn third() {\n    base_fn();\n}\n")],
    );
    assert_eq!(callers(), ["second", "third"]);
    git(&f.repo, &["add", "src/c.rs"]);
    std::fs::remove_file(f.repo.join("src/c.rs")).expect("remove");
    assert_eq!(callers(), ["second"]);
    assert_eq!(kept(), 1);
}

#[test]
fn real_iso_a_derived_method_is_not_reported_as_an_unresolved_call() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-derived",
        &[
            (
                "crates/a/src/lib.rs",
                "pub struct Store;\nimpl Default for Store {\n    fn default() -> Self {\n        Store\n    }\n}\n",
            ),
            (
                "crates/b/src/lib.rs",
                "pub mod support;\n\
                 pub fn make() {\n    let _ = crate::support::Store::default();\n}\n",
            ),
            (
                "crates/b/src/support.rs",
                "#[derive(Default)]\npub struct Store;\n",
            ),
        ],
    );
    let answer = f.find(&f.repo, &["refs", "default"]);
    // No unresolved section at all: a zero count is not emitted.
    assert!(answer.get("unresolved").is_none(), "{answer}");
}

#[test]
fn real_iso_deleted_name_import_sites_are_unresolved() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-import-gone",
        &[
            ("src/a.rs", "pub fn gone_fn() {}\n"),
            (
                "src/user.rs",
                "use crate::gone_fn;\npub fn keeps_calling() {\n    gone_fn();\n}\n",
            ),
        ],
    );
    let wt = f.root.join("wt");
    // A full clone, not a linked worktree: ad-hoc indexing names no project, so a
    // worktree file cannot verify against a known folder. The branch content is the same.
    git(
        &f.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "-q",
            f.repo.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    git(&wt, &["checkout", "-q", "-b", "side"]);
    write(&wt, &[("src/a.rs", "pub fn stays_fn() {}\n")]);
    git(&wt, &["commit", "-q", "-am", "branch"]);
    f.build(&wt, Some("s1"));
    let answer = f.find(&wt, &["callers", "gone_fn", "--space=s1"]);
    assert_eq!(names(&answer), Vec::<String>::new(), "{answer}");
    assert_eq!(answer["unresolved"]["count"], 2, "{answer}");
    let sites = answer["unresolved"]["sites"].as_array().expect("sites");
    assert!(
        sites
            .iter()
            .any(|s| s.as_str().unwrap_or_default().contains("crate::gone_fn")),
        "{answer}"
    );
    assert!(
        sites
            .iter()
            .any(|s| s.as_str().unwrap_or_default().ends_with(" gone_fn")),
        "{answer}"
    );
    incomplete_with(&answer, "unresolved");
}

#[test]
fn real_iso_branch_behind_overlay_says_to_rebuild_space() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture("find-behind", &[("src/a.rs", "pub fn target_fn() {}\n")]);
    let wt = f.root.join("wt");
    // A full clone, not a linked worktree: ad-hoc indexing names no project, so a
    // worktree file cannot verify against a known folder. The branch content is the same.
    git(
        &f.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "clone",
            "-q",
            f.repo.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    git(&wt, &["checkout", "-q", "-b", "side"]);
    write(
        &wt,
        &[("src/a.rs", "pub fn target_fn() {}\npub fn extra_fn() {}\n")],
    );
    git(&wt, &["commit", "-q", "-am", "branch"]);
    f.build(&wt, Some("s1"));
    write(
        &f.repo,
        &[("src/a.rs", "pub fn target_fn() {}\npub fn main_fn() {}\n")],
    );
    git(&f.repo, &["commit", "-q", "-am", "main moves"]);
    // The clone's main follows the project's, as a linked worktree's would.
    git(
        &wt,
        &[
            "-c",
            "protocol.file.allow=always",
            "fetch",
            "-q",
            "origin",
            "main:main",
        ],
    );
    f.build(&f.repo, None);
    let answer = f.find(&wt, &["callers", "target_fn", "--space=s1"]);
    incomplete_with(&answer, "newer than the branch");
}

#[test]
fn real_iso_broken_changed_file_is_unscanned_not_silent() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let f = fixture(
        "find-broken-live",
        &[
            ("src/a.rs", "pub fn target_fn() {}\n"),
            (
                "src/user.rs",
                "pub fn keeps_calling() {\n    target_fn();\n}\n",
            ),
            ("src/ok.rs", "pub fn other() {}\n"),
        ],
    );
    write(
        &f.repo,
        &[
            (
                "src/user.rs",
                "pub fn keeps_calling() {\n<<<<<<< HEAD\n    target_fn();\n=======\n}\n",
            ),
            ("src/ok.rs", "pub fn other() {\n    target_fn();\n}\n"),
        ],
    );
    let answer = f.find(&f.repo, &["callers", "target_fn"]);
    let unscanned = answer["unscanned_paths"].as_array().expect("unscanned");
    assert!(unscanned.iter().any(|p| p == "src/user.rs"), "{answer}");
    assert_eq!(answer["partial"], true, "{answer}");
    assert!(
        answer["notice"]
            .as_str()
            .unwrap_or_default()
            .contains("not everything was checked"),
        "{answer}"
    );
    // The valid changed file still answers: no over-marking.
    assert_eq!(names(&answer), ["other"], "{answer}");
}

#[test]
fn real_iso_find_callers_includes_definition_and_first_call_within_one_answer() {
    assert!(
        crate::bwrap_probe::available(),
        "index build needs bubblewrap"
    );
    let f = fixture(
        "caller-evidence",
        &[
            (
                "lib.py",
                "def normalize(text):\n    return text.strip()\n\ndef words(text):\n    text = normalize(text)\n    return split(text)\n\ndef split(text):\n    return text.split()\n",
            ),
            (
                "_vendor/tools.py",
                "def foreign(text):\n    return normalize(text)\n",
            ),
            ("target/debug/build/tmp.rs", "fn unrelated() {}\n"),
            ("src/target/mod.rs", "fn ordinary_source() {}\n"),
        ],
    );
    let answer = f.find(&f.repo, &["callers", "normalize"]);
    assert_eq!(names(&answer), ["words"], "{answer}");
    assert_eq!(answer["data"]["defined_at"], "lib.py:1", "{answer}");
    assert_eq!(answer["omitted"], serde_json::json!(["generated/vendor"]));
    let row = &answer["data"]["results"][0];
    assert_eq!(row["line"], 4);
    assert_eq!(row["site"], 5);
    assert_eq!(row["call"], "text = normalize(text)\nreturn split(text)");
    let json = f.find(&f.repo, &["callers", "normalize", "--json"]);
    assert_eq!(json["data"]["results"][0]["snippet"], "def words(text):");
    assert_eq!(json["data"]["results"][0]["defined_at"], "lib.py:1");
    assert!(answer.to_string().len() < json.to_string().len());
    assert_eq!(
        names(&f.find(&f.repo, &["symbol", "ordinary_source"])),
        ["ordinary_source"]
    );

    write(
        &f.repo,
        &[(
            "lib.py",
            "def normalize(text):\n    return text\n\ndef current(text):\n    return normalize(text)\n\ndef next_fn():\n    return 0\n",
        )],
    );
    let live = f.find(&f.repo, &["callers", "normalize"]);
    assert_eq!(names(&live), ["current"], "{live}");
    assert_eq!(live["data"]["results"][0]["source"], "live");
    assert_eq!(live["data"]["results"][0]["call"], "return normalize(text)");
}

#[test]
fn real_iso_find_callers_distinguishes_namesakes_tests_and_repeat_calls() {
    assert!(
        crate::bwrap_probe::available(),
        "index build needs bubblewrap"
    );
    let f = fixture(
        "caller-namesakes",
        &[
            (
                "a.rs",
                "fn run() {}\nfn first() {\n    run();\n    run();\n}\n#[test]\nfn checks() { run(); }\n",
            ),
            ("b.rs", "fn run() {}\nfn other() { run(); }\n"),
        ],
    );
    let short = f.find(&f.repo, &["callers", "run"]);
    let data = &short["data"];
    assert_eq!(names(&short), ["first", "checks", "other"], "{short}");
    assert_eq!(short["notice"], "All 3 indexed callers in scope");
    assert_eq!(data["results"][0]["site"], 3);
    assert_eq!(data["results"][0]["call"], "run();");
    assert_eq!(data["results"][1]["test"], true);
    assert_eq!(data["confidence"], "high");
    assert_eq!(data["source"], "base");
    for row in data["results"].as_array().unwrap() {
        let id = row["def"].as_u64().unwrap().to_string();
        assert_eq!(
            data["definitions"][&id],
            format!("{}:1", row["path"].as_str().unwrap())
        );
    }
    let full = f.find(&f.repo, &["callers", "run", "--json"]);
    assert_eq!(full["data"]["results"][0]["call"], "run();");
    assert_eq!(full["data"]["results"][2]["defined_at"], "b.rs:1");
}

#[test]
fn real_iso_agentease_dropped_definitions_search_the_indexed_revision() {
    eprintln!("agentease program {}", env!("CARGO_BIN_EXE_wefton"));
    // Unresolved calls consume reference space without an edge allowance.
    let body = format!(
        "fn dense(){{\n{}}}\nfn needle(){{}}\n",
        "z();\n".repeat(1500)
    );
    let f = fixture(
        "dropped-graph",
        &[
            ("lib.rs", &body),
            ("target/debug/gen.rs", "fn needle(){}\n"),
        ],
    );
    write(&f.repo, &[("lib.rs", "fn later(){}\n")]);
    git(&f.repo, &["commit", "-qam", "later"]);
    let args = [
        "find",
        "refs",
        "needle",
        "--repo=demo",
        "--repo-root",
        f.repo.to_str().unwrap(),
    ];
    let out = installed_stdout(&args, &f.root, &f.data);
    eprintln!("agentease fallback {} bytes", out.len());
    let page: Value = serde_json::from_str(&out).unwrap();
    assert_ne!(page["index_commit"], page["branch_commit"], "{page}");
    assert_eq!(page["partial"], true, "{page}");
    assert!(
        page["notice"]
            .as_str()
            .unwrap()
            .contains("text search instead"),
        "{page}"
    );
    let rows = page["data"]["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{page}");
    assert_eq!(rows[0]["line"], 1503);
    assert!(out.len() <= 333 + 200, "{out}");
    assert_eq!(rows[0]["kind"], "text");
    assert!(rows[0]["snippet"].as_str().unwrap().contains("fn needle"));
    let live = f.find(&f.repo, &["symbol", "later"]);
    assert_eq!(live["data"]["results"][0]["source"], "live", "{live}");
}

#[test]
fn agentease_bare_find_names_refs() {
    let dir = tempfile::tempdir().unwrap();
    let out = isolated_command(dir.path(), &dir.path().join("data"))
        .args(["find", "_urlsplit"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let msg = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("agentease bare {} bytes", msg.len());
    assert_eq!(msg.lines().count(), 1, "{msg}");
    assert!(msg.contains("wefton find refs _urlsplit"), "{msg}");
}

#[test]
fn real_iso_agentease_refs_name_enclosing_function() {
    let f = fixture(
        "refs-owner",
        &[(
            "lib.py",
            "def _urlsplit(s):\n    return s\ndef parse_url(s):\n    return _urlsplit(s)\n",
        )],
    );
    let page = f.find(&f.repo, &["refs", "_urlsplit"]);
    eprintln!("agentease refs {} bytes", page.to_string().len() + 1);
    let row = &page["data"]["results"][0];
    assert_eq!(row["line"], 4, "{page}");
    assert!(
        row["function"]
            .as_str()
            .is_some_and(|s| s.ends_with("parse_url")),
        "{page}"
    );
    write(
        &f.repo,
        &[("lib.py", "def edited(s):\n    return _urlsplit(s)\n")],
    );
    let live = f.find(&f.repo, &["refs", "_urlsplit"]);
    let row = &live["data"]["results"][0];
    assert_eq!(row["source"], "live", "{live}");
    assert!(
        row["function"]
            .as_str()
            .is_some_and(|s| s.ends_with("edited")),
        "{live}"
    );
}

#[test]
fn real_iso_agentease_changed_caches_are_counted() {
    let f = fixture("cache-count", &[("src/main.rs", "fn main() {}\n")]);
    write(
        &f.repo,
        &[
            ("target/debug/build/log", "generated"),
            ("src/__pycache__/test.pyc", "bytes"),
            ("src/target/mod.rs", "fn work() {}\n"),
        ],
    );
    let page = f.find(&f.repo, &["files", "main.rs"]);
    eprintln!("agentease cache {} bytes", page.to_string().len() + 1);
    assert_eq!(page["cache_count"], 2, "{page}");
    assert_eq!(
        page["stale_paths"],
        serde_json::json!(["src/target/mod.rs"]),
        "{page}"
    );
}

#[test]
fn real_iso_unsupported_language_names_text_search() {
    let f = fixture(
        "unsupported",
        &[
            (
                "lib.rb",
                "def greeting
end
",
            ),
            (
                "lib.rs",
                "fn welcome() {}
",
            ),
        ],
    );
    let missing = f.find(&f.repo, &["symbol", "greeting", "--path", "lib.rb"]);
    incomplete_with(&missing, "unsupported");
    assert!(missing["notice"].as_str().unwrap().contains("find text"));
    let found = f.find(&f.repo, &["symbol", "welcome", "--path", "lib.rs"]);
    assert!(names(&found).contains(&"welcome".to_owned()));
}
