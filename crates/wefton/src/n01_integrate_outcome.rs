//! A run has two recoverable external stages and one terminal transaction.
//! Only the latter publishes an outcome, together with the exact wire reply.
use super::*;
type Fields = BTreeMap<String, JsonValue>;

macro_rules! outcomes {
    ($($variant:ident => ($state:literal, $reason:literal, $next:literal, $retry:literal,
                           $en:literal, $zh:literal);)*) => {
        #[derive(Debug, Copy, Clone, PartialEq, Eq)]
        pub enum RunOutcome { $($variant,)* }
        pub const RUN_OUTCOMES: &[RunOutcome] = &[$(RunOutcome::$variant,)*];
        impl RunOutcome {
            fn description(self) -> (&'static str,&'static str,&'static str,bool,&'static str,&'static str) {
                match self { $(Self::$variant => ($state,$reason,$next,$retry,$en,$zh),)* }
            }
        }
    }
}
outcomes! {
    Stale => ("", "batch_version_mismatch", "status", true,
        "Batch changed since it was read; read status and retry.", "批次已變更；請讀取狀態後重試。");
    NotRunnable => ("", "batch_not_runnable", "status", false,
        "Batch is not ready to run.", "批次尚不可執行。");
    SnapshotChanged => ("superseded","batch_snapshot_changed","plan",false,
        "Batch inputs changed. Replan.", "批次已變更，請重新規劃。");
    InvalidList => ("held","declared_list_invalid","inspect",false,
        "Declared list is not a bounded additive union.", "宣告的清單無法安全合併。");
    StackFailed => ("superseded","stack_failed","inspect",false,
        "Unable to stack the approved changes.", "無法堆疊核准的變更。");
    Conflict => ("resolving","awaiting_resolution","resolve",false,
        "Conflicts require resolution.", "等待解決衝突");
    Review => ("reviewing","resolution_review_required","review",false,
        "Review the resolved stack.", "需要審查解法");
    NoChecks => ("held","batch_no_checks","inspect",true,
        "No checks are configured; the batch cannot pass its gate. Configure them with the --sandbox-checks option of project open. For a single task, the leader can vouch for it by supplying --no-check-reason on review promote.",
        "未設定任何檢查，批次無法通過。請使用 project open 的 --sandbox-checks 選項設定檢查。對於單一任務，領導可在 review promote 加上 --no-check-reason 來擔保推進。");
    Failed => ("held","batch_gate_failed","inspect",true,
        "Batch failed its gate.", "批次未通過檢查。");
    Ready => ("ready","batch_ready","promote",false,
        "Batch passed its gate and is ready to promote.", "批次已通過檢查，可以推進。");
}

pub(in super::super) struct Run<'a> {
    pub state: &'a dyn StatePorts,
    pub project: &'a str,
    pub request: &'a Request,
    pub actor: &'a str,
}

// Only this module can construct a completed run. A caller cannot
// return a result to dispatch while bypassing the outcome transaction.
pub(in super::super) struct RunResult((ExitCode, String));
impl RunResult {
    pub(in super::super) fn into_response(self) -> (ExitCode, String) {
        self.0
    }
}

impl Run<'_> {
    // The stack must be durable before the Git CAS. The gate must be
    // durable before releasing the project lock for external checks.
    pub(in super::super) fn stacked(
        &self,
        batch: &StoredRecord,
        tip: &str,
        changes: Vec<AuditedChange>,
    ) -> Result<StoredRecord, WeftonError> {
        let patch = Fields::from([
            ("state".into(), text("stacked")),
            ("stackedTip".into(), text(tip)),
        ]);
        checkpoint(
            self.state,
            self.project,
            batch,
            Some((self.request, self.actor)),
            patch,
            changes,
        )
    }
    pub(in super::super) fn gating(
        &self,
        batch: &StoredRecord,
    ) -> Result<(StoredRecord, Heartbeat), WeftonError> {
        let mut patch = lease()?;
        patch.insert("holdReason".into(), JsonValue::Null);
        patch.insert("state".into(), text("gating"));
        let pulse = gate_lease(self.state, &mut patch)?;
        let saved = checkpoint(
            self.state,
            self.project,
            batch,
            Some((self.request, self.actor)),
            patch,
            vec![],
        )?;
        Ok((saved, pulse))
    }

    /// Seal the typed loser outcome after a post-gate version race.
    ///
    /// Only a "superseded" latest row means a concurrent plan replaced the
    /// gating batch: then the body is batch_snapshot_changed / next=plan and
    /// the resolution task is retired. For any other latest state the body is
    /// batch_version_mismatch / next=status with no retirement.
    ///
    /// The batch row itself is untouched (no version bump, no CAS): only the
    /// (conditional) resolution-task retirement and THIS key's completion
    /// commit, so no raw version-mismatch error can leave `op_run` and the
    /// next replay reads back this exact sealed body.
    pub(in super::super) fn commit_race_lost(
        &self,
        latest: StoredRecord,
    ) -> Result<RunResult, WeftonError> {
        // Only a supersede mark means a concurrent plan replaced this batch:
        // seal batch_snapshot_changed / next=plan and retire its resolution
        // task. Any other post-gate state (ready, held, gating, publishing,
        // promoted) means another run finished this same batch, so seal
        // batch_version_mismatch / next=status and never retire latest's
        // resolution task.
        let superseded = text_field(&latest, "state") == Some("superseded");
        let (reason, en, next, retryable) = if superseded {
            (
                "batch_snapshot_changed",
                "Batch inputs changed. Replan.",
                "plan",
                false,
            )
        } else {
            (
                "batch_version_mismatch",
                "Batch changed since it was read; read status and retry.",
                "status",
                true,
            )
        };
        let zh = if superseded {
            "批次已變更，請重新規劃。"
        } else {
            "批次已變更；請讀取狀態後重試。"
        };
        let body = hold_body(
            self.project,
            Some(&latest.id),
            Some(latest.version),
            text_field(&latest, "state").unwrap_or("superseded"),
            reason,
            en,
            zh,
            next,
            retryable,
            Fields::new(),
        );
        let mut changes = Vec::new();
        if superseded
            && let Some(change) = super::super::resolve::retire(self.state, self.project, &latest)?
        {
            changes.push(change);
        }
        changes.push(completion(
            self.state,
            self.project,
            self.request,
            &ExitCode::RuntimeFailure,
            &body,
        )?);
        self.state
            .project_store(self.project)
            .map_err(|_| repo_unavailable())?
            .commit_batch(&changes)?;
        Ok(RunResult((ExitCode::RuntimeFailure, body)))
    }

    pub(in super::super) fn commit_result(
        &self,
        mut batch: StoredRecord,
        outcome: RunOutcome,
        extra: Fields,
        mut changes: Vec<AuditedChange>,
    ) -> Result<RunResult, WeftonError> {
        let (next_state, reason, next, retry, en, zh) = outcome.description();
        let detail = |key: &str, default: &str| match extra.get(key) {
            Some(JsonValue::String(v)) => v.clone(),
            _ => default.to_owned(),
        };
        let reason = detail("reason", reason);
        let en = detail("en", en);
        let zh = detail("zh", zh);
        // Rejected version/state preconditions never claim a request key.
        let transition = !next_state.is_empty();
        let status = if transition {
            next_state
        } else {
            field(&batch, "state").unwrap_or("unknown")
        };
        let mut extra = extra;
        let mut next = next;
        if outcome == RunOutcome::Ready
            || (outcome == RunOutcome::Failed && batch.fields.contains_key("culpritTask"))
        {
            let actor = crate::next_commands::leader_actor(
                self.state.project_store(self.project)?,
                self.project,
                self.actor,
            );
            let version = batch.version.checked_add(1).ok_or_else(repo_unavailable)?;
            let step = leader::step_at(self.project, Some(&actor), &batch, next_state, version);
            if let Some((op, command)) = step {
                next = op;
                extra.insert("command".into(), text(&leader::bound(self.state, command)?));
            }
        }
        let body = hold_body(
            self.project,
            Some(&batch.id),
            Some(
                batch
                    .version
                    .checked_add(u64::from(transition))
                    .ok_or_else(repo_unavailable)?,
            ),
            status,
            &reason,
            &en,
            &zh,
            next,
            retry,
            extra,
        );
        let code = if outcome == RunOutcome::Ready {
            ExitCode::Success
        } else {
            ExitCode::RuntimeFailure
        };
        if !transition {
            // A reservation is an obligation: a leased key left over from an
            // interrupted attempt must be sealed even when the outcome claims
            // no batch transition, or the next replay meets a key leased to a
            // process no longer working on it. Seal atomically when a
            // response-less reservation exists; keep the zero-write behavior
            // when none exists.
            let reserved = self
                .state
                .project_store(self.project)
                .map_err(|_| repo_unavailable())?
                .get(IDEMPOTENCY, &self.request.key)
                .map_err(|_| repo_unavailable())?;
            if reserved.is_some_and(|row| !row.fields.contains_key("response")) {
                let mut sealed = changes;
                sealed.push(completion(
                    self.state,
                    self.project,
                    self.request,
                    &code,
                    &body,
                )?);
                self.state
                    .project_store(self.project)
                    .map_err(|_| repo_unavailable())?
                    .commit_batch(&sealed)?;
            }
            return Ok(RunResult((code, body)));
        }
        if next_state == "superseded"
            && let Some(change) = resolve::retire(self.state, self.project, &batch)?
        {
            changes.push(change);
        }
        if matches!(next_state, "held" | "superseded") {
            batch.fields.insert("holdReason".into(), text(&reason));
        }
        batch.fields.insert("state".into(), text(next_state));
        changes.push(AuditedChange::Replace {
            collection: wefton_review::integration_queue::BATCHES.into(),
            record: batch,
        });
        let store = self.state.project_store(self.project)?;
        // Before the first external stage there is no separate reservation.
        // Insert an already-complete result, so even a failed write cannot
        // leave a live owner with no resumable checkpoint.
        if store.get(IDEMPOTENCY, &self.request.key)?.is_none() {
            let mut row = reservation(self.project, self.actor, self.request)?;
            row.fields.insert("response".into(), text(&body));
            row.fields
                .insert("success".into(), JsonValue::Bool(code == ExitCode::Success));
            changes.push(AuditedChange::Insert {
                collection: IDEMPOTENCY.into(),
                record: row,
            });
        } else {
            changes.push(completion(
                self.state,
                self.project,
                self.request,
                &code,
                &body,
            )?);
        }
        store.commit_batch(&changes)?;
        Ok(RunResult((code, body)))
    }
}
