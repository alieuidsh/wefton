use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use wefton_cli::cli_output::Language;
use wefton_cli::ui_text::pick_lang;

pub(crate) const STEP_ORDER: [&str; 6] = [
    "data_dir", "sandbox", "signin", "probe", "models", "project",
];

/// One step of one-command setup, shown before it runs and then run:
/// the plan and the execution share this list, so the plan cannot
/// leave a step out or promise one that never runs. `id` is one of
/// [`STEP_ORDER`]; `en`/`zh` say what this run will do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlannedStep {
    pub(crate) id: &'static str,
    pub(crate) en: String,
    pub(crate) zh: String,
}

/// Why a step failed, as a value: the next command and the platform report
/// read this. The sentence beside it is only shown, never searched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SetupFault {
    /// Nothing is known beyond the sentence.
    Other,
    /// Only `--defaults` is missing; the command that has it.
    UseDefaults { rerun: String },
    /// The sign-in found no runtime program.
    NoRuntimeProbed,
    /// The probe refused this runtime's program.
    Refused { runtime: String },
    /// The probe needs a current signed list that covers this runtime.
    RuntimeList { runtime: String },
    /// The setup rules block every way on.
    Blocked,
    /// This runtime has no sign-in yet.
    SignIn { runtime: String },
    /// The sign-in needs other answers.
    Answers,
    /// bubblewrap is not on PATH, so the sandbox cannot be written.
    BwrapMissing,
}

impl SetupFault {
    /// The person has to answer or sign in; nothing is broken.
    pub(crate) fn needs_input(&self) -> bool {
        !matches!(
            self,
            SetupFault::Other | SetupFault::UseDefaults { .. } | SetupFault::BwrapMissing
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StepState {
    Done(String),
    AlreadyDone,
    Skipped(String),
    Failed(SetupFault, String),
    NotRun,
}

impl StepState {
    /// A failure of which only the sentence is known.
    pub(crate) fn failed(detail: impl Into<String>) -> Self {
        StepState::Failed(SetupFault::Other, detail.into())
    }

    fn ok(&self) -> bool {
        !matches!(self, StepState::Failed(..) | StepState::NotRun)
    }

    fn detail(&self) -> String {
        match self {
            StepState::Done(detail) => detail.clone(),
            StepState::AlreadyDone => "already done".into(),
            StepState::Skipped(reason) => format!("skipped: {reason}"),
            StepState::Failed(_, detail) => format!("failed: {detail}"),
            StepState::NotRun => "not_run".into(),
        }
    }
}

pub(crate) trait SetupSteps {
    fn data_dir(&mut self) -> StepState;
    fn signin(&mut self) -> StepState;
    fn sandbox(&mut self) -> StepState;
    fn probe(&mut self) -> StepState;
    fn models(&mut self) -> StepState;
    fn has_admitted_runtime(&self) -> bool {
        false
    }
    /// One progress line per failed other program,
    /// stashed by `models` for the flow to print after the models
    /// step, on the unchanged second run too.
    fn model_notes(&self) -> Vec<String> {
        Vec::new()
    }
    fn project(&mut self) -> StepState;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FlowOptions {
    pub(crate) no_project: bool,
    pub(crate) defaults: bool,
}

pub(crate) fn split_flow_flags(args: &[String]) -> (FlowOptions, Vec<String>) {
    let mut options = FlowOptions::default();
    let mut rest = Vec::new();
    for arg in args {
        match arg.as_str() {
            // Recorded, not dropped: the sign-in front answers useDefaults
            // from it. Dropping it made `--defaults` a no-op (A4/B3/T10).
            // Join r9: the answers-file win stays at the re-add in
            // setup_real.rs (explicit answers win, same end to end as the
            // forwarded shape), so no guarded arm is needed here.
            "--defaults" => options.defaults = true,
            "--no-project" => options.no_project = true,
            _ => rest.push(arg.clone()),
        }
    }
    (options, rest)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowReport {
    pub(crate) steps: Vec<(&'static str, StepState)>,
    pub(crate) elapsed_ms: Vec<u64>,
}

impl FlowReport {
    pub(crate) fn ok(&self) -> bool {
        self.steps.iter().all(|(_, state)| state.ok())
    }

    pub(crate) fn to_json(&self) -> Value {
        let steps: Vec<Value> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, (step, state))| json!({"step": step, "ok": state.ok(), "detail": state.detail(), "elapsed_ms": self.elapsed_ms.get(i).copied().unwrap_or(0)}))
            .collect();
        json!({"ok": self.ok(), "steps": steps})
    }
}

fn t(lang: &Language, en: &'static str, zh: &'static str) -> &'static str {
    pick_lang(lang.clone(), en, zh)
}

fn step_label(lang: &Language, step: &str) -> &'static str {
    match step {
        "data_dir" => t(lang, "data directory", "資料目錄"),
        "signin" => t(lang, "sign-in", "登入"),
        "sandbox" => t(lang, "sandbox", "沙盒"),
        "probe" => t(lang, "runtime probe", "執行環境偵測"),
        "models" => t(lang, "models sync", "模型同步"),
        _ => t(lang, "first project", "第一個專案"),
    }
}

pub(crate) fn progress_line(lang: &Language, step: &str, state: &StepState) -> String {
    let label = step_label(lang, step);
    let status = match state {
        StepState::Done(_) => t(lang, "done", "完成").to_string(),
        StepState::AlreadyDone => t(lang, "already done", "已完成，略過").to_string(),
        StepState::Skipped(reason) => format!("{} ({reason})", t(lang, "skipped", "略過")),
        StepState::Failed(_, detail) => format!("{} ({detail})", t(lang, "failed", "失敗")),
        StepState::NotRun => t(lang, "not run", "未執行").to_string(),
    };
    format!("{} {label}: {status}", t(lang, "[setup]", "[設定]"))
}

/// One failed other program's own progress line: the
/// bilingual line with its helping command, never folded into the
/// JSON detail alone.
pub(crate) fn model_note_line(lang: &Language, note: &str) -> String {
    format!(
        "{} {}: {note}",
        t(lang, "[setup]", "[設定]"),
        step_label(lang, "models")
    )
}

pub(crate) fn human_actor() -> String {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "unknown".to_owned());
    format!("human:{user}")
}

pub(crate) fn project_open_command(actor: Option<&str>) -> String {
    let actor = actor.map(str::to_owned).unwrap_or_else(human_actor);
    wefton_foundation::next_command::command(&[
        "project".into(),
        "open".into(),
        "--actor".into(),
        actor,
    ])
}

/// Short CLI tool name for `wefton login <tool>`, when the runtime has one.
pub(crate) fn login_tool_name(runtime_id: &str) -> Option<&'static str> {
    match wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime_id).as_str() {
        "openai.codex" => Some("codex"),
        "meta.muse" => Some("muse"),
        "xai.grok" => Some("grok"),
        "github.copilot" => Some("copilot"),
        "google.agy" => Some(wefton_contracts::runtime_list::aliases::AGY_ALIASES[0]),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VendorStatus {
    pub(crate) runtime: &'static str,
    pub(crate) tool: &'static str,
    pub(crate) status: &'static str,
    pub(crate) reason: Option<String>,
    pub(crate) command: Option<String>,
    pub(crate) explanation: Option<(String, String)>,
}

impl VendorStatus {
    pub(crate) fn line(&self, lang: &Language) -> String {
        let tag = t(lang, "[setup]", "[設定]");
        let message = if let Some((en, zh)) = &self.explanation {
            pick_lang(lang.clone(), en, zh).to_owned()
        } else {
            let (en, zh) = match self.status {
                "ready" => ("ready", "已就緒"),
                "checked_not_signed_in" => ("checked, not signed in", "已檢查，尚未登入"),
                "present_not_checked" => ("there, not checked", "已存在，尚未檢查"),
                "not_signed_in" => ("not signed in", "尚未登入"),
                "signed_in" => ("signed in", "已登入"),
                "refused" => ("verification failed", "驗證失敗"),
                _ => ("not installed", "未安裝"),
            };
            format!("{}{}{}", self.runtime, t(lang, ": ", "："), t(lang, en, zh))
        };
        let own = if self.status == "not_signed_in" || self.status == "checked_not_signed_in" {
            t(
                lang,
                ". Sign in once for wefton; your own terminal sign-in stays as it is",
                "。請為 wefton 登入一次；您自己終端機的登入維持不變",
            )
        } else {
            ""
        };
        match self.command.as_deref() {
            Some(super::paid_models::RENAME_DATA_DIR) => format!(
                "{tag} {message}{}{}",
                t(lang, ". Next: ", "。下一步："),
                t(
                    lang,
                    super::paid_models::RENAME_DATA_DIR,
                    super::paid_models::RENAME_DATA_DIR_ZH
                )
            ),
            Some(cmd) => format!(
                "{tag} {message}{}{}{own}",
                t(lang, ". Next: ", "。下一步："),
                cmd
            ),
            None => format!("{tag} {message}{own}"),
        }
    }

    pub(crate) fn to_json(&self, lang: &Language) -> Value {
        json!({
            "runtime": self.runtime,
            "tool": self.tool,
            "status": self.status,
            "reason": self.reason,
            "command": self.command,
            "line": self.line(lang),
        })
    }
}

/// One status line per supported vendor tool, each missing item carrying one
/// exact copy-pasteable command with no `< >` placeholders.
pub(crate) fn vendor_statuses(
    front_report: Option<&Value>,
    signed_in: &dyn Fn(&str) -> bool,
) -> Vec<VendorStatus> {
    vendor_statuses_with_proof(front_report, signed_in, None)
}

pub(crate) fn vendor_statuses_with_proof(
    front_report: Option<&Value>,
    signed_in: &dyn Fn(&str) -> bool,
    agy_last_good: Option<&str>,
) -> Vec<VendorStatus> {
    vendor_statuses_with_presence(front_report, signed_in, agy_last_good, None, None)
}

/// Like [`vendor_statuses_with_proof`], with ground truth for vendors
/// the front did not probe this run: `presence` says, per runtime,
/// whether a program is there at all and whether it is checked
/// (admitted). A vendor that is ready is never called not installed
/// only because setup was asked about another vendor.
/// Ground truth for a vendor the front did not probe: whether a
/// program is there, and whether it is checked (admitted).
pub(crate) type Presence<'a> = dyn Fn(&str) -> super::readiness::Need + 'a;

pub(crate) fn vendor_statuses_with_presence(
    front_report: Option<&Value>,
    signed_in: &dyn Fn(&str) -> bool,
    agy_last_good: Option<&str>,
    presence: Option<&Presence<'_>>,
    data: Option<&std::path::Path>,
) -> Vec<VendorStatus> {
    const VENDORS: [(&str, &str); 5] = [
        ("openai.codex", "codex"),
        ("meta.muse", "muse"),
        ("xai.grok", "grok"),
        ("github.copilot", "copilot"),
        (
            "google.agy",
            wefton_contracts::runtime_list::aliases::AGY_ALIASES[0],
        ),
    ];
    let rows = front_report
        .and_then(|report| {
            report
                .get("hostProbe")
                .or_else(|| report.get("runtimeAdmission"))
        })
        .and_then(Value::as_array);
    VENDORS
        .iter()
        .map(|&(runtime, tool)| {
            let row = rows.and_then(|list| {
                list.iter()
                    .find(|entry| entry.get("runtime").and_then(Value::as_str) == Some(runtime))
            });
            let probed = row
                .and_then(|entry| entry.get("status").and_then(Value::as_str))
                .is_some_and(|status| status == "probed");
            let ready_flag = row
                .and_then(|entry| entry.get("ready").and_then(Value::as_bool))
                .unwrap_or(false);
            let row_status = row.and_then(|entry| entry.get("status").and_then(Value::as_str));
            let row_reason = row
                .and_then(|entry| entry.get("reason").and_then(Value::as_str))
                .map(str::to_owned);
            let not_supplied = row_reason
                .as_deref()
                .is_some_and(|r| r == wefton_contracts::runtime_list::BINARY_NOT_SUPPLIED);
            use super::readiness::Need;
            let observed = if !probed && (row_status != Some("refused") || not_supplied) {
                presence.map(|f| f(runtime))
            } else {
                None
            };
            let signed = observed == Some(Need::Ready)
                || probed
                    && (signed_in(runtime)
                        || (runtime == "google.agy" && (ready_flag || agy_last_good.is_some())));
            let mut explanation = None;
            let mut reason = None;
            let status = if signed {
                if runtime == "google.agy" {
                    explanation = agy_last_good.map(|at| {
                        (
                            format!("google.agy: works (last good turn {at})"),
                            format!("google.agy：可用（上次成功回合 {at}）"),
                        )
                    });
                }
                "ready"
            } else if matches!(observed, Some(Need::Admission(_))) {
                "signed_in"
            } else if probed
                || matches!(observed, Some(Need::Login(_)))
                || row_reason.as_deref() == Some("human_login_required")
            {
                "checked_not_signed_in"
            } else if row_status == Some("refused") && !not_supplied {
                explanation = if row.is_some_and(offline_muse_needs_list) {
                    Some((
                        "Muse needs a signed runtime list that covers this binary".into(),
                        "Muse 需要涵蓋此執行檔的已簽署清單".into(),
                    ))
                } else {
                    None
                };
                reason = row_reason;
                "refused"
            } else if matches!(observed, Some(Need::Refresh(_))) {
                reason = Some(wefton_contracts::runtime_list::LIST_REJECTED.into());
                "refused"
            } else if matches!(observed, Some(Need::Unchecked(_))) {
                "present_not_checked"
            } else {
                "not_installed"
            };
            let mut vendor = VendorStatus {
                runtime,
                tool,
                status,
                reason,
                explanation,
                command: None,
            };
            vendor.command = Some(
                super::readiness::decide(super::readiness::vendor_need(&vendor), None)
                    .with_dir(data)
                    .command,
            );
            vendor
        })
        .collect()
}

/// The setup repair when there is no online review for the installed Muse binary.
pub(crate) fn offline_muse_needs_list(row: &serde_json::Value) -> bool {
    use wefton_contracts::runtime_list::{
        LAUNCH_UNVERIFIED, LIST_OFFLINE, PLATFORM_UNREVIEWED, RELEASE_EVIDENCE_PENDING,
        SIGNED_ENTRY_MISSING,
    };
    row["runtime"] == "meta.muse"
        && row["listReason"] == LIST_OFFLINE
        && matches!(
            row["reason"].as_str(),
            Some(
                LAUNCH_UNVERIFIED
                    | PLATFORM_UNREVIEWED
                    | RELEASE_EVIDENCE_PENDING
                    | SIGNED_ENTRY_MISSING
            )
        )
}

/// First task hint shared by `setup --json`, `status`, and `doctor` when ready.
pub(crate) const FIRST_TASK_HINT: &str = "Read the leader guide with `wefton guide`, then ask the person for one small real task in this repository. / 先執行 `wefton guide` 閱讀負責人指南，再向使用者確認此儲存庫中的第一個小型實際任務。";

pub(crate) fn community_login_command(id: &str, actor: Option<&str>) -> String {
    let actor = actor.map(str::to_owned).unwrap_or_else(human_actor);
    wefton_foundation::next_command::command(&[
        "runtime".into(),
        "community".into(),
        "login".into(),
        "--runtime".into(),
        id.into(),
        "--actor".into(),
        actor,
    ])
}

/// The leader guide setup prints after a finished human run.
/// Machine output (`--json`/`--machine`) and unfinished runs print none.
/// (The last setup line itself is the readiness screen now.)
pub(crate) fn success_guide(
    report_ok: bool,
    machine_output: bool,
    lang: &Language,
) -> Option<&'static str> {
    if report_ok && !machine_output {
        Some(match lang {
            Language::En => wefton_cli::help_detail::leader_guide_text(),
            Language::ZhTw => wefton_feature_ports::commands::guide::FIRST_RUN_ZH,
        })
    } else {
        None
    }
}

/// One line before the sandbox probe starts. The canary runs inside the
/// platform check, after the last flow step, with no per-step line of its
/// own — silent for up to 60 s. Both real entries print this first.
pub(crate) fn sandbox_probe_line(lang: &Language, tag_en: &str, tag_zh: &str) -> String {
    let probe = format!(
        "{} {}",
        pick_lang(lang.clone(), tag_en, tag_zh),
        t(
            lang,
            "sandbox probe: running (up to 60 s)",
            "沙盒探測：執行中（最多 60 秒）"
        )
    );
    #[cfg(target_os = "linux")]
    {
        use wefton_isolation_rules::iso_policy::default_task_limit;
        use wefton_isolation_rules::space_budget::{
            HostCaps, SEAT_CPU_WEIGHT, cpu_machine_pool_cores,
        };
        let threads = HostCaps::linux().logical_cpus;
        let cores = cpu_machine_pool_cores(threads);
        let tasks = default_task_limit("worker", threads);
        let defaults = match lang {
            Language::En => format!(
                "Worker, reviewer and researcher seats default to sharing {cores} of {threads} CPUs at equal weight ({SEAT_CPU_WEIGHT}), leaving room for the host. The {tasks}-task guard counts threads and stops runaway forks. Projects can set a seat CPU quota and a task limit from 16 to 8192."
            ),
            _ => format!(
                "員工、審查員與研究員預設以相同權重（{SEAT_CPU_WEIGHT}）共用 {threads} 個邏輯 CPU 中的 {cores} 個，為主機保留運算空間。{tasks} 個工作項目的上限包含執行緒，用於防止程序無限衍生。專案可設定席位的 CPU 配額，以及 16 到 8192 個工作項目的上限。"
            ),
        };
        format!("{probe}\n{defaults}")
    }
    #[cfg(not(target_os = "linux"))]
    probe
}

fn step_ok(outcomes: &std::collections::BTreeMap<&str, bool>, id: &str) -> bool {
    outcomes.get(id).copied().unwrap_or(false)
}

pub(crate) fn run_flow(
    steps: &mut dyn SetupSteps,
    options: &FlowOptions,
    lang: Language,
    progress: &mut dyn Write,
    plan: &[PlannedStep],
    _person: &wefton_cli::person::Person,
) -> FlowReport {
    // The flow walks the shown plan: every executed step was shown, in
    // this order, and the report names the same ids. `_person` is the
    // proof the person gate ran: the flow cannot start without it.
    let mut report = FlowReport {
        steps: Vec::new(),
        elapsed_ms: Vec::new(),
    };
    let mut outcomes: std::collections::BTreeMap<&str, bool> = Default::default();
    for step in plan {
        let started = std::time::Instant::now();
        let state = match step.id {
            "data_dir" => steps.data_dir(),
            "sandbox" => {
                if step_ok(&outcomes, "data_dir") {
                    steps.sandbox()
                } else {
                    StepState::NotRun
                }
            }
            "signin" => {
                if step_ok(&outcomes, "sandbox") {
                    steps.signin()
                } else {
                    StepState::NotRun
                }
            }
            "probe" => {
                if step_ok(&outcomes, "sandbox") {
                    steps.probe()
                } else {
                    StepState::NotRun
                }
            }
            "models" => {
                if (step_ok(&outcomes, "probe") && step_ok(&outcomes, "signin"))
                    || (step_ok(&outcomes, "sandbox") && steps.has_admitted_runtime())
                {
                    steps.models()
                } else {
                    StepState::NotRun
                }
            }
            "project" => {
                if !step_ok(&outcomes, "sandbox")
                    || (!step_ok(&outcomes, "signin") && !options.no_project)
                {
                    StepState::NotRun
                } else if options.no_project {
                    StepState::Skipped("no_project".into())
                } else {
                    steps.project()
                }
            }
            unknown => StepState::failed(format!("unknown setup step: {unknown}")),
        };
        let elapsed = if matches!(&state, StepState::NotRun)
            || matches!(&state, StepState::Skipped(reason) if reason == "no_project")
        {
            0
        } else {
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        };
        report.elapsed_ms.push(elapsed);
        outcomes.insert(step.id, state.ok());
        record(&mut report, &lang, progress, step.id, state);
        if step.id == "models" {
            for note in steps.model_notes() {
                let _ = writeln!(progress, "{}", model_note_line(&lang, &note));
            }
        }
    }
    report
}

fn record(
    report: &mut FlowReport,
    lang: &Language,
    progress: &mut dyn Write,
    step: &'static str,
    state: StepState,
) {
    let _ = writeln!(progress, "{}", progress_line(lang, step, &state));
    report.steps.push((step, state));
}

pub(crate) fn git_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

pub(crate) fn project_decision(
    git_root: Option<&Path>,
    existing: bool,
) -> Result<PathBuf, StepState> {
    match git_root {
        None => Err(StepState::Skipped("not_git_repo".into())),
        Some(_) if existing => Err(StepState::AlreadyDone),
        Some(root) => Ok(root.to_path_buf()),
    }
}

pub(crate) fn sandbox_removed_hint(lang: Language) -> &'static str {
    pick_lang(
        lang,
        "`wefton sandbox init` was removed; use: wefton setup",
        "`wefton sandbox init` 已移除；請改用：wefton setup",
    )
}

#[cfg(test)]
#[path = "setup_flow_tests.rs"]
mod tests;
