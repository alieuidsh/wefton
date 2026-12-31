//! S8: every child the program starts has somebody who waits for it.
//! A `std::process::Child` that is dropped without a wait stays in the
//! process table for as long as the program runs. Children are started
//! through the process port, through `wefton_process::bounded`, or as
//! `wefton_process::reap::Waited::spawn`, whose drop hands the child to
//! the owner of unreaped children. A bare `.spawn()` in production code
//! outside `crates/process` is refused unless the file is listed in
//! `xtask/child-spawns.txt` with the reason why its child is waited for on
//! every path. The list may only shrink.
//!
//! S9: a number alone never names a process. After a child was reaped, or
//! after a recorded process ended, the kernel gives its number to somebody
//! else. Signals to and waits for numbers are made in `reap.rs` (children, by
//! their kernel handle) and `proc_ref.rs` (recorded processes, compared by
//! start time) only; what is left elsewhere stands in
//! `xtask/numbered-signals.txt` with the reason why the number is still right.
//! For the same reason no type opens to a bare `Child`, and no function of
//! `crates/process` outside `reap.rs` borrows one: a `Waited` would pass by
//! its number, past its handle.

use super::data_dir_guard::{allowed, product_lines, sources, test_only_include};
use std::io::Write;
use std::path::Path;

struct Rule {
    code: &'static str,
    list: &'static str,
    /// The one crate it looks into, or all.
    only: Option<&'static str>,
    /// Crates that the rule does not look into.
    beside: &'static [&'static str],
    /// The files where this is done for everybody else.
    home: &'static [&'static str],
    hit: fn(&str) -> bool,
    what: &'static str,
    instead: &'static str,
}

const RULES: [Rule; 6] = [
    Rule {
        code: "S8",
        list: "xtask/child-spawns.txt",
        // The process layer is where children are waited for; the test kit
        // is never part of a release.
        beside: &["process", "testkit"],
        only: None,
        home: &[],
        hit: starts_bare,
        what: "bare child starts",
        instead: "start the child with wefton_process::reap::Waited::spawn",
    },
    Rule {
        code: "S9",
        list: "xtask/numbered-signals.txt",
        beside: &["testkit"],
        only: None,
        home: &[
            "crates/process/src/reap.rs",
            "crates/process/src/proc_ref.rs",
        ],
        hit: names_by_number,
        what: "signals to or waits for a bare process number",
        instead: "a number alone never names a process: use wefton_process::reap::Waited for a child and wefton_process::proc_ref::ProcRef for a recorded process",
    },
    Rule {
        code: "S9",
        list: NO_LIST,
        beside: &["testkit"],
        only: None,
        home: &[],
        hit: opens_to_a_child,
        what: "types that open to a bare Child",
        instead: "give wefton_process::reap::Waited a small method for what is needed",
    },
    Rule {
        code: "S9",
        list: NO_LIST,
        beside: &[],
        only: Some("process"),
        home: &["crates/process/src/reap.rs"],
        hit: borrows_a_child,
        what: "borrowed bare Childs",
        instead: "take &Waited and ask unreaped() before its number is used",
    },
    Rule {
        code: "S9",
        list: "xtask/group-lookups.txt",
        beside: &["testkit"],
        only: None,
        home: &["crates/process/src/group_look.rs"],
        hit: looks_by_group_number,
        what: "looks that find processes by a bare group number",
        instead: "look through a GroupKey from the root that holds its number (group_look.rs)",
    },
    Rule {
        code: "S9",
        list: NO_LIST,
        beside: &["testkit"],
        only: None,
        home: &[],
        hit: mints_proven_alive,
        what: "test-only ProvenAlive constructors outside tests",
        instead: "build ProvenAlive only in tests; production sightings come from live scans",
    },
];

/// Of these there are none, so there is no list.
const NO_LIST: &str = "xtask/no exceptions";

/// What stands before each `Child` of the standard library in the line.
fn before_child(code: &str) -> impl Iterator<Item = &str> {
    code.match_indices("Child").filter_map(|(at, word)| {
        let after = code[at + word.len()..].chars().next();
        if after.is_some_and(|next| next.is_alphanumeric() || next == '_') {
            return None;
        }
        let before = &code[..at];
        let before = before.strip_suffix("process::").unwrap_or(before);
        let before = before.strip_suffix("std::").unwrap_or(before);
        (!before.ends_with(|last: char| last.is_alphanumeric() || last == '_' || last == ':'))
            .then_some(before)
    })
}

/// `Deref`, `AsRef` and the like to a bare child: through them every function
/// that takes one gets a [`Waited`] without asking its handle.
fn opens_to_a_child(code: &str) -> bool {
    before_child(code).any(|before| {
        [
            "type Target = ",
            "AsRef<",
            "AsMut<",
            "Borrow<",
            "BorrowMut<",
        ]
        .iter()
        .any(|way| before.ends_with(way))
    })
}

fn borrows_a_child(code: &str) -> bool {
    before_child(code).any(|before| {
        let before = before.strip_suffix("mut ").unwrap_or(before);
        let named = before.trim_end();
        before.ends_with('&')
            || named.rsplit_once("&'").is_some_and(|(_, life)| {
                life.chars().all(|one| one.is_alphanumeric() || one == '_')
            })
    })
}

fn starts_bare(code: &str) -> bool {
    code.contains(".spawn()")
}

/// A number may be somebody else's by the time it is used. Asking whether a
/// number exists (`test_kill_process`) signals nobody and is left alone.
fn names_by_number(code: &str) -> bool {
    let called = |name: &str| {
        code.match_indices(name).any(|(at, _)| {
            !code[..at].ends_with(|before: char| before.is_alphanumeric() || before == '_')
        })
    };
    [
        "kill_process(",
        "kill_process_group(",
        "libc::kill(",
        "libc::killpg(",
        "waitpid(",
        "waitid(",
        "pidfd_open(",
    ]
    .into_iter()
    .any(called)
}

/// A look that finds processes by a bare group number: after the root
/// was reaped the number may be a stranger's. Proven looks take a GroupKey
/// instead of a number and are left alone.
fn looks_by_group_number(code: &str) -> bool {
    let called = |name: &str| {
        code.match_indices(name).any(|(at, _)| {
            !code[..at].ends_with(|before: char| before.is_alphanumeric() || before == '_')
        })
    };
    [
        "candidates_unproven(",
        "group_empty(",
        "group_live_empty(",
        "recorded_strays(",
        "live_group_members(",
        "unproven_members(",
        "unproven_group_names(",
        "scan_pgid(",
        "live_descendants(",
    ]
    .into_iter()
    .any(called)
}

/// The test-only way to mint proven sightings: production code must never
/// call it, not even in test-runtime builds.
fn mints_proven_alive(code: &str) -> bool {
    code.match_indices("from_test_entries(").any(|(at, _)| {
        !code[..at].ends_with(|before: char| before.is_alphanumeric() || before == '_')
    })
}

fn scan_file(text: &str, hit: fn(&str) -> bool) -> Vec<usize> {
    product_lines(text)
        .into_iter()
        .filter(|(_, code)| hit(code))
        .map(|(number, _)| number)
        .collect()
}

/// Returns the number of problems.
pub fn check(root: &Path, out: &mut dyn Write) -> usize {
    RULES.iter().map(|rule| check_rule(rule, root, out)).sum()
}

fn check_rule(rule: &Rule, root: &Path, out: &mut dyn Write) -> usize {
    let list = std::fs::read_to_string(root.join(rule.list)).unwrap_or_default();
    let mut listed = allowed(&list);
    let mut files = Vec::new();
    let crates = std::fs::read_dir(root.join("crates"));
    for folder in crates.into_iter().flatten().flatten() {
        let name = folder.file_name();
        if !rule.beside.iter().any(|beside| name == *beside)
            && rule.only.is_none_or(|only| name == only)
        {
            sources(&folder.path().join("src"), &mut files);
        }
    }
    files.sort();
    let mut failures = 0;
    for path in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let name = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
        let name = name.replace('\\', "/");
        if rule.home.contains(&name.as_str()) {
            continue;
        }
        let hits = scan_file(&text, rule.hit);
        let limit = listed.remove(name.as_str()).unwrap_or(0);
        if hits.len() == limit {
            continue;
        }
        let crate_src = path
            .ancestors()
            .find(|ancestor| ancestor.file_name().is_some_and(|name| name == "src"))
            .unwrap_or(Path::new("."));
        if limit == 0 && test_only_include(path, crate_src) {
            continue;
        }
        failures += 1;
        let _ = writeln!(
            out,
            "FAIL check-src {name}:{} {} {} {}, {limit} listed: {}, or keep {} exact when one went away (lines {hits:?})",
            hits.first().copied().unwrap_or(1),
            rule.code,
            hits.len(),
            rule.what,
            rule.instead,
            rule.list,
        );
    }
    for name in listed.keys() {
        failures += 1;
        let _ = writeln!(
            out,
            "FAIL check-src {name}:1 {} listed in {} but not there",
            rule.code, rule.list
        );
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_starts_are_counted() {
        let text = "fn a() {\n    let c = command.spawn()?;\n    // x.spawn()\n    Waited::spawn(&mut command);\n    std::thread::Builder::new().spawn(move || {});\n}\n#[cfg(test)]\nmod tests {\n    fn b() { c.spawn(); }\n}\n";
        assert_eq!(scan_file(text, starts_bare), vec![2]);
    }

    #[test]
    fn numbers_are_counted_and_handles_are_not() {
        for (code, hit) in [
            ("rustix::process::kill_process(pid, Signal::KILL)", true),
            ("libc::kill(-group, libc::SIGKILL)", true),
            ("waitid(WaitId::Pid(pid), flags)", true),
            ("test_kill_process(pid)", false),
            ("pidfd_send_signal(&fd, signal)", false),
            ("child.kill_group()", false),
        ] {
            assert_eq!(names_by_number(code), hit, "{code}");
        }
    }

    #[test]
    fn a_way_to_a_bare_child_is_found() {
        for (code, opens, borrows) in [
            ("    type Target = Child;", true, false),
            ("    type Target = std::process::Child;", true, false),
            ("impl AsRef<std::process::Child> for Waited {", true, false),
            ("    type Target = ChildGuard;", false, false),
            ("fn a(child: &Child) {", false, true),
            ("    child: &mut std::process::Child,", false, true),
            (
                "    child: Option<&'a mut std::process::Child>,",
                false,
                true,
            ),
            (
                "fn of_new(child: std::process::Child) -> Self {",
                false,
                false,
            ),
            (
                "fn b(child: &mut crate::reap::Waited, out: &mut ChildStdout)",
                false,
                false,
            ),
            ("    KillScope::Child,", false, false),
        ] {
            assert_eq!(opens_to_a_child(code), opens, "{code}");
            assert_eq!(borrows_a_child(code), borrows, "{code}");
        }
    }

    #[test]
    fn group_number_looks_are_counted_and_proven_ones_are_not() {
        for (code, hit) in [
            ("let listed = candidates_unproven(proc, pgid)?;", true),
            (
                "if matches!(group_look::group_empty(key), Ok(true)) {",
                true,
            ),
            ("match recorded_strays(root, start) {", true),
            ("fn live_group_members(pgid: u32) -> ", true),
            (
                "let names = unproven_group_names(proc, pid, &set, root)?;",
                true,
            ),
            ("let scan = scan_pgid(&group)?;", true),
            ("let live = live_descendants(&tree)?;", true),
            (
                "let listed = candidates(proc, &GroupKey::from_alive(&alive))?;",
                false,
            ),
            ("let found = proven_members(proc, pid, &set, &key)?;", false),
            ("let left = left_behind(&alive)?;", false),
            ("let rec = record_for(&alive)?;", false),
        ] {
            assert_eq!(looks_by_group_number(code), hit, "{code}");
        }
    }

    #[test]
    fn proven_minting_is_found() {
        assert!(mints_proven_alive(
            "let prior = ProvenAlive::from_test_entries(map);"
        ));
        assert!(!mints_proven_alive("let prior = ProvenAlive::empty();"));
        assert!(!mints_proven_alive(
            "let alive = ProvenAlive::from_scan(map);"
        ));
        assert!(!mints_proven_alive(
            "let left = ProvenAlive::from_leftovers(&leftovers);"
        ));
    }

    #[test]
    fn a_file_is_listed_exactly() {
        let root = std::env::temp_dir().join(format!("xtask-child-guard-{}", std::process::id()));
        let src = root.join("crates/a/src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(root.join("xtask")).unwrap();
        std::fs::write(src.join("lib.rs"), "fn a() {\n    c.spawn();\n}\n").unwrap();
        let problems = |list: &str| {
            std::fs::write(root.join("xtask/child-spawns.txt"), list).unwrap();
            check(&root, &mut Vec::new())
        };
        assert_eq!(problems(""), 1);
        assert_eq!(problems("crates/a/src/lib.rs 1 waited for\n"), 0);
        assert_eq!(problems("crates/a/src/lib.rs 2 waited for\n"), 1);
        assert_eq!(
            problems("crates/a/src/lib.rs 1 waited for\ncrates/a/src/gone.rs 1 why\n"),
            1
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
