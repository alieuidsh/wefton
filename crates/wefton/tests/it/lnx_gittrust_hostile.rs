//! Data a worker can put in its copy: odd names, huge and broken objects, links and
//! submodules in trees, borrowed objects. The host reads it within limits and says no
//! clearly.

use super::*;
use std::os::unix::ffi::OsStrExt;
use wefton_execution_ports::process::GitRunPort;
use wefton_process::worktree_git::GitRunAdapter;

fn read(copy: &Path, args: &[&str]) -> Result<(i32, Vec<u8>), WeftonError> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    GitRunAdapter
        .run_git(copy, &args, &Default::default(), None, &fresh)
        .map(|out| (out.exit_code, out.stdout))
}

fn report(f: &Fixture, worker: &str, task: &str, tip: &str) -> Result<V, WeftonError> {
    f.handles.report_task(
        task,
        &format!("agent:{worker}"),
        &[],
        &[],
        Some(&summary(task, tip)),
    )
}

fn bilingual(error: &WeftonError) -> bool {
    !error.message.is_ascii()
}

/// The filter and the limits are in force inside the sandbox git runs in.
#[test]
fn real_iso_gittrust_sandbox_has_the_filter_and_the_limits() {
    let f = Fixture::new();
    let (_, _, copy) = f.setup();
    let probe = "alias.probe=!grep -E '^Seccomp:' /proc/self/status; cat /proc/self/limits";
    let (code, out) = read(&copy, &["-c", probe, "probe"]).unwrap();
    let out = String::from_utf8_lossy(&out);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Seccomp:\t2"), "filter not loaded: {out}");
    for (name, value) in [
        ("Max address space", "4294967296"),
        ("Max file size", "4294967296"),
        ("Max cpu time", "120"),
        ("Max core file size", "0"),
    ] {
        let row = out.lines().find(|line| line.starts_with(name)).unwrap();
        assert!(row.contains(value), "{row}");
    }
}

#[test]
fn real_iso_gittrust_odd_ref_names_are_refused_or_ignored() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    let long = "l".repeat(200);
    let names: [&[u8]; 7] = [
        b"-x",
        b"--upload-pack=true",
        b"a..b",
        b"x@{1}",
        b"ctl\x01\x1b[2J",
        long.as_bytes(),
        b"not-utf8-\xff\xfe",
    ];
    let heads = copy.join(".git/refs/heads");
    let branch = std::fs::read(copy.join(".git/HEAD")).unwrap();
    for name in names {
        std::fs::write(
            heads.join(std::ffi::OsStr::from_bytes(name)),
            format!("{tip}\n"),
        )
        .unwrap();
        let mut symref = b"ref: refs/heads/".to_vec();
        symref.extend_from_slice(name);
        symref.push(b'\n');
        std::fs::write(copy.join(".git/HEAD"), symref).unwrap();
        let error = report(&f, &worker, &task, &tip).unwrap_err();
        assert!(
            !error.message.chars().any(|c| c.is_control()),
            "{:?}",
            error.message
        );
    }
    // With the assigned branch checked out again the odd names change nothing.
    std::fs::write(copy.join(".git/HEAD"), branch).unwrap();
    let reported = report(&f, &worker, &task, &tip).expect("odd ref names beside the branch");
    assert_eq!(result_text(&reported, "state"), "REPORTED");
}

#[test]
fn real_iso_gittrust_broken_and_borrowed_objects_are_refused() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let tip = head(&copy);
    // A branch that names a commit only another repository has, reached by alternates.
    let other = make_source_repo(&tempfile::tempdir_in(&f.root).unwrap().keep());
    std::fs::write(other.join("secret.txt"), "other").unwrap();
    git(&other, &["add", "-A"]);
    git(
        &other,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.test",
            "commit",
            "-qm",
            "o",
        ],
    );
    let borrowed = head(&other);
    std::fs::create_dir_all(copy.join(".git/objects/info")).unwrap();
    std::fs::write(
        copy.join(".git/objects/info/alternates"),
        format!("{}/.git/objects\n", other.display()),
    )
    .unwrap();
    let branch = wefton_projects::worktree_alloc::branch_name_for(Some(WORKER_A), P).unwrap();
    let branch_file = copy.join(".git/refs/heads").join(&branch);
    std::fs::write(&branch_file, format!("{borrowed}\n")).unwrap();
    let error = report(&f, &worker, &task, &borrowed).unwrap_err();
    assert!(bilingual(&error), "{}", error.message);

    // A damaged commit object.
    std::fs::remove_file(copy.join(".git/objects/info/alternates")).unwrap();
    std::fs::write(&branch_file, format!("{tip}\n")).unwrap();
    let object = copy.join(".git/objects").join(&tip[..2]).join(&tip[2..]);
    std::fs::set_permissions(&object, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    std::fs::write(&object, b"not an object").unwrap();
    let error = report(&f, &worker, &task, &tip).unwrap_err();
    assert!(bilingual(&error), "{}", error.message);
}

#[test]
fn real_iso_gittrust_huge_content_stops_at_a_limit() {
    let f = Fixture::new();
    let (_, _, copy) = f.setup();
    // A few hundred kilobytes on disk, far more when expanded.
    std::fs::write(copy.join("wide.txt"), "a\n".repeat(30 << 20)).unwrap();
    std::fs::write(copy.join("large.bin"), vec![b'x'; 70 << 20]).unwrap();
    git(&copy, &["add", "-A"]);
    git(
        &copy,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.test",
            "commit",
            "-qm",
            "big",
        ],
    );
    // Past the size threshold a file is shown as binary and is not expanded.
    let (code, out) = read(&copy, &["show", "--format=", "HEAD", "--", "large.bin"]).unwrap();
    assert_eq!(code, 0);
    assert!(out.len() < 4096, "{}", out.len());
    // Output past the cap is refused in both languages.
    let error = read(&copy, &["show", "--format=", "HEAD", "--", "wide.txt"]).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("output_overflow".into())),
        "{error:?}"
    );
    assert!(bilingual(&error), "{}", error.message);
}

#[test]
fn real_iso_gittrust_links_and_submodules_in_trees_lead_nowhere() {
    let f = Fixture::new();
    let (worker, task, copy) = f.setup();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "outside-secret").unwrap();
    std::os::unix::fs::symlink(outside.path(), copy.join("folder-link")).unwrap();
    std::os::unix::fs::symlink(".git/config", copy.join("config-link")).unwrap();
    let pointer = head(&copy);
    git(&copy, &["add", "folder-link", "config-link"]);
    git(
        &copy,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{pointer},module"),
        ],
    );
    git(
        &copy,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.test",
            "commit",
            "-qm",
            "links",
        ],
    );
    let (code, diff) = read(&copy, &["diff", "HEAD~1", "HEAD"]).unwrap();
    let diff = String::from_utf8_lossy(&diff);
    assert_eq!(code, 0);
    // The link's target text is shown, never what it points at.
    assert!(!diff.contains("outside-secret"), "{diff}");
    assert!(!diff.contains("repositoryformatversion"), "{diff}");
    let tip = head(&copy);
    let _ = report(&f, &worker, &task, &tip);
}
