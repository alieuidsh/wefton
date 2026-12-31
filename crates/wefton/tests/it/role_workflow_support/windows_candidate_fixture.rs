use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

fn git(work: &std::path::Path, args: &[&str]) -> Result<Vec<u8>, WeftonError> {
    git_input(work, args, None)
}

fn git_input(
    work: &std::path::Path,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, WeftonError> {
    let env = ["PATH", "SystemRoot", "TEMP", "TMP"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok().map(|value| (key.into(), value)))
        .collect();
    let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    wefton_process::worktree_git::run_git(work, &args, &env, input, &fresh)
}

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message:
            "A sealed candidate for this assignment and report revision could not be confirmed"
                .into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

struct Lease(wefton_messages::task_lifecycle::CandidateWitness);

impl wefton_messages::task_lifecycle::CandidateLease for Lease {
    fn witness(&self) -> &wefton_messages::task_lifecycle::CandidateWitness {
        &self.0
    }
    fn revalidate(&self, _: &dyn StatePorts) -> Result<(), WeftonError> {
        Ok(())
    }
    fn registered(self: Box<Self>) {}
}

pub(super) struct Collector;

impl wefton_messages::task_lifecycle::NativeReportGit for Collector {
    fn collect(
        &self,
        _: &dyn StatePorts,
        worker: &wefton_state_ports::store::StoredRecord,
        scope: &wefton_messages::task_lifecycle::CandidateScope,
        claimed_tip: &str,
    ) -> Result<
        Box<dyn wefton_messages::task_lifecycle::CandidateLease>,
        wefton_messages::task_lifecycle::CandidateCollectionError,
    > {
        let failure = wefton_messages::task_lifecycle::CandidateCollectionError::Refused;
        if worker.fields.get("testCollectorReply") != Some(&JsonValue::String("e5".into())) {
            return Err(failure(refused("win_candidate_unconfirmed")));
        }
        let work = match worker.fields.get("worktree") {
            Some(JsonValue::String(path)) => std::path::Path::new(path),
            _ => return Err(failure(refused("win_candidate_unconfirmed"))),
        };
        let base = git(work, &["rev-list", "--max-parents=0", "HEAD"]).map_err(failure)?;
        let base = std::str::from_utf8(&base)
            .map_err(|_| failure(refused("win_candidate_unconfirmed")))?
            .trim();
        let witness = wefton_messages::task_lifecycle::CandidateWitness {
            scope: scope.clone(),
            base: base.into(),
            tip: claimed_tip.to_owned(),
            repo_identity: "e5 fixture repository".into(),
            reference: scope.candidate_ref().map_err(failure)?,
            owner_epoch: "e5-fixture".into(),
        };
        Ok(Box::new(Lease(witness)))
    }
    fn verify_registered(
        &self,
        _: &dyn StatePorts,
        witness: &wefton_messages::task_lifecycle::CandidateWitness,
    ) -> Result<(), WeftonError> {
        if witness.owner_epoch == "e5-fixture" && witness.repo_identity == "e5 fixture repository" {
            Ok(())
        } else {
            Err(refused("win_candidate_unconfirmed"))
        }
    }
    fn cleanup_closed(
        &self,
        state: &dyn StatePorts,
        witness: &wefton_messages::task_lifecycle::CandidateWitness,
    ) -> Result<(), WeftonError> {
        self.verify_registered(state, witness)
    }
}

struct Repo {
    work: std::path::PathBuf,
    tip: String,
    identity: wefton_state_ports::filesystem::EntryIdentity,
}

impl wefton_review::review_copy::archive_copy::WindowsCandidateRepo for Repo {
    fn source(
        &self,
    ) -> (
        &std::path::Path,
        &wefton_state_ports::filesystem::EntryIdentity,
    ) {
        (&self.work, &self.identity)
    }
    fn resolve_ref(&self) -> Result<String, WeftonError> {
        Ok(self.tip.clone())
    }
    fn instruction_git(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, WeftonError> {
        git_input(&self.work, args, input)
    }
    fn diff_exact(&self, base: &str, tip: &str, names_only: bool) -> Result<Vec<u8>, WeftonError> {
        let mut args = vec!["diff"];
        if names_only {
            args.push("--name-only");
        }
        args.extend(["-z", base, tip, "--"]);
        git(&self.work, &args)
    }
}

/// Git port of the review owner on Windows. Like the installed build, every
/// review Git read is answered from the sealed candidate of the task under
/// review, never from the live worker checkout.
pub(super) struct ReviewGit {
    pub(super) state: std::sync::Arc<dyn StatePorts>,
    pub(super) project: String,
    pub(super) task: String,
}

impl ReviewGit {
    fn with_candidate<T>(
        &self,
        use_candidate: impl FnOnce(
            &wefton_review::review_copy::archive_copy::WindowsReviewCandidate<'_>,
            &dyn wefton_review::review_copy::archive_copy::WindowsCandidateRepo,
        ) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let report = self
            .state
            .project_store(&self.project)?
            .get("tasks", &self.task)?
            .ok_or_else(|| refused("windows_review_candidate_missing"))?;
        let candidate =
            wefton_review::review_copy::archive_copy::WindowsReviewCandidate::from_report(
                &self.project,
                &report,
            )?;
        let repo = open_candidate(self.state.as_ref(), &candidate)?;
        if repo.resolve_ref()? != candidate.tip {
            return Err(refused("windows_review_candidate_stale"));
        }
        use_candidate(&candidate, repo.as_ref())
    }
}

impl wefton_execution_ports::process::GitRunPort for ReviewGit {
    fn head_commit(
        &self,
        _checkout: &std::path::Path,
        _whose: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<String, WeftonError> {
        self.with_candidate(|candidate, _| Ok(candidate.tip.into()))
    }

    fn run_git(
        &self,
        _checkout: &std::path::Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        let operation_refused = || refused("windows_review_git_operation_refused");
        if !env.is_empty() || input.is_some() {
            return Err(operation_refused());
        }
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        // Past the one function's globals to the operation itself.
        let mut words = args.as_slice();
        if words.first() != Some(&"--no-replace-objects") {
            return Err(operation_refused());
        }
        words = &words[1..];
        while words.first() == Some(&"-c") && words.len() >= 3 {
            words = &words[2..];
        }
        if words.first() == Some(&"--no-pager") {
            words = &words[1..];
        }
        self.with_candidate(|candidate, repo| {
            match words {
                [
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--ignore-submodules=none",
                    "--no-color",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    "--submodule=short",
                    "--name-only",
                    "--no-renames",
                    "-z",
                    base,
                    tip,
                    "--",
                ] if *base == candidate.base && *tip == candidate.tip => {}
                _ => return Err(operation_refused()),
            };
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout: repo.diff_exact(candidate.base, candidate.tip, true)?,
                stderr: Vec::new(),
            })
        })
    }
}

pub(super) fn open_candidate(
    state: &dyn StatePorts,
    candidate: &wefton_review::review_copy::archive_copy::WindowsReviewCandidate<'_>,
) -> Result<Box<dyn wefton_review::review_copy::archive_copy::WindowsCandidateRepo>, WeftonError> {
    let worker = state
        .project_store(candidate.project)?
        .get("agents", candidate.agent)?
        .ok_or_else(|| refused("windows_review_candidate_source_unavailable"))?;
    let work = match worker.fields.get("worktree") {
        Some(JsonValue::String(value)) => std::path::PathBuf::from(value),
        _ => return Err(refused("windows_review_candidate_source_unavailable")),
    };
    let pinned = state.filesystem().checked_path(&work, false)?;
    let identity = pinned
        .identity()
        .ok_or_else(|| refused("windows_review_candidate_source_unavailable"))?;
    pinned.close()?;
    Ok(Box::new(Repo {
        work,
        tip: candidate.tip.to_owned(),
        identity,
    }))
}
