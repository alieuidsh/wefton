//! The sandbox of one approved third-party tool server. It runs beside the
//! agent, never inside: it sees the system folders, its own program, an empty
//! temporary folder and, only when the approval says so, the project as the
//! turn it serves has it.

use std::path::{Path, PathBuf};

/// What one server start may see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolServerView {
    /// The approved program, as a path the launcher can open.
    pub program: PathBuf,
    /// Where the program appears in the sandbox (its approved path).
    pub program_at: PathBuf,
    pub args: Vec<String>,
    pub network: bool,
    /// The project's files, shown at `/work`: the turn's worktree or an
    /// export of the commit, never the person's own checkout.
    pub project: Option<ProjectView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectView {
    pub folder: PathBuf,
    pub writable: bool,
    /// Paths inside the folder that the turn does not show either, and its
    /// git data: (relative path, is a folder).
    pub covered: Vec<(PathBuf, bool)>,
}

/// What name resolution and TLS need, only with the network on.
const NETWORK_FILES: [&str; 7] = [
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/ssl/certs",
    "/etc/ssl/cert.pem",
    "/etc/ssl/openssl.cnf",
    "/etc/ca-certificates",
];

fn text(path: &Path) -> Option<String> {
    path.to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .map(str::to_owned)
}

/// The program's parents from the top down, so each `--dir` finds its own
/// parent already there. bubblewrap leaves a directory that already exists
/// alone, so ancestors shared with the system mounts need no special case.
fn program_dirs(program: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut dir = program.parent();
    while let Some(parent) = dir {
        if parent.as_os_str().is_empty() || parent == Path::new("/") {
            break;
        }
        dirs.push(parent.to_path_buf());
        dir = parent.parent();
    }
    dirs.reverse();
    dirs
}

/// The bubblewrap arguments of one server, without the bubblewrap program.
/// Returns the refusal reason when a path cannot be named or when
/// shared-network Landlock scoping fails.
pub fn tool_server_args(view: &ToolServerView) -> Result<Vec<String>, &'static str> {
    let mut args: Vec<String> = [
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
        // Strict, not `-try`: every wefton sandbox runs in a child user
        // namespace, which keeps the relay's UIDs mapped like a turn's.
        "--unshare-user",
        "--cap-drop",
        "ALL",
    ]
    .map(str::to_owned)
    .to_vec();
    if !view.network {
        args.push("--unshare-net".into());
    }
    // Wefton's own mark: the relay runs in a wefton sandbox, so a person
    // inside it is refused the same way as in a turn.
    args.extend(wefton_contracts::sandbox_role::sandbox_mark_argv());
    args.extend(wefton_contracts::sandbox_role::sandbox_system());
    let mut push = |parts: &[&str]| args.extend(parts.iter().map(|part| (*part).to_owned()));
    push(&["--ro-bind-try", "/etc/alternatives", "/etc/alternatives"]);
    if view.network {
        for file in NETWORK_FILES {
            push(&["--ro-bind-try", file, file]);
        }
    }
    push(&["--dir", "/tmp/home"]);
    // Only the one program file is bound; its parents are created empty, so
    // a program anywhere — including the home folder — starts without
    // showing anything beside itself.
    for dir in program_dirs(&view.program_at) {
        push(&["--dir", &text(&dir).ok_or("a path cannot be named")?]);
    }
    push(&[
        "--ro-bind",
        &text(&view.program).ok_or("a path cannot be named")?,
        &text(&view.program_at).ok_or("a path cannot be named")?,
    ]);
    if let Some(project) = &view.project {
        push(&[
            if project.writable {
                "--bind"
            } else {
                "--ro-bind"
            },
            &text(&project.folder).ok_or("a path cannot be named")?,
            "/work",
        ]);
        for (relative, folder) in &project.covered {
            let at = text(&Path::new("/work").join(relative)).ok_or("a path cannot be named")?;
            if *folder {
                push(&["--tmpfs", &at, "--remount-ro", &at]);
            } else {
                push(&["--ro-bind", "/dev/null", &at]);
            }
        }
        // Every server with the project starts in it: a server that sees
        // the project is given no secrets, so whatever it runs there runs
        // without the person's secrets, whatever program it is.
        push(&["--chdir", "/work"]);
    } else {
        push(&["--chdir", "/tmp"]);
    }
    push(&[
        "--",
        &text(&view.program_at).ok_or("a path cannot be named")?,
    ]);
    args.extend(view.args.iter().cloned());
    // A networked server shares the host network: on a scoping kernel
    // it runs behind the Landlock helper like a shared-network turn,
    // or the start is refused with the helper's reason.
    if view.network {
        super::desktop_launch::scope_shared_network_argv(&mut args)?;
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_without_grants_has_no_network_and_no_project() {
        let args = tool_server_args(&ToolServerView {
            program: "/proc/self/fd/7".into(),
            program_at: "/srv/tool".into(),
            args: vec!["--port".into()],
            network: false,
            project: None,
        })
        .unwrap();
        assert!(
            !args
                .iter()
                .any(|arg| arg == "/work" || arg == "/etc/resolv.conf")
        );
        assert_eq!(args.last().map(String::as_str), Some("--port"));
    }

    #[test]
    fn a_server_dies_with_its_parent() {
        let args = tool_server_args(&ToolServerView {
            program: "/tmp/checked/program".into(),
            program_at: "/srv/tool".into(),
            args: Vec::new(),
            network: false,
            project: None,
        })
        .unwrap();
        assert!(args.contains(&"--die-with-parent".to_owned()));
    }

    #[test]
    fn a_program_in_a_deep_folder_gets_its_parents_as_empty_dirs() {
        let args = tool_server_args(&ToolServerView {
            program: "/tmp/checked/program".into(),
            program_at: "/home/user/.local/bin/tool".into(),
            args: Vec::new(),
            network: false,
            project: None,
        })
        .unwrap();
        let dirs: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "--dir")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(
            dirs,
            [
                "/tmp/home",
                "/home",
                "/home/user",
                "/home/user/.local",
                "/home/user/.local/bin",
            ]
        );
        // Only the one file is bound; the home folder itself never is.
        assert!(
            args.windows(3).any(|triple| {
                triple[0] == "--ro-bind"
                    && triple[1] == "/tmp/checked/program"
                    && triple[2] == "/home/user/.local/bin/tool"
            }),
            "{args:?}"
        );
        assert!(
            args.windows(3)
                .all(|triple| triple[0] != "--ro-bind" || triple[2] != "/home"),
            "{args:?}"
        );
    }

    #[test]
    fn a_networked_server_scopes_like_a_shared_network_turn() {
        let args = tool_server_args(&ToolServerView {
            program: "/tmp/checked/program".into(),
            program_at: "/srv/tool".into(),
            args: vec!["--port".into()],
            network: true,
            project: None,
        })
        .unwrap();
        assert!(!args.iter().any(|arg| arg == "--unshare-net"));
        let scoped = crate::desktop_launch::landlock_scoping_available();
        let helper = crate::desktop_launch::SHARED_NETWORK_HELPER_GUEST;
        let flag = crate::desktop_launch::LANDLOCK_EXEC_FLAG;
        let end = args.iter().position(|arg| arg == "--").unwrap();
        let bound = args[..end]
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[2] == helper);
        let guest = &args[end + 1..];
        assert_eq!(bound, scoped, "{args:?}");
        assert_eq!(
            guest.first().map(String::as_str) == Some(helper)
                && guest.get(1).map(String::as_str) == Some(flag),
            scoped,
            "{args:?}"
        );
        // The server's own program still starts, behind the helper.
        let at = if scoped { 2 } else { 0 };
        assert_eq!(guest.get(at).map(String::as_str), Some("/srv/tool"));
        assert_eq!(guest.last().map(String::as_str), Some("--port"));
    }

    #[test]
    #[allow(unsafe_code)]
    fn a_networked_server_keeps_helper_unusable_reason() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "a_networked_server_keeps_helper_unusable_reason",
        ) {
            return;
        }
        if !crate::desktop_launch::landlock_scoping_available() {
            eprintln!("SKIP: kernel lacks Landlock scoping");
            return;
        }
        // SAFETY: this test runs in a process of its own (see above).
        unsafe {
            std::env::set_var(
                crate::self_executable::TEST_SELF_EXECUTABLE_ENV,
                "/nonexistent-wefton-tool-server-helper",
            );
        }
        let result = tool_server_args(&ToolServerView {
            program: "/tmp/checked/program".into(),
            program_at: "/srv/tool".into(),
            args: Vec::new(),
            network: true,
            project: None,
        });
        unsafe {
            std::env::remove_var(crate::self_executable::TEST_SELF_EXECUTABLE_ENV);
        }
        assert_eq!(result, Err("shared_network_helper_unusable"));
    }

    /// Every server with the project starts in it, whatever program it
    /// is: a server that sees the project carries no secrets. Without the
    /// project every server starts in /tmp.
    #[test]
    fn every_server_with_a_project_starts_in_work() {
        let chdir = |program_at: &str, project: bool| {
            tool_server_args(&ToolServerView {
                program: "/tmp/checked/program".into(),
                program_at: program_at.into(),
                args: Vec::new(),
                network: false,
                project: project.then(|| ProjectView {
                    folder: "/tmp/export".into(),
                    writable: false,
                    covered: Vec::new(),
                }),
            })
            .unwrap()
            .windows(2)
            .find(|pair| pair[0] == "--chdir")
            .map(|pair| pair[1].clone())
            .unwrap()
        };
        for program in ["/usr/bin/python3", "node", "/bin/sh", "env", "/srv/tool"] {
            assert_eq!(chdir(program, true), "/work", "{program}");
            assert_eq!(chdir(program, false), "/tmp", "{program}");
        }
    }
}
