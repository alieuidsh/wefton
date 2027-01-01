//! Every git command on the host is prepared by one function (`host_git`), which decides
//! whether it must be confined. This test fails when git is started anywhere else: by name
//! or path, by a name kept in a variable (any `"git"` in the sources that is not listed
//! below as an ordinary word), or inside a shell script.
//!
//! What it cannot find: a name built from parts or read from settings or the environment,
//! a library that starts git itself, a script file that is run, and build scripts.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            out.push(path);
        }
    }
}

/// The source up to its first inline test module.
fn product_part(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let end = (0..lines.len())
        .find(|&at| {
            let attribute = lines[at].trim_start();
            (attribute.starts_with("#[cfg(test") || attribute.starts_with("#[cfg(all(test"))
                && lines[at + 1..]
                    .iter()
                    .find(|line| !line.trim_start().starts_with("#["))
                    .is_some_and(|line| line.trim_end().ends_with('{') && line.contains("mod "))
        })
        .unwrap_or(lines.len());
    lines[..end].join("\n")
}

#[test]
fn git_is_started_only_by_the_one_function() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let krate = entry.unwrap().path();
        if krate.file_name().unwrap() != "testkit" && krate.join("src").is_dir() {
            sources(&krate.join("src"), &mut files);
        }
    }
    assert!(files.len() > 100, "sources were not found");
    let started = [
        "Command::new(\"git",
        "command: \"git\"",
        "program: \"git\"",
        "command: String::from(\"git\")",
    ];
    // `"git"` as an ordinary word: (file, a part of the line).
    let words = [
        ("process/src/host_git/program.rs", "name == "),
        ("process/src/host_git/workspace.rs", "unwrap_or_else(|| "),
        ("maintenance/src/ops_cleanup.rs", "phase:"),
        // Refusal texts name the git command for the person to type, and
        // the exact allow-list matches `git lfs ...`; nothing is started.
        ("process/src/git_drivers.rs", "String::from("),
        ("process/src/git_drivers.rs", "tokens[0] == "),
        ("process/src/worktree_git/command.rs", "map_or("),
        ("process/src/worktree_git.rs", "None =>"),
        ("process/src/worktree_git/clean_replay.rs", "program == "),
        ("code-index/src/git_objects.rs", "unwrap_or("),
        ("process/src/tree_supervision/windows.rs", "git.exe"),
        // The child of a Windows probe; it starts the program it is given.
        ("isolation-backends/src/mxc_mode_child.rs", "kind"),
        ("wefton/src/win_check.rs", "\"git\""),
        // The name of an Ubuntu package in the install line; nothing is started.
        (
            "wefton/src/app_entry/platform_check.rs",
            "let mut packages = vec![",
        ),
        ("wefton/src/windows_report_git.rs", "for leaf in"),
        // A verb in the title of a permission request; nothing is started.
        (
            "transports/src/acp_permission.rs",
            "\"command\", \"run\", \"git\"",
        ),
    ];
    // A script that runs git. This one runs inside the sandbox it checks.
    let scripts = ["isolation-backends/src/sandbox_canary.rs"];
    // A text that tells a person which git command to type: (file, a part of the line).
    let advice = [
        (
            "wefton/src/app_entry/n01_project.rs",
            "`git add -A && git commit -m first`",
        ),
        (
            "wefton/src/project_main.rs",
            "`git add -A && git commit -m first`",
        ),
        // A refused join names its redo command for the worker.
        (
            "messages/src/task_lifecycle/restack.rs",
            "redo it with `git",
        ),
        ("messages/src/task_lifecycle/restack.rs", "redo.push_str"),
        // A join re-ask carries the full redo command.
        (
            "sessions/src/session_command/research_report/worker_outcome.rs",
            "git fetch origin",
        ),
        // A refused report names the exact repair commands for the worker.
        (
            "sessions/src/session_command/research_report/worker_outcome.rs",
            "Your seat has uncommitted changes",
        ),
        (
            "sessions/src/session_command/research_report/worker_outcome.rs",
            "Your seat is not on its assigned worker branch",
        ),
        // A join that was not asked for names its redo command.
        ("wefton/src/n01_integrate_selection.rs", "Redo it with: git"),
    ];
    let mut found = Vec::new();
    for file in files {
        // The one function, and the stand-in agent: an agent commits by itself,
        // from inside its sandbox.
        if file.ends_with("process/src/host_git.rs")
            || file.ends_with("wefton/src/bin/wefton_fake_acp.rs")
        {
            continue;
        }
        let text = product_part(&std::fs::read_to_string(&file).unwrap());
        for (number, line) in text.lines().enumerate() {
            let squeezed = line
                .replace(".to_string()", "")
                .replace(".to_owned()", "")
                .replace(".into()", "");
            // The same by a full path.
            let by_path = squeezed.contains("/git\"")
                && ["Command::new(", "program:", "command:"]
                    .iter()
                    .any(|start| squeezed.contains(start));
            let name = file.to_string_lossy().replace('\\', "/");
            let word = squeezed.contains("\"git\"")
                && !["\"git\":", "get(\"git\")", "join(\"git\")", "\"git\" =>"]
                    .iter()
                    .any(|use_| squeezed.contains(use_))
                && !words
                    .iter()
                    .any(|(end, part)| name.ends_with(end) && squeezed.contains(part));
            let in_script = ["&& git ", "; git ", "| git ", "$(git ", "-c \"git "]
                .iter()
                .any(|pattern| squeezed.contains(pattern))
                && !squeezed.trim_start().starts_with("//")
                && !scripts.iter().any(|end| name.ends_with(end))
                && !advice
                    .iter()
                    .any(|(end, part)| name.ends_with(end) && squeezed.contains(part));
            if by_path
                || word
                || in_script
                || started.iter().any(|pattern| squeezed.contains(pattern))
            {
                found.push(format!("{}:{}", file.display(), number + 1));
            }
        }
    }
    assert!(found.is_empty(), "git started outside host_git: {found:#?}");
}
