use std::path::{Path, PathBuf};
use std::sync::Arc;

use wefton_cli::cli_output::ExitCode;
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_review::verify_checks::{CheckDefinition, required_check_definitions};
use wefton_review::verify_exec::{CheckExecutor, CheckRunEvidence, RunChecksRequest, run_checks};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use super::{Flags, Git, Repo, agents_of, is_oid, refusal};

const MAX_MEMBERS: usize = 64;
const MAX_CHECK_ARG_BYTES: usize = 4096;
const MAX_CHECK_ARGS: usize = 20;

#[derive(Clone, Copy)]
struct Hold {
    reason: &'static str,
    message: &'static str,
}

const INVALID: Hold = Hold {
    reason: "bisect_stack_invalid",
    message: "Invalid batch stack / 批次提交鏈無效",
};
const BASE_FAILED: Hold = Hold {
    reason: "bisect_base_failing",
    message: "Base failed the gate / 基準提交未通過檢查",
};
const NONMONOTONIC: Hold = Hold {
    reason: "bisect_nonmonotonic",
    message: "Confirmation passed after an earlier failure / 確認檢查意外通過",
};
const REBUILD_CONFLICT: Hold = Hold {
    reason: "bisect_rebuild_conflict",
    message: "Could not replay the remaining batch members / 無法重放其餘批次成員",
};
const UNRESOLVED: Hold = Hold {
    reason: "bisect_unresolved",
    message: "Rebuilt batch failed the gate / 重建批次未通過檢查",
};
const REF_MOVED: Hold = Hold {
    reason: "bisect_ref_moved",
    message: "Integration ref changed or could not be locked / 整合參照已變動或無法鎖定",
};
const BUDGET: Hold = Hold {
    reason: "bisect_budget_exceeded",
    message: "Batch gate run budget was exceeded / 已超過批次檢查次數上限",
};
const GATE_UNAVAILABLE: Hold = Hold {
    reason: "bisect_gate_unavailable",
    message: "Could not complete the batch gate / 無法完成批次檢查",
};
const GATE_UNFINISHED: Hold = Hold {
    reason: "bisect_gate_unfinished",
    message: "Batch gate could not finish: a check hit its limit (run wefton project checks show to see the command that raises it) / 批次檢查無法完成：有檢查觸及上限（請執行 wefton project checks show 查看調高上限的命令）",
};
const NO_LEADER: Hold = Hold {
    reason: "bisect_leader_unavailable",
    message: "Could not resolve a current project leader / 無法確認目前的專案領導者",
};

fn hold_error(hold: Hold, runs: u64) -> WeftonError {
    let message = format!("{} (gate_runs={runs})", hold.message);
    let mut error = refusal(ErrorCode::Conflict, hold.reason, &message);
    error.details.insert(
        "gate_runs".into(),
        JsonValue::Number(JsonNumber::Unsigned(runs)),
    );
    error
}

struct Stack<'a> {
    name: &'a str,
    base: &'a str,
    members: Vec<&'a str>,
    tip: String,
}

impl<'a> Stack<'a> {
    fn validate(flags: &'a Flags, git: &Git<'_>, repo: &Repo) -> Option<Self> {
        let path = &repo.path;
        let base = flags.value("base").filter(|oid| is_oid(oid))?;
        let name = flags.value("integration-ref")?;
        let members = flags.value("members")?;
        if name.eq_ignore_ascii_case(repo.main_ref()) || members.len() > 41 * MAX_MEMBERS - 1 {
            return None;
        }
        let members = members.split(',').collect::<Vec<_>>();
        if !members.iter().all(|oid| is_oid(oid))
            || !git.valid_branch(path, name)
            || !git.is_commit(path, base)
        {
            return None;
        }
        let tip = git.commit_ref(path, name)?;
        if *members.last()? != tip {
            return None;
        }
        let mut parent = base;
        for member in &members {
            let found = git.stdout(path, &["rev-list", "--parents", "-n", "1", member, "--"])?;
            // A member is one commit on the one before it, or work with a
            // merge that reaches the one before it.
            if found != format!("{member} {parent}") {
                let range = format!("{parent}..{member}");
                let merge = ["rev-list", "--min-parents=2", "--max-count=1", &range, "--"];
                if git.stdout(path, &merge)?.is_empty()
                    || !git.ok(path, &["merge-base", "--is-ancestor", parent, member])
                {
                    return None;
                }
            }
            parent = member;
        }
        Some(Self {
            name,
            base,
            members,
            tip,
        })
    }

    fn budget(&self) -> u64 {
        let ceiling_log = usize::BITS - (self.members.len() - 1).leading_zeros();
        4 + u64::from(ceiling_log)
    }
}

enum Outcome<'a> {
    Passed,
    Dropped(&'a str),
    Held(Hold),
}

impl Outcome<'_> {
    fn summary(&self) -> (&'static str, &'static str, &str) {
        match self {
            Self::Passed => (
                "gate_passed",
                "Batch passed the gate / 批次已通過檢查",
                "none",
            ),
            Self::Dropped(oid) => (
                "dropped",
                "Dropped the failing member / 已移除失敗成員",
                oid,
            ),
            Self::Held(hold) => (hold.reason, hold.message, "none"),
        }
    }
}

struct Gate {
    executor: Option<CheckExecutor>,
    commands: Vec<CheckDefinition>,
    policy: JsonValue,
    temp_parent: PathBuf,
    project: String,
    leader: String,
    runs: u64,
    budget: u64,
}

impl Gate {
    fn new(
        state: Arc<dyn StatePorts>,
        project: &StoredRecord,
        leader: &str,
        budget: u64,
    ) -> Result<Self, Hold> {
        let policy = project
            .fields
            .get("policy")
            .cloned()
            .unwrap_or_else(|| JsonValue::Object(Default::default()));
        let commands = required_check_definitions(&policy).map_err(|_| GATE_UNAVAILABLE)?;
        if commands.iter().any(|check| {
            !check.sandbox
                || check.argv.len() > MAX_CHECK_ARGS
                || check
                    .argv
                    .iter()
                    .any(|arg| arg.len() > MAX_CHECK_ARG_BYTES || arg.chars().any(char::is_control))
                || check.timeout_s == 0
                || check
                    .timeout_s
                    .checked_mul(1000)
                    .is_none_or(|ms| ms == u64::MAX)
        }) {
            return Err(GATE_UNAVAILABLE);
        }
        let root = state
            .filesystem()
            .bound_data_root()
            .map_err(|_| GATE_UNAVAILABLE)?;
        let executor = if commands.is_empty() {
            None
        } else {
            Some(
                crate::app_entry::n01_checks::compose_batch_executor(
                    &root,
                    state,
                    &project.id,
                    leader,
                )
                .map_err(|_| GATE_UNAVAILABLE)?,
            )
        };
        Ok(Self {
            executor,
            commands,
            policy,
            temp_parent: root.join("tmp"),
            project: project.id.clone(),
            leader: leader.to_string(),
            runs: 0,
            budget,
        })
    }

    fn probe(&mut self, git: &Git<'_>, path: &Path, oid: &str) -> Result<bool, Hold> {
        if self.runs >= self.budget {
            return Err(BUDGET);
        }
        let Some(executor) = &self.executor else {
            self.runs += 1;
            return Ok(true);
        };
        if !git.ok(path, &["checkout", "--detach", "--force", oid, "--"]) {
            return Err(GATE_UNAVAILABLE);
        }

        self.runs += 1;
        let mut passed = true;
        for check in &self.commands {
            let results = run_checks(
                executor,
                &RunChecksRequest {
                    hidden: None,
                    space_id: self.leader.clone(),
                    root: path.into(),
                    temp_parent: self.temp_parent.clone(),
                    cwd: wefton_review::check_plan::check_workdir(path, &self.policy, &check.name)
                        .map_err(|_| GATE_UNAVAILABLE)?,
                    commands: vec![check.clone()],
                    timeout_ms: check.timeout_s * 1000,
                    log_dir: PathBuf::from("verify"),
                    allowed_executables: wefton_review::check_plan::allowed_executables_for(
                        &check.argv,
                    ),
                    sandbox_work_read_write: true,
                    data_dir: None,
                    project_id: Some(self.project.clone()),
                    refs: Vec::new(),
                    cancel_ref: None,
                    cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
                },
            )
            .map_err(|_| GATE_UNAVAILABLE)?;
            let [result] = results.as_slice() else {
                return Err(GATE_UNAVAILABLE);
            };
            match probe_verdict(&self.project, result) {
                Probe::Pass => {}
                Probe::Fail => passed = false,
                Probe::Hold(hold) => return Err(hold),
            }
        }
        Ok(passed)
    }
}

enum Probe {
    Pass,
    Fail,
    Hold(Hold),
}

/// One probe result's verdict. A run that hit a limit could not finish:
/// the gate holds instead of blaming a member.
fn probe_verdict(project: &str, result: &CheckRunEvidence) -> Probe {
    use wefton_review::verify_exec::{CheckOutcome, check_outcome};
    match check_outcome(project, result) {
        CheckOutcome::Passed => Probe::Pass,
        CheckOutcome::Failed { .. } => Probe::Fail,
        CheckOutcome::Unfinished { .. } => Probe::Hold(GATE_UNFINISHED),
        CheckOutcome::CouldNotRun { .. } => Probe::Hold(GATE_UNAVAILABLE),
    }
}

fn locate_and_rebuild(
    gate: &mut Gate,
    git: &Git<'_>,
    path: &Path,
    stack: &Stack<'_>,
) -> Result<Option<(usize, String)>, Hold> {
    if !gate.probe(git, path, stack.base)? {
        return Err(BASE_FAILED);
    }
    if gate.probe(git, path, &stack.tip)? {
        return Ok(None);
    }
    let (mut lo, mut hi) = (0, stack.members.len());
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if gate.probe(git, path, stack.members[mid - 1])? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let candidate = hi - 1;
    if gate.probe(git, path, stack.members[candidate])? {
        return Err(NONMONOTONIC);
    }

    // The members before the failing one stand. Each one after it is applied as
    // the step it made from the member before it, with one parent. The step is
    // known exactly, both ends are commits of the stack; the histories stay out
    // of it, because they may hold the dropped work, and what git finds in a
    // history it never brings in again.
    let before = |index: usize| match index {
        0 => stack.base,
        _ => stack.members[index - 1],
    };
    let mut rebuilt = before(candidate).to_owned();
    for index in candidate + 1..stack.members.len() {
        let member = stack.members[index];
        rebuilt = super::integrate::replay(path, git, before(index), &rebuilt, member)
            .ok()
            .flatten()
            .filter(|merged| merged.clean)
            .and_then(|merged| {
                git.commit_like(path, &merged.tree, &[&rebuilt], member)
                    .ok()
            })
            .ok_or(REBUILD_CONFLICT)?;
    }
    // The branch keeps the new commits reachable for the fetch.
    if !git.ok(
        path,
        &["checkout", "-B", "wefton-bisect-rebuild", &rebuilt, "--"],
    ) {
        return Err(REBUILD_CONFLICT);
    }
    if !gate.probe(git, path, &rebuilt)? {
        return Err(UNRESOLVED);
    }
    Ok(Some((candidate, rebuilt)))
}

/// Diagnose in the gate's disposable clone. Keep the published ref and
/// failed receipt intact. Count the same first-parent steps the stacker
/// produced, so several commits by one writer remain a single probe.
pub(super) fn diagnose(
    state: Arc<dyn StatePorts>,
    project: &StoredRecord,
    leader: &str,
    git: &Git<'_>,
    path: &Path,
    batch: &StoredRecord,
) -> Option<usize> {
    let value = |k| match batch.fields.get(k) {
        Some(JsonValue::String(v)) if is_oid(v) => Some(v.as_str()),
        _ => None,
    };
    let base = value("base")?;
    let tip = value("stackedTip")?;
    let array = |k| match batch.fields.get(k) {
        Some(JsonValue::Array(v)) => Some(v.as_slice()),
        _ => None,
    };
    let bases = array("memberBases")?;
    let tips = array("reviewedOids")?;
    if !(2..=MAX_MEMBERS.min(wefton_messages::task_lifecycle::MAX_DEPENDENCIES + 1))
        .contains(&tips.len())
        || bases.len() != tips.len()
    {
        return None;
    }
    let mut cursor = tip.to_owned();
    let mut ends = Vec::new();
    for (start, end) in bases.iter().zip(tips).rev() {
        let (JsonValue::String(start), JsonValue::String(end)) = (start, end) else {
            return None;
        };
        if !is_oid(start) || !is_oid(end) {
            return None;
        }
        let range = format!("{start}..{end}");
        let exclude = format!("^{base}");
        let count = if git
            .stdout(
                path,
                &["rev-list", "--min-parents=2", "-1", &range, &exclude],
            )?
            .is_empty()
        {
            git.stdout(path, &["rev-list", "--count", &range, &exclude])?
                .parse::<usize>()
                .ok()?
        } else {
            1
        };
        if count == 0 {
            return None;
        }
        let parent = git.stdout(
            path,
            &["rev-parse", "--verify", &format!("{cursor}~{count}")],
        )?;
        ends.push(cursor);
        cursor = parent;
    }
    if cursor != base {
        return None;
    }
    let stack = Stack {
        name: "",
        base,
        members: ends.iter().rev().map(String::as_str).collect(),
        tip: tip.into(),
    };
    let mut gate = Gate::new(state, project, leader, stack.budget()).ok()?;
    locate_and_rebuild(&mut gate, git, path, &stack)
        .ok()
        .flatten()
        .map(|(index, _)| index)
}

fn prepare_rebuilt(
    gate: &mut Gate,
    repo: &Repo,
    git: &Git<'_>,
    stack: &Stack<'_>,
) -> Result<Option<(usize, String)>, Hold> {
    if gate.commands.is_empty() {
        return locate_and_rebuild(gate, git, &repo.path, stack);
    }
    let scratch = tempfile::Builder::new()
        .prefix("wefton-batch-")
        .tempdir_in(&gate.temp_parent)
        .map_err(|_| GATE_UNAVAILABLE)?;
    let result = (|| {
        let path = scratch.path();
        let source = repo.path.to_str().ok_or(GATE_UNAVAILABLE)?;
        repo.check().map_err(|_| GATE_UNAVAILABLE)?;
        if !git.ok(
            path,
            &[
                "clone",
                "--no-checkout",
                "--no-tags",
                "--quiet",
                "--",
                source,
                ".",
            ],
        ) {
            return Err(GATE_UNAVAILABLE);
        }
        let result = locate_and_rebuild(gate, git, path, stack)?;
        if let Some((_, tip)) = &result {
            let path = path
                .to_str()
                .filter(|path| super::safe_text(path))
                .ok_or(GATE_UNAVAILABLE)?;
            repo.check().map_err(|_| GATE_UNAVAILABLE)?;
            if !git.ok(
                &repo.path,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-auto-maintenance",
                    "--no-recurse-submodules",
                    "--no-write-fetch-head",
                    "--refmap=",
                    "--",
                    path,
                    tip,
                ],
            ) {
                return Err(GATE_UNAVAILABLE);
            }
        }
        Ok(result)
    })();
    scratch.close().map_err(|_| GATE_UNAVAILABLE)?;
    result
}

pub(super) fn run(
    flags: &Flags,
    state: Arc<dyn StatePorts>,
    handles: &ServiceHandles,
    project: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
) -> Result<(ExitCode, String), WeftonError> {
    let stack = Stack::validate(flags, git, repo).ok_or_else(|| hold_error(INVALID, 0))?;
    let agents = agents_of(handles).map_err(|_| hold_error(NO_LEADER, 0))?;
    let leader = || agents.current_leader(&project.id).ok().flatten();
    let notice_id = new_id("msg").map_err(|_| hold_error(NO_LEADER, 0))?;
    let initial_leader = leader().ok_or_else(|| hold_error(NO_LEADER, 0))?;
    let (prepared, runs) = match Gate::new(state.clone(), project, &initial_leader, stack.budget())
    {
        Ok(mut gate) => {
            let prepared = prepare_rebuilt(&mut gate, repo, git, &stack);
            (prepared, gate.runs)
        }
        Err(hold) => (Err(hold), 0),
    };
    let to = leader().ok_or_else(|| hold_error(NO_LEADER, runs))?;
    let outcome = match prepared {
        Err(hold) => Outcome::Held(hold),
        Ok(None) => Outcome::Passed,
        Ok(Some((candidate, tip))) => {
            let same_project = state
                .store()
                .get("projects", &project.id)
                .ok()
                .flatten()
                .is_some_and(|current| current.version == project.version);
            if !same_project {
                Outcome::Held(GATE_UNAVAILABLE)
            } else if repo.check().is_err()
                || git.branch_in_use(&repo.path, stack.name) != Ok(false)
                || !git.cas(&repo.path, stack.name, &tip, &stack.tip)
            {
                Outcome::Held(REF_MOVED)
            } else {
                Outcome::Dropped(stack.members[candidate])
            }
        }
    };
    let (reason, message, dropped) = outcome.summary();
    let text = |message: &str| JsonValue::String(message.into());
    let id = opaque_id_text(&notice_id);
    let notice = EnvelopeInput {
        project_id: project.id.clone(),
        from: to.clone(),
        to,
        message_type: MessageType::Info,
        body: [
            ("kind".into(), text("batch_bisect")),
            ("dropped".into(), text(dropped)),
            ("reason".into(), text(reason)),
            (
                "gate_runs".into(),
                JsonValue::Number(JsonNumber::Unsigned(runs)),
            ),
            ("text".into(), text(message)),
        ]
        .into(),
        idempotency_key: id.into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(false),
        message_id: Some(id.into()),
        context_policy: None,
    };
    let notice_status = if handles.send(&notice).is_err() {
        "\nCould not send the batch result to the leader / 無法傳送批次結果給領導者 (reason=bisect_notice_failed)"
    } else {
        ""
    };
    let code = if matches!(outcome, Outcome::Held(_)) {
        ExitCode::RuntimeFailure
    } else {
        ExitCode::Success
    };
    Ok((
        code,
        format!("{message} (reason={reason} dropped={dropped} gate_runs={runs}){notice_status}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::{GATE_UNFINISHED, Probe, probe_verdict};
    use wefton_execution_ports::isolation_backend::{CheckLimitKind, CheckLimitRaise};
    use wefton_review::verify_exec::{CheckIsolation, CheckLimitHit, CheckRunEvidence};

    fn evidence(
        limit: Option<CheckLimitHit>,
        exit_code: Option<i32>,
        infra_error: bool,
    ) -> CheckRunEvidence {
        CheckRunEvidence {
            name: "test".into(),
            argv: vec!["sh".into()],
            exit_code,
            timed_out: false,
            duration_ms: 1,
            log_path: String::new(),
            log_sha256: String::new(),
            run_id: String::new(),
            spawn_error: None,
            isolation: CheckIsolation::Native,
            infra_error,
            stdout_tail: None,
            stderr_tail: None,
            hidden: None,
            output_truncated: false,
            source_hash: None,
            applied: None,
            limit,
        }
    }

    #[test]
    fn probe_limit_hits_hold_the_gate_instead_of_blaming_a_member() {
        let capped = evidence(
            Some(CheckLimitHit {
                kind: CheckLimitKind::Wall,
                value: 1000,
                raise: CheckLimitRaise::for_ask(CheckLimitKind::Wall),
                role: "worker".into(),
            }),
            Some(137),
            false,
        );
        let Probe::Hold(hold) = probe_verdict("p", &capped) else {
            panic!("a capped probe must hold");
        };
        assert_eq!(hold.reason, GATE_UNFINISHED.reason);
        assert!(
            hold.message.contains("wefton project checks show"),
            "{}",
            hold.message
        );
        // Failures still fail, and infra faults still hold as unavailable.
        assert!(matches!(
            probe_verdict("p", &evidence(None, Some(1), false)),
            Probe::Fail
        ));
        assert!(matches!(
            probe_verdict("p", &evidence(None, Some(0), false)),
            Probe::Pass
        ));
        let Probe::Hold(hold) = probe_verdict("p", &evidence(None, None, true)) else {
            panic!("an infra fault must hold");
        };
        assert_eq!(hold.reason, super::GATE_UNAVAILABLE.reason);
    }
}
