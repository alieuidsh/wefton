//! What the reviewer sees is what the worker changed.
//! One red-then-green test per debt id, through the real entry.

#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
use wefton_foundation::core_error::WeftonError;
use wefton_review::review_copy::archive_copy::review_copies_with_git;
use wefton_review::review_copy::create_review_copy;
use wefton_state_ports::store::{StatePorts, StorePort};

/// The fake store with the real file system.
struct RealFiles {
    fake: Arc<FakeState>,
    files: wefton_host_state::fs_boundary::HostFilesystemAdapter,
}

impl StatePorts for RealFiles {
    fn store(&self) -> &dyn StorePort {
        self.fake.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.fake.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.files
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.fake.credentials()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.fake.project_store(project)
    }
}

fn real_ports(data: &Path) -> Arc<RealFiles> {
    Arc::new(RealFiles {
        fake: make_state(),
        files: wefton_host_state::fs_boundary::host_filesystem_adapter(data).expect("files"),
    })
}

fn preparing_rows(state: &FakeState) -> usize {
    state
        .store
        .list("review_copy_bindings", &|row| {
            matches!(
                row.fields.get("state"),
                Some(wefton_foundation::core_error::JsonValue::String(state))
                if state == "preparing"
            )
        })
        .expect("bindings list")
        .len()
}

/// A110 RED: one colon in a file name fails the whole copy on Linux.
#[cfg(target_os = "linux")]
#[test]
fn copytruth_a110_colon_and_backslash_names_are_copied_on_linux() {
    let (_base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&work).expect("work dir");
    std::fs::write(work.join("stamped:12:30.txt"), "colon").expect("colon fixture");
    std::fs::write(work.join("back\\slash.txt"), "backslash").expect("backslash fixture");
    std::fs::write(work.join("plain.txt"), "plain").expect("plain fixture");
    let request = mkreq(&data, &work, "task_a110", "agent_r", 1, 64 * 1024 * 1024);
    let state = real_ports(&data);
    let copies = review_copies_with_git(
        state.clone() as Arc<dyn StatePorts>,
        "test-project".into(),
        Arc::new(FakeClock),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    );
    let copy = create_review_copy(&copies, &request).expect("copy holds colon and backslash names");
    assert_eq!(
        std::fs::read(copy.dir.join("stamped:12:30.txt")).expect("colon copied"),
        b"colon"
    );
    assert_eq!(
        std::fs::read(copy.dir.join("back\\slash.txt")).expect("backslash copied"),
        b"backslash"
    );
    assert_eq!(
        std::fs::read(copy.dir.join("plain.txt")).expect("plain copied"),
        b"plain"
    );
}

/// A git answer the test writes: real git never commits these names, so the
/// refusal is pinned against a scripted `ls-tree`.
struct ScriptedTree {
    /// One `ls-tree -r -z -l` record per entry, NUL-terminated.
    listing: Vec<u8>,
}

impl wefton_execution_ports::process::GitRunPort for ScriptedTree {
    fn run_git(
        &self,
        _cwd: &Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        let mut at = 0;
        while args
            .get(at)
            .is_some_and(|arg| arg == "--no-replace-objects")
        {
            at += 1;
        }
        while args.get(at).is_some_and(|arg| arg == "-c") {
            at += 2;
        }
        if args.get(at).is_some_and(|arg| arg == "--no-pager") {
            at += 1;
        }
        let stdout = match args.get(at).map(String::as_str) {
            Some("rev-parse") => b"0123456789abcdef0123456789abcdef01234567\n".to_vec(),
            Some("ls-tree") => self.listing.clone(),
            // The listing is refused before any blob is read.
            Some("cat-file") => Vec::new(),
            Some(other) => panic!("unexpected scripted git {other}"),
            None => panic!("empty scripted git argv"),
        };
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code: 0,
            stdout,
            stderr: Vec::new(),
        })
    }
}

/// A110 PIN: `..`, absolute names and `.git` in any spelling stay refused,
/// and each refusal names the file.
#[test]
fn copytruth_a110_refusals_name_the_file() {
    // The empty blob: refused names never reach the blob read.
    const EMPTY: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
    for evil in [".GIT/config", "a/../evil", "/abs/evil", "..", "ok/.git/x"] {
        let (_base, data, work) = setup_tree(&[]);
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::create_dir_all(&work).expect("work dir");
        ensure_git_repo(&work);
        let mut listing = format!("100644 blob {EMPTY} 0\tplain.txt\0").into_bytes();
        listing.extend_from_slice(format!("100644 blob {EMPTY} 0\t{evil}\0").as_bytes());
        let state = real_ports(&data);
        let copies = review_copies_with_git(
            state.clone() as Arc<dyn StatePorts>,
            "test-project".into(),
            Arc::new(FakeClock),
            Arc::new(ScriptedTree { listing }),
        );
        let request = mkreq_bare(&data, &work, "task_a110r", "agent_r", 1, 64 * 1024 * 1024);
        let error = create_review_copy(&copies, &request).expect_err("evil name refused");
        assert!(
            error.message.contains(evil),
            "the refusal names {evil}: {}",
            error.message
        );
    }
}

/// A116: a copy that fails leaves no `preparing` row behind.
#[test]
fn copytruth_a116_failed_copy_leaves_no_preparing_row() {
    const EMPTY: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
    let (_base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&work).expect("work dir");
    ensure_git_repo(&work);
    let mut listing = format!("100644 blob {EMPTY} 0\tplain.txt\0").into_bytes();
    listing.extend_from_slice(format!("100644 blob {EMPTY} 0\ta/../evil\0").as_bytes());
    let state = real_ports(&data);
    let copies = review_copies_with_git(
        state.clone() as Arc<dyn StatePorts>,
        "test-project".into(),
        Arc::new(FakeClock),
        Arc::new(ScriptedTree { listing }),
    );
    let request = mkreq_bare(&data, &work, "task_a116", "agent_r", 1, 64 * 1024 * 1024);
    create_review_copy(&copies, &request).expect_err("evil name refused");
    assert_eq!(preparing_rows(&state.fake), 0, "no preparing row stays");
}

/// The one door, counted: no `Command::new("git")` stays in this crate, and
/// every file that starts git goes through `review_git_argv` or
/// `ReviewRepo`. A new git caller outside the door fails here.
#[test]
fn review_git_has_one_door() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![root.clone()];
    let mut checked = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            let listing = std::fs::read_dir(&path).expect("read src");
            for entry in listing {
                files.push(entry.expect("entry").path());
            }
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        // Test-only files prove the door holds; they may start git.
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with("_tests.rs") || name == "review_git_table_tests.rs")
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read file");
        // Product code only: inline tests may start git to prove the door.
        const GATED: usize = usize::MAX;
        let mut product = String::new();
        let mut depth = 0_usize;
        for line in text.lines() {
            let trimmed = line.trim_start();
            if depth == 0 && trimmed.starts_with("#[cfg(test)]") {
                depth = GATED;
                continue;
            }
            if depth == GATED {
                if trimmed.ends_with('{') {
                    depth = 1;
                } else if trimmed.ends_with(';') || trimmed.is_empty() {
                    depth = 0;
                }
                continue;
            }
            if depth > 0 {
                depth += line.matches('{').count();
                depth = depth.saturating_sub(line.matches('}').count());
                continue;
            }
            product.push_str(line);
            product.push('\n');
        }
        assert!(
            !product.contains("Command::new(\"git\")"),
            "no direct git in {}",
            path.display()
        );
        let starts_git = product.lines().any(|line| {
            !line.trim_start().starts_with("//") && {
                (line.contains(".run_git(")
                    || line.contains(".read_git(")
                    || line.contains(".prepare_git("))
                    && !(line.contains("fn run_git")
                        || line.contains("fn read_git")
                        || line.contains("fn prepare_git"))
            }
        });
        if starts_git {
            assert!(
                product.contains("review_git_argv") || product.contains("ReviewRepo"),
                "through the one door: {}",
                path.display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 5, "the scan saw the callers: {checked}");
}

/// The door finds the worker's objects through a `gitdir:` pointer, and
/// refuses a missing worktree — through the real `create`, not a helper.
/// The alternates file it writes names the real objects folder.
#[test]
fn copytruth_r2_door_resolves_a_worktree_pointer() {
    let root = std::env::temp_dir().join(format!("copytruth-door-wt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let real = root.join("real");
    std::fs::create_dir_all(real.join("objects")).unwrap();
    std::fs::create_dir_all(root.join("work")).unwrap();
    std::fs::write(root.join("work").join(".git"), "gitdir: ../real\n").unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let repo = wefton_review::review_repo::ReviewRepo::create(
        &fs,
        &root.join("data").join("door"),
        &root.join("work"),
    )
    .expect("door");
    let alternates =
        std::fs::read_to_string(repo.dir().join("objects").join("info").join("alternates"))
            .unwrap();
    assert!(
        alternates.lines().count() >= 1,
        "one objects folder: {alternates:?}"
    );
    for line in alternates.lines() {
        assert!(Path::new(line).is_dir(), "real folder: {line:?}");
    }
    assert!(
        alternates.contains("real"),
        "the pointer target: {alternates:?}"
    );
    assert!(
        wefton_review::review_repo::ReviewRepo::create(
            &fs,
            &root.join("data").join("door2"),
            &root.join("missing"),
        )
        .is_err()
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The argv table's canned runner and assertion, ported: the rows that
/// need a real folder live here, where the source rules allow one.
#[derive(Default)]
struct Capture {
    argv: Mutex<Vec<Vec<String>>>,
}

impl Capture {
    fn subcommand(args: &[String]) -> &str {
        let mut words = args.iter().map(String::as_str).peekable();
        // Past the one function's globals to the subcommand.
        while let Some(arg) = words.next() {
            if arg == "-c" {
                words.next();
                continue;
            }
            if arg.starts_with('-') {
                continue;
            }
            return arg;
        }
        ""
    }

    fn canned(&self, args: &[String], stdin: Option<&[u8]>) -> Vec<u8> {
        let tip: String = "2".repeat(40);
        match Self::subcommand(args) {
            "ls-tree" if args.iter().any(|arg| arg == "-l") => {
                b"100644 blob e69de29bb2d1d6434b8b29ae775ad8c2e48c5391       0\tplain.txt\0"
                    .to_vec()
            }
            "ls-tree" => {
                b"100644 blob e69de29bb2d1d6434b8b29ae775ad8c2e48c5391\tplain.txt\0".to_vec()
            }
            "diff-tree" => format!(
                ":100644 100644 {} {} M\0plain.txt\0",
                "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391", tip
            )
            .into_bytes(),
            "cat-file" => {
                // Line-delimited ids in, line-delimited empty blobs out.
                let mut out = Vec::new();
                for id in stdin.unwrap_or_default().split(|byte| *byte == b'\n') {
                    if id.is_empty() {
                        continue;
                    }
                    let id = std::str::from_utf8(id).expect("hex id");
                    out.extend_from_slice(format!("{id} blob 0\n").as_bytes());
                    out.push(b'\n');
                }
                out
            }
            "rev-parse" => format!("{}\n", "1".repeat(40)).into_bytes(),
            "diff" => b"diff --git a/plain.txt b/plain.txt\n".to_vec(),
            "log" => b"Ann <ann@example.test>\0".to_vec(),
            "write-tree" | "commit-tree" => format!("{tip}\n").into_bytes(),
            "config" if args.iter().any(|arg| arg == "user.name") => b"Ann\n".to_vec(),
            "config" => b"ann@example.test\n".to_vec(),
            _ => Vec::new(),
        }
    }
}

impl GitRunPort for Capture {
    fn run_git(
        &self,
        _cwd: &Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        stdin: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
        self.argv.lock().expect("argv").push(args.to_vec());
        Ok(GitRunOutput {
            exit_code: 0,
            stdout: self.canned(args, stdin),
            stderr: Vec::new(),
        })
    }
}

/// Every review git argv starts with the fixed settings; a diff-family
/// command also disables outside programs and hiding, before any `--`.
fn assert_review_argv(argv: &[String], family: &str) {
    assert!(
        argv.len() >= 4 && argv[0] == "--no-replace-objects",
        "replace refs off: {argv:?}"
    );
    for setting in [
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "core.sshCommand=false",
        "core.askPass=false",
        "credential.helper=",
        "core.pager=cat",
        "core.editor=false",
        "protocol.ext.allow=never",
        "gpg.program=false",
        "core.longpaths=true",
        "core.attributesFile=/dev/null",
        "core.excludesFile=/dev/null",
        "core.autocrlf=false",
        "core.fileMode=true",
    ] {
        assert!(
            argv.windows(2)
                .any(|pair| pair[0] == "-c" && pair[1] == setting),
            "pinned {setting}: {argv:?}"
        );
    }
    // Past the caller's own leading globals to the subcommand.
    let mut words = argv.iter().map(String::as_str).peekable();
    let mut subcommand = "";
    while let Some(arg) = words.next() {
        if arg == "-c" {
            words.next();
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        subcommand = arg;
        break;
    }
    assert_eq!(subcommand, family, "the one subcommand: {argv:?}");
    let diff_family = matches!(family, "diff" | "diff-tree" | "diff-index" | "diff-files");
    if diff_family {
        for flag in [
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
        ] {
            let at = argv
                .iter()
                .position(|arg| arg == flag)
                .unwrap_or_else(|| panic!("{flag} present: {argv:?}"));
            let dash = argv
                .iter()
                .position(|arg| arg == "--")
                .unwrap_or(argv.len());
            assert!(at < dash, "{flag} before pathspecs: {argv:?}");
        }
    } else {
        for flag in [
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--submodule=short",
        ] {
            assert!(
                !argv.contains(&flag.to_string()),
                "no diff, no diff flag {flag}: {argv:?}"
            );
        }
    }
}

/// The reviewer text ("Difference since the
/// last reviewed commit") and the changed-line counts it carries are a diff
/// through git. A worker's replace refs or `diff.ignoreSubmodules` must not
/// change them: every diff argv carries the fixed settings.
#[test]
fn break_p1_converge_diff_argv_pins_replace_and_submodules() {
    use wefton_foundation::core_error::JsonValue;
    let text = |value: &str| JsonValue::String(value.to_string());
    let from = "0123456789abcdef0123456789abcdef01234567";
    let tip = "89abcdef0123456789abcdef0123456789abcdef";
    let task = BTreeMap::from([(
        "reviewHistory".to_string(),
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([(
            "reviewId".to_string(),
            text("r1"),
        )]))]),
    )]);
    // A worktree skeleton (objects never read by the canned runner) plus a
    // data folder for our repository.
    let root = std::env::temp_dir().join(format!(
        "break-p1-converge-argv-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("work/.git/objects")).expect("skeleton");
    std::fs::create_dir_all(root.join("data")).expect("data");
    let git = Capture::default();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).expect("host fs");
    let _ = converge_request(
        &git,
        &fs,
        &root.join("data"),
        &root.join("work"),
        &task,
        from,
        tip,
    );
    let argv = git.argv.lock().expect("argv");
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(argv.len(), 2, "round 2 asks git twice: {argv:?}");
    for command in argv.iter() {
        assert_review_argv(command, "diff");
        assert!(!command.iter().any(|arg| arg == "--text"));
    }
}

/// With a replace ref planted, the
/// reviewer text shows the forged bytes instead of the reviewed tip.
#[test]
fn break_p1_converge_diff_ignores_worker_replace_refs() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use wefton_foundation::core_error::JsonValue;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "break-p1-converge-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("tmp");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .expect("utf8")
            .trim()
            .to_string()
    };
    git(&["init", "-b", "main", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    std::fs::write(dir.join("f.txt"), "real-line\n").expect("f");
    git(&["add", "f.txt"]);
    git(&["commit", "-qm", "tip"]);
    let base = git(&["rev-parse", "HEAD~1"]);
    let tip = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "--detach"]);
    std::fs::write(dir.join("f.txt"), "forged-line\n").expect("f2");
    git(&["add", "f.txt"]);
    git(&["commit", "-qm", "forged"]);
    let forged = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "main"]);
    git(&["update-ref", &format!("refs/replace/{tip}"), &forged]);
    let text = |value: &str| JsonValue::String(value.to_string());
    let task = BTreeMap::from([(
        "reviewHistory".to_string(),
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([(
            "reviewId".to_string(),
            text("r1"),
        )]))]),
    )]);
    std::fs::create_dir_all(dir.join("data")).expect("data");
    let runner = wefton_process::worktree_git::GitRunAdapter;
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).expect("host fs");
    let lines = converge_request(&runner, &fs, &dir.join("data"), &dir, &task, &base, &tip);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        lines.contains("real-line"),
        "the reviewer sees the reviewed tip: {lines}"
    );
    assert!(
        !lines.contains("forged-line"),
        "no forged bytes through a replace ref: {lines}"
    );
}

fn converge_request(
    git: &dyn GitRunPort,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
    data: &Path,
    work: &Path,
    task: &BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    from: &str,
    tip: &str,
) -> String {
    use wefton_foundation::core_error::JsonValue;
    use wefton_review::review_assign::converge::{earlier, request_part};
    use wefton_review::review_copy::instructions;

    let repo = wefton_review::review_repo::ScopedReviewRepo::create_with_git(git, fs, data, work)
        .expect("review repository");
    let history = earlier(
        |id| {
            Ok(Some(wefton_state_ports::store::StoredRecord {
                id: id.into(),
                version: 1,
                fields: BTreeMap::from([
                    ("verdict".into(), JsonValue::String("FAIL".into())),
                    ("summary".into(), JsonValue::String("a finding".into())),
                    ("reviewedOid".into(), JsonValue::String(from.into())),
                ]),
            }))
        },
        task,
    )
    .expect("review history");
    request_part(
        history,
        &mut |args, input| instructions::run(git, repo.repo(), args, input),
        &JsonValue::Null,
        task,
        None,
        tip,
        None,
    )
    .expect("round material")
    .text(None, None)
}

/// R2, from the argv table: the worktree excerpt (head resolve, excerpt
/// commit, diff) runs every call through the one function. It needs a real
/// folder and a real door, so it lives here, not in the table.
#[test]
fn copytruth_r2_excerpt_argv_goes_through_the_one_function() {
    let root = std::env::temp_dir().join(format!("copytruth-excerpt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let work = root.join("work");
    std::fs::create_dir_all(&work).expect("work");
    ensure_git_repo(&work);
    std::fs::write(work.join("plain.txt"), b"").expect("plain");
    std::fs::create_dir_all(root.join("data")).expect("data");
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).expect("host fs");
    let git = Capture::default();
    let repo =
        wefton_review::review_repo::ReviewRepo::create(&fs, &root.join("data").join("door"), &work)
            .expect("door");
    let made = wefton_foundation::git_repo::GitRepo::wefton_made();
    let text = wefton_review::review_assign::changed_files::review_diff_text(
        &git, &fs, &repo, &work, &made, None,
    );
    assert!(
        text.is_some_and(|text| text.contains("plain.txt")),
        "excerpt"
    );
    let argv = git.argv.lock().expect("argv");
    assert!(argv.len() >= 3, "resolve, commit, diff: {argv:?}");
    for command in argv.iter() {
        let family = Capture::subcommand(command);
        assert_review_argv(command, family);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "linux")]
#[test]
// gitrepo-reviewed: export_head_only_writes_the_committed_subfolder
// COPYTRUTH export fixture passes its own temporary source folder
// as the person's argument; no worktree content reaches it.
fn export_head_only_writes_the_committed_subfolder() {
    let (_base, data, work) = setup_git_tree(&[("sub/readme", "committed"), ("outside", "other")]);
    let source = work.join("sub");
    std::fs::write(source.join("readme"), "uncommitted").unwrap();
    std::fs::write(source.join("draft"), "local").unwrap();
    let destination = data.join("export");
    std::fs::create_dir_all(&destination).unwrap();
    let ports = real_ports(&data);
    wefton_review::review_copy::archive_copy::export_head(
        ports.filesystem(),
        &wefton_process::worktree_git::GitRunAdapter,
        &data,
        &source,
        &destination,
        &wefton_foundation::git_repo::GitRepo::person_argument(&source),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(destination.join("readme")).unwrap(),
        "committed"
    );
    for name in ["outside", ".git", "draft"] {
        assert!(!destination.join(name).try_exists().unwrap());
    }
}

#[test]
fn worktree_excerpt_names_a_checked_out_submodule_without_deleting_it() {
    let (base, data, work) = setup_tree(&[("plain", "base\n")]);
    prepare_worktree(&work);
    let head = git_head(&work);
    git(
        &work,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},sub"),
        ],
    );
    commit_index(&work, "add gitlink");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&base).unwrap();
    let runner = wefton_process::worktree_git::GitRunAdapter;
    let repo =
        wefton_review::review_repo::ScopedReviewRepo::create_with_git(&runner, &fs, &data, &work)
            .unwrap();
    let text = wefton_review::review_assign::changed_files::review_diff_text(
        &runner,
        &fs,
        repo.repo(),
        &work,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
        None,
    )
    .expect("worktree excerpt");
    assert!(
        text.contains("submodule, changed") && text.contains("\"sub\""),
        "{text}"
    );
    assert!(!text.contains("deleted file mode"), "{text}");
}
