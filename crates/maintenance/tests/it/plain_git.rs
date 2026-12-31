//! A git preparation for process doubles: the plain words, with nothing confined.

use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{GitRunOutput, GitRunPort, PreparedGit};
use wefton_foundation::core_error::WeftonError;

pub struct PlainGit;

impl GitRunPort for PlainGit {
    fn prepare_git(
        &self,
        _cwd: &std::path::Path,
        args: Vec<String>,
        env: &ChildEnvironment,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<PreparedGit, WeftonError> {
        Ok(PreparedGit {
            command: "git".into(),
            argv: args,
            environment: env.clone(),
            controls: wefton_execution_ports::process::SpawnControls::none(),
            lent: None,
        })
    }

    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &ChildEnvironment,
        _stdin: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<GitRunOutput, WeftonError> {
        unreachable!("these doubles only prepare git")
    }
}
