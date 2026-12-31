//! The process boundary of a prepared Git ref transaction. No input is sent
//! until its writer can be identified again by publication recovery.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::git_repo::GitRepo;

#[cfg(target_os = "linux")]
#[path = "ref_transaction_process_linux.rs"]
mod native;
#[cfg(windows)]
#[path = "ref_transaction_process_windows.rs"]
mod native;

pub struct RefWriter {
    child: native::Child,
    identity: String,
}

impl RefWriter {
    pub fn spawn(
        cwd: &Path,
        hooks_config: &str,
        env: &ChildEnvironment,
        repo: &GitRepo,
        deadline: Instant,
    ) -> io::Result<Self> {
        let mut env = env.clone();
        wefton_contracts::child_env::git_message_locale(&mut env);
        env.retain(|key, _| {
            !matches!(
                key.to_ascii_uppercase().as_str(),
                "GIT_DIR"
                    | "GIT_WORK_TREE"
                    | "GIT_INDEX_FILE"
                    | "GIT_EXEC_PATH"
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
        let args = wefton_execution_ports::process::review_git_argv_extra(
            &["maintenance.auto=false", "gc.auto=0", hooks_config],
            &["update-ref", "--no-deref", "--stdin"],
        );
        let command = crate::host_git::host_git(cwd, args, &env, repo)?;
        let (child, identity) = native::spawn(command, cwd, deadline)?;
        Ok(Self { child, identity })
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.child.take_stdin()
    }

    pub fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.take_stdout()
    }

    /// Wait for the normal exit, then for the whole writer to be gone. An
    /// early wrapper exit cannot by itself establish that Git has exited.
    pub fn wait(&mut self, deadline: Instant) -> Option<bool> {
        loop {
            if let Some(success) = self.child.exited()
                && self.child.end(false, deadline)
            {
                return Some(success);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
    }

    pub fn end(&mut self, deadline: Instant) -> bool {
        self.child.end(true, deadline)
    }
}

/// Recover a writer owned by a prior promotion, giving EOF a chance to
/// release a prepared transaction before forcibly ending it.
pub fn end_recorded_writer(identity: &str, deadline: Instant) -> bool {
    native::recover(identity, deadline)
}
