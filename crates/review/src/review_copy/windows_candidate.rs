use super::*;
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq)]
pub struct WindowsReviewCandidate<'a> {
    pub project: &'a str,
    pub agent: &'a str,
    pub task: &'a str,
    pub revision: u64,
    pub base: &'a str,
    pub tip: &'a str,
    pub prior_tip: Option<&'a str>,
    pub repo_identity: &'a JsonValue,
    pub owner_epoch: &'a JsonValue,
    pub reference: &'a str,
}

#[cfg(any(windows, test))]
pub(super) fn candidate_refused(reason: &str) -> WeftonError {
    fail(
        ErrorCode::Forbidden,
        "Windows review requires the sealed candidate for this exact report / Windows 審查必須使用此份確切報告的封存候選提交".into(),
        vec![("reason".into(), s(reason))],
    )
}

#[cfg(any(windows, test))]
pub(in super::super) fn ref_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && !value.ends_with('.')
        && !value.ends_with(".lock")
        && !value.contains("..")
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
}

/// The native candidate is sealed to the worker's report. A blind review
/// binds its own request, revision and copy, but never retags that seal.
#[cfg(any(windows, test))]
pub(crate) fn candidate_report<'a>(
    row: &'a wefton_state_ports::store::StoredRecord,
    load: impl FnOnce(&str) -> Result<wefton_state_ports::store::StoredRecord, WeftonError>,
) -> Result<std::borrow::Cow<'a, wefton_state_ports::store::StoredRecord>, WeftonError> {
    use crate::review_assign::lifecycle::string;
    let Some(original) = string(&row.fields, "second_look_of") else {
        return Ok(std::borrow::Cow::Borrowed(row));
    };
    let report = load(original)?;
    if original == row.id
        || report.id != original
        || !report.fields.contains_key("winCandidate")
        || ["projectId", "assignee", "base", "tip"]
            .iter()
            .any(|key| row.fields.get(*key) != report.fields.get(*key))
        || !wefton_feature_ports::review_freshness::selected_pass(&report.fields).is_some_and(
            |pass| {
                string(pass, "id").is_some()
                    && string(pass, "id") == string(&row.fields, "sampleReview")
                    && string(pass, "reviewedOid") == string(&row.fields, "tip")
            },
        )
    {
        return Err(candidate_refused("windows_review_candidate_mismatch"));
    }
    Ok(std::borrow::Cow::Owned(report))
}

#[cfg(any(windows, test))]
impl<'a> WindowsReviewCandidate<'a> {
    pub fn from_report(
        project: &'a str,
        task: &'a wefton_state_ports::store::StoredRecord,
    ) -> Result<Self, WeftonError> {
        use crate::review_assign::lifecycle::{fields, string, unsigned};
        use wefton_foundation::core_ids::is_task_id;

        let unbound = || candidate_refused("windows_review_candidate_mismatch");
        let agent = string(&task.fields, "assignee").ok_or_else(unbound)?;
        let revision = unsigned(&task.fields, "reportRevision")
            .filter(|n| *n > 0)
            .ok_or_else(unbound)?;
        let oid = |value: Option<&'a str>| {
            value
                .filter(|oid| oid.len() == 40 && valid_commit(oid))
                .ok_or_else(unbound)
        };
        let tip = oid(string(&task.fields, "tip"))?;
        if string(&task.fields, "projectId") != Some(project)
            || !ref_component(project)
            || !ref_component(agent)
            || !is_task_id(&task.id)
        {
            return Err(unbound());
        }
        let witness = task
            .fields
            .get("winCandidate")
            .and_then(fields)
            .ok_or_else(|| candidate_refused("windows_review_candidate_missing"))?;
        let base = oid(string(witness, "base"))?;
        if task.fields.get("base").is_some_and(|value| {
            !matches!(value, JsonValue::Null) && string(&task.fields, "base") != Some(base)
        }) {
            return Err(unbound());
        }
        let reference = string(witness, "ref").ok_or_else(unbound)?;
        if reference != format!("refs/wefton/candidates/{project}/{}/r{revision}", task.id)
            || unsigned(witness, "reportRevision") != Some(revision)
            || [
                ("projectId", project),
                ("agentId", agent),
                ("taskId", task.id.as_str()),
                ("tip", tip),
            ]
            .into_iter()
            .any(|(key, expected)| string(witness, key) != Some(expected))
        {
            return Err(unbound());
        }
        let evidence = |name| {
            witness
                .get(name)
                .filter(|value| **value != JsonValue::Null)
                .ok_or_else(unbound)
        };
        Ok(Self {
            project,
            agent,
            task: &task.id,
            revision,
            base,
            tip,
            prior_tip: None,
            repo_identity: evidence("repoIdentity")?,
            owner_epoch: evidence("ownerEpoch")?,
            reference,
        })
    }

    pub(crate) fn require_tip(&self, live: &str) -> Result<(), WeftonError> {
        if live != self.tip {
            return Err(candidate_refused("windows_review_candidate_stale"));
        }
        Ok(())
    }
}

#[cfg(windows)]
pub trait WindowsCandidateRepo {
    fn source(&self) -> (&Path, &EntryIdentity);
    fn resolve_ref(&self) -> Result<String, WeftonError>;
    fn instruction_git(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, WeftonError>;
    fn diff_exact(&self, base: &str, tip: &str, names_only: bool) -> Result<Vec<u8>, WeftonError>;
}

#[cfg(windows)]
pub(crate) type WindowsCandidateOpener = fn(
    &dyn wefton_state_ports::store::StatePorts,
    &WindowsReviewCandidate<'_>,
) -> Result<Box<dyn WindowsCandidateRepo>, WeftonError>;

#[cfg(windows)]
static WINDOWS_CANDIDATE_OPENER: std::sync::OnceLock<WindowsCandidateOpener> =
    std::sync::OnceLock::new();

#[cfg(windows)]
pub fn install_windows_candidate_opener(open: WindowsCandidateOpener) {
    let _ = WINDOWS_CANDIDATE_OPENER.set(open);
}

#[cfg(windows)]
pub(in super::super) fn installed_candidate_opener() -> Option<WindowsCandidateOpener> {
    WINDOWS_CANDIDATE_OPENER.get().copied()
}

#[cfg(windows)]
pub fn open_windows_candidate_repo(
    state: &dyn wefton_state_ports::store::StatePorts,
    candidate: &WindowsReviewCandidate<'_>,
) -> Result<Box<dyn WindowsCandidateRepo>, WeftonError> {
    let opener = installed_candidate_opener()
        .ok_or_else(|| candidate_refused("windows_review_candidate_source_unavailable"))?;
    opener(state, candidate)
}

#[cfg(windows)]
pub struct WindowsReviewGit {
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: String,
    task: String,
}

#[cfg(windows)]
impl WindowsReviewGit {
    pub fn new(
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        project: String,
        task: String,
    ) -> Self {
        Self {
            state,
            project,
            task,
        }
    }

    fn with_candidate<T>(
        &self,
        use_candidate: impl FnOnce(
            &WindowsReviewCandidate<'_>,
            &dyn WindowsCandidateRepo,
        ) -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let store = self.state.project_store(&self.project)?;
        let report = crate::review_assign::lifecycle::task(store, &self.project, &self.task)?;
        let source = candidate_report(&report, |id| {
            crate::review_assign::lifecycle::task(store, &self.project, id)
        })?;
        let candidate = WindowsReviewCandidate::from_report(&self.project, &source)?;
        let repo = open_windows_candidate_repo(self.state.as_ref(), &candidate)?;
        candidate.require_tip(&repo.resolve_ref()?)?;
        use_candidate(&candidate, repo.as_ref())
    }
}

#[cfg(windows)]
impl GitRunPort for WindowsReviewGit {
    fn head_commit(
        &self,
        _legacy_checkout: &Path,
        _whose: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<String, WeftonError> {
        self.with_candidate(|candidate, _| Ok(candidate.tip.into()))
    }

    fn run_git(
        &self,
        _legacy_checkout: &Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        let refusal = || candidate_refused("windows_review_git_operation_refused");
        if !env.is_empty() || input.is_some() {
            return Err(refusal());
        }
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        // Past the one function's globals (replace refs off, then `-c`
        // settings, then the pager off) to the operation itself.
        let mut words = args.as_slice();
        if words.first() != Some(&"--no-replace-objects") {
            return Err(refusal());
        }
        words = &words[1..];
        while words.first() == Some(&"-c") && words.len() >= 3 {
            words = &words[2..];
        }
        if words.first() == Some(&"--no-pager") {
            words = &words[1..];
        }
        self.with_candidate(|candidate, repo| {
            // The name list through the one door; every other operation is
            // refused, and its caller goes on without it.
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
                _ => return Err(refusal()),
            };
            let stdout = repo.diff_exact(candidate.base, candidate.tip, true)?;
            Ok(wefton_execution_ports::process::GitRunOutput {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
            })
        })
    }
}
