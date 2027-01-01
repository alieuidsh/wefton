use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

type Fields = BTreeMap<String, JsonValue>;

pub const NAMES: &str = "requiredCheckNames";
pub const WAIVER: &str = "requiredCheckWaiver";
pub const RETURN: &str = "requiredCheckReturn";
pub const CARGO_TARGET_UNAVAILABLE: &str = "check_cargo_target_unavailable";
pub const CARGO_TOOLCHAIN_UNAVAILABLE: &str = "check_cargo_toolchain_unavailable";
pub const CARGO_COMPONENT_UNAVAILABLE: &str = "check_cargo_component_unavailable";

pub fn object(value: &JsonValue) -> Option<&Fields> {
    match value {
        JsonValue::Object(fields) => Some(fields),
        _ => None,
    }
}

pub fn string<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

pub fn number(fields: &Fields, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

pub fn revision(task: &Fields) -> u64 {
    number(task, "reportRevision")
        .or_else(|| number(task, "report_revision"))
        .unwrap_or(0)
}

fn array(value: Option<&JsonValue>) -> &[JsonValue] {
    match value {
        Some(JsonValue::Array(values)) => values,
        _ => &[],
    }
}

/// One next action for project discovery, delivery and promotion.
pub fn set_hint(project: &str) -> String {
    let set =
        wefton_contracts::printed_commands::PrintedCommand::checks_set(project, "checks.json")
            .render("wefton");
    format!("Set a check / 設定檢查: {set}")
}

pub fn configured(policy: &JsonValue) -> Vec<&str> {
    let Some(policy) = object(policy) else {
        return Vec::new();
    };
    array(
        policy
            .get("requiredChecks")
            .or_else(|| policy.get("required_checks")),
    )
    .iter()
    .filter_map(|item| match item {
        JsonValue::String(name) => Some(name.as_str()),
        _ => None,
    })
    .collect()
}

/// The keys refer to positions in the original criteria (including prose).
/// A dot is outside the project and task-meta check name alphabet. A policy
/// edit or a worker's reported checks can never supply a definition here.
pub mod acceptance {
    use super::*;

    pub const COMMANDS: &str = "acceptanceCommands";
    pub const COMMIT: &str = "acceptanceCommit";
    pub const BASE: &str = "acceptanceBase";
    pub const BEFORE: &str = "acceptanceGreenBefore";

    pub fn name(index: usize) -> String {
        format!("acceptance.{}", index + 1)
    }

    pub fn commands(task: &Fields) -> impl Iterator<Item = (&str, &JsonValue)> {
        task.get(COMMANDS)
            .and_then(object)
            .into_iter()
            .flatten()
            .map(|(name, argv)| (name.as_str(), argv))
    }

    pub fn command<'a>(task: &'a Fields, name: &str) -> Option<&'a JsonValue> {
        task.get(COMMANDS).and_then(object)?.get(name)
    }

    pub fn has_commands(task: &Fields) -> bool {
        commands(task).next().is_some()
    }

    pub fn base(task: &Fields) -> Option<&str> {
        string(task, "assignedBase").or_else(|| string(task, "base"))
    }

    pub fn passed(task: &Fields, name: &str) -> bool {
        string(task, "tip").is_some()
            && evidence_row(task, name)
                .is_some_and(|row| check_outcome("", &row_facts(row)) == CheckOutcome::Passed)
    }

    pub fn outstanding(task: &Fields) -> bool {
        commands(task).any(|(name, _)| !passed(task, name))
    }

    pub fn display<'a>(task: &'a Fields, name: &str) -> Option<&'a str> {
        command(task, name)?;
        let index = name
            .strip_prefix("acceptance.")?
            .parse::<usize>()
            .ok()?
            .checked_sub(1)?;
        let JsonValue::String(item) = array(task.get("acceptanceCriteria")).get(index)? else {
            return None;
        };
        Some(item.strip_prefix("run:")?.trim())
    }
}

pub fn names<'a>(policy: &'a JsonValue, task: &'a Fields) -> Vec<&'a str> {
    let mut result: Vec<_> = acceptance::commands(task).map(|(name, _)| name).collect();
    if let Some(JsonValue::Array(names)) = task.get(NAMES) {
        result.extend(names.iter().filter_map(|item| match item {
            JsonValue::String(name) => Some(name.as_str()),
            _ => None,
        }));
    } else {
        result.extend(configured(policy));
    }
    result
}

pub fn command<'a>(policy: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    let policy = object(policy)?;
    ["checks", "sandbox_checks", "sandboxChecks"]
        .iter()
        .find_map(|key| {
            object(policy.get(*key)?)?
                .get(name)
                .and_then(object)?
                .get("argv")
                .filter(|value| matches!(value, JsonValue::Array(_)))
        })
}

pub fn current_evidence(task: &Fields) -> Option<&Fields> {
    task.get("runnerEvidence")
        .and_then(object)
        .filter(|evidence| number(evidence, "reportRevision") == Some(revision(task)))
        // A project precheck or a verdict on a different commit cannot
        // satisfy the brief. The ordinary report runner still owes a run.
        .filter(|evidence| {
            !acceptance::has_commands(task)
                || (evidence.contains_key(acceptance::COMMIT)
                    && string(evidence, acceptance::COMMIT) == string(task, "tip"))
        })
}

pub fn cargo_target_unavailable(error: &WeftonError) -> bool {
    error.code == ErrorCode::Unsupported
        && string(&error.details, "reason") == Some(CARGO_TARGET_UNAVAILABLE)
}

pub fn command_digest(argv: &JsonValue) -> Option<String> {
    wefton_foundation::core_error::canonical_body_digest(argv)
        .ok()
        .map(|(_, digest)| digest)
}

/// The host's check evidence for the current report is the source of this answer.
pub fn required_not_run_here<'a>(
    policy: &'a JsonValue,
    task: &'a Fields,
) -> Vec<(&'a str, &'a str)> {
    let Some(evidence) = current_evidence(task) else {
        return Vec::new();
    };
    let required = names(policy, task);
    array(evidence.get("steps"))
        .iter()
        .filter_map(object)
        .filter(|step| {
            string(step, "status") == Some("not_run_here")
                && string(step, "unavailableCode") == Some(CARGO_TARGET_UNAVAILABLE)
                && step.get("executed") == Some(&JsonValue::Bool(false))
        })
        .filter_map(|step| {
            let name = string(step, "stepId")?;
            if !required.contains(&name)
                || command_digest(command(policy, name)?)?.as_str()
                    != string(step, "commandDigest")?
            {
                return None;
            }
            let reason = string(step, "unavailableReason")?;
            (!reason.trim().is_empty()).then_some((name, reason))
        })
        .collect()
}

pub fn not_run_here_promotion_hold(policy: &JsonValue, task: &Fields) -> Option<String> {
    if string(task, "integratedBatch").is_some() {
        return None;
    }
    let skipped = required_not_run_here(policy, task);
    (!skipped.is_empty()).then(|| not_run_here_promotion_message(&skipped))
}

fn not_run_here_promotion_message(steps: &[(&str, &str)]) -> String {
    let listed = steps
        .iter()
        .map(|(name, reason)| format!("`{name}` ({reason})"))
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "Promotion requires checks that were not run here: {listed}. To proceed without them, the leader can use `--no-check-reason \"<text>\"` / 推進需要執行未在此執行的檢查：{listed}。領導者若決定略過，可使用 `--no-check-reason \"<理由>\"`。"
    )
}

pub fn not_run_here_promotion_error(steps: &[(&str, &str)]) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: not_run_here_promotion_message(steps),
        details: [(
            "reason".into(),
            JsonValue::String("required_checks_not_run_here".into()),
        )]
        .into(),
    }
}

pub fn waived(task: &Fields) -> bool {
    !acceptance::outstanding(task)
        && task.get(WAIVER).and_then(object).is_some_and(|waiver| {
            // A waiver binds one report. An older record's hold waiver, or one
            // made before any report, opens nothing.
            revision(task) > 0
                && number(waiver, "reportRevision") == Some(revision(task))
                && string(waiver, "scope") != Some("precheck-hold")
                && string(waiver, "reason").is_some_and(|reason| !reason.trim().is_empty())
        })
}

pub fn return_for_report(task: &Fields) -> Option<&Fields> {
    task.get(RETURN).and_then(object).filter(|pending| {
        number(pending, "reportRevision") == Some(revision(task))
            && string(pending, "assignee") == string(task, "assignee")
            && number(pending, "ownerEpoch").unwrap_or(0) == number(task, "ownerEpoch").unwrap_or(0)
    })
}

pub fn at_return_limit(task: &Fields) -> bool {
    return_for_report(task)
        .is_some_and(|pending| pending.get("limited") == Some(&JsonValue::Bool(true)))
}

pub fn return_pending(task: &Fields) -> bool {
    return_for_report(task).is_some_and(|pending| {
        pending.get("sent") != Some(&JsonValue::Bool(true))
            && pending.get("cancelled") != Some(&JsonValue::Bool(true))
    })
}

/// Set on a pending return that has no agent to send it: the report gate then
/// accepts a new report instead of waiting for a send that cannot happen.
pub const UNDELIVERABLE: &str = "undeliverable";

/// A return that is still on its way; the next report has to wait for it.
pub fn return_blocks_report(task: &Fields) -> bool {
    return_pending(task)
        && return_for_report(task)
            .is_some_and(|pending| pending.get(UNDELIVERABLE) != Some(&JsonValue::Bool(true)))
}

/// Held only because checks could not run: nothing failed and nothing is running.
pub fn unavailable_only(policy: &JsonValue, task: &Fields, project: &str) -> bool {
    hold(policy, task, project).is_some_and(|hold| hold.failed.is_empty() && !hold.pending)
}

/// One answer to "what came of this check", made by [`check_outcome`]
/// and it alone: the task gate, the integrate batch gate, refresh,
/// bisect, the trials, the base runs, the reviewer's evidence, the
/// notices and the history all match this enum, every arm, no catch-all.
/// No place keeps a bool "failed" or an exit code of its own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckOutcome {
    Passed,
    Failed {
        code: i32,
    },
    Unfinished {
        limit: String,
        value: u64,
        unit: String,
        command: String,
    },
    CouldNotRun {
        reason: String,
    },
}

/// The limit that stopped the run, as the one answer reads it: which
/// limit, its number, and which setting raises it.
#[derive(Clone, Debug)]
pub struct CheckLimitFacts {
    pub kind: String,
    pub value: u64,
    pub unit: String,
    pub own: bool,
    pub key: String,
    pub role: String,
}

/// The facts one answer reads, in order: first the limits, then whether
/// the command started, then the exit code. Both the live run evidence
/// and the stored row project to this; [`check_outcome`] is the only
/// decision over it.
#[derive(Clone, Debug)]
pub struct CheckRunFacts {
    pub limit: Option<CheckLimitFacts>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub infra_error: bool,
    pub spawn_error: Option<String>,
}

/// The one answer from the evidence of the run. The order is the whole
/// point: a limit outranks the start marker (a kill for memory is
/// unfinished however the wrapper died), and the marker outranks the
/// exit code (no start, no verdict). The project names the command that
/// raises a hit limit. A run nothing said why is `CouldNotRun` with an
/// empty reason; readers show the bare name then.
pub fn check_outcome(project: &str, facts: &CheckRunFacts) -> CheckOutcome {
    // A run that hit a limit could not finish: never a failure, so it never
    // sends work back, and it holds the task until it runs clean.
    if let Some(hit) = &facts.limit {
        return CheckOutcome::Unfinished {
            limit: hit.kind.clone(),
            value: hit.value,
            unit: hit.unit.clone(),
            command: raise_command(project, &hit.role, hit.own, &hit.key),
        };
    }
    if facts.timed_out {
        return CheckOutcome::CouldNotRun {
            reason: "time limit exceeded".into(),
        };
    }
    if let Some(message) = facts
        .spawn_error
        .as_deref()
        .filter(|message| !message.trim().is_empty())
    {
        return CheckOutcome::CouldNotRun {
            reason: message.to_owned(),
        };
    }
    if facts.infra_error {
        return CheckOutcome::CouldNotRun {
            reason: String::new(),
        };
    }
    match facts.exit_code {
        Some(0) => CheckOutcome::Passed,
        Some(code) => CheckOutcome::Failed { code },
        None => CheckOutcome::CouldNotRun {
            reason: String::new(),
        },
    }
}

/// A stored evidence row as the one answer reads it. The writer always
/// stores the limit whole (kind, number, unit, scope, key, role); a limit
/// without kind and number names nothing to raise, so the rest judges.
pub fn row_facts(row: &Fields) -> CheckRunFacts {
    let limit = row.get("limit").and_then(object).and_then(|hit| {
        let kind = string(hit, "kind")?;
        let value = number(hit, "value")?;
        Some(CheckLimitFacts {
            kind: kind.to_owned(),
            value,
            unit: string(hit, "unit").unwrap_or("").to_owned(),
            own: string(hit, "scope") == Some("check"),
            key: string(hit, "key").unwrap_or("").to_owned(),
            role: string(hit, "role").unwrap_or("worker").to_owned(),
        })
    });
    let exit_code = match row.get("exitCode") {
        Some(JsonValue::Number(JsonNumber::Signed(code))) => i32::try_from(*code).ok(),
        Some(JsonValue::Number(JsonNumber::Unsigned(code))) => i32::try_from(*code).ok(),
        _ => None,
    };
    CheckRunFacts {
        limit,
        exit_code,
        timed_out: row.get("timedOut") == Some(&JsonValue::Bool(true)),
        infra_error: row.get("infraError") == Some(&JsonValue::Bool(true)),
        spawn_error: string(row, "spawnError").map(str::to_owned),
    }
}

/// The limit's words in both languages, for messages. The one table; the
/// writer only ever stores these five.
pub fn limit_words(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "wall" => ("wall clock", "時間"),
        "cpu" => ("processor time", "處理器時間"),
        "memory" => ("memory", "記憶體"),
        "processes" => ("processes", "處理程序"),
        "write" => ("room to write", "可寫入空間"),
        _ => ("limit", "上限"),
    }
}

/// The exact command that raises one check limit: the check's own
/// definition, or the project's budget, by the key the run named. The
/// turn bound has no setting; it names the bound instead. A check key
/// that names nothing raises nothing: the bound says so.
pub fn raise_command(project: &str, role: &str, own: bool, key: &str) -> String {
    use wefton_contracts::printed_commands::PrintedCommand;
    if own && !key.is_empty() {
        let command = PrintedCommand::checks_set(project, "<file>").render("wefton");
        return format!("raise {key} with: {command}");
    }
    let set =
        |assignment: &str| PrintedCommand::limits_set_project(assignment, project).render("wefton");
    match key {
        "memory" => format!("raise with: {}", set(&format!("memory.{role}=<size>"))),
        "cargo_home" => format!("raise with: {}", set(&format!("cargo_home.{role}=<size>"))),
        "cpu.check" | "cpu.total" => format!("raise with: {}", set(&format!("{key}=<cores>"))),
        "pidsLimit" => format!("raise pidsLimit for {role} in the project's sandbox policy"),
        _ => "bound by the project's turn budget; no setting raises it".to_string(),
    }
}

pub fn evidence_row<'a>(task: &'a Fields, name: &str) -> Option<&'a Fields> {
    current_evidence(task)?;
    array(task.get("checks"))
        .iter()
        .filter_map(object)
        .find(|row| string(row, "name") == Some(name))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Hold {
    pub failed: Vec<String>,
    pub unavailable: Vec<String>,
    pub unfinished: Vec<String>,
    pub pending: bool,
}

impl Hold {
    pub fn reason(&self) -> &'static str {
        if !self.failed.is_empty() {
            "required_checks_failed"
        } else if !self.unfinished.is_empty() {
            "required_checks_unfinished"
        } else if self.pending {
            "required_checks_pending"
        } else {
            "required_checks_unavailable"
        }
    }

    pub fn message(&self) -> String {
        let mut reasons = Vec::new();
        if !self.failed.is_empty() {
            reasons.push(format!(
                "Required checks failed / 必要檢查失敗 ({})",
                self.failed.join(", ")
            ));
        }
        if !self.unfinished.is_empty() {
            reasons.push(format!(
                "Required checks could not finish / 必要檢查無法完成 ({})",
                self.unfinished.join(", ")
            ));
        }
        if !self.unavailable.is_empty() {
            reasons.push(format!(
                "Required checks {} ({})",
                if self.pending {
                    "pending / 必要檢查尚未完成"
                } else {
                    "unavailable / 必要檢查無法執行"
                },
                self.unavailable.join(", ")
            ));
        }
        reasons.join(". ")
    }

    pub fn error(&self) -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: self.message(),
            details: [("reason".into(), JsonValue::String(self.reason().into()))].into(),
        }
    }
}

pub fn hold(policy: &JsonValue, task: &Fields, project: &str) -> Option<Hold> {
    if waived(task) {
        return None;
    }
    let mut hold = Hold {
        failed: Vec::new(),
        unavailable: Vec::new(),
        unfinished: Vec::new(),
        pending: current_evidence(task).is_none(),
    };
    let skipped = required_not_run_here(policy, task);
    for name in names(policy, task) {
        if acceptance::command(task, name).is_none()
            && skipped
                .iter()
                .any(|(skipped_name, _)| *skipped_name == name)
        {
            continue;
        }
        let row = evidence_row(task, name);
        let answer = match row {
            Some(row) => check_outcome(project, &row_facts(row)),
            None => CheckOutcome::CouldNotRun {
                reason: String::new(),
            },
        };
        match answer {
            CheckOutcome::Passed => {}
            CheckOutcome::Failed { .. } => hold.failed.push(name.into()),
            CheckOutcome::Unfinished {
                limit,
                value,
                unit,
                command,
            } => {
                let words = limit_words(&limit);
                let detail = format!(
                    "could not finish: {} limit {value} {unit} reached; {command} / 無法完成：{}上限 {value} {unit}已達；{command}",
                    words.0, words.1,
                );
                hold.unfinished.push(format!("{name}: {detail}"));
            }
            CheckOutcome::CouldNotRun { reason } => {
                if reason.is_empty() {
                    hold.unavailable.push(name.into());
                } else {
                    hold.unavailable.push(format!("{name}: {reason}"));
                }
            }
        }
    }
    (!hold.failed.is_empty() || !hold.unavailable.is_empty() || !hold.unfinished.is_empty())
        .then_some(hold)
}

pub fn require(policy: &JsonValue, task: &Fields, project: &str) -> Result<(), WeftonError> {
    require_except(policy, task, project, &[])
}

/// [`require`], leaving out the checks recorded as owed for another platform:
/// they cannot run here and are collected there.
pub fn require_except(
    policy: &JsonValue,
    task: &Fields,
    project: &str,
    elsewhere: &[String],
) -> Result<(), WeftonError> {
    let Some(mut hold) = hold(policy, task, project) else {
        return Ok(());
    };
    let owed = |entry: &String| {
        acceptance::command(
            task,
            entry.split_once(": ").map_or(entry.as_str(), |(id, _)| id),
        )
        .is_none()
            && elsewhere
                .iter()
                .any(|name| entry == name || entry.starts_with(&format!("{name}: ")))
    };
    hold.failed.retain(|entry| !owed(entry));
    hold.unavailable.retain(|entry| !owed(entry));
    hold.unfinished.retain(|entry| !owed(entry));
    if hold.failed.is_empty() && hold.unavailable.is_empty() && hold.unfinished.is_empty() {
        return Ok(());
    }
    Err(hold.error())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_check_hold_names_each_state_in_both_languages() {
        let mut hold = Hold {
            failed: vec!["test".into()],
            unfinished: vec!["build".into()],
            unavailable: vec!["lint".into()],
            pending: false,
        };
        let message = hold.message();
        for label in [
            "failed / 必要檢查失敗",
            "could not finish / 必要檢查無法完成",
            "unavailable / 必要檢查無法執行",
        ] {
            assert!(message.contains(label), "{message}");
        }
        hold.pending = true;
        assert!(hold.message().contains("pending / 必要檢查尚未完成"));
    }

    fn policy_with(key: &str) -> JsonValue {
        JsonValue::Object(BTreeMap::from([(
            key.to_string(),
            JsonValue::Object(BTreeMap::from([(
                "n01-sh-check".to_string(),
                JsonValue::Object(BTreeMap::from([(
                    "argv".to_string(),
                    JsonValue::Array(vec![JsonValue::String("sh".into())]),
                )])),
            )])),
        )]))
    }

    #[test]
    fn command_reads_snake_and_camel_case_sandbox_checks() {
        for key in ["sandbox_checks", "sandboxChecks"] {
            let policy = policy_with(key);
            let argv = command(&policy, "n01-sh-check").expect(key);
            assert!(matches!(argv, JsonValue::Array(_)), "{key}");
        }
        assert!(command(&policy_with("other"), "n01-sh-check").is_none());
    }

    #[test]
    fn acceptance_requires_a_host_run_on_this_commit_and_report() {
        let key = acceptance::name(0);
        let value = |s: &str| JsonValue::String(s.to_owned());
        let revision = |n| JsonValue::Number(JsonNumber::Unsigned(n));
        let mut task = row(&[
            ("tip", value("a")),
            ("reportRevision", revision(2)),
            (NAMES, JsonValue::Array(vec![])),
            (
                acceptance::COMMANDS,
                JsonValue::Object(row(&[(&key, JsonValue::Array(vec![value("true")]))])),
            ),
            (
                "checks",
                JsonValue::Array(vec![JsonValue::Object(row(&[
                    ("name", value(&key)),
                    ("exitCode", revision(0)),
                ]))]),
            ),
            (
                WAIVER,
                JsonValue::Object(row(&[
                    ("reason", value("skip")),
                    ("reportRevision", revision(2)),
                ])),
            ),
        ]);
        let mut evidence = row(&[
            ("precheckVerified", JsonValue::Bool(true)),
            ("reportRevision", revision(2)),
        ]);
        task.insert("runnerEvidence".into(), JsonValue::Object(evidence.clone()));
        assert!(current_evidence(&task).is_none());
        assert!(!waived(&task));
        assert!(require_except(&JsonValue::Null, &task, "p", &[key]).is_err());
        evidence.insert(acceptance::COMMIT.into(), value("a"));
        task.insert("runnerEvidence".into(), JsonValue::Object(evidence));
        assert!(!acceptance::outstanding(&task));
        assert!(require(&JsonValue::Null, &task, "p").is_ok());
        task.insert("tip".into(), value("b"));
        assert!(require(&JsonValue::Null, &task, "p").is_err());
        task.insert("tip".into(), value("a"));
        task.insert("reportRevision".into(), revision(3));
        assert!(require(&JsonValue::Null, &task, "p").is_err());
    }

    #[test]
    fn a_check_owed_for_another_platform_is_left_out_and_no_other() {
        let policy = wefton_names_policy();
        let task = Fields::from([("runnerEvidence".to_owned(), JsonValue::Null)]);
        let both = require(&policy, &task, "p").unwrap_err().message;
        assert!(both.contains("here") && both.contains("there"), "{both}");
        let left = require_except(&policy, &task, "p", &["there".to_owned()])
            .unwrap_err()
            .message;
        assert!(left.contains("here") && !left.contains("there"), "{left}");
    }

    fn wefton_names_policy() -> JsonValue {
        JsonValue::Object(BTreeMap::from([(
            "required_checks".to_owned(),
            JsonValue::Array(vec![
                JsonValue::String("here".into()),
                JsonValue::String("there".into()),
            ]),
        )]))
    }

    #[test]
    fn an_old_hold_waiver_or_one_before_any_report_waives_nothing() {
        let task = |at: u64, scope: Option<&str>| {
            let mut waiver = BTreeMap::from([
                (
                    "reportRevision".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(at)),
                ),
                ("reason".to_owned(), JsonValue::String("accepted".into())),
            ]);
            if let Some(scope) = scope {
                waiver.insert("scope".into(), JsonValue::String(scope.into()));
            }
            Fields::from([
                (
                    "reportRevision".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(at)),
                ),
                (WAIVER.to_owned(), JsonValue::Object(waiver)),
            ])
        };
        assert!(waived(&task(1, None)));
        assert!(!waived(&task(1, Some("precheck-hold"))));
        assert!(!waived(&task(0, None)));
    }

    fn row(pairs: &[(&str, JsonValue)]) -> Fields {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn required_checks_skip_only_current_host_target_refusals() {
        let mut policy = match wefton_names_policy() {
            JsonValue::Object(policy) => policy,
            _ => unreachable!(),
        };
        let argv = JsonValue::Array(
            ["cargo", "check", "--target", "wasm32-unknown-unknown"]
                .map(|arg| JsonValue::String(arg.into()))
                .to_vec(),
        );
        policy.insert(
            "checks".into(),
            JsonValue::Object(BTreeMap::from([(
                "here".into(),
                JsonValue::Object(BTreeMap::from([("argv".into(), argv.clone())])),
            )])),
        );
        let policy = JsonValue::Object(policy);
        let revision = JsonValue::Number(JsonNumber::Unsigned(1));
        let mut task = row(&[
            ("reportRevision", revision.clone()),
            (
                "runnerEvidence",
                JsonValue::Object(row(&[
                    ("reportRevision", revision),
                    (
                        "steps",
                        JsonValue::Array(vec![JsonValue::Object(row(&[
                            ("stepId", JsonValue::String("here".into())),
                            (
                                "commandDigest",
                                JsonValue::String(command_digest(&argv).unwrap()),
                            ),
                            ("status", JsonValue::String("not_run_here".into())),
                            ("executed", JsonValue::Bool(false)),
                            (
                                "unavailableCode",
                                JsonValue::String(CARGO_TARGET_UNAVAILABLE.into()),
                            ),
                            (
                                "unavailableReason",
                                JsonValue::String(
                                    "rustup target add wasm32-unknown-unknown".into(),
                                ),
                            ),
                        ]))]),
                    ),
                ])),
            ),
        ]);
        assert_eq!(
            required_not_run_here(&policy, &task),
            [("here", "rustup target add wasm32-unknown-unknown")]
        );
        let outstanding = hold(&policy, &task, "project").unwrap();
        assert_eq!(outstanding.unavailable, ["there"]);
        task.insert(
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(2)),
        );
        assert!(required_not_run_here(&policy, &task).is_empty());
        assert_eq!(
            hold(&policy, &task, "project").unwrap().unavailable,
            ["here", "there"]
        );
    }

    #[test]
    fn limit_rows_could_not_finish_never_failed() {
        let hit = row(&[
            ("name", JsonValue::String("check".into())),
            ("exitCode", JsonValue::Number(JsonNumber::Signed(137))),
            (
                "limit",
                JsonValue::Object(
                    [
                        ("kind".to_string(), JsonValue::String("memory".into())),
                        (
                            "value".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(1024)),
                        ),
                        ("unit".to_string(), JsonValue::String("bytes".into())),
                        ("scope".to_string(), JsonValue::String("check".into())),
                        ("key".to_string(), JsonValue::String("memory".into())),
                        ("role".to_string(), JsonValue::String("worker".into())),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        assert_eq!(
            check_outcome("proj", &row_facts(&hit)),
            CheckOutcome::Unfinished {
                limit: "memory".into(),
                value: 1024,
                unit: "bytes".into(),
                command:
                    "raise memory with: wefton project checks set --project proj --file '<file>'"
                        .into(),
            }
        );
        // A null limit is no hit: the exit code judges.
        let failed = row(&[
            ("name", JsonValue::String("check".into())),
            ("exitCode", JsonValue::Number(JsonNumber::Signed(1))),
            ("limit", JsonValue::Null),
        ]);
        assert_eq!(
            check_outcome("proj", &row_facts(&failed)),
            CheckOutcome::Failed { code: 1 }
        );
        // No start, no verdict: infra faults and missing codes never fail.
        let infra = row(&[
            ("name", JsonValue::String("check".into())),
            ("infraError", JsonValue::Bool(true)),
        ]);
        assert!(matches!(
            check_outcome("proj", &row_facts(&infra)),
            CheckOutcome::CouldNotRun { .. }
        ));
    }

    /// The review attack: a limit used to hide a failure. An unfinished
    /// check is not a pass: it holds promotion, without rework.
    #[test]
    fn unfinished_checks_hold_promotion_without_rework() {
        let policy = JsonValue::Object(
            [(
                "required_checks".to_string(),
                JsonValue::Array(vec![JsonValue::String("test".into())]),
            )]
            .into_iter()
            .collect(),
        );
        // Rows live in `checks`, as the store writes them; the evidence
        // summary only gates on its revision.
        let task = row(&[
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(3))),
            (
                "runnerEvidence",
                JsonValue::Object(
                    [(
                        "reportRevision".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(3)),
                    )]
                    .into_iter()
                    .collect(),
                ),
            ),
            (
                "checks",
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("name".to_string(), JsonValue::String("test".into())),
                        (
                            "exitCode".to_string(),
                            JsonValue::Number(JsonNumber::Signed(137)),
                        ),
                        (
                            "limit".to_string(),
                            JsonValue::Object(
                                [
                                    ("kind".to_string(), JsonValue::String("wall".into())),
                                    (
                                        "value".to_string(),
                                        JsonValue::Number(JsonNumber::Unsigned(600)),
                                    ),
                                    ("unit".to_string(), JsonValue::String("s".into())),
                                ]
                                .into_iter()
                                .collect(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )]),
            ),
        ]);
        let held = hold(&policy, &task, "proj").expect("an unfinished check must hold");
        assert!(held.failed.is_empty());
        assert!(held.unavailable.is_empty());
        assert!(!held.unfinished.is_empty());
        assert_eq!(held.reason(), "required_checks_unfinished");
        assert!(
            held.message().contains("could not finish"),
            "{}",
            held.message()
        );
        // No raise key names no setting: the message says the bound
        // instead, so the worker never chases a setting that is not there.
        assert!(
            held.message().contains("no setting raises it"),
            "{}",
            held.message()
        );
        let error = require(&policy, &task, "proj").unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("required_checks_unfinished".into()))
        );
    }

    /// Each raise key names the exact command (or the bound without one).
    #[test]
    fn raise_commands_name_the_setting_that_raises_each_limit() {
        assert_eq!(
            raise_command("blog", "worker", true, "wall_s"),
            "raise wall_s with: wefton project checks set --project blog --file '<file>'"
        );
        assert_eq!(
            raise_command("blog", "worker", false, "memory"),
            "raise with: wefton project limits set 'memory.worker=<size>' --project blog"
        );
        assert_eq!(
            raise_command("blog", "judge", false, "cargo_home"),
            "raise with: wefton project limits set 'cargo_home.judge=<size>' --project blog"
        );
        for key in ["cpu.check", "cpu.total"] {
            assert_eq!(
                raise_command("blog", "reviewer", false, key),
                format!("raise with: wefton project limits set '{key}=<cores>' --project blog")
            );
        }
        assert_eq!(
            raise_command("blog", "worker", false, "pidsLimit"),
            "raise pidsLimit for worker in the project's sandbox policy"
        );
        assert_eq!(
            raise_command("blog", "worker", false, "turn"),
            "bound by the project's turn budget; no setting raises it"
        );
    }

    /// A budget-capped run tells the person the command that raises it.
    #[test]
    fn unfinished_budget_memory_names_its_raise_command() {
        let policy = JsonValue::Object(
            [(
                "required_checks".to_string(),
                JsonValue::Array(vec![JsonValue::String("test".into())]),
            )]
            .into_iter()
            .collect(),
        );
        let task = row(&[
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(3))),
            (
                "runnerEvidence",
                JsonValue::Object(
                    [(
                        "reportRevision".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(3)),
                    )]
                    .into_iter()
                    .collect(),
                ),
            ),
            (
                "checks",
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("name".to_string(), JsonValue::String("test".into())),
                        (
                            "exitCode".to_string(),
                            JsonValue::Number(JsonNumber::Signed(137)),
                        ),
                        (
                            "limit".to_string(),
                            JsonValue::Object(
                                [
                                    ("kind".to_string(), JsonValue::String("memory".into())),
                                    (
                                        "value".to_string(),
                                        JsonValue::Number(JsonNumber::Unsigned(1024)),
                                    ),
                                    ("unit".to_string(), JsonValue::String("bytes".into())),
                                    ("scope".to_string(), JsonValue::String("budget".into())),
                                    ("key".to_string(), JsonValue::String("memory".into())),
                                    ("role".to_string(), JsonValue::String("worker".into())),
                                ]
                                .into_iter()
                                .collect(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )]),
            ),
        ]);
        let held = hold(&policy, &task, "blog").expect("a capped run must hold");
        assert_eq!(held.reason(), "required_checks_unfinished");
        assert!(
            held.message()
                .contains("wefton project limits set 'memory.worker=<size>' --project blog"),
            "{}",
            held.message()
        );
    }
}
