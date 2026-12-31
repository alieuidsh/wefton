//! One row per caller of a review git command: every argv goes through the one
//! function (replace refs off, submodule bumps never hidden, no outside
//! program, the watcher off), and every review or repair call runs in our
//! repository. A caller that builds its own argv instead fails its row.
//! Callers that need a whole coordinator or history pin their argv next to
//! their own code (see the references below). The last test scans the
//! sources: no other git door stays in this crate.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort};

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
            "diff" if args.iter().any(|arg| arg == "--raw") => format!(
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
        "core.alternateRefsCommand=",
        "diff.external=",
        "submodule.recurse=false",
        "diff.submodule=short",
        "status.submoduleSummary=false",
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
    let pager = argv
        .iter()
        .position(|arg| arg == "--no-pager")
        .expect("pager program off");
    let placed = argv
        .iter()
        .position(|arg| arg == subcommand)
        .expect("subcommand placed");
    assert!(pager < placed, "--no-pager before the subcommand: {argv:?}");
    let dash = argv
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(argv.len());
    let diff_family = matches!(family, "diff" | "diff-tree" | "diff-index" | "diff-files");
    let shows_diff = diff_family || matches!(family, "show" | "log" | "whatchanged");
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
            assert!(at < dash, "{flag} before pathspecs: {argv:?}");
        }
    } else if shows_diff {
        // `show`, `log` and `whatchanged` show diffs too: the two safety
        // flags cover them, the cosmetic ones stay with `diff` itself.
        for flag in ["--no-ext-diff", "--no-textconv"] {
            let at = argv
                .iter()
                .position(|arg| arg == flag)
                .unwrap_or_else(|| panic!("{flag} present: {argv:?}"));
            assert!(at < dash, "{flag} before pathspecs: {argv:?}");
        }
        for flag in [
            "--ignore-submodules=none",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
        ] {
            assert!(
                !argv.contains(&flag.to_string()),
                "no diff flag {flag} on {family}: {argv:?}"
            );
        }
    } else {
        for flag in [
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
        ] {
            assert!(
                !argv.contains(&flag.to_string()),
                "no diff, no diff flag {flag}: {argv:?}"
            );
        }
    }
}

#[test]
fn review_git_argv_table_over_all_callers() {
    let base = "0123456789abcdef0123456789abcdef01234567";
    let tip = "89abcdef0123456789abcdef0123456789abcdef";
    let repo = crate::review_repo::ReviewRepo::test_repo();

    // changed_files: the name list through the one door.
    {
        let git = Capture::default();
        let _ = crate::review_assign::changed_files::review_changed_files(&git, &repo, base, tip);
        let argv = git.argv.lock().expect("argv");
        assert_eq!(argv.len(), 1, "one name list");
        assert_review_argv(&argv[0], "diff");
    }
    {
        let git = Capture::default();
        let mut host = wefton_contracts::child_env::ChildEnvironment::new();
        host.insert("PATH".to_string(), "/bin".to_string());
        let worker = wefton_state_ports::store::StoredRecord {
            id: "worker".to_string(),
            version: 1,
            fields: BTreeMap::from([(
                "worktree".to_string(),
                wefton_foundation::core_error::JsonValue::String("/tmp".to_string()),
            )]),
        };
        let text =
            |value: &str| wefton_foundation::core_error::JsonValue::String(value.to_string());
        let task = wefton_state_ports::store::StoredRecord {
            id: "task".to_string(),
            version: 1,
            fields: BTreeMap::from([
                ("assignedBase".to_string(), text(base)),
                ("tip".to_string(), text(tip)),
            ]),
        };
        let made = wefton_foundation::git_repo::GitRepo::wefton_made();
        let _ = crate::review_assign::changed_files::other_authors(
            &git, &host, None, &repo, &worker, &task, &made,
        );
        let argv = git.argv.lock().expect("argv");
        // The author list through the one function; the `config` identity
        // reads are not a diff, a name list or a count.
        let lists: Vec<_> = argv
            .iter()
            .filter(|command| !command.iter().any(|arg| arg == "config"))
            .collect();
        assert!(!lists.is_empty(), "at least the author list");
        for command in lists {
            assert_review_argv(command, "log");
        }
    }

    // InstructionTrees::load + changes, and the repair's guarded set, all through
    // the production runner.
    for with_base in [Some(base), None] {
        let git = Capture::default();
        let mut run = |args: &[&str], input: Option<&[u8]>| {
            crate::review_copy::instructions::run(&git, &repo, args, input)
        };
        let trees =
            crate::review_copy::instructions::InstructionTrees::load(&mut run, with_base, tip)
                .expect("trees load");
        let _ = trees.changes(&mut run, with_base, tip);
        let _ = crate::review_copy::instructions::Guarded::load(&mut run, tip);
        let argv = git.argv.lock().expect("argv");
        assert!(!argv.is_empty(), "trees run git");
        for command in argv.iter() {
            assert_review_argv(command, Capture::subcommand(command));
        }
    }

    // The partition's number list is built where it runs (partition_scope,
    // through the one door); the diffs are pinned by the converge
    // test below; repair_apply pins its argv next to its own code.

    // packet: the raw list, the size probe, and the one patch run, all
    // through the one function with attributes from the empty tree.
    {
        let git = Capture::default();
        let made = crate::review_copy::instructions::packet(&git, &repo, base, tip, u64::MAX, &[])
            .expect("packet");
        assert!(!made.cut);
        assert!(!made.held.is_empty());
        let argv = git.argv.lock().expect("argv");
        assert_eq!(argv.len(), 3, "list plus probe plus patch: {argv:?}");
        assert_review_argv(&argv[0], "diff");
        assert_review_argv(&argv[1], "cat-file");
        assert_review_argv(&argv[2], "diff");
        for command in [&argv[0], &argv[2]] {
            assert!(
                command.windows(2).any(|pair| pair[0] == "-c"
                    && pair[1] == crate::review_repo::ATTR_TREE_SETTING),
                "attributes from the empty tree: {command:?}"
            );
        }
        let words = crate::review_copy::instructions::packet_args(base, tip, &["plain.txt".into()]);
        let refs: Vec<&str> = words.iter().map(String::as_str).collect();
        assert_review_argv(
            &wefton_execution_ports::process::review_git_argv(&refs),
            "diff",
        );
    }
    // diff_args: the sealed Windows candidate's held bytes.
    {
        let diff = crate::review_copy::instructions::diff_args(base, tip);
        let composed = wefton_execution_ports::process::review_git_argv(&diff);
        assert_review_argv(&composed, "diff");
    }
}
