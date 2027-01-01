use super::*;
use crate::verify_exec::{CheckIsolation, CheckRunEvidence};

fn text_or_null(value: &Option<String>) -> JsonValue {
    value.clone().map_or(JsonValue::Null, JsonValue::String)
}

fn isolation_name(isolation: &CheckIsolation) -> &'static str {
    match isolation {
        CheckIsolation::Process => "process",
        CheckIsolation::Native => "native",
    }
}

pub(crate) fn outcome_name(outcome: &CheckStepOutcome) -> &'static str {
    match outcome {
        CheckStepOutcome::Stale => "stale",
        CheckStepOutcome::NoChecks => "no_checks",
        CheckStepOutcome::Failed => "failed",
        CheckStepOutcome::Skipped => "skipped",
        CheckStepOutcome::NotRunHere => "not_run_here",
        CheckStepOutcome::Unavailable => "unavailable",
        CheckStepOutcome::Passed => "passed",
        CheckStepOutcome::LimitReached => "limit_reached",
        CheckStepOutcome::Unfinished => "unfinished",
    }
}

pub fn limit_hit(limit: &Option<crate::verify_exec::CheckLimitHit>) -> JsonValue {
    let Some(hit) = limit else {
        return JsonValue::Null;
    };
    JsonValue::Object(BTreeMap::from([
        (
            "kind".to_string(),
            JsonValue::String(hit.kind.name().into()),
        ),
        (
            "value".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(hit.value)),
        ),
        (
            "unit".to_string(),
            JsonValue::String(hit.kind.unit().into()),
        ),
        (
            "scope".to_string(),
            JsonValue::String(if hit.raise.own {
                "check".into()
            } else {
                "budget".into()
            }),
        ),
        ("key".to_string(), JsonValue::String(hit.raise.key.into())),
        ("role".to_string(), JsonValue::String(hit.role.clone())),
    ]))
}

fn applied_limits(applied: &Option<crate::verify_exec::AppliedCheckLimits>) -> JsonValue {
    let Some(applied) = applied else {
        return JsonValue::Null;
    };
    JsonValue::Object(BTreeMap::from([
        (
            "wallMs".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(applied.wall_ms)),
        ),
        (
            "cpuS".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(applied.cpu_s)),
        ),
        (
            "memoryBytes".to_string(),
            applied.memory_bytes.map_or(JsonValue::Null, |bytes| {
                JsonValue::Number(JsonNumber::Unsigned(bytes))
            }),
        ),
        (
            "processes".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(applied.processes)),
        ),
        (
            "writeBytes".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(applied.write_bytes)),
        ),
        (
            "coresBp".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(applied.cores_bp)),
        ),
        (
            "coresKey".to_string(),
            JsonValue::String(applied.raise.cores.key.into()),
        ),
    ]))
}

pub(crate) fn check_row(entry: &CheckRunEvidence) -> JsonValue {
    let exit = entry.exit_code.map_or(JsonValue::Null, |code| {
        JsonValue::Number(JsonNumber::from_i64(i64::from(code)))
    });
    let held = wefton_foundation::redact::held_value_registry();
    let argv = entry
        .argv
        .iter()
        .map(|arg| JsonValue::String(wefton_foundation::redact::scrub_secrets(arg, &held)))
        .collect();
    JsonValue::Object(BTreeMap::from([
        ("name".to_string(), JsonValue::String(entry.name.clone())),
        ("argv".to_string(), JsonValue::Array(argv)),
        ("exitCode".to_string(), exit),
        ("timedOut".to_string(), JsonValue::Bool(entry.timed_out)),
        (
            "durationMs".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(entry.duration_ms)),
        ),
        (
            "logPath".to_string(),
            JsonValue::String(entry.log_path.clone()),
        ),
        (
            "logSha256".to_string(),
            JsonValue::String(entry.log_sha256.clone()),
        ),
        ("runId".to_string(), JsonValue::String(entry.run_id.clone())),
        ("sourceHash".to_string(), text_or_null(&entry.source_hash)),
        (
            "isolation".to_string(),
            JsonValue::String(isolation_name(&entry.isolation).into()),
        ),
        ("infraError".to_string(), JsonValue::Bool(entry.infra_error)),
        ("spawnError".to_string(), text_or_null(&entry.spawn_error)),
        (
            "outputTruncated".to_string(),
            JsonValue::Bool(entry.output_truncated),
        ),
        ("stdoutTail".to_string(), text_or_null(&entry.stdout_tail)),
        ("stderrTail".to_string(), text_or_null(&entry.stderr_tail)),
        ("limit".to_string(), limit_hit(&entry.limit)),
        ("limits".to_string(), applied_limits(&entry.applied)),
        (
            wefton_contracts::review_wait::HIDDEN_FACT_KEY.to_string(),
            entry
                .hidden
                .as_ref()
                .map_or(JsonValue::Null, |fact| fact.to_json()),
        ),
    ]))
}

pub(super) fn fail_record(
    class: &str,
    side: &str,
    location: &str,
    quote: &str,
) -> BTreeMap<String, JsonValue> {
    crate::review::ledger::outcome::failure(
        class,
        side,
        JsonValue::String(format!("{location} `{quote}`")),
        "confirmed",
        "code",
    )
}

pub(super) fn first_failed_check(
    project: &str,
    evidence: &[CheckRunEvidence],
) -> Option<BTreeMap<String, JsonValue>> {
    use crate::verify_exec::{CheckOutcome, check_outcome};
    let (entry, code) = evidence
        .iter()
        .find_map(|entry| match check_outcome(project, entry) {
            CheckOutcome::Failed { code } => Some((entry, code)),
            CheckOutcome::Passed => None,
            CheckOutcome::Unfinished { .. } => None,
            CheckOutcome::CouldNotRun { .. } => None,
        })?;
    let location = concat!(file!(), ":", line!());
    let quote = format!("{}: exit code {code}", entry.name);
    Some(fail_record("process", "worker_model", location, &quote))
}

pub(super) fn store_refusal(
    state: &dyn StatePorts,
    task: &StoredRecord,
    cause: BTreeMap<String, JsonValue>,
) {
    let revision = report_revision(task);
    if task
        .fields
        .get("runnerFailure")
        .and_then(as_object)
        .is_some_and(|failure| failure.get("reportRevision") == Some(&revision))
    {
        return;
    }
    let failure = revision_failure(revision, cause);
    let mut write = |stored: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
        stored
            .fields
            .insert("runnerFailure".into(), failure.clone());
        Ok(Some(stored.clone()))
    };
    let _ = state
        .store()
        .update("tasks", &task.id, Some(task.version), &mut write);
}

fn report_revision(task: &StoredRecord) -> JsonValue {
    report_revision_of(task).map_or(JsonValue::Null, |revision| {
        JsonValue::Number(JsonNumber::Unsigned(revision))
    })
}

fn revision_failure(revision: JsonValue, cause: BTreeMap<String, JsonValue>) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("reportRevision".into(), revision),
        ("cause".into(), JsonValue::Object(cause)),
    ]))
}

pub(super) fn missing_target_row(name: String, argv: &[String], reason: String) -> JsonValue {
    let argv = JsonValue::Array(argv.iter().cloned().map(JsonValue::String).collect());
    let digest = required_checks::command_digest(&argv);
    JsonValue::Object(BTreeMap::from([
        ("stepId".into(), JsonValue::String(name)),
        ("commandDigest".into(), text_or_null(&digest)),
        ("status".into(), JsonValue::String("not_run_here".into())),
        ("executed".into(), JsonValue::Bool(false)),
        (
            "unavailableCode".into(),
            JsonValue::String(required_checks::CARGO_TARGET_UNAVAILABLE.into()),
        ),
        ("unavailableReason".into(), JsonValue::String(reason)),
    ]))
}

pub(super) fn store_check_evidence(
    state: &dyn StatePorts,
    task: &StoredRecord,
    evidence: &[CheckRunEvidence],
    outcome: &CheckStepOutcome,
    unstable: &[String],
    not_run_here: Vec<JsonValue>,
    before: Option<JsonValue>,
) -> Result<(), WeftonError> {
    let mut rows: Vec<JsonValue> = evidence.iter().map(check_row).collect();
    let source_hash = evidence.iter().find_map(|entry| entry.source_hash.clone());
    let mut summary = BTreeMap::from([
        (
            "outcome".to_string(),
            JsonValue::String(outcome_name(outcome).into()),
        ),
        ("reportRevision".into(), report_revision(task)),
        ("sourceHash".to_string(), text_or_null(&source_hash)),
    ]);
    if project_prechecked(task) {
        if let Some(JsonValue::Array(prior)) = task.fields.get("checks") {
            rows.extend(prior.iter().cloned());
        }
        if let Some(JsonValue::Object(prior)) = task.fields.get("runnerEvidence") {
            for (key, value) in prior {
                summary.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    if !brief::has_commands(&task.fields)
        && let Some(tip) = task.fields.get("tip")
    {
        summary.insert("checkedCommit".into(), tip.clone());
    }
    if brief::has_commands(&task.fields) {
        summary.insert(
            brief::COMMIT.into(),
            task.fields.get("tip").cloned().unwrap_or(JsonValue::Null),
        );
        if let Some(base) = brief::base(&task.fields) {
            summary.insert(brief::BASE.into(), JsonValue::String(base.into()));
        }
        summary.insert(brief::BEFORE.into(), before.unwrap_or(JsonValue::Null));
    }
    if !not_run_here.is_empty() {
        summary.insert("steps".into(), JsonValue::Array(not_run_here));
    }
    if !unstable.is_empty() {
        let names = unstable.iter().cloned().map(JsonValue::String).collect();
        summary.insert("unstable".to_string(), JsonValue::Array(names));
    }
    // The command the answer renders names the project; only the failed
    // arm reads it here, and only for its code.
    let project = field_str(task, "projectId")
        .or_else(|| field_str(task, "project_id"))
        .unwrap_or_default();
    let failure = match outcome {
        CheckStepOutcome::Failed
        | CheckStepOutcome::LimitReached
        | CheckStepOutcome::Unavailable => first_failed_check(&project, evidence)
            .map(|cause| revision_failure(report_revision(task), cause)),
        // Could not finish is not a failure: this round records none.
        CheckStepOutcome::Passed | CheckStepOutcome::Unfinished | CheckStepOutcome::NotRunHere => {
            Some(JsonValue::Null)
        }
        _ => None,
    };
    let summary = JsonValue::Object(summary);
    let mut write = |stored: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
        if report_revision_of(stored) != report_revision_of(task)
            || stored.fields.get("tip") != task.fields.get("tip")
            || stored.fields.get(brief::COMMANDS) != task.fields.get(brief::COMMANDS)
            || !task_reported(stored)
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "Task report changed while checks ran".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("runner_report_changed".into()),
                )]
                .into(),
            });
        }
        stored
            .fields
            .insert("checks".to_string(), JsonValue::Array(rows.clone()));
        stored
            .fields
            .insert("runnerEvidence".to_string(), summary.clone());
        if let Some(failure) = &failure {
            stored
                .fields
                .insert("runnerFailure".into(), failure.clone());
        }
        Ok(Some(stored.clone()))
    };
    state.store().update("tasks", &task.id, None, &mut write)?;
    Ok(())
}
