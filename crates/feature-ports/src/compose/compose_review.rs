use super::ServiceHandles;
use wefton_foundation::core_error::{JsonValue, WeftonError};

impl crate::review::ReviewService for ServiceHandles {
    fn assign(
        &self,
        target_ref: &str,
    ) -> Result<crate::review::ReviewAssignment, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.assign(target_ref)
    }
    fn evidence(
        &self,
        review_id: &str,
    ) -> Result<Vec<crate::review::EvidenceRef>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.evidence(review_id)
    }
    fn packet(
        &self,
        review_id: &str,
    ) -> Result<crate::review::ReviewPacket, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.packet(review_id)
    }
    fn verdict(
        &self,
        review_id: &str,
    ) -> Result<crate::review::Verdict, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.verdict(review_id)
    }
    fn can_take_review_part(
        &self,
        task_id: &str,
        reviewer_agent_id: &str,
    ) -> Result<bool, WeftonError> {
        slot_get!(self, Review)?.can_take_review_part(task_id, reviewer_agent_id)
    }
    fn cross_vendor(
        &self,
        task_id: &str,
        reviewer_agent_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.cross_vendor(task_id, reviewer_agent_id)
    }
    fn assign_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        focus: Option<&str>,
        override_diversity: bool,
        audit_of: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.assign_review(
            task_id,
            actor,
            reviewer_agent_id,
            focus,
            override_diversity,
            audit_of,
        )
    }
    fn note_seat_wait(
        &self,
        task_id: &str,
        retry_when_ready: bool,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.note_seat_wait(task_id, retry_when_ready)
    }
    fn review_steps(&self, project: &str) -> Result<crate::review::ReviewSteps, WeftonError> {
        slot_get!(self, Review)?.review_steps(project)
    }
    fn choose_reviewer(
        &self,
        task_id: &str,
    ) -> Result<
        wefton_contracts::review_choice::ReviewDecision,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Review)?.choose_reviewer(task_id)
    }
    fn assign_review_exact(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        override_diversity: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.assign_review_exact(
            task_id,
            actor,
            reviewer_agent_id,
            override_diversity,
        )
    }
    fn record_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        let r = slot_get!(self, Review)?.record_review(
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
        )?;
        self.after_recorded_verdict(&r, task_id, actor, reviewer_agent_id, verdict)?;
        Ok(r)
    }
    fn record_review_checked(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<crate::FilingOutcome, WeftonError> {
        let out = slot_get!(self, Review)?.record_review_checked(
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
        )?;
        if let crate::FilingOutcome::Filed(ref r) = out {
            self.after_recorded_verdict(r, task_id, actor, reviewer_agent_id, verdict)?;
        }
        Ok(out)
    }
    fn finish_half_recorded(
        &self,
        project: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.finish_half_recorded(project)
    }
    fn run_task_checks(
        &self,
        task_id: &str,
        report_revision: Option<u64>,
        log_dir: &std::path::Path,
        check_names: &[String],
        worktree_path: &std::path::Path,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.run_task_checks(
            task_id,
            report_revision,
            log_dir,
            check_names,
            worktree_path,
        )
    }
    fn returned_patch(
        &self,
        task_id: &str,
        actor: &str,
        artifact_ref: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.returned_patch(task_id, actor, artifact_ref)
    }
    fn decide_returned_patch(
        &self,
        task_id: &str,
        actor: &str,
        artifact_ref: &str,
        diff_sha256: &str,
        decisions: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.decide_returned_patch(
            task_id,
            actor,
            artifact_ref,
            diff_sha256,
            decisions,
        )
    }
    fn returned_patch_for_submission(
        &self,
        task_id: &str,
        actor: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.returned_patch_for_submission(task_id, actor)
    }
    fn run_worker_precheck(
        &self,
        input: &crate::review::WorkerPrecheckInput,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.run_worker_precheck(input)
    }
    fn verify_precheck_before_report(
        &self,
        input: &crate::review::PrecheckVerifyInput,
    ) -> Result<crate::review::PrecheckVerifyOutput, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.verify_precheck_before_report(input)
    }
    fn invalidate_precheck_receipts(
        &self,
        project_id: &str,
        task_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Review)?.invalidate_precheck_receipts(project_id, task_id)
    }
    fn review_partition_scope(
        &self,
        task_id: &str,
        max_parts: usize,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.review_partition_scope(task_id, max_parts)
    }
    fn assign_partitioned_review(
        &self,
        task_id: &str,
        actor: &str,
        assignments: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Review)?.assign_partitioned_review(task_id, actor, assignments)
    }
}

impl ServiceHandles {
    fn after_recorded_verdict(
        &self,
        result: &JsonValue,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
    ) -> Result<(), WeftonError> {
        if verdict == "PASS"
            && let Err(error) = super::compose_dispatch::compose_auto_review::after_verdict(
                self,
                task_id,
                actor,
                reviewer_agent_id,
            )
        {
            if matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason))
                    if matches!(reason.as_str(), "review_stale" | "review_unverifiable")
            ) {
                return Err(error);
            }
            if let JsonValue::Object(fields) = result
                && let Some(JsonValue::String(project)) = fields.get("projectId")
                && let Ok(messages) = slot_get!(self, Messages)
            {
                let _ = messages.auto_review_failed(project, task_id, actor, &error.message);
            }
        }
        Ok(())
    }
}
