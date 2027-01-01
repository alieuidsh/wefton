use super::*;

/// The identity carry commits use: the host's launch identity for the old
/// seat, as `-c` args (plus no signing: machine-made commits).
pub(super) fn commit_identity(
    whose: &wefton_foundation::git_repo::GitRepo,
    old: &str,
) -> Vec<String> {
    let identity = wefton_process::worktree_git::launch_identity(whose, old);
    let clean = |text: &str| {
        if text.trim().is_empty() {
            "wefton".to_string()
        } else {
            text.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .to_string()
        }
    };
    vec![
        "-c".to_string(),
        format!("user.name={}", clean(&identity.name)),
        "-c".to_string(),
        format!("user.email={}", clean(&identity.email)),
        "-c".to_string(),
        "commit.gpgsign=false".to_string(),
        // Machine-made commits: no hook ever interferes.
        "-c".to_string(),
        "core.hooksPath=/dev/null".to_string(),
    ]
}

type GitOut = wefton_execution_ports::process::GitRunOutput;

/// Minimal non-interactive git environment, like seat_refresh's. Git
/// itself runs through the process port, which confines, bounds and
/// reaps the child; the carry never starts one itself.
fn git_env() -> wefton_contracts::child_env::ChildEnvironment {
    [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        (
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        ),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .into()
}

pub(super) fn git_out(
    cwd: &Path,
    argv: &[String],
    input: Option<&[u8]>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitOut> {
    wefton_process::worktree_git::run_git_output(cwd, argv, &git_env(), input, whose).ok()
}

pub(super) fn git_run(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitOut> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    git_out(cwd, &argv, None, whose).filter(|output| output.exit_code == 0)
}

pub(super) fn git_text(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<String> {
    let output = git_run(cwd, args, whose)?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Run git with stdout capped: `cut` is set when the output passes
/// `cap`. The port caps at 64 MiB, above every carry cap, so a passed
/// cap always arrives whole.
pub(super) fn git_output_capped(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
    cap: usize,
) -> Option<(Vec<u8>, bool)> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let output = git_out(cwd, &argv, None, whose)?;
    let mut bytes = output.stdout;
    let cut = bytes.len() > cap;
    bytes.truncate(cap);
    if !cut && output.exit_code != 0 {
        return None;
    }
    Some((bytes, cut))
}

pub(super) fn git_run_owned(
    cwd: &Path,
    args: &[String],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitOut> {
    git_out(cwd, args, None, whose).filter(|output| output.exit_code == 0)
}

/// Run git with `input` on stdin. Used for `hash-object` and `mktree`,
/// so no blob or tree list ever touches a temp file.
pub(super) fn git_stdin_output(
    cwd: &Path,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
    input: &[u8],
) -> Option<GitOut> {
    let argv: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    git_out(cwd, &argv, Some(input), whose)
}

/// What git said on stderr, one bounded line for a loud refusal.
pub(super) fn git_said(output: &GitOut) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let line = text.lines().next().unwrap_or("").trim();
    let kept: String = line.chars().take(300).collect();
    if kept.is_empty() {
        format!("exit {}", output.exit_code)
    } else {
        kept
    }
}
