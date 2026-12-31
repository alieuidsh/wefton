use super::*;
use crate::test_scratch::Scratch;
use std::os::unix::fs::PermissionsExt;

fn run(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn seat(name: &str) -> (Scratch, Scratch) {
    let root = Scratch::new(name).unwrap();
    run(&root, &["init", "-q"]);
    fs::write(root.join(".mcp.json"), "{}\n").unwrap();
    fs::write(root.join("opencode.json"), "{}\n").unwrap();
    fs::write(root.join("notes.txt"), "hi\n").unwrap();
    run(&root, &["add", "-A"]);
    run(&root, &["commit", "-qm", "init"]);
    (root, Scratch::new(&format!("{name}-data")).unwrap())
}

fn flags(root: &Path) -> String {
    run(root, &["ls-files", "-v"])
}

fn hidden() -> BTreeSet<&'static str> {
    [".mcp.json", "opencode.json"].into()
}

#[test]
fn marks_last_as_long_as_the_sandbox_and_a_persons_mark_stays() {
    let (root, data) = seat("marks-life");
    run(&root, &["update-index", "--skip-worktree", "opencode.json"]);
    let marks = SeatMarks::set(&data, &root, &hidden()).unwrap();
    assert!(flags(&root).contains("S .mcp.json"));
    assert!(flags(&root).contains("H notes.txt"));
    // An emptied hidden file is not committed.
    fs::write(root.join(".mcp.json"), "").unwrap();
    fs::write(root.join("notes.txt"), "new\n").unwrap();
    run(&root, &["add", "-A"]);
    run(&root, &["commit", "-qm", "turn"]);
    assert_eq!(run(&root, &["show", "HEAD:.mcp.json"]), "{}\n");
    let second = SeatMarks::set(&data, &root, &hidden()).unwrap();
    drop(marks);
    assert!(
        flags(&root).contains("S .mcp.json"),
        "another sandbox still holds it"
    );
    drop(second);
    assert!(flags(&root).contains("H .mcp.json"), "{}", flags(&root));
    assert!(
        flags(&root).contains("S opencode.json"),
        "the person's mark"
    );
}

#[test]
fn marks_of_a_lost_end_are_taken_back_at_recovery_and_at_the_next_start() {
    for next_start in [false, true] {
        let (root, data) = seat("marks-lost");
        let marks = SeatMarks::set(&data, &root, &hidden()).unwrap();
        // A sandbox that still runs keeps its marks.
        take_back_lost(&data);
        assert!(flags(&root).contains("S .mcp.json"));
        // As if the process had been ended hard: the kernel drops its lock, nothing is
        // given back.
        marks.hold.unlock().unwrap();
        std::mem::forget(marks);
        assert!(flags(&root).contains("S .mcp.json"));
        if next_start {
            drop(SeatMarks::set(&data, &root, &BTreeSet::new()).unwrap());
        } else {
            take_back_lost(&data);
        }
        assert!(
            flags(&root).contains("H .mcp.json"),
            "{next_start}: {}",
            flags(&root)
        );
    }
}

#[test]
fn an_end_between_the_record_and_the_marks_leaves_nothing_behind() {
    let (root, data) = seat("marks-half");
    let marks = SeatMarks::set(&data, &root, &hidden()).unwrap();
    // The record names both files, but only one mark was set.
    run(&root, &["update-index", "--no-skip-worktree", ".mcp.json"]);
    marks.hold.unlock().unwrap();
    std::mem::forget(marks);
    take_back_lost(&data);
    assert!(!flags(&root).contains("S "), "{}", flags(&root));
    let left = fs::read_dir(data.join(FOLDER)).unwrap().count();
    assert_eq!(left, 1, "only the gate stays");
}

#[test]
fn a_failed_start_leaves_a_record_only_of_the_marks_that_hold() {
    // The record is still written before the first
    // mark (a lost end takes back exactly what is there), but a start
    // that fails cuts it back to the marks that hold: nothing is promised
    // that is not there.
    let (root, data) = seat("marks-order");
    // Git cannot write the index now, so no mark is set.
    let lock = root.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    assert!(SeatMarks::set(&data, &root, &hidden()).is_err());
    let recorded = fs::read_dir(data.join(FOLDER))
        .unwrap()
        .flatten()
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .collect::<Vec<_>>();
    assert!(
        !recorded.iter().any(|text| text.contains(".mcp.json")),
        "no mark holds, so none is on record: {recorded:?}"
    );
    fs::remove_file(lock).unwrap();
    take_back_lost(&data);
    assert!(!flags(&root).contains("S "), "{}", flags(&root));
}

// A failed start that sets nothing leaves no record file at
// all: nothing holds, so nothing stays on record.
#[test]
fn a_failed_start_that_sets_nothing_leaves_no_record() {
    let (root, data) = seat("marks-no-record");
    // Git cannot write the index now, so no mark is set.
    let lock = root.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    assert!(SeatMarks::set(&data, &root, &hidden()).is_err());
    let name = crate::project_view::hex(root.as_os_str().as_encoded_bytes());
    assert!(
        !data.join(FOLDER).join(name).exists(),
        "no mark holds, so no record stays"
    );
    fs::remove_file(lock).unwrap();
    take_back_lost(&data);
    assert!(!flags(&root).contains("S "), "{}", flags(&root));
}

// A hidden file git ignores needs no mark: it is
// never handed to `git add -N`, and the tracked files mark all the same.
#[test]
fn gitignored_hidden_files_need_no_mark_and_tracked_files_still_mark() {
    let (root, data) = seat("marks-ignored");
    fs::create_dir(root.join("local")).unwrap();
    fs::write(root.join("local/secret.txt"), "key\n").unwrap();
    fs::write(root.join(".gitignore"), "local/\n").unwrap();
    let mut hiding = hidden();
    hiding.insert("local/secret.txt");
    {
        let _marks = SeatMarks::set(&data, &root, &hiding).unwrap();
        let shown = flags(&root);
        assert!(shown.contains("S .mcp.json"), "{shown}");
        assert!(shown.contains("S opencode.json"), "{shown}");
        assert!(!shown.contains("secret.txt"), "{shown}");
        assert!(!run(&root, &["ls-files"]).contains("secret.txt"));
        let name = crate::project_view::hex(root.as_os_str().as_encoded_bytes());
        let record = fs::read_to_string(data.join(FOLDER).join(name)).unwrap();
        assert!(!record.contains("secret.txt"), "{record:?}");
    }
    let shown = flags(&root);
    assert!(!shown.contains("S "), "{shown}");
    assert_eq!(fs::read(root.join("local/secret.txt")).unwrap(), b"key\n");
}

// Tracked hidden files get their mark even when an
// intent entry fails, and the record names only the marks that hold.
#[test]
fn tracked_marks_hold_when_an_intent_entry_fails() {
    let (root, data) = seat("marks-partial");
    fs::write(root.join("innocent.txt"), "key\n").unwrap();
    let mut hiding = hidden();
    hiding.insert("innocent.txt");
    hiding.insert("ghost.txt");
    let Err(error) = SeatMarks::set(&data, &root, &hiding) else {
        panic!("a bad intent entry fails the start");
    };
    assert!(error.to_string().contains("ghost.txt"), "{error}");
    let shown = flags(&root);
    assert!(shown.contains("S .mcp.json"), "{shown}");
    assert!(shown.contains("S innocent.txt"), "{shown}");
    assert!(!shown.contains("ghost"), "{shown}");
    let name = crate::project_view::hex(root.as_os_str().as_encoded_bytes());
    let record = fs::read_to_string(data.join(FOLDER).join(name)).unwrap();
    for part in [".mcp.json", "opencode.json", "innocent.txt"] {
        assert!(record.contains(part), "{record:?}");
    }
    assert!(!record.contains("ghost"), "{record:?}");
    // A later take-back cleans exactly what this call set.
    take_back_lost(&data);
    let shown = flags(&root);
    assert!(!shown.contains("S "), "{shown}");
    let status = run(&root, &["status", "--porcelain"]);
    assert!(
        status.lines().any(|line| line == "?? innocent.txt"),
        "{status}"
    );
    let left = fs::read_dir(data.join(FOLDER)).unwrap().count();
    assert_eq!(left, 1, "only the gate stays");
}

#[test]
fn the_hosts_git_runs_nothing_that_the_repository_names() {
    let (root, data) = seat("marks-hook");
    let script = format!("#!/bin/sh\n: > '{}'\n", root.join("ran-on-host").display());
    for path in [".git/hooks/post-index-change", "monitor.sh"] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let monitor = root.join("monitor.sh");
    run(
        &root,
        &["config", "core.fsmonitor", monitor.to_str().unwrap()],
    );
    fs::write(root.join("ran-on-host.before"), "").unwrap();
    drop(SeatMarks::set(&data, &root, &hidden()).unwrap());
    assert!(!root.join("ran-on-host").exists());
}

// Hidden files git does not track get intent entries,
// marked the same way, so the agent's git skips their masks instead of
// choking on them; taking back removes the entries again.
#[test]
fn untracked_hidden_files_are_added_as_intent_and_go_back_to_untracked() {
    let (root, data) = seat("marks-intent");
    fs::write(root.join("innocent.txt"), "key\n").unwrap();
    let mut hiding = hidden();
    hiding.insert("innocent.txt");
    {
        let _marks = SeatMarks::set(&data, &root, &hiding).unwrap();
        assert!(flags(&root).contains("S innocent.txt"), "{}", flags(&root));
        // The agent's git walks past the mask: nothing is scooped in.
        fs::write(root.join("notes.txt"), "new\n").unwrap();
        run(&root, &["add", "-A"]);
        run(&root, &["commit", "-qm", "turn"]);
        let tree = run(&root, &["ls-tree", "-r", "--name-only", "HEAD"]);
        assert!(tree.lines().any(|path| path == "notes.txt"), "{tree}");
        assert!(!tree.lines().any(|path| path == "innocent.txt"), "{tree}");
    }
    let status = run(&root, &["status", "--porcelain"]);
    assert!(
        status.lines().any(|line| line == "?? innocent.txt"),
        "{status}"
    );
    assert_eq!(fs::read(root.join("innocent.txt")).unwrap(), b"key\n");
    assert!(!flags(&root).contains("S innocent.txt"));
}

#[test]
fn intent_entries_of_a_lost_end_are_taken_back() {
    let (root, data) = seat("marks-intent-lost");
    fs::write(root.join("innocent.txt"), "key\n").unwrap();
    let mut hiding = hidden();
    hiding.insert("innocent.txt");
    let marks = SeatMarks::set(&data, &root, &hiding).unwrap();
    assert!(flags(&root).contains("S innocent.txt"), "{}", flags(&root));
    marks.hold.unlock().unwrap();
    std::mem::forget(marks);
    take_back_lost(&data);
    let status = run(&root, &["status", "--porcelain"]);
    assert!(
        status.lines().any(|line| line == "?? innocent.txt"),
        "{status}"
    );
    assert_eq!(fs::read(root.join("innocent.txt")).unwrap(), b"key\n");
    let left = fs::read_dir(data.join(FOLDER)).unwrap().count();
    assert_eq!(left, 1, "only the gate stays");
}
