/// A host git command for `args` run in `cwd`, with stable diagnostics regardless of the
/// parent locale. Repository selection variables of the parent are dropped, and the
/// command is confined when the repository is a workspace (see `host_git`). `repo` says
/// whose repository it runs for: a seat's worktree verifies against the project's known
/// git folder before git is confined.
pub fn git_command<I, S>(
    cwd: &std::path::Path,
    args: I,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> std::io::Result<std::process::Command>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    git_command_over(inherited_env(), cwd, args, repo)
}

/// Run a host git command in `cwd` and capture its output.
pub fn git_output<I, S>(
    cwd: &std::path::Path,
    args: I,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> std::io::Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    git_output_over(inherited_env(), cwd, args, repo)
}

/// Same as [`git_output`] with caller-supplied extra environment variables.
pub fn git_output_with_env<I, S>(
    cwd: &std::path::Path,
    args: I,
    extra_env: &[(&str, &str)],
    repo: &wefton_foundation::git_repo::GitRepo,
) -> std::io::Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let mut env = inherited_env();
    for (k, v) in extra_env {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    git_output_over(env, cwd, args, repo)
}

fn git_output_over<I, S>(
    mut env: std::collections::BTreeMap<String, String>,
    cwd: &std::path::Path,
    args: I,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> std::io::Result<std::process::Output>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "LANGUAGE"] {
        env.remove(key);
    }
    wefton_contracts::child_env::git_message_locale(&mut env);
    crate::host_git::host_git(cwd, args, &env, repo)?.run_output(cwd)
}

fn git_command_over<I, S>(
    mut env: std::collections::BTreeMap<String, String>,
    cwd: &std::path::Path,
    args: I,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> std::io::Result<std::process::Command>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "LANGUAGE"] {
        env.remove(key);
    }
    wefton_contracts::child_env::git_message_locale(&mut env);
    Ok(crate::host_git::host_git(cwd, args, &env, repo)?.command(cwd))
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The identity a launch of `agent` commits as, decided by the host from the
/// project's own repository (never from a tree the agent writes): the setting
/// that applies there, else the person's own, else the wefton identity that
/// names the agent. The repository is read inside a sandbox which does not
/// see the person's settings, hence the second read: the person's own
/// settings, through `git config --global`, which touches no repository and
/// so runs directly, never confined.
/// 身分由主機依專案儲存庫決定，不讀代理可寫的工作樹。
pub fn launch_identity(
    repo: &wefton_foundation::git_repo::GitRepo,
    agent: &str,
) -> wefton_execution_ports::git_identity::GitIdentity {
    launch_identity_over(inherited_env(), repo, agent)
}

/// `launch_identity` for the given host environment, without its `GIT_*`
/// values: the identity is read from git's settings only.
fn launch_identity_over(
    mut env: std::collections::BTreeMap<String, String>,
    repo: &wefton_foundation::git_repo::GitRepo,
    agent: &str,
) -> wefton_execution_ports::git_identity::GitIdentity {
    env.retain(|key, _| !key.starts_with("GIT_"));
    use wefton_execution_ports::git_identity::{GitIdentity, sanitize, wefton_identity};
    let project = repo.known_source();
    let get = |folder: &Path, key: &str, global: bool| {
        let mut args = vec!["config"];
        if global {
            args.push("--global");
        }
        args.extend(["--get", key]);
        let out = git_output_over(env.clone(), folder, args, repo).ok()?;
        out.status
            .success()
            .then(|| sanitize(&String::from_utf8(out.stdout).ok()?))
            .flatten()
    };
    let setting = |key: &str| {
        project
            .and_then(|project| get(project, key, false))
            .or_else(|| get(Path::new("/"), key, true))
    };
    if let Some(name) = setting("user.name")
        && let Some(email) = setting("user.email")
    {
        GitIdentity { name, email }
    } else {
        wefton_identity(agent)
    }
}

#[cfg(not(windows))]
mod busy;
#[cfg(target_os = "linux")]
mod clean_replay;
mod command;
use command::{Command, prepare_command};
mod exclude_io;
#[cfg(not(windows))]
mod streamed;

pub fn git_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(60)
}

pub fn git_capture_limit() -> usize {
    64 * 1024 * 1024
}

pub fn git_status_probe_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(10)
}

fn plain_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    let details: BTreeMap<String, wefton_foundation::core_error::JsonValue> = BTreeMap::new();
    wefton_foundation::core_error::wefton_error(code, message, &details, &held)
}

fn reason_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    let mut details: BTreeMap<String, wefton_foundation::core_error::JsonValue> = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.to_string()),
    );
    wefton_foundation::core_error::wefton_error(code, message, &details, &held)
}

fn short_reason(text: &str) -> String {
    text.chars().take(500).collect()
}

fn host_platform() -> &'static str {
    if cfg!(windows) { "win32" } else { "linux" }
}

fn spawn_env(
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> wefton_contracts::child_env::ChildEnvironment {
    let mut env = env.clone();
    wefton_contracts::child_env::git_message_locale(&mut env);
    env.retain(|key, _| {
        !matches!(
            key.to_ascii_uppercase().as_str(),
            "GIT_EXEC_PATH"
                | "GIT_SSH"
                | "GIT_SSH_COMMAND"
                | "GIT_ASKPASS"
                | "GIT_EXTERNAL_DIFF"
                | "GIT_TEMPLATE_DIR"
                | "GIT_PAGER"
                | "GIT_EDITOR"
                | "GIT_SEQUENCE_EDITOR"
        )
    });
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env
}

#[cfg(windows)]
fn spawn_input_refusal(command: &std::process::Command) -> Option<&'static str> {
    let has_nul = |value: &std::ffi::OsStr| value.as_encoded_bytes().contains(&0);
    if command.get_args().any(has_nul)
        || command
            .get_current_dir()
            .is_some_and(|dir| has_nul(dir.as_os_str()))
        || command
            .get_envs()
            .any(|(key, value)| has_nul(key) || value.is_some_and(has_nul))
    {
        return Some("nul byte found in provided data");
    }
    if command.get_envs().any(|(key, _)| {
        key.as_encoded_bytes()
            .get(1..)
            .is_some_and(|rest| rest.contains(&b'='))
    }) {
        return Some("invalid environment key");
    }
    None
}

pub(super) fn inherited_env() -> wefton_contracts::child_env::ChildEnvironment {
    std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.into_string().ok()?;
            let value = value.into_string().ok()?;
            Some((key, value))
        })
        .collect()
}

fn inherited_repo_env() -> wefton_contracts::child_env::ChildEnvironment {
    let mut env = inherited_env();
    env.retain(|key, _| {
        !matches!(
            key.to_ascii_uppercase().as_str(),
            "GIT_DIR"
                | "GIT_WORK_TREE"
                | "GIT_COMMON_DIR"
                | "GIT_INDEX_FILE"
                | "GIT_OBJECT_DIRECTORY"
                | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
                | "GIT_NAMESPACE"
                | "GIT_CEILING_DIRECTORIES"
                | "GIT_DISCOVERY_ACROSS_FILESYSTEM"
                | "GIT_SUPER_PREFIX"
        )
    });
    env
}

pub struct StatusExclusionAdapter;

impl wefton_execution_ports::process::StatusExclusionPort for StatusExclusionAdapter {
    fn exclude_from_status(
        &self,
        repo: &std::path::Path,
        entry: &str,
        git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        exclude_from_status(repo, entry, git)
    }
}

pub struct GitRunAdapter;

#[cfg(target_os = "linux")]
struct LentPreparedGit {
    _filter: Option<crate::sealed_filter::LentFilter>,
}

type CopyProgress = Box<dyn Fn(u8)>;

thread_local! {
    static COPY_PROGRESS: std::cell::RefCell<Option<CopyProgress>> = const {
        std::cell::RefCell::new(None)
    };
}

/// Forward copy progress to this invocation's host status writer.
pub fn with_copy_progress<T>(progress: impl Fn(u8) + 'static, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<CopyProgress>);
    impl Drop for Restore {
        fn drop(&mut self) {
            COPY_PROGRESS.replace(self.0.take());
        }
    }
    let _restore = Restore(COPY_PROGRESS.replace(Some(Box::new(progress))));
    work()
}

impl wefton_execution_ports::process::GitRunPort for GitRunAdapter {
    fn filling_folder(
        &self,
        folder: &std::path::Path,
    ) -> Result<Box<dyn std::any::Any>, wefton_foundation::core_error::WeftonError> {
        let held = crate::host_git::filling(folder).map_err(|error| {
            plain_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &format!("git workspace refused: {error}"),
            )
        })?;
        Ok(Box::new(held))
    }

    fn prepare_git(
        &self,
        cwd: &std::path::Path,
        args: Vec<String>,
        env: &wefton_contracts::child_env::ChildEnvironment,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::PreparedGit,
        wefton_foundation::core_error::WeftonError,
    > {
        let refused = |error: std::io::Error| {
            // A Wall 0 refusal becomes the message itself and keeps its
            // machine reason, as on the other roads.
            #[cfg(target_os = "linux")]
            if error.kind() == std::io::ErrorKind::PermissionDenied
                && crate::git_drivers::is_driver_refusal(&error.to_string())
            {
                return reason_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    error.to_string().trim(),
                    crate::git_drivers::DRIVER_REFUSAL_REASON,
                );
            }
            plain_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &format!("git workspace refused: {error}"),
            )
        };
        let git = crate::host_git::host_git(cwd, args, env, repo).map_err(refused)?;
        let text = |word: std::ffi::OsString| {
            word.into_string().map_err(|_| {
                refused(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "git argument is not Unicode / git 參數不是 Unicode",
                ))
            })
        };
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut prepared = wefton_execution_ports::process::PreparedGit {
            command: text(git.program)?,
            argv: git.args.into_iter().map(text).collect::<Result<_, _>>()?,
            environment: git.env,
            controls: wefton_execution_ports::process::SpawnControls::none(),
            lent: None,
        };
        #[cfg(target_os = "linux")]
        {
            let lent_filter = if let Some(filter) = &git.filter {
                let lent = crate::sealed_filter::LentFilter::of(filter).map_err(refused)?;
                prepared.argv.splice(0..2, lent.words());
                prepared.controls.inherited_fds.push(lent.fd());
                Some(lent)
            } else {
                None
            };
            if let Some(lent_filter) = lent_filter {
                prepared.lent = Some(Box::new(LentPreparedGit {
                    _filter: Some(lent_filter),
                }));
            }
        }
        Ok(prepared)
    }

    fn finish_prepared_git(
        &self,
        lent: &mut Option<Box<dyn std::any::Any + Send + Sync>>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        // Nothing is compared or restored after the run: the pre-start
        // checks and the read-only mounts are the whole guard.
        let _ = lent;
        Ok(())
    }

    fn monitored_git_clock(
        &self,
    ) -> Result<
        wefton_execution_ports::process::GitObservationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        let start = std::time::Instant::now();
        Ok(Box::new(move || start.elapsed()))
    }

    #[cfg(windows)]
    fn run_git_monitored(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        timeout: std::time::Duration,
        sample: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        let _ = repo;
        crate::git_windows::run_monitored(cwd, args, env, timeout, sample)
    }

    fn clean_head_for_replay(
        &self,
        cwd: &Path,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Option<String> {
        #[cfg(target_os = "linux")]
        return clean_replay::clean_replay_head(cwd, repo);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = cwd;
            let _ = repo;
            None
        }
    }

    fn publish_copy_progress(&self, percent: u8) {
        COPY_PROGRESS.with(|progress| {
            if let Some(publish) = progress.borrow().as_ref() {
                publish(percent);
            }
        });
    }

    #[cfg(target_os = "linux")]
    fn snapshot_git_pack(
        &self,
        source: &Path,
        destination: &Path,
        verify: &mut dyn FnMut() -> Result<bool, wefton_foundation::core_error::WeftonError>,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        busy::snapshot(source, destination, verify)
    }

    #[cfg(not(windows))]
    fn run_git_while_busy(
        &self,
        cwd: &Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        timing: wefton_execution_ports::process::GitCopyTiming,
        observe: &mut wefton_execution_ports::process::GitCopyObserver<'_>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        busy::run(cwd, args, env, timing, observe, repo)
    }

    fn run_git_with_timeout(
        &self,
        cwd: &Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        timeout: std::time::Duration,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        run_git_output_with_timeout(cwd, args, env, None, timeout, repo)
    }

    #[cfg(not(windows))]
    fn read_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&mut wefton_execution_ports::process::GitInput<'_>>,
        read: &mut wefton_execution_ports::process::GitReader<'_>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        streamed::read_git(cwd, args, env, input, read, repo)
    }

    fn run_git(
        &self,
        cwd: &std::path::Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        run_git_output(cwd, args, env, input, repo)
    }
}

/// Run git in `cwd` and capture its output. `repo` says whose repository it runs for:
/// a seat's worktree verifies against the project's known git folder before git runs.
pub fn run_git_output(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    input: Option<&[u8]>,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError>
{
    run_git_output_with_timeout(cwd, args, env, input, git_timeout(), repo)
}

/// Whether one path component would name a different directory on Windows.
///
/// The Win32 layer strips trailing spaces and dots from a path component, so
/// `repo ` or `repo.` silently resolves to `repo`. The `.` and `..` components
/// are structural and never trigger this aliasing. Takes `windows` explicitly
/// so the rule itself is unit-testable on Linux.
fn refused_cwd_component(component: &str, windows: bool) -> bool {
    if !windows {
        return false;
    }
    if component == "." || component == ".." {
        return false;
    }
    component.ends_with(' ') || component.ends_with('.')
}

/// Reason the given caller-supplied directory must not be resolved against the
/// current directory, or `None` when it is safe to resolve.
///
/// An empty or whitespace-only path is refused on every platform: on Windows
/// the Win32 layer would strip a whitespace-only path and silently run in the
/// current directory instead, and an empty path is not repaired into the
/// working directory. A normal component ending in a space or dot is refused
/// on Windows only, where it would silently alias a different directory.
/// Takes `windows` explicitly so the rule itself is unit-testable on Linux.
fn refused_cwd_reason(cwd: &Path, windows: bool) -> Option<&'static str> {
    if cwd.as_os_str().is_empty() {
        return Some("cwd_empty_or_whitespace");
    }
    if let Some(text) = cwd.to_str()
        && text.trim().is_empty()
    {
        return Some("cwd_empty_or_whitespace");
    }
    for component in cwd.components() {
        if let std::path::Component::Normal(part) = component {
            let text = part.to_str().unwrap_or("");
            if refused_cwd_component(text, windows) {
                return Some("cwd_trailing_space_or_dot");
            }
        }
    }
    None
}

fn check_cwd(cwd: &Path, message: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if let Some(reason) = refused_cwd_reason(cwd, cfg!(windows)) {
        return Err(reason_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            message,
            reason,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod cwd_validation_tests {
    use super::{refused_cwd_component, refused_cwd_reason};
    use std::path::Path;

    #[test]
    fn component_rule_refuses_trailing_space_or_dot_on_windows() {
        assert!(refused_cwd_component("repo ", true));
        assert!(refused_cwd_component("repo.", true));
        assert!(refused_cwd_component("b ", true));
    }

    #[test]
    fn component_rule_keeps_dots_inner_spaces_and_plain_names() {
        for ok in [".", "..", "repo", "re po", "a", "repo.1"] {
            assert!(!refused_cwd_component(ok, true), "{ok}");
        }
    }

    #[test]
    fn component_rule_is_inert_off_windows() {
        for component in ["   ", "repo ", "repo.", ".", "..", "repo", "re po"] {
            assert!(!refused_cwd_component(component, false), "{component}");
        }
    }

    #[test]
    fn windows_refuses_blank_and_aliased_directories() {
        for bad in ["", "   ", "repo ", "repo.", "a/b /c"] {
            assert!(refused_cwd_reason(Path::new(bad), true).is_some(), "{bad}");
        }
        assert_eq!(
            refused_cwd_reason(Path::new(""), true),
            Some("cwd_empty_or_whitespace")
        );
        assert_eq!(
            refused_cwd_reason(Path::new("   "), true),
            Some("cwd_empty_or_whitespace")
        );
    }

    #[test]
    fn windows_accepts_dots_inner_spaces_and_plain_names() {
        for ok in [".", "..", "repo", "re po", "a/b/c"] {
            assert!(refused_cwd_reason(Path::new(ok), true).is_none(), "{ok}");
        }
    }

    #[test]
    fn linux_accepts_trailing_space_or_dot_but_still_refuses_blank() {
        assert!(refused_cwd_reason(Path::new("repo "), false).is_none());
        assert!(refused_cwd_reason(Path::new("repo."), false).is_none());
        assert!(refused_cwd_reason(Path::new("a/b /c"), false).is_none());
        assert!(refused_cwd_reason(Path::new("   "), false).is_some());
        assert_eq!(
            refused_cwd_reason(Path::new(""), false),
            Some("cwd_empty_or_whitespace")
        );
    }
}

#[allow(missing_docs)]
#[allow(unreachable_code)]
#[allow(clippy::needless_return)]
pub fn run_git_output_with_timeout(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    input: Option<&[u8]>,
    timeout: std::time::Duration,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError>
{
    #[cfg(target_os = "linux")]
    return run_git_output_with_timeout_inner(cwd, args, env, input, timeout, repo);
    #[cfg(not(target_os = "linux"))]
    return run_git_output_with_timeout_inner(cwd, args, env, input, timeout, repo);
}

#[allow(missing_docs)]
#[allow(unreachable_code)]
#[allow(clippy::needless_return)]
fn run_git_output_with_timeout_inner(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    input: Option<&[u8]>,
    timeout: std::time::Duration,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError>
{
    let prepared = prepare_command(cwd, args, env, repo)?;
    let Command {
        mut command,
        #[cfg(target_os = "linux")]
        filter,
        resolved_cwd,
        #[cfg_attr(windows, allow(unused_variables))]
        confined,
        message,
        neutralized_filters,
        neutralized_merge_drivers,
        display_args,
        #[cfg(not(unix))]
            hooks: _hooks,
    } = prepared;
    if input.is_some() {
        command.stdin(std::process::Stdio::piped());
    } else {
        command.stdin(std::process::Stdio::null());
    }
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        let mut out =
            crate::git_windows::run_git_windows(&command, &resolved_cwd, timeout, input, &message)?;
        if out.exit_code != 0 {
            if let Some(refusal) = crate::git_drivers::detect_neutralized_filter_stop(
                &out.stderr,
                &neutralized_filters,
                &display_args,
            ) {
                return Err(reason_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    &refusal,
                    crate::git_drivers::DRIVER_REFUSAL_REASON,
                ));
            }
            crate::git_drivers::maybe_append_merge_driver_note(
                &mut out.stderr,
                &out.stdout,
                out.exit_code,
                &neutralized_merge_drivers,
                &display_args,
            );
        }
        return Ok(out);
    }
    #[cfg(not(windows))]
    {
        let environment = crate::bounded::command_env(&command);
        let spec = crate::bounded::BoundedSpec {
            program: command.get_program().to_string_lossy().into_owned(),
            args: crate::bounded::command_args(&command),
            env: environment,
            cwd: command
                .get_current_dir()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| resolved_cwd.clone()),
            stdin: match input {
                Some(data) => crate::bounded::BoundedStdin::Bytes(data.to_vec()),
                None => crate::bounded::BoundedStdin::Null,
            },
            timeout,
            cleanup: std::time::Duration::from_secs(1),
            appcontainer_sid: None,
            max_output: git_capture_limit(),
            stdout_cap: git_capture_limit(),
            stderr_cap: git_capture_limit(),
        };
        let outcome = crate::bounded::run_bounded_with_hook(spec, |_child| {
            #[cfg(target_os = "linux")]
            if let Some(filter) = &filter {
                filter.arm(_child);
            }
        });
        if outcome.cleanup != crate::bounded::BoundedCleanup::VerifiedDead {
            return Err(reason_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &message,
                "cleanup_unconfirmed",
            ));
        }
        if outcome.spawn_error.is_some() {
            let reason = outcome.spawn_detail.as_deref().unwrap_or("SPAWN_ERROR");
            return Err(reason_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &message,
                &short_reason(reason.trim()),
            ));
        }
        if outcome.timed_out {
            return Err(reason_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &format!("{message}: it took longer than allowed / 超過時間上限"),
                "deadline",
            ));
        }
        if outcome.output_overflow {
            return Err(reason_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &format!("{message}: its output was larger than allowed / 輸出超過大小上限"),
                "output_overflow",
            ));
        }
        let code = outcome.exit.and_then(|status| status.code()).unwrap_or(-1);
        let mut stderr = outcome.stderr;
        if code != 0 {
            if let Some(refusal) = crate::git_drivers::detect_neutralized_filter_stop(
                &stderr,
                &neutralized_filters,
                &display_args,
            ) {
                return Err(reason_error(
                    wefton_foundation::core_error::ErrorCode::IoError,
                    &refusal,
                    crate::git_drivers::DRIVER_REFUSAL_REASON,
                ));
            }
            crate::git_drivers::maybe_append_merge_driver_note(
                &mut stderr,
                &outcome.stdout,
                code,
                &neutralized_merge_drivers,
                &display_args,
            );
        }
        if confined && stopped_by_limit(code, &stderr) {
            return Err(reason_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                &format!(
                    "{message}: git reached a limit of memory, disk or processor time / git 達到記憶體、磁碟或處理器時間上限"
                ),
                "git_resource_limit",
            ));
        }
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code: code,
            stdout: outcome.stdout,
            stderr,
        })
    }
}
/// Whether a confined git ended because of one of its limits: killed for processor time
/// or file size, or unable to get memory or disk.
#[cfg(not(windows))]
fn stopped_by_limit(code: i32, stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr);
    matches!(code, 137 | 152 | 153)
        || (code != 0
            && [
                "Out of memory",
                "Cannot allocate memory",
                "mmap failed",
                "File too large",
                "No space left",
                "died of signal",
            ]
            .iter()
            .any(|sign| text.contains(sign)))
}

pub fn exclude_from_status(
    repo: &std::path::Path,
    entry: &str,
    git: &wefton_foundation::git_repo::GitRepo,
) -> wefton_execution_ports::process::StatusExcludeOutcome {
    use wefton_execution_ports::process::{
        StatusExcludeOutcome as Outcome, StatusExcludeSkipReason as Reason,
    };
    let skipped = |reason| Outcome::Skipped { reason };
    let result = (|| -> Result<Outcome, Reason> {
        let repo = std::fs::canonicalize(repo).map_err(|_| Reason::PathIdentityUnconfirmed)?;
        let _repo_identity = hold_directory(&repo)?;
        let mut env = inherited_env();
        env.retain(|key, _| {
            if cfg!(windows) {
                !key.to_ascii_uppercase().starts_with("GIT_")
            } else {
                !key.starts_with("GIT_")
            }
        });

        let lookup = |args: &[&str]| {
            let args = args
                .iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>();
            run_git(&repo, &args, &env, None, git).map_err(|error| {
                if matches!(error.details.get("reason"), Some(wefton_foundation::core_error::JsonValue::String(reason)) if reason == "cleanup_unconfirmed") {
                    Reason::CleanupUnconfirmed
                } else {
                    Reason::GitFailed
                }
            })
        };
        let toplevel_output = match lookup(&["rev-parse", "--show-toplevel"]) {
            Ok(output) => Some(output),
            Err(Reason::GitFailed) => None,
            Err(reason) => return Err(reason),
        };
        match toplevel_output {
            Some(output) => {
                let record = exclusion_record(&output)?;
                let discovered = std::fs::canonicalize(repo.join(record))
                    .map_err(|_| Reason::PathIdentityUnconfirmed)?;
                if !toplevel_is_intended(&discovered, &repo, host_platform()) {
                    return Err(Reason::GitFailed);
                }
            }
            None => {
                let bare_output = lookup(&["rev-parse", "--is-bare-repository"])?;
                if exclusion_record(&bare_output)? != "true" {
                    return Err(Reason::GitFailed);
                }
                let gitdir_output = lookup(&["rev-parse", "--absolute-git-dir"])?;
                let gitdir_record = exclusion_record(&gitdir_output)?;
                let gitdir = std::fs::canonicalize(std::path::Path::new(gitdir_record))
                    .map_err(|_| Reason::PathIdentityUnconfirmed)?;
                if !toplevel_is_intended(&gitdir, &repo, host_platform()) {
                    return Err(Reason::GitFailed);
                }
            }
        }
        let common_output = lookup(&["rev-parse", "--git-common-dir"])?;
        let target_output = lookup(&["rev-parse", "--git-path", "info/exclude"])?;
        let common_record = exclusion_record(&common_output)?;
        let target_record = exclusion_record(&target_output)?;
        let common = repo.join(common_record);
        let common = std::fs::canonicalize(common).map_err(|_| Reason::PathIdentityUnconfirmed)?;
        let _common_identity = hold_directory(&common)?;
        let common = normalize_exclusion_path(&common)?;
        let file = normalize_exclusion_path(&repo.join(target_record))?;
        let expected = common.join("info").join("exclude");
        if !is_ancestor(&common, &file, host_platform())
            || !same_path(&file, &expected, host_platform())
        {
            return Err(Reason::PathOutsideGitDir);
        }
        exclude_io::apply_exclude_under_common(&common, entry)
    })();
    result.unwrap_or_else(skipped)
}

fn toplevel_is_intended(discovered: &Path, intended: &Path, platform: &str) -> bool {
    same_path(discovered, intended, platform)
}

#[cfg(test)]
mod toplevel_guard_tests {
    use super::toplevel_is_intended;
    use std::path::Path;

    #[test]
    fn separator_paths_match_only_themselves_on_every_platform() {
        for platform in ["linux", "win32", "darwin"] {
            for intended in ["/outer/a:b/plain", "/outer/a;b/plain", "/outer/plain"] {
                assert!(toplevel_is_intended(
                    Path::new(intended),
                    Path::new(intended),
                    platform
                ));
                assert!(!toplevel_is_intended(
                    Path::new("/outer"),
                    Path::new(intended),
                    platform
                ));
            }
        }
    }
}

fn hold_directory(
    path: &Path,
) -> Result<std::fs::File, wefton_execution_ports::process::StatusExcludeSkipReason> {
    use wefton_execution_ports::process::StatusExcludeSkipReason as Reason;
    if path.to_str().is_none() {
        return Err(Reason::PathIdentityUnconfirmed);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0200_0000);
    }
    // A fifo in place of the folder must refuse, never wait; a link swapped in after the
    // canonicalization must refuse too. The caller passes canonical paths, so these fire on a
    // race only, in the safe direction.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|_| Reason::PathIdentityUnconfirmed)?;
    if !file
        .metadata()
        .map_err(|_| Reason::PathIdentityUnconfirmed)?
        .is_dir()
    {
        return Err(Reason::PathIdentityUnconfirmed);
    }
    Ok(file)
}

fn exclusion_record(
    bytes: &[u8],
) -> Result<&str, wefton_execution_ports::process::StatusExcludeSkipReason> {
    use wefton_execution_ports::process::StatusExcludeSkipReason as Reason;
    let text = std::str::from_utf8(bytes).map_err(|_| Reason::PathInvalid)?;
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if text.is_empty() || text.contains(['\0', '\r', '\n']) {
        return Err(Reason::PathInvalid);
    }
    Ok(text)
}

fn normalize_exclusion_path(
    path: &Path,
) -> Result<PathBuf, wefton_execution_ports::process::StatusExcludeSkipReason> {
    use std::path::Component;
    use wefton_execution_ports::process::StatusExcludeSkipReason as Reason;
    if path.to_str().is_none() || !path.is_absolute() {
        return Err(Reason::PathIdentityUnconfirmed);
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                #[cfg(windows)]
                {
                    use std::path::Prefix;
                    match prefix.kind() {
                        Prefix::VerbatimDisk(drive) => {
                            normalized.push(format!("{}:", char::from(drive)))
                        }
                        Prefix::VerbatimUNC(server, share) => {
                            let mut unc = std::ffi::OsString::from(r"\\");
                            unc.push(server);
                            unc.push(r"\");
                            unc.push(share);
                            normalized.push(unc);
                        }
                        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => {
                            return Err(Reason::PathIdentityUnconfirmed);
                        }
                        _ => normalized.push(prefix.as_os_str()),
                    }
                }
                #[cfg(not(windows))]
                normalized.push(prefix.as_os_str());
            }
            Component::RootDir | Component::Normal(_) => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(Reason::PathIdentityUnconfirmed);
                }
            }
        }
    }
    if normalized.to_str().is_none() {
        return Err(Reason::PathIdentityUnconfirmed);
    }
    Ok(normalized)
}

#[cfg(not(unix))]
struct EmptyHooks(PathBuf);

#[cfg(not(unix))]
impl EmptyHooks {
    fn new() -> std::io::Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..100 {
            let path = std::env::temp_dir().join(format!(
                "wefton-git-hooks-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg(unix)]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(not(unix))]
            let builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "cannot allocate hooks directory",
        ))
    }
}

#[cfg(not(unix))]
impl Drop for EmptyHooks {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Run git in `cwd` and return its standard output on success. `repo` says whose
/// repository it runs for: a seat's worktree verifies against the project's known git
/// folder before git runs.
pub fn run_git(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    input: Option<&[u8]>,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    run_git_with_timeout(cwd, args, env, input, git_timeout(), repo)
}

#[allow(missing_docs)]
pub fn run_git_with_timeout(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    input: Option<&[u8]>,
    timeout: std::time::Duration,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    run_git_with_timeout_inner(cwd, args, env, input, timeout, repo)
}

#[allow(missing_docs)]
fn run_git_with_timeout_inner(
    cwd: &std::path::Path,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    input: Option<&[u8]>,
    timeout: std::time::Duration,
    repo: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    let output = run_git_output_with_timeout(cwd, args, env, input, timeout, repo)?;
    if output.exit_code == 0 {
        Ok(output.stdout)
    } else {
        let first = match args.first() {
            Some(name) => name.clone(),
            None => "git".to_string(),
        };
        let message = format!("git {first} failed");
        let text = String::from_utf8_lossy(&output.stderr);
        let trimmed = text.trim();
        let reason = if trimmed.is_empty() {
            short_reason("git command failed")
        } else {
            short_reason(trimmed)
        };
        Err(reason_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            &message,
            &reason,
        ))
    }
}

pub fn same_path(a: &std::path::Path, b: &std::path::Path, platform: &str) -> bool {
    match (a.to_str(), b.to_str()) {
        (Some(a_text), Some(b_text)) => {
            wefton_foundation::core_path_key::path_key(a_text, platform)
                == wefton_foundation::core_path_key::path_key(b_text, platform)
        }
        (None, None) => a.as_os_str() == b.as_os_str(),
        _ => false,
    }
}

pub fn is_ancestor(ancestor: &std::path::Path, child: &std::path::Path, platform: &str) -> bool {
    let (Some(ancestor_str), Some(child_str)) = (ancestor.to_str(), child.to_str()) else {
        return child != ancestor && child.starts_with(ancestor);
    };
    let separator = if platform == "win32" { '\\' } else { '/' };
    let ancestor_text = ancestor_str.to_string();
    let prefix = if ancestor_text.ends_with(separator) {
        ancestor_text
    } else {
        let mut owned = ancestor_text;
        owned.push(separator);
        owned
    };
    let child_key = wefton_foundation::core_path_key::path_key(child_str, platform);
    let prefix_key = wefton_foundation::core_path_key::path_key(&prefix, platform);
    wefton_foundation::core_path_key::path_key_text(&child_key)
        .starts_with(wefton_foundation::core_path_key::path_key_text(&prefix_key))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativePathRefusal {
    AbsolutePath,
    PathEscapesRepo,
    EmptyPath,
}

fn refusal_reason(refusal: RelativePathRefusal) -> &'static str {
    match refusal {
        RelativePathRefusal::AbsolutePath => "absolute_path",
        RelativePathRefusal::PathEscapesRepo => "path_escapes_repo",
        RelativePathRefusal::EmptyPath => "empty_path",
    }
}

fn refusal_error(
    refusal: RelativePathRefusal,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    reason_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        message,
        refusal_reason(refusal),
    )
}

pub fn normalize_relative_path(
    file: &str,
    platform: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let mut text = file.to_string();
    if platform == "win32" {
        text = text.replace('\\', "/");
    }
    let drive_absolute = platform == "win32"
        && text.len() >= 2
        && text.as_bytes()[0].is_ascii_alphabetic()
        && text.as_bytes()[1] == b':';
    if text.starts_with('/') || drive_absolute {
        return Err(refusal_error(
            RelativePathRefusal::AbsolutePath,
            "path must be relative to the repository",
        ));
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in text.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." && segments.pop().is_none() {
            return Err(refusal_error(
                RelativePathRefusal::PathEscapesRepo,
                "path escapes the repository",
            ));
        } else if segment != ".." {
            segments.push(segment);
        }
    }
    if segments.is_empty() {
        return Err(refusal_error(
            RelativePathRefusal::EmptyPath,
            "path is empty after normalisation",
        ));
    }
    Ok(segments.join("/"))
}

fn to_absolute(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(base) => base.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    let mut absolute = PathBuf::new();
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for component in joined.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                absolute.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::Normal(part) => {
                parts.push(part.to_os_string());
            }
        }
    }
    for part in parts {
        absolute.push(part);
    }
    if absolute.as_os_str().is_empty() {
        strip_verbatim(joined)
    } else {
        strip_verbatim(absolute)
    }
}

fn real_or_same(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(canonical) => strip_verbatim(canonical),
        Err(_) => path.to_path_buf(),
    }
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path
}

fn require_non_empty_text(
    value: &str,
    name: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if value.trim().is_empty() {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            &format!("{name} must be a non-empty string"),
        ));
    }
    Ok(())
}

fn require_branch(branch: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let valid = !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.contains("..")
        && branch
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '/' || c == '-');
    if !valid {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            &format!("invalid branch name: {branch}"),
        ));
    }
    Ok(())
}

fn require_ref(value: &str, name: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if value.is_empty() || value.starts_with('-') {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            &format!("{name} is not a valid git ref"),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWorktreeRequest {
    pub repo_path: std::path::PathBuf,
    pub worktree_path: std::path::PathBuf,
    pub branch: String,
    pub base_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub repo_path: std::path::PathBuf,
    pub worktree_path: std::path::PathBuf,
    pub branch: String,
}

fn join_cwd(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(base) => base.join(path),
            Err(_) => path.to_path_buf(),
        }
    }
}

fn require_path_str<'a>(
    path: &'a Path,
    name: &str,
) -> Result<&'a str, wefton_foundation::core_error::WeftonError> {
    let text = path.to_str().ok_or_else(|| {
        plain_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            &format!("{name} must be valid UTF-8"),
        )
    })?;
    require_non_empty_text(text, name)?;
    Ok(text)
}

#[cfg(unix)]
fn path_from_git_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_git_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// Create a linked worktree of the repository the request names. `git` says whose
/// repository the git calls run for (usually the project record's).
pub fn create_worktree(
    request: &crate::worktree_git::CreateWorktreeRequest,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<crate::worktree_git::CreatedWorktree, wefton_foundation::core_error::WeftonError> {
    require_path_str(&request.repo_path, "repoPath")?;
    require_path_str(&request.worktree_path, "worktreePath")?;
    require_branch(&request.branch)?;
    require_ref(&request.base_ref, "baseRef")?;
    check_cwd(&request.repo_path, "create worktree failed")?;
    check_cwd(&request.worktree_path, "create worktree failed")?;
    let repo = to_absolute(&request.repo_path);
    let worktree = to_absolute(&request.worktree_path);
    if std::fs::symlink_metadata(&worktree).is_ok() {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::Conflict,
            &format!(
                "worktree path already exists: {}",
                worktree.to_string_lossy()
            ),
        ));
    }
    let worktree_arg = require_path_str(&worktree, "worktreePath")?.to_string();
    // The worktree is created empty first, so the confined `worktree add`
    // finds its target bound in and populates it on the host. Without it
    // git would happily create the files in the sandbox alone.
    if let Err(error) = std::fs::create_dir_all(&worktree) {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            &format!(
                "create worktree failed: {}",
                short_reason(error.to_string().trim())
            ),
        ));
    }
    let env = inherited_repo_env();
    let args = vec![
        "worktree".to_string(),
        "add".to_string(),
        "-b".to_string(),
        request.branch.clone(),
        worktree_arg,
        request.base_ref.clone(),
    ];
    run_git(&repo, &args, &env, None, git)?;
    Ok(crate::worktree_git::CreatedWorktree {
        repo_path: repo,
        worktree_path: worktree,
        branch: request.branch.clone(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedWorktree {
    pub repo_path: std::path::PathBuf,
    pub worktree_path: std::path::PathBuf,
}

fn linked_worktrees(
    repo: &Path,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<PathBuf>, wefton_foundation::core_error::WeftonError> {
    let env = inherited_repo_env();
    let args = vec![
        "worktree".to_string(),
        "list".to_string(),
        "--porcelain".to_string(),
    ];
    let output = run_git(repo, &args, &env, None, git)?;
    let platform = host_platform();
    let mut listed = Vec::new();
    for line in output.split(|&b| b == b'\n') {
        let Some(path_bytes) = line.strip_prefix(b"worktree ") else {
            continue;
        };
        let trimmed = path_bytes.strip_suffix(b"\r").unwrap_or(path_bytes);
        let raw_path = path_from_git_bytes(trimmed);
        let candidate = real_or_same(&to_absolute(&raw_path));
        if !same_path(&candidate, repo, platform) {
            listed.push(candidate);
        }
    }
    Ok(listed)
}

pub fn remove_worktree(
    repo_path: &std::path::Path,
    worktree_path: &std::path::Path,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<crate::worktree_git::RemovedWorktree, wefton_foundation::core_error::WeftonError> {
    require_path_str(repo_path, "repoPath")?;
    require_path_str(worktree_path, "worktreePath")?;
    check_cwd(repo_path, "remove worktree failed")?;
    check_cwd(worktree_path, "remove worktree failed")?;
    let joined_repo = join_cwd(repo_path);
    let joined_worktree = join_cwd(worktree_path);
    let has_parent_dir = joined_worktree
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    let repo = to_absolute(repo_path);
    let real_repo = real_or_same(&joined_repo);
    let real_worktree = match std::fs::canonicalize(&joined_worktree) {
        Ok(canonical) => strip_verbatim(canonical),
        Err(_) => {
            if has_parent_dir {
                return Err(plain_error(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "refusing ambiguous parent traversal in worktree path",
                ));
            }
            to_absolute(worktree_path)
        }
    };
    let platform = host_platform();
    if same_path(&real_repo, &real_worktree, platform)
        || is_ancestor(&real_worktree, &real_repo, platform)
    {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "refusing to remove the repository or one of its parent directories",
        ));
    }
    let linked = linked_worktrees(&real_repo, git)?;
    if !linked
        .iter()
        .any(|listed| same_path(listed, &real_worktree, platform))
    {
        return Err(plain_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "path is not a linked worktree of this repository",
        ));
    }
    let target_arg = require_path_str(&real_worktree, "worktreePath")?.to_string();
    let env = inherited_repo_env();
    let args = vec![
        "worktree".to_string(),
        "remove".to_string(),
        "--force".to_string(),
        target_arg,
    ];
    run_git(&real_repo, &args, &env, None, git)?;
    Ok(crate::worktree_git::RemovedWorktree {
        repo_path: repo,
        worktree_path: if has_parent_dir {
            real_worktree
        } else {
            to_absolute(worktree_path)
        },
    })
}

pub fn delete_branch(
    repo_path: &std::path::Path,
    branch: &str,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    require_path_str(repo_path, "repoPath")?;
    require_branch(branch)?;
    check_cwd(repo_path, "delete branch failed")?;
    let repo = to_absolute(repo_path);
    let env = inherited_repo_env();
    let args = vec!["branch".to_string(), "-D".to_string(), branch.to_string()];
    run_git(&repo, &args, &env, None, git)?;
    Ok(())
}

pub fn changed_files(
    worktree_path: &std::path::Path,
    base_ref: &str,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    changed_files_inner(worktree_path, base_ref, git)
}

fn changed_files_inner(
    worktree_path: &std::path::Path,
    base_ref: &str,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    require_path_str(worktree_path, "worktreePath")?;
    require_ref(base_ref, "baseRef")?;
    check_cwd(worktree_path, "list changed files failed")?;
    let worktree = to_absolute(worktree_path);
    let env = inherited_repo_env();
    let tracked_args = vec![
        "diff".to_string(),
        "--name-only".to_string(),
        "--no-renames".to_string(),
        "-z".to_string(),
        base_ref.to_string(),
        "--".to_string(),
    ];
    let untracked_args = vec![
        "ls-files".to_string(),
        "--others".to_string(),
        "--exclude-standard".to_string(),
        "-z".to_string(),
    ];
    let tracked = run_git(&worktree, &tracked_args, &env, None, git)?;
    let untracked = run_git(&worktree, &untracked_args, &env, None, git)?;
    let platform = host_platform();
    let mut names = std::collections::BTreeSet::new();
    for chunk in [tracked, untracked] {
        for part in chunk.split(|&b| b == 0) {
            if part.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(part).map_err(|_| {
                reason_error(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "changed file path is not valid UTF-8",
                    "non_utf8_path",
                )
            })?;
            names.insert(normalize_relative_path(text, platform)?);
        }
    }
    Ok(names.into_iter().collect())
}

pub fn detect_overlap(
    files_a: &[String],
    files_b: &[String],
    platform: &str,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    let case_insensitive = wefton_foundation::core_path_key::paths_case_insensitive(platform);
    let key_of = |file: &str| {
        if case_insensitive {
            file.to_lowercase()
        } else {
            file.to_string()
        }
    };
    let mut in_b = std::collections::BTreeSet::new();
    for file in files_b.iter() {
        if file.is_empty() {
            continue;
        }
        in_b.insert(key_of(&normalize_relative_path(file, platform)?));
    }
    let mut spelled: BTreeMap<String, String> = BTreeMap::new();
    for file in files_a.iter() {
        if file.is_empty() {
            continue;
        }
        let normalised = normalize_relative_path(file, platform)?;
        spelled.entry(key_of(&normalised)).or_insert(normalised);
    }
    let mut shared: Vec<String> = spelled
        .into_iter()
        .filter(|(key, _)| in_b.contains(key))
        .map(|(_, file)| file)
        .collect();
    shared.sort();
    Ok(shared)
}

#[cfg(test)]
mod verbatim_tests {
    use super::strip_verbatim;
    use std::path::PathBuf;

    #[cfg(windows)]
    #[test]
    fn strip_verbatim_disk_unc_and_plain() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\repo\wt")),
            PathBuf::from(r"C:\repo\wt")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\server\share\wt")),
            PathBuf::from(r"\\server\share\wt")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"C:\repo")),
            PathBuf::from(r"C:\repo")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from("/tmp/repo")),
            PathBuf::from("/tmp/repo")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\Volume{x}\repo")),
            PathBuf::from(r"\\?\Volume{x}\repo")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn strip_verbatim_keeps_posix_names() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\repo")),
            PathBuf::from(r"\\?\C:\repo")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\server\share\wt")),
            PathBuf::from(r"\\?\UNC\server\share\wt")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from("/tmp/repo")),
            PathBuf::from("/tmp/repo")
        );
    }
}

#[cfg(test)]
mod absolute_tests {
    use super::to_absolute;
    use std::path::Path;
    #[test]
    fn relative_path_becomes_absolute() {
        assert!(to_absolute(Path::new("rel")).is_absolute());
    }

    #[cfg(unix)]
    #[test]
    fn unix_normalizes_components() {
        assert!(to_absolute(Path::new("/a/b/../c/./d")) == *"/a/c/d");
    }

    #[cfg(windows)]
    #[test]
    fn windows_keeps_drive_and_root() {
        let normalized = to_absolute(Path::new(r"C:\a\b\..\c\.\d"));
        assert!(normalized == *r"C:\a\c\d");
        assert!(normalized.is_absolute());
        let slash_path = to_absolute(Path::new("C:/a/b"));
        assert!(slash_path == *r"C:\a\b");
        assert!(slash_path.is_absolute());
        assert!(to_absolute(Path::new(r"\\?\C:\a\b")) == *r"C:\a\b");
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSourceIdentity {
    pub toplevel: PathBuf,
    pub common_dir: PathBuf,
    pub head: String,
    pub branch: String,
}

fn uncommitted_changes(porcelain: &str) -> wefton_foundation::core_error::WeftonError {
    let names: Vec<&str> = porcelain
        .lines()
        .filter_map(|line| line.get(2..).map(str::trim))
        .collect();
    let mut shown = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
    if names.len() > 5 {
        shown.push_str(", ...");
    }
    let mut error = plain_error(
        wefton_foundation::core_error::ErrorCode::Conflict,
        &format!(
            "this repository has uncommitted changes ({shown}); workers only see committed work. Run `git commit -a` (it commits all changed tracked files and already-staged files; untracked files are not included) or `git stash` (which also leaves untracked files), then run the command again / 此儲存庫有尚未提交的變更（{shown}）；工作代理只看得到已提交的內容。請執行 `git commit -a`（會提交所有已變更的追蹤檔案及已暫存的檔案，但不包括未追蹤檔案）或 `git stash`（也會留下未追蹤檔案），再重新執行指令"
        ),
    );
    error.details.insert(
        "reason".into(),
        wefton_foundation::core_error::JsonValue::String("source_uncommitted_changes".into()),
    );
    error
}

pub fn validate_worker_source(
    source: &Path,
    expected: &WorkerSourceIdentity,
    env: &wefton_contracts::child_env::ChildEnvironment,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mismatch = || {
        plain_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "worker source identity does not match recorded evidence",
        )
    };
    if !source.is_absolute()
        || !expected.toplevel.is_absolute()
        || !expected.common_dir.is_absolute()
        || !matches!(expected.head.len(), 40 | 64)
        || !expected.head.bytes().all(|c| c.is_ascii_hexdigit())
        || expected.branch.is_empty()
    {
        return Err(mismatch());
    }
    let mut clean_env = env.clone();
    clean_env.retain(|key, _| {
        !matches!(
            key.to_ascii_uppercase().as_str(),
            "GIT_DIR"
                | "GIT_WORK_TREE"
                | "GIT_INDEX_FILE"
                | "GIT_COMMON_DIR"
                | "GIT_OBJECT_DIRECTORY"
                | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
        )
    });
    let read = |args: &[&str]| -> Result<String, wefton_foundation::core_error::WeftonError> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let output = run_git(source, &args, &clean_env, None, git)?;
        let text = std::str::from_utf8(&output).map_err(|_| mismatch())?;
        Ok(text.trim_end_matches('\n').to_owned())
    };
    let top = PathBuf::from(read(&["rev-parse", "--show-toplevel"])?)
        .canonicalize()
        .map_err(|_| mismatch())?;
    let common = PathBuf::from(read(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-common-dir",
    ])?)
    .canonicalize()
    .map_err(|_| mismatch())?;
    let branch_ref = format!("refs/heads/{}", expected.branch);
    let sym = run_git(
        source,
        &[
            "symbolic-ref".to_owned(),
            "--quiet".to_owned(),
            branch_ref.clone(),
        ],
        &clean_env,
        None,
        git,
    );
    let branch_head = read(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{branch_ref}^{{commit}}"),
    ])
    .map_err(|_| mismatch())?;
    if top != expected.toplevel
        || common != expected.common_dir
        || sym.is_ok()
        || branch_head != expected.head
    {
        return Err(mismatch());
    }
    // Only commits reach a copy of the source, so untracked files cannot change what a worker
    // sees. Uncommitted changes to tracked files would be silently missing from the copy.
    let changed = read(&["status", "--porcelain", "--untracked-files=no"])?;
    if !changed.is_empty() {
        return Err(uncommitted_changes(&changed));
    }
    Ok(())
}

#[cfg(test)]
mod worker_source_tests {
    use super::*;

    #[test]
    // gitrepo-reviewed: source_validation_rejects_changed_head_and_redirected_git_environment
    fn source_validation_rejects_changed_head_and_redirected_git_environment() {
        let dir = std::env::temp_dir().join(format!(
            "wefton-worker-source-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(&dir)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ]);
        std::fs::write(dir.join("secret"), "token=supersecret").unwrap();
        git(&["add", "secret"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "secret",
        ]);
        let secret_blob = git(&["rev-parse", "HEAD:secret"]);
        git(&["rm", "-q", "secret"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "remove secret",
        ]);
        let expected = WorkerSourceIdentity {
            toplevel: dir.canonicalize().unwrap(),
            common_dir: dir.join(".git").canonicalize().unwrap(),
            head: git(&["rev-parse", "HEAD"]),
            branch: git(&["rev-parse", "--abbrev-ref", "HEAD"]),
        };
        let mut env = inherited_env();
        env.insert("GIT_DIR".into(), "/nonexistent".into());
        env.insert("GIT_WORK_TREE".into(), "/nonexistent".into());
        let person = wefton_foundation::git_repo::GitRepo::person_argument(&dir);
        assert!(validate_worker_source(&dir, &expected, &env, &person).is_ok());
        std::fs::write(dir.join("untracked"), "not copied").unwrap();
        assert!(validate_worker_source(&dir, &expected, &env, &person).is_ok());
        git(&["add", "untracked"]);
        let refused = validate_worker_source(&dir, &expected, &env, &person).unwrap_err();
        assert!(
            refused.message.contains("untracked")
                && refused.message.contains("git stash")
                && refused
                    .message
                    .contains("all changed tracked files and already-staged files")
                && refused.message.contains("untracked files are not included")
                && refused.message.contains("未追蹤檔案")
        );
        git(&["rm", "-qf", "untracked"]);
        let destination = dir.parent().unwrap().join(format!(
            "{}-copy",
            dir.file_name().unwrap().to_string_lossy()
        ));
        let fs =
            wefton_host_state::fs_boundary::host_filesystem_adapter(dir.parent().unwrap()).unwrap();
        let mut stale = expected.clone();
        stale.head = "0".repeat(40);
        assert!(create_private_git_copy(&dir, &destination, &stale, &env, &fs, &person).is_err());
        assert!(!destination.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.parent().unwrap().join(format!(
                "{}-bin",
                dir.file_name().unwrap().to_string_lossy()
            ));
            std::fs::create_dir(&bin).unwrap();
            let script = bin.join("git");
            std::fs::write(&script, "#!/bin/sh\ncase \" $* \" in *\" init \"*) exit 1;; esac\nexec /usr/bin/git \"$@\"\n").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut fail_env = env.clone();
            fail_env.insert("PATH".into(), bin.to_str().unwrap().into());
            assert!(
                create_private_git_copy(&dir, &destination, &expected, &fail_env, &fs, &person)
                    .is_err()
            );
            assert!(!destination.exists());
            std::fs::remove_dir_all(bin).unwrap();
        }
        let copy =
            create_private_git_copy(&dir, &destination, &expected, &env, &fs, &person).unwrap();
        assert_ne!(copy.git_dir, expected.common_dir);
        assert_eq!(copy.head, expected.head);
        assert!(copy.git_dir.starts_with(&copy.worktree));
        let status = std::process::Command::new("git")
            .current_dir(&destination)
            .args(["cat-file", "-e", &secret_blob])
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "copy must not contain historical secret blob"
        );
        std::fs::remove_dir_all(destination).unwrap();
        let mut changed = expected.clone();
        changed.head = "0".repeat(40);
        assert!(validate_worker_source(&dir, &changed, &env, &person).is_err());
        changed = expected.clone();
        changed.common_dir = dir.clone();
        assert!(validate_worker_source(&dir, &changed, &env, &person).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

pub struct PrivateGitCopy {
    pub worktree: PathBuf,
    pub git_dir: PathBuf,
    pub head: String,
    pub ownership: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    /// Git here runs directly while this value lives, before any agent has the copy.
    _filling: crate::host_git::Filling,
}

pub fn path_to_file_url(native: &str) -> String {
    let mut text = native.replace('\\', "/");
    if let Some(rest) = text.strip_prefix("//?/UNC/") {
        return format!("file://{}", encode_file_url_path(rest));
    }
    if let Some(rest) = text.strip_prefix("//?/") {
        text = rest.to_string();
    }
    if let Some(rest) = text.strip_prefix("//") {
        return format!("file://{}", encode_file_url_path(rest));
    }
    if text.starts_with('/') {
        return format!("file://{}", encode_file_url_path(&text));
    }
    format!("file:///{}", encode_file_url_path(&text))
}

fn encode_file_url_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if matches!(
            byte,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
                | b'/'
                | b':'
                | b'@'
        ) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod file_url_tests {
    use super::path_to_file_url;

    #[test]
    fn windows_drive_paths_become_file_urls() {
        assert_eq!(path_to_file_url(r"C:\repo\wt"), "file:///C:/repo/wt");
        assert_eq!(path_to_file_url("C:/repo/wt"), "file:///C:/repo/wt");
        assert_eq!(path_to_file_url(r"\\?\C:\repo\wt"), "file:///C:/repo/wt");
    }

    #[test]
    fn unc_paths_become_file_urls() {
        assert_eq!(
            path_to_file_url(r"\\server\share\wt"),
            "file://server/share/wt"
        );
        assert_eq!(
            path_to_file_url(r"\\?\UNC\server\share\wt"),
            "file://server/share/wt"
        );
    }

    #[test]
    fn posix_paths_become_file_urls() {
        assert_eq!(path_to_file_url("/tmp/repo"), "file:///tmp/repo");
    }

    #[test]
    fn spaces_and_unicode_are_encoded() {
        assert_eq!(path_to_file_url("C:/my repo/wt"), "file:///C:/my%20repo/wt");
        assert_eq!(
            path_to_file_url("C:/repo/wt?x#y"),
            "file:///C:/repo/wt%3Fx%23y"
        );
        assert_eq!(
            path_to_file_url("/tmp/source identity \u{4e2d}\u{6587} "),
            "file:///tmp/source%20identity%20%E4%B8%AD%E6%96%87%20"
        );
    }
}

pub fn create_private_git_copy(
    source: &Path,
    destination: &Path,
    expected: &WorkerSourceIdentity,
    env: &wefton_contracts::child_env::ChildEnvironment,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    git: &wefton_foundation::git_repo::GitRepo,
) -> Result<PrivateGitCopy, wefton_foundation::core_error::WeftonError> {
    let invalid = || {
        plain_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "private Git copy identity mismatch or unavailable",
        )
    };
    if !destination.is_absolute() || destination.exists() || destination.starts_with(source) {
        return Err(invalid());
    }
    validate_worker_source(source, expected, env, git)?;
    let mut clean = env.clone();
    clean.retain(|key, _| !key.to_ascii_uppercase().starts_with("GIT_"));
    clean.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    clean.insert(
        "GIT_CONFIG_GLOBAL".into(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
    );
    let parent_path = destination.parent().ok_or_else(invalid)?;
    let leaf = Path::new(destination.file_name().ok_or_else(invalid)?);
    let parent_pin = filesystem.checked_path(parent_path, false)?;
    let parent = filesystem.acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
        registered_source: parent_path.into(),
        authorized_identity: parent_pin.identity().ok_or_else(invalid)?,
    })?;
    let owned = parent.create_private_directory(leaf)?;
    let identity = owned.identity();
    let filling = crate::host_git::filling(destination).map_err(|_| invalid())?;
    let result = (|| {
        let raw = source.to_str().ok_or_else(invalid)?;
        let windows_file_url;
        let repo = if cfg!(windows) {
            windows_file_url = path_to_file_url(raw);
            windows_file_url.as_str()
        } else {
            raw
        };
        // The destination is wefton's own fresh folder, held by the filling guard
        // below: case (d), no known folder needed. The source keeps the caller's value.
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        // A local fetch needs the source repository's object format, even for depth one.
        let object_format = match expected.head.len() {
            40 => "--object-format=sha1",
            64 => "--object-format=sha256",
            _ => return Err(invalid()),
        };
        for args in [
            vec!["init", "-q", object_format],
            vec!["fetch", "--depth", "1", "--", repo, &expected.head],
            vec!["checkout", "--detach", "FETCH_HEAD"],
        ] {
            let args = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
            run_git(destination, &args, &clean, None, &fresh)?;
        }
        validate_worker_source(source, expected, env, git)?;
        let read = |args: &[&str]| -> Result<String, wefton_foundation::core_error::WeftonError> {
            let args = args.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
            let output = run_git(destination, &args, &clean, None, &fresh)?;
            Ok(std::str::from_utf8(&output)
                .map_err(|_| invalid())?
                .trim()
                .to_owned())
        };
        let head = read(&["rev-parse", "HEAD"])?;
        let git_dir = PathBuf::from(read(&["rev-parse", "--absolute-git-dir"])?)
            .canonicalize()
            .map_err(|_| invalid())?;
        let worktree = destination.canonicalize().map_err(|_| invalid())?;
        if head != expected.head
            || git_dir == expected.common_dir
            || !git_dir.starts_with(&worktree)
        {
            return Err(invalid());
        }
        Ok(PrivateGitCopy {
            worktree,
            git_dir,
            head,
            ownership: owned,
            _filling: filling,
        })
    })();
    if let Err(error) = result {
        // Keep the cause: a failed cleanup is added to the copy error, it does
        // not replace it.
        // A stopped Git child can still hold the directory while it exits.
        return match crate::tree_removal::retry_removal_while_held(
            crate::tree_removal::CREATED_TREE_RELEASE_WAIT,
            &mut || parent.remove_tree_expect(leaf, &identity),
        ) {
            Ok(true) => Err(error),
            Ok(false) => Err(wefton_foundation::core_error::WeftonError {
                message: format!(
                    "{}; copy cleanup failed: private Git copy was absent",
                    error.message
                ),
                ..error
            }),
            Err(cleanup) => Err(wefton_foundation::core_error::WeftonError {
                message: format!(
                    "{}; copy cleanup failed: {}",
                    error.message, cleanup.message
                ),
                ..error
            }),
        };
    }
    result
}

#[cfg(all(test, target_os = "linux"))]
mod launch_identity_tests {
    use super::{launch_identity, launch_identity_over};

    #[test]
    fn ambient_git_settings_do_not_name_the_author() {
        let mut host: std::collections::BTreeMap<String, String> = std::env::vars().collect();
        for (name, value) in [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", "Ambient"),
        ] {
            host.insert(name.into(), value.into());
        }
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        assert_ne!(launch_identity_over(host, &fresh, "a").name, "Ambient");
    }
    use std::path::Path;
    use std::process::Command;

    fn git(cwd: &Path, args: &[&str], env: &[(String, String)]) -> String {
        let out = Command::new("git")
            .current_dir(cwd)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .envs(env.iter().map(|(key, value)| (key, value)))
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// The verified folder a project row would hold for `common`: canonical with
    /// its device and inode, as the person's open stored it.
    fn verified(common: &std::path::Path) -> wefton_foundation::git_repo::VerifiedGitFolder {
        use wefton_foundation::git_repo::VerifiedGitFolder;
        let common = common.canonicalize().unwrap();
        let (dev, ino) = VerifiedGitFolder::file_id(&common).unwrap();
        VerifiedGitFolder::new(common, dev, ino)
    }

    #[test]
    // gitrepo-reviewed: a_linked_worktree_and_a_forged_tree_both_commit_as_the_project_says
    fn a_linked_worktree_and_a_forged_tree_both_commit_as_the_project_says() {
        if !crate::host_git::bubblewrap_usable() {
            eprintln!("SKIP launch identity: bwrap is not installed");
            return;
        }
        let root = std::env::temp_dir().join(format!("wefton-launch-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (main, linked, forged) = (root.join("main"), root.join("linked"), root.join("forged"));
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(&forged).unwrap();
        git(&main, &["init", "-q"], &[]);
        git(&main, &["config", "user.name", "Pat Example"], &[]);
        git(&main, &["config", "user.email", "pat@example.invalid"], &[]);
        git(&main, &["config", "user.signingkey", "SECRETKEYID"], &[]);
        git(
            &main,
            &["commit", "-q", "--allow-empty", "-m", "first"],
            &[],
        );
        git(
            &main,
            &["worktree", "add", "-q", linked.to_str().unwrap()],
            &[],
        );
        assert!(linked.join(".git").is_file(), "a linked worktree");

        // The agent's own tree names somebody else, and asks for signing.
        git(&forged, &["init", "-q"], &[]);
        git(&forged, &["config", "user.name", "Forged"], &[]);
        git(
            &forged,
            &["config", "user.email", "forged@example.invalid"],
            &[],
        );
        git(&forged, &["config", "commit.gpgsign", "true"], &[]);

        {
            let stored = verified(&main.join(".git"));
            let project = wefton_foundation::git_repo::GitRepo::project_record(&stored);
            let identity = launch_identity(&project, "agent_1");
            assert_eq!(identity.name, "Pat Example");
            assert_eq!(identity.email, "pat@example.invalid");
            let env: Vec<_> = wefton_execution_ports::git_identity::launch_env(&identity)
                .into_iter()
                .collect();
            assert!(env.iter().all(|(_, value)| !value.contains("SECRETKEYID")));
            git(
                &forged,
                &["commit", "-q", "--allow-empty", "-m", "work"],
                &env,
            );
            assert_eq!(
                git(&forged, &["log", "-1", "--format=%an <%ae>|%cn <%ce>"], &[]),
                "Pat Example <pat@example.invalid>|Pat Example <pat@example.invalid>"
            );
        }
        // A linked worktree project lends its verified settings through the record
        // value: the identity is the project's, not the fallback.
        let empty_home = root.join("empty-home");
        std::fs::create_dir_all(&empty_home).unwrap();
        let env: std::collections::BTreeMap<String, String> = [
            ("HOME".to_string(), empty_home.to_str().unwrap().to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]
        .into();
        let stored = verified(&main.join(".git"));
        let project = wefton_foundation::git_repo::GitRepo::project_record(&stored);
        let identity = launch_identity_over(env, &project, "agent_1");
        assert_eq!(identity.name, "Pat Example");
        assert_eq!(identity.email, "pat@example.invalid");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// R8 identity: the project is a linked worktree, and the launch identity is read
    /// from its verified settings through the record value.
    #[test]
    // gitrepo-reviewed: linked_project_identity_is_read_through_the_record_value
    fn linked_project_identity_is_read_through_the_record_value() {
        let root =
            std::env::temp_dir().join(format!("wefton-launch-id-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (main, linked) = (root.join("main"), root.join("linked"));
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q"], &[]);
        git(&main, &["config", "user.name", "Pat Example"], &[]);
        git(&main, &["config", "user.email", "pat@example.invalid"], &[]);
        git(
            &main,
            &["commit", "-q", "--allow-empty", "-m", "first"],
            &[],
        );
        git(
            &main,
            &["worktree", "add", "-q", linked.to_str().unwrap()],
            &[],
        );
        assert!(linked.join(".git").is_file(), "a linked worktree");
        let path = std::env::var_os("PATH")
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/usr/bin:/bin".to_string());
        let env: std::collections::BTreeMap<String, String> = [("PATH".to_string(), path)].into();
        let stored = verified(&main.join(".git"));
        let project = wefton_foundation::git_repo::GitRepo::project_record(&stored);
        let identity = launch_identity_over(env, &project, "agent_1");
        assert_eq!(identity.name, "Pat Example");
        assert_eq!(identity.email, "pat@example.invalid");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn email_alone_leaves_both_fields_to_the_worker_identity() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join(".gitconfig"),
            "[user]\nemail = a@example.invalid\n",
        )
        .unwrap();
        let env = [
            ("HOME".into(), home.path().to_str().unwrap().to_owned()),
            ("PATH".into(), "/usr/bin:/bin".into()),
        ]
        .into();
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        assert_eq!(
            launch_identity_over(env, &fresh, "agent_1"),
            wefton_execution_ports::git_identity::wefton_identity("agent_1")
        );
    }

    #[test]
    // gitrepo-reviewed: persons_own_settings_are_read_without_a_repository
    fn persons_own_settings_are_read_without_a_repository() {
        if !crate::host_git::bubblewrap_usable() {
            eprintln!("SKIP launch identity: bwrap is not installed");
            return;
        }
        let root =
            std::env::temp_dir().join(format!("wefton-launch-id-global-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            "[user]\n\tname = Ada Person\n\temail = ada@example.invalid\n",
        )
        .unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"], &[]);
        let env: std::collections::BTreeMap<String, String> = [
            ("HOME".to_string(), home.to_str().unwrap().to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]
        .into();
        // No project: the person's own identity, read without confining `/`.
        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
        let prepared = crate::host_git::host_git(
            Path::new("/"),
            ["config", "--global", "--get", "user.name"],
            &env,
            &fresh,
        )
        .unwrap();
        assert!(!prepared.confined);
        let identity = launch_identity_over(env.clone(), &fresh, "agent_1");
        assert_eq!(identity.name, "Ada Person");
        assert_eq!(identity.email, "ada@example.invalid");
        // A project without an identity falls back to the person's own.
        let stored = verified(&repo.join(".git"));
        let project = wefton_foundation::git_repo::GitRepo::project_record(&stored);
        let identity = launch_identity_over(env.clone(), &project, "agent_1");
        assert_eq!(identity.name, "Ada Person");
        assert_eq!(identity.email, "ada@example.invalid");
        // A project with an identity wins over the person's.
        git(&repo, &["config", "user.name", "Repo Name"], &[]);
        git(
            &repo,
            &["config", "user.email", "repo@example.invalid"],
            &[],
        );
        let identity = launch_identity_over(env.clone(), &project, "agent_1");
        assert_eq!(identity.name, "Repo Name");
        assert_eq!(identity.email, "repo@example.invalid");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod seat_known_tests {
    use super::git_command;
    use std::path::{Path, PathBuf};
    use wefton_foundation::git_repo::GitRepo;

    /// R8 provenance: even a hostile worktree (a `.git` fifo that would hang any reader)
    /// cannot affect construction: the constructors take stored values, never content.
    #[cfg(unix)]
    #[test]
    // gitrepo-reviewed: constructors_ignore_hostile_worktree_content
    fn constructors_ignore_hostile_worktree_content() {
        use wefton_foundation::git_repo::{GitRepoCase, VerifiedGitFolder};
        let root = std::env::temp_dir().join(format!("wefton-r8-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fifo = root.join(".git");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success());
        // Any content read here would hang on the fifo: construction returns at once.
        let start = std::time::Instant::now();
        let stored = VerifiedGitFolder::new(root.join(".git"), 7, 9);
        let project = GitRepo::project_record(&stored);
        let seat = GitRepo::seat_record(&root, &stored);
        let person = GitRepo::person_argument(&root);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(project.case(), GitRepoCase::Project);
        assert_eq!(project.known_source(), Some(root.join(".git").as_path()));
        assert_eq!(seat.seat(), Some(root.as_path()));
        assert_eq!(person.known_source(), Some(root.as_path()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The verified folder a project row would hold for `common`: canonical with
    /// its device and inode, as the person's open stored it.
    fn verified(common: &Path) -> wefton_foundation::git_repo::VerifiedGitFolder {
        use wefton_foundation::git_repo::VerifiedGitFolder;
        let common = common.canonicalize().unwrap();
        let (dev, ino) = VerifiedGitFolder::file_id(&common).unwrap();
        VerifiedGitFolder::new(common, dev, ino)
    }

    fn root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("wefton-seat-known-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root.canonicalize().unwrap()
    }

    /// Raw git outside any sandbox, for fixtures and the expected answers.
    fn git(cwd: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .current_dir(cwd)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("LC_ALL", "C")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap()
    }

    fn committed_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        assert!(git(dir, &["init", "-q", "-b", "main"]).status.success());
        assert!(git(dir, &["config", "user.name", "Test"]).status.success());
        assert!(
            git(dir, &["config", "user.email", "test@example.invalid"])
                .status
                .success()
        );
        assert!(
            git(dir, &["commit", "-q", "--allow-empty", "-m", "initial"])
                .status
                .success()
        );
    }

    // A seat's worktree works through the production entry: with the project's known folder
    // git answers as outside; without it the command is refused, naming the folder.
    #[test]
    // gitrepo-reviewed: seat_worktree_runs_git_with_the_known_folder
    fn seat_worktree_runs_git_with_the_known_folder() {
        let outside = root("seat");
        let main = outside.join("main");
        committed_repo(&main);
        let seat = outside.join("seat");
        assert!(
            git(
                &main,
                &[
                    "worktree",
                    "add",
                    "-q",
                    seat.to_str().unwrap(),
                    "-b",
                    "side"
                ]
            )
            .status
            .success()
        );
        assert!(seat.join(".git").is_file(), "a linked worktree");
        let stored = verified(&main.join(".git"));
        let repo = GitRepo::seat_record(&seat, &stored);
        for args in [
            ["status", "--porcelain"].as_slice(),
            ["rev-parse", "HEAD"].as_slice(),
        ] {
            let inside = git_command(&seat, args, &repo)
                .and_then(|mut command| {
                    command
                        .env("LC_ALL", "C")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .output()
                })
                .unwrap();
            let expected = git(&seat, args);
            assert_eq!(
                inside.status.success(),
                expected.status.success(),
                "{args:?}"
            );
            assert_eq!(inside.stdout, expected.stdout, "{args:?}");
        }
        let fresh = GitRepo::wefton_made();
        let refusal = git_command(&seat, ["status"], &fresh)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.contains("stands outside the sandbox")
                && refusal.contains("open the repository that holds it"),
            "{refusal}"
        );
        std::fs::remove_dir_all(outside).unwrap();
    }

    // The main repository works through the production entry without any known folder.
    #[test]
    fn main_checkout_runs_git_without_a_known_folder() {
        let outside = root("main");
        let main = outside.join("main");
        committed_repo(&main);
        for args in [
            ["status", "--porcelain"].as_slice(),
            ["rev-parse", "HEAD"].as_slice(),
        ] {
            let fresh = GitRepo::wefton_made();
            let inside = git_command(&main, args, &fresh)
                .and_then(|mut command| {
                    command
                        .env("LC_ALL", "C")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .output()
                })
                .unwrap();
            let expected = git(&main, args);
            assert_eq!(
                inside.status.success(),
                expected.status.success(),
                "{args:?}"
            );
            assert_eq!(inside.stdout, expected.stdout, "{args:?}");
        }
        std::fs::remove_dir_all(outside).unwrap();
    }
}
