use super::{oid, refuse, string, text};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
#[cfg(any(windows, all(test, target_os = "linux")))]
use {
    super::{TaskLifecycle, TaskRecord, require_claim, status::require_clean, worker_path},
    std::sync::Arc,
    wefton_state_ports::store::{StatePorts, StoredRecord},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateScope {
    pub project_id: String,
    pub agent_id: String,
    pub task_id: String,
    pub report_revision: u64,
}

fn ref_component(value: &str) -> bool {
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

impl CandidateScope {
    pub fn candidate_ref(&self) -> Result<String, WeftonError> {
        let ids = [&self.project_id, &self.agent_id, &self.task_id];
        if self.report_revision == 0 || ids.iter().any(|id| !ref_component(id)) {
            return Err(unconfirmed());
        }
        Ok(format!(
            "refs/wefton/candidates/{}/{}/r{}",
            self.project_id, self.task_id, self.report_revision,
        ))
    }
}

fn canonical_oid(value: &str) -> bool {
    oid(value)
        && !value.bytes().any(|byte| byte.is_ascii_uppercase())
        && value.bytes().any(|byte| byte != b'0')
}

/// Whether `claim` can name a commit: enough lowercase hex digits, at most all.
fn claim_shape(claim: &str) -> bool {
    (super::super::flow::TIP_MIN..=40).contains(&claim.len())
        && claim
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn tip_mismatch() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "report_tip_mismatch",
        "A completed write report must name the exact checked commit as tip=<40 hex digits> / 完成回報必須以 tip=<40 位十六進位> 寫出確認的提交",
    )
}

/// The full commit a Windows `tip=` claim names, found before anything is
/// collected: the collector compares all 40 digits. A prefix is completed from
/// `head`, the text of the worker's own branch ref, and the collector then
/// checks the completed commit against HEAD as it always did.
pub fn full_claim(
    claim: &str,
    head: impl FnOnce() -> Option<Vec<u8>>,
) -> Result<String, WeftonError> {
    if canonical_oid(claim) {
        return Ok(claim.to_owned());
    }
    claim_shape(claim)
        .then(head)
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| text.trim_end().to_owned())
        .filter(|head| canonical_oid(head) && head.starts_with(claim))
        .ok_or_else(tip_mismatch)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateWitness {
    pub scope: CandidateScope,
    pub base: String,
    pub tip: String,
    pub repo_identity: String,
    pub reference: String,
    pub owner_epoch: String,
}

impl CandidateWitness {
    fn validate(&self, scope: &CandidateScope, tip: &str) -> Result<(), WeftonError> {
        if &self.scope != scope
            || self.reference != scope.candidate_ref()?
            || self.tip != tip
            || !canonical_oid(&self.base)
            || !canonical_oid(&self.tip)
            || self.base == self.tip
            || [&self.repo_identity, &self.owner_epoch]
                .iter()
                .any(|value| {
                    value.trim().is_empty()
                        || value.len() > 1024
                        || value.chars().any(char::is_control)
                })
        {
            return Err(unconfirmed());
        }
        Ok(())
    }

    fn stored(&self) -> JsonValue {
        JsonValue::Object(
            [
                ("projectId".into(), text(&self.scope.project_id)),
                ("agentId".into(), text(&self.scope.agent_id)),
                ("taskId".into(), text(&self.scope.task_id)),
                (
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(self.scope.report_revision)),
                ),
                ("base".into(), text(&self.base)),
                ("tip".into(), text(&self.tip)),
                ("repoIdentity".into(), text(&self.repo_identity)),
                ("ref".into(), text(&self.reference)),
                ("ownerEpoch".into(), text(&self.owner_epoch)),
            ]
            .into(),
        )
    }

    fn from_stored(value: &JsonValue) -> Result<Self, WeftonError> {
        let JsonValue::Object(fields) = value else {
            return Err(unconfirmed());
        };
        let field = |key| {
            string(fields, key)
                .map(str::to_owned)
                .ok_or_else(unconfirmed)
        };
        let revision = match fields.get("reportRevision") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
            Some(JsonValue::Number(JsonNumber::Signed(n))) => {
                u64::try_from(*n).map_err(|_| unconfirmed())?
            }
            _ => return Err(unconfirmed()),
        };
        Ok(Self {
            scope: CandidateScope {
                project_id: field("projectId")?,
                agent_id: field("agentId")?,
                task_id: field("taskId")?,
                report_revision: revision,
            },
            base: field("base")?,
            tip: field("tip")?,
            repo_identity: field("repoIdentity")?,
            reference: field("ref")?,
            owner_epoch: field("ownerEpoch")?,
        })
    }
}

fn unconfirmed() -> WeftonError {
    refuse(
        ErrorCode::Conflict,
        "win_candidate_unconfirmed",
        "A sealed candidate for this assignment and report revision could not be confirmed",
    )
}

#[cfg(any(windows, all(test, target_os = "linux")))]
pub enum CandidateCollectionError {
    Refused(WeftonError),
    Machine(WeftonError),
    DirtyPorcelain(Vec<u8>),
}

#[cfg(any(windows, all(test, target_os = "linux")))]
impl CandidateCollectionError {
    fn into_check_error(self) -> wefton_feature_ports::CheckError {
        use wefton_feature_ports::CheckError;
        match self {
            Self::Refused(error) => CheckError::refused("win_candidate", error),
            Self::Machine(error) => CheckError::Machine(error),
            Self::DirtyPorcelain(bytes) => match require_clean(&bytes, &|_| false) {
                Err(error) => error,
                Ok(_) => CheckError::Machine(unconfirmed()),
            },
        }
    }
}

#[cfg(any(windows, all(test, target_os = "linux")))]
pub trait NativeReportGit: Send + Sync {
    fn collect(
        &self,
        state: &dyn StatePorts,
        worker: &StoredRecord,
        scope: &CandidateScope,
        // The full commit, or a prefix of it: see `full_claim`.
        claimed_tip: &str,
    ) -> Result<Box<dyn CandidateLease>, CandidateCollectionError>;

    #[cfg(windows)]
    fn verify_registered(
        &self,
        state: &dyn StatePorts,
        witness: &CandidateWitness,
    ) -> Result<(), WeftonError>;

    #[cfg(windows)]
    fn cleanup_closed(
        &self,
        state: &dyn StatePorts,
        witness: &CandidateWitness,
    ) -> Result<(), WeftonError>;
}

#[cfg(any(windows, all(test, target_os = "linux")))]
// The report owner consumes this lease synchronously on the collecting
// thread. Its advisory guard does not need to cross a thread boundary.
pub trait CandidateLease: Sync {
    fn witness(&self) -> &CandidateWitness;

    fn revalidate(&self, state: &dyn StatePorts) -> Result<(), WeftonError>;

    fn move_to_revision(
        &mut self,
        _state: &dyn StatePorts,
        _revision: u64,
    ) -> Result<(), WeftonError> {
        Err(unconfirmed())
    }

    fn registered(self: Box<Self>);
}

#[cfg(windows)]
static GIT: std::sync::OnceLock<Arc<dyn NativeReportGit>> = std::sync::OnceLock::new();

#[cfg(windows)]
pub fn set_native_report_git(
    git: Arc<dyn NativeReportGit>,
) -> Result<(), Arc<dyn NativeReportGit>> {
    GIT.set(git)
}

#[cfg(windows)]
pub(in crate::task_lifecycle) fn installed_owner() -> Option<&'static Arc<dyn NativeReportGit>> {
    GIT.get()
}

#[cfg(windows)]
pub(in crate::task_lifecycle) fn uses_candidate(_tasks: &TaskLifecycle) -> bool {
    true
}

#[cfg(all(test, target_os = "linux"))]
pub(in crate::task_lifecycle) fn uses_candidate(tasks: &TaskLifecycle) -> bool {
    tasks.native_report_git.is_some()
}

#[cfg(any(windows, all(test, target_os = "linux")))]
fn owner(tasks: &TaskLifecycle) -> Result<&dyn NativeReportGit, WeftonError> {
    let owner = tasks.native_report_git.as_ref();
    #[cfg(windows)]
    let owner = owner.or(installed_owner());
    owner.map(Arc::as_ref).ok_or_else(unconfirmed)
}

#[cfg(any(windows, all(test, target_os = "linux")))]
fn scope(task: &TaskRecord, report_revision: u64) -> Result<CandidateScope, WeftonError> {
    Ok(CandidateScope {
        project_id: task.project_id.clone(),
        agent_id: task.assignee.clone().ok_or_else(unconfirmed)?,
        task_id: task.id.clone(),
        report_revision,
    })
}

#[cfg(any(windows, all(test, target_os = "linux")))]
pub(in crate::task_lifecycle) struct PreparedCandidate {
    lease: Box<dyn CandidateLease>,
    worktree: std::path::PathBuf,
}

#[cfg(any(windows, all(test, target_os = "linux")))]
impl PreparedCandidate {
    pub fn tip(&self) -> &str {
        &self.lease.witness().tip
    }

    pub fn evidence(&self) -> JsonValue {
        self.lease.witness().stored()
    }

    pub fn revision(&self) -> u64 {
        self.lease.witness().scope.report_revision
    }

    pub fn check_assignment(
        &self,
        task: &TaskRecord,
        worker: &StoredRecord,
        claim: Option<&str>,
    ) -> Result<(), WeftonError> {
        self.lease
            .witness()
            .validate(&scope(task, self.revision())?, self.tip())?;
        if worker_path(worker) != Some(self.worktree.as_path())
            || !claim.is_some_and(|claim| self.tip().starts_with(claim))
        {
            return Err(unconfirmed());
        }
        Ok(())
    }

    pub fn move_to_revision(
        &mut self,
        tasks: &TaskLifecycle,
        revision: u64,
    ) -> Result<(), WeftonError> {
        let mut expected = self.lease.witness().clone();
        if revision <= expected.scope.report_revision {
            return Err(unconfirmed());
        }
        expected.scope.report_revision = revision;
        expected.reference = expected.scope.candidate_ref()?;
        self.lease
            .move_to_revision(tasks.report_root.as_ref(), revision)?;
        if self.lease.witness() != &expected {
            return Err(unconfirmed());
        }
        Ok(())
    }

    pub fn revalidate(&self, tasks: &TaskLifecycle) -> Result<(), WeftonError> {
        self.lease.revalidate(tasks.report_root.as_ref())
    }

    pub fn registered(self) {
        self.lease.registered();
    }
}

#[cfg(any(windows, all(test, target_os = "linux")))]
pub(in crate::task_lifecycle) fn prepare(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
    worker: &StoredRecord,
    revision: u64,
    claim: Option<&str>,
) -> Result<PreparedCandidate, wefton_feature_ports::CheckError> {
    use wefton_feature_ports::CheckError;
    let claimed = claim
        .filter(|value| claim_shape(value))
        .ok_or_else(|| CheckError::refused(&claim, tip_mismatch()))?;
    let worktree = worker_path(worker).ok_or_else(|| CheckError::refused(worker, unconfirmed()))?;
    let scope = scope(task, revision).map_err(|error| CheckError::refused(&task.id, error))?;
    if let Err(error) = scope.candidate_ref() {
        return Err(CheckError::refused(&revision, error));
    }
    let lease = owner(tasks)?
        .collect(tasks.report_root.as_ref(), worker, &scope, claimed)
        .map_err(CandidateCollectionError::into_check_error)?;
    let witness = lease.witness();
    let expected = format!(
        "TASK_REPORT {}: COMPLETE tip={} <one sentence>",
        task.id, witness.tip
    );
    require_claim(claim, &witness.tip, true, true, &expected)?;
    if let Err(error) = witness.validate(&scope, &witness.tip) {
        return Err(CheckError::refused(&witness.tip, error));
    }
    Ok(PreparedCandidate {
        lease,
        worktree: worktree.into(),
    })
}

#[cfg(windows)]
pub(in crate::task_lifecycle) fn verified(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
    stored: &StoredRecord,
) -> Result<CandidateWitness, WeftonError> {
    let tip = string(&stored.fields, "tip").ok_or_else(unconfirmed)?;
    let witness =
        CandidateWitness::from_stored(stored.fields.get("winCandidate").ok_or_else(unconfirmed)?)?;
    witness.validate(&scope(task, task.report_revision)?, tip)?;
    owner(tasks)?.verify_registered(tasks.report_root.as_ref(), &witness)?;
    Ok(witness)
}

#[cfg(windows)]
pub(in crate::task_lifecycle) fn cleanup(
    tasks: &TaskLifecycle,
    witness: &CandidateWitness,
) -> Result<(), WeftonError> {
    owner(tasks)?.cleanup_closed(tasks.report_root.as_ref(), witness)
}

#[cfg(test)]
mod winlift_report {
    use super::*;

    fn witness() -> CandidateWitness {
        let scope = CandidateScope {
            project_id: "proj_11111111111111111111111111111111".into(),
            agent_id: "agent_22222222222222222222222222222222".into(),
            task_id: "task_33333333333333333333333333333333".into(),
            report_revision: 2,
        };
        CandidateWitness {
            reference: scope.candidate_ref().unwrap(),
            scope,
            base: "a".repeat(40),
            tip: "b".repeat(40),
            repo_identity: "host-repo".into(),
            owner_epoch: "owner-epoch".into(),
        }
    }

    #[test]
    fn rejects_zero_and_noncanonical_collector_oids() {
        let expected = witness();
        for oid in ["0".repeat(40), "A".repeat(40)] {
            let mut forged = expected.clone();
            forged.base.clone_from(&oid);
            assert!(forged.validate(&expected.scope, &expected.tip).is_err());
            let mut forged = expected.clone();
            forged.tip = oid;
            assert!(forged.validate(&expected.scope, &forged.tip).is_err());
        }
    }

    #[test]
    fn a_tip_prefix_is_completed_from_the_worker_branch() {
        let head = "0123456789abcdef0123456789abcdef01234567";
        let file = || Some(format!("{head}\n").into_bytes());
        for claim in [&head[..12], &head[..39], head] {
            assert_eq!(full_claim(claim, file).unwrap(), head, "{claim}");
        }
        // A full commit is taken as it is; the collector compares it with HEAD.
        assert_eq!(full_claim(head, || None).unwrap(), head);
        for claim in [&head[..11], "0123456789ac", "0123456789AB"] {
            let error = full_claim(claim, file).unwrap_err();
            assert_eq!(
                error.details["reason"],
                text("report_tip_mismatch"),
                "{claim}"
            );
        }
        assert!(full_claim(&head[..12], || None).is_err());
        assert!(full_claim(&head[..12], || Some(b"ref: refs/heads/x\n".to_vec())).is_err());
    }

    #[test]
    fn forged_candidate() {
        let expected = witness();
        let fields = expected.stored();
        assert_eq!(CandidateWitness::from_stored(&fields).unwrap(), expected);
        expected.validate(&expected.scope, &expected.tip).unwrap();
        for mutate in [
            |value: &mut CandidateWitness| value.scope.project_id = "proj_wrong".into(),
            |value: &mut CandidateWitness| value.scope.agent_id = "agent_wrong".into(),
            |value: &mut CandidateWitness| value.scope.task_id = "task_wrong".into(),
            |value: &mut CandidateWitness| value.scope.report_revision += 1,
            |value: &mut CandidateWitness| value.reference = "refs/heads/main".into(),
            |value: &mut CandidateWitness| value.tip = "c".repeat(40),
            |value: &mut CandidateWitness| value.base = "not-an-oid".into(),
            |value: &mut CandidateWitness| value.repo_identity.clear(),
            |value: &mut CandidateWitness| value.owner_epoch.clear(),
        ] {
            let mut forged = expected.clone();
            mutate(&mut forged);
            assert_eq!(
                forged
                    .validate(&expected.scope, &expected.tip)
                    .unwrap_err()
                    .details["reason"],
                text("win_candidate_unconfirmed"),
            );
        }
    }
}

#[cfg(all(test, windows))]
mod collection_error_tests {
    use super::*;
    use wefton_feature_ports::CheckError;

    #[test]
    fn machine_collection_errors_never_become_refusals() {
        let io_err = WeftonError {
            code: ErrorCode::IoError,
            message: "transient collector error".into(),
            details: Default::default(),
        };
        assert!(matches!(
            CandidateCollectionError::Machine(io_err).into_check_error(),
            CheckError::Machine(_)
        ));
        assert!(matches!(
            CandidateCollectionError::Refused(tip_mismatch()).into_check_error(),
            CheckError::Refused(_)
        ));
        assert!(matches!(
            CandidateCollectionError::DirtyPorcelain(b" M tracked\0".to_vec()).into_check_error(),
            CheckError::Refused(_)
        ));
    }
}

#[cfg(test)]
#[path = "candidate_ref_tests.rs"]
mod candidate_ref_tests;
