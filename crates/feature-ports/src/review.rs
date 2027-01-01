#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewAssignment;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRef;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewPacket;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerPrecheckInput {
    pub project_id: String,
    pub task_id: String,
    pub actor: String,
    pub expected_version: Option<u64>,
    pub tip: Option<String>,
    pub idempotency_key: Option<String>,
    pub payload_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckVerifyInput {
    pub project_id: String,
    pub task_id: String,
    pub actor: String,
    pub expected_task_version: u64,
    pub intended_report_revision: u64,
    pub worker_generation: String,
    pub base: String,
    pub tip: String,
    pub worktree_path: std::path::PathBuf,
    pub candidate_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrecheckVerifyOutput {
    pub checked: bool,
    pub checks: Vec<wefton_foundation::core_error::JsonValue>,
    pub runner_evidence: wefton_foundation::core_error::JsonValue,
    pub worker_receipt_id: Option<String>,
    pub host_receipt_id: Option<String>,
    pub manifest_digest: String,
    pub profile_digest: String,
    pub policy_digest: String,
}

/// Read-only actions for the current set of reports. Never stored on the tasks.
#[derive(Clone, Debug)]
pub enum ReviewStep {
    Open {
        vendor: String,
        runtime: String,
        model: Option<String>,
    },
    Assign,
    Wait,
}

pub type ReviewSteps = std::collections::BTreeMap<String, ReviewStep>;

pub trait ReviewService: Send + Sync {
    fn review_steps(
        &self,
        _project: &str,
    ) -> Result<ReviewSteps, wefton_foundation::core_error::WeftonError> {
        Ok(ReviewSteps::new())
    }

    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<crate::review::ReviewAssignment, wefton_foundation::core_error::WeftonError>;
    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<Vec<crate::review::EvidenceRef>, wefton_foundation::core_error::WeftonError>;
    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<crate::review::ReviewPacket, wefton_foundation::core_error::WeftonError>;
    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<crate::review::Verdict, wefton_foundation::core_error::WeftonError>;
    /// The vendors whose runtimes are set up here, and those of them with a
    /// runtime that is not signed out.
    fn vendors(
        &self,
    ) -> Result<(Vec<String>, Vec<String>), wefton_foundation::core_error::WeftonError> {
        Ok(Default::default())
    }
    fn can_take_review_part(
        &self,
        task_id: &str,
        reviewer_agent_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.cross_vendor(task_id, reviewer_agent_id)
    }
    /// A queued correction needs a new reviewer if its runtime signed out.
    fn reviewer_signed_out(&self, _runtime: &str) -> bool {
        false
    }
    fn cross_vendor(
        &self,
        _task_id: &str,
        _reviewer_agent_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Review vendor classification unavailable".into(),
            details: Default::default(),
        })
    }
    fn require_full_for_instructions(
        &self,
        _task_id: &str,
        _revision: u64,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }
    fn assign_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _focus: Option<&str>,
        _override_diversity: bool,
        _audit_of: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    /// Assigns exactly the named reviewer, or refuses before anything is sent.
    /// An automatic review failed to start: keep why on the task, tell the leader once
    /// and have it tried again.
    fn note_start_failure(
        &self,
        _task_id: &str,
        _actor: &str,
        _why: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    /// Tell the leader why a review waits. Automatic review also keeps a retry wish.
    fn note_seat_wait(
        &self,
        _task_id: &str,
        _retry_when_ready: bool,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// Ask the one review-vendor decision for a task: who reviews, what
    /// to wait for, or what to tell the leader. Default Unsupported
    /// preserves fakes that never choose.
    fn choose_reviewer(
        &self,
        _task_id: &str,
    ) -> Result<
        wefton_contracts::review_choice::ReviewDecision,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Review choice unavailable".into(),
            details: Default::default(),
        })
    }
    /// Ask it for an explicit exact reviewer: a person or leader's wish
    /// goes first on line 1 when it qualifies. Default asks blind.
    fn choose_reviewer_for(
        &self,
        task_id: &str,
        _reviewer: &str,
        _actor: &str,
    ) -> Result<
        wefton_contracts::review_choice::ReviewDecision,
        wefton_foundation::core_error::WeftonError,
    > {
        self.choose_reviewer(task_id)
    }
    fn assign_review_exact(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _override_diversity: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Exact review assignment unavailable".into(),
            details: Default::default(),
        })
    }
    fn record_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _verdict: &str,
        _summary: Option<&str>,
        _request_message_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    /// Records a verdict, distinguishing a domain refusal (as `Ok(Refused)`)
    /// from machine trouble (as `Err`).
    fn record_review_checked(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<crate::FilingOutcome, wefton_foundation::core_error::WeftonError> {
        self.record_review(
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
        )
        .map(crate::FilingOutcome::Filed)
    }
    /// Finishes verdicts that an earlier version left half recorded.
    fn finish_half_recorded(
        &self,
        _project: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    // Automatic bounded partitioning. Returns
    // `{"complete":bool,"areas":[{"area":str,"lines":u64}],"reason":str?}`.
    // `complete=false` with `reason=review_scope_incomplete` holds until
    // verified evidence exists. Default Unsupported preserves single-review
    // callers.
    fn review_partition_scope(
        &self,
        _task_id: &str,
        _max_parts: usize,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "partition scope unavailable".to_string(),
            details: Default::default(),
        })
    }
    // Persist the complete parts manifest before dispatch and
    // assign every part atomically. `assignments` is an array of
    // `{"reviewer":str,"part":str,"area":str}`. Returns the stored manifest.
    fn assign_partitioned_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _assignments: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "partitioned assign unavailable".to_string(),
            details: Default::default(),
        })
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn returned_patch(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifact_ref: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "patch return unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "patch_return_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn decide_returned_patch(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifact_ref: &str,
        _diff_sha256: &str,
        _decisions: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "patch return unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "patch_return_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn returned_patch_for_submission(
        &self,
        _task_id: &str,
        _actor: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "patch return unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "patch_return_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn run_worker_precheck(
        &self,
        _input: &crate::review::WorkerPrecheckInput,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "worker precheck unavailable / 工人前置檢查不可用".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("check_unavailable".to_string()),
            )]),
        })
    }
    fn verify_precheck_before_report(
        &self,
        _input: &crate::review::PrecheckVerifyInput,
    ) -> Result<crate::review::PrecheckVerifyOutput, wefton_foundation::core_error::WeftonError>
    {
        Ok(crate::review::PrecheckVerifyOutput {
            checked: false,
            checks: Vec::new(),
            runner_evidence: wefton_foundation::core_error::JsonValue::Null,
            worker_receipt_id: None,
            host_receipt_id: None,
            manifest_digest: String::new(),
            profile_digest: String::new(),
            policy_digest: String::new(),
        })
    }
    fn invalidate_precheck_receipts(
        &self,
        _project_id: &str,
        _task_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
}

/// One policy fingerprint for worker checks, host verification and the report
/// barrier. Retain the manifest encoding for policies with fractional limits.
pub fn precheck_policy_digest(policy: &wefton_foundation::core_error::JsonValue) -> String {
    use wefton_foundation::core_error::{JsonValue, canonical_body_digest};
    let mut relevant = std::collections::BTreeMap::new();
    if let JsonValue::Object(fields) = policy {
        for key in [
            "checks",
            "sandbox_checks",
            "sandboxChecks",
            "required_checks",
            "requiredChecks",
            "check_exclusions",
            "checkExclusions",
            "check_filters",
            "checkFilters",
            "limits",
        ] {
            if let Some(value) = fields.get(key) {
                relevant.insert(key.to_string(), value.clone());
            }
        }
    }
    let value = JsonValue::Object(relevant);
    canonical_body_digest(&value).map_or_else(
        |_| {
            let canonical = wefton_foundation::core_error::canonicalize_whole_numbers(&value);
            wefton_foundation::sha256_hex(format!("{canonical:?}").as_bytes())
        },
        |(_, hex)| hex,
    )
}
