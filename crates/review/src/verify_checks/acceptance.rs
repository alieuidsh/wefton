//! Run only the argv pinned when the task was created. The host's private
//! Git view names an object, never a branch or the current seat contents.
use super::*;
use crate::verify_exec::{
    CheckOutcome, CheckRunEvidence, RunChecksRequest, check_outcome, run_checks,
};
use required_checks::acceptance as brief;
use std::path::Path;

pub fn classify_prerequisite(row: &mut CheckRunEvidence, project: &str) {
    let CheckOutcome::Failed { code } = check_outcome(project, row) else {
        return;
    };
    // 77 is the explicit "prerequisite unavailable" convention for a
    // repository script. Recognise common tool diagnostics too. A missing
    // file under test (for example grep's README) is an ordinary failure.
    let diagnostic = [row.stderr_tail.as_deref(), row.stdout_tail.as_deref()]
        .into_iter()
        .flatten()
        .find_map(|tail| {
            let lower = tail.to_ascii_lowercase();
            [
                "network is unreachable",
                "network unreachable",
                "network unavailable",
                "network access required",
                "requires network",
                "needs network",
                "could not resolve host",
                "temporary failure in name resolution",
                "name or service not known",
                "eai_again",
                "enetunreach",
                "connection refused",
                "authentication required",
                "missing api key",
                "api key required",
                "api key is required",
                "requires an api key",
                "missing credentials",
                "no credentials",
                "credentials required",
                "missing key",
                "key required",
                "missing api_key",
                "api_key is not set",
                "access token required",
                "command not found",
                "no module named",
            ]
            .into_iter()
            .find(|pattern| lower.contains(pattern))
            // Python's FileNotFoundError contains "enotfound" mid-word.
            .or_else(|| {
                lower
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|word| word == "enotfound")
                    .then_some("enotfound")
            })
        });
    if matches!(code, 77 | 126 | 127) || diagnostic.is_some() {
        let reason = diagnostic.unwrap_or("missing tool or prerequisite");
        row.spawn_error = Some(format!("exit {code}: {reason}"));
        row.infra_error = true;
    }
}

fn run_one(
    executor: &crate::verify_exec::CheckExecutor,
    request: &mut RunChecksRequest,
    name: &str,
    argv: &JsonValue,
) -> Result<CheckRunEvidence, WeftonError> {
    let definition =
        definition_from_entry(name, &BTreeMap::from([("argv".into(), argv.clone())]), true)
            .ok_or_else(|| invalid_command(name))?;
    crate::check_plan::validate_step_argv(name, &definition.argv)?;
    request.allowed_executables = if definition.argv[0] == "cargo" {
        crate::check_plan::allowed_executables_for(&definition.argv)
    } else {
        let mut allowed = sandbox_check_executables();
        allowed.extend(["grep", "test", "true", "false", "cmp", "diff"].map(str::to_owned));
        allowed
    };
    request.timeout_ms = definition.timeout_s * 1000;
    request.commands = vec![definition];
    let mut row = run_checks(executor, request)?
        .pop()
        .ok_or_else(|| invalid_command(name))?;
    classify_prerequisite(&mut row, request.project_id.as_deref().unwrap_or_default());
    Ok(row)
}

fn invalid_command(name: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("Invalid acceptance command {name}"),
        details: Default::default(),
    }
}

/// A creation trial uses the leader's batch executor. At report time both
/// the assigned base and the submitted tip use the report's own space.
pub fn run(
    verifier: &CheckVerifier,
    task: &StoredRecord,
    repo: &Path,
    commit: &str,
    space: &str,
    trial: bool,
) -> Result<Vec<CheckRunEvidence>, WeftonError> {
    let git = verifier
        .git
        .as_deref()
        .ok_or_else(|| invalid_command("missing Git"))?;
    let fs = verifier._state.filesystem();
    let data = fs.bound_data_root()?;
    let oid =
        crate::review_repo::full_oid(commit).ok_or_else(|| invalid_command("missing commit"))?;
    let (snapshot, withheld) =
        crate::review_copy::archive_copy::check_snapshot(fs, git, &data, repo, &oid)?;
    let root = snapshot.repo().dir().join("wt");
    let mut request = RunChecksRequest {
        cwd: root.to_string_lossy().into_owned(),
        root,
        temp_parent: data.join("tmp"),
        commands: Vec::new(),
        timeout_ms: 0,
        log_dir: "verify".into(),
        allowed_executables: Vec::new(),
        sandbox_work_read_write: true,
        data_dir: None,
        project_id: field_str(task, "projectId"),
        space_id: space.to_owned(),
        refs: Vec::new(),
        cancel_ref: (!trial).then(|| task.id.clone()),
        cancel_phase: crate::verify_copy_holds::CheckTaskPhase::Reported,
        hidden: (!withheld.is_empty())
            .then(|| wefton_contracts::review_wait::HiddenFact::from_withheld(&withheld)),
    };
    Ok(brief::commands(&task.fields)
        .map(|(name, argv)| {
            run_one(verifier._executor.as_ref(), &mut request, name, argv).unwrap_or_else(|err| {
                unavailable_row(
                    name.into(),
                    string_list(argv),
                    err.message,
                    request.hidden.clone(),
                )
            })
        })
        .collect())
}

pub(super) fn string_list(argv: &JsonValue) -> Vec<String> {
    as_array(argv)
        .unwrap_or_default()
        .iter()
        .filter_map(as_str)
        .map(str::to_owned)
        .collect()
}

pub fn green_before(project: &str, rows: &[CheckRunEvidence]) -> JsonValue {
    JsonValue::Array(
        rows.iter()
            .filter(|row| check_outcome(project, row) == CheckOutcome::Passed)
            .map(|row| JsonValue::String(row.name.clone()))
            .collect(),
    )
}
