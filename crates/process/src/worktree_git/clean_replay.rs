use std::path::Path;

pub(super) fn clean_replay_head(
    cwd: &Path,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    use crate::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded_with_hook};
    if !cwd.is_absolute() || cwd.canonicalize().ok()?.as_path() != cwd {
        return None;
    }
    let mut env = [
        (
            "GIT_CEILING_DIRECTORIES".into(),
            cwd.parent()?.to_str()?.into(),
        ),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ]
    .into_iter()
    .collect();
    wefton_contracts::child_env::git_message_locale(&mut env);
    let git = crate::host_git::host_git(
        cwd,
        [
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-ahead-behind",
            "--ignore-submodules=none",
            "--ignored=matching",
            "--untracked-files=all",
            "-z",
        ],
        &env,
        repo,
    )
    .ok()?;
    let text = |word: std::ffi::OsString| word.into_string().ok();
    let program = text(git.program)?;
    let args = git.args.into_iter().map(text).collect::<Option<Vec<_>>>()?;
    let env = git.env;
    let filter = git.filter;
    let spec = BoundedSpec {
        // A repository of the user's own is read by the system git only.
        program: if program == "git" {
            "/usr/bin/git".into()
        } else {
            program
        },
        args,
        env,
        cwd: cwd.into(),
        stdin: BoundedStdin::Null,
        timeout: std::time::Duration::from_millis(400),
        cleanup: std::time::Duration::from_millis(100),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    };
    let status = run_bounded_with_hook(spec, |command| {
        if let Some(filter) = &filter {
            filter.arm(command);
        }
    });
    if status.exit_code() != Some(0)
        || status.timed_out
        || status.cleanup != BoundedCleanup::VerifiedDead
        || status.stdout.last() != Some(&0)
        || status.stdout.len() >= 4096
    {
        return None;
    }
    let mut head = None;
    for row in status.stdout[..status.stdout.len() - 1].split(|byte| *byte == 0) {
        if let Some(oid) = row.strip_prefix(b"# branch.oid ") {
            if head.is_some()
                || !matches!(oid.len(), 40 | 64)
                || !oid.iter().all(u8::is_ascii_hexdigit)
            {
                return None;
            }
            head = Some(std::str::from_utf8(oid).ok()?.into());
        } else if !row.starts_with(b"# branch.head ")
            && !row.starts_with(b"# branch.upstream ")
            && !row.starts_with(b"# branch.ab ")
        {
            return None;
        }
    }
    head
}
