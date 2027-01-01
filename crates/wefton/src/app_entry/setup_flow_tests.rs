use super::*;

#[derive(Default)]
struct FakeMachine {
    calls: Vec<&'static str>,
    done: std::collections::BTreeSet<&'static str>,
    fail: Option<&'static str>,
    git_root: Option<PathBuf>,
    projects: Vec<PathBuf>,
    policy_rows: u32,
    notes: Vec<String>,
}

impl FakeMachine {
    fn step(&mut self, name: &'static str) -> StepState {
        self.calls.push(name);
        if self.fail == Some(name) {
            return StepState::failed("injected");
        }
        if self.done.insert(name) {
            StepState::Done("ok".into())
        } else {
            StepState::AlreadyDone
        }
    }
}

impl SetupSteps for FakeMachine {
    fn data_dir(&mut self) -> StepState {
        self.step("data_dir")
    }
    fn signin(&mut self) -> StepState {
        self.step("signin")
    }
    fn sandbox(&mut self) -> StepState {
        self.step("sandbox")
    }
    fn probe(&mut self) -> StepState {
        self.step("probe")
    }
    fn models(&mut self) -> StepState {
        let state = self.step("models");
        if state.ok() && self.policy_rows == 0 {
            self.policy_rows = 1;
        }
        state
    }
    fn model_notes(&self) -> Vec<String> {
        self.notes.clone()
    }
    fn project(&mut self) -> StepState {
        self.calls.push("project");
        let existing = self
            .git_root
            .as_ref()
            .is_some_and(|root| self.projects.contains(root));
        match project_decision(self.git_root.as_deref(), existing) {
            Ok(root) => {
                self.projects.push(root);
                StepState::Done("opened".into())
            }
            Err(state) => state,
        }
    }
}

fn test_person() -> wefton_cli::person::Person {
    wefton_cli::person::admit_person(Some("human:test"), false).expect("a person on a test host")
}

fn test_plan() -> Vec<PlannedStep> {
    STEP_ORDER
        .iter()
        .map(|id| PlannedStep {
            id,
            en: id.to_string(),
            zh: id.to_string(),
        })
        .collect()
}

fn run(machine: &mut FakeMachine, options: &FlowOptions, lang: Language) -> (FlowReport, String) {
    let mut progress = Vec::new();
    let plan = test_plan();
    let person = test_person();
    let report = run_flow(machine, options, lang, &mut progress, &plan, &person);
    (report, String::from_utf8(progress).unwrap())
}

fn repo_machine() -> FakeMachine {
    FakeMachine {
        git_root: Some(PathBuf::from("/tmp/repo")),
        ..FakeMachine::default()
    }
}

fn step_of<'a>(json: &'a Value, name: &str) -> &'a Value {
    json["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["step"] == name)
        .unwrap()
}

#[test]
fn setup_fresh_runs_all_steps() {
    let mut machine = repo_machine();
    let (report, _) = run(&mut machine, &FlowOptions::default(), Language::En);
    let json = report.to_json();
    assert_eq!(json["ok"], true);
    let names: Vec<&str> = json["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["step"].as_str().unwrap())
        .collect();
    assert_eq!(names, STEP_ORDER.to_vec());
    assert!(
        json["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["ok"] == true)
    );
    assert_eq!(machine.calls, STEP_ORDER.to_vec());
    assert_eq!(machine.projects.len(), 1);
    assert_eq!(machine.policy_rows, 1);
}

#[test]
fn setup_rerun_is_idempotent() {
    let mut machine = repo_machine();
    run(&mut machine, &FlowOptions::default(), Language::En);
    let (report, _) = run(&mut machine, &FlowOptions::default(), Language::En);
    let json = report.to_json();
    assert_eq!(json["ok"], true);
    for step in json["steps"].as_array().unwrap() {
        assert_eq!(step["detail"], "already done", "{step}");
    }
    assert_eq!(machine.projects.len(), 1);
    assert_eq!(machine.policy_rows, 1);
}

#[test]
fn setup_no_project() {
    let mut machine = repo_machine();
    let (options, rest) = split_flow_flags(&["--defaults".to_string(), "--no-project".to_string()]);
    assert!(rest.is_empty(), "--defaults is accepted and implied");
    assert!(
        options.defaults,
        "--defaults is recorded for the sign-in front"
    );
    assert!(options.no_project, "--no-project is recorded");
    let (report, _) = run(&mut machine, &options, Language::En);
    let json = report.to_json();
    assert_eq!(json["ok"], true);
    assert_eq!(step_of(&json, "project")["detail"], "skipped: no_project");
    assert!(machine.projects.is_empty());
    assert!(!machine.calls.contains(&"project"));
}

#[test]
fn setup_defaults_flag_reaches_the_signin_front() {
    // Join r9: recorded here and re-added to the sign-in args in
    // setup_real.rs (explicit answers still win); the front reads
    // useDefaults from it either way.
    let (options, rest) = split_flow_flags(&["--defaults".to_string()]);
    assert!(!options.no_project);
    assert!(
        options.defaults,
        "--defaults is recorded for the sign-in front"
    );
    assert!(rest.is_empty(), "re-added downstream, not forwarded here");
}

#[test]
fn setup_defaults_yields_to_an_answers_file() {
    let (_, rest) = split_flow_flags(&[
        "--defaults".to_string(),
        "--answers-file".to_string(),
        "answers.json".to_string(),
    ]);
    assert_eq!(
        rest,
        vec!["--answers-file".to_string(), "answers.json".to_string()],
        "explicit answers win over --defaults, as before"
    );
    let (_, rest) = split_flow_flags(&[
        "--defaults".to_string(),
        "--answers-file=answers.json".to_string(),
    ]);
    assert_eq!(rest, vec!["--answers-file=answers.json".to_string()]);
}

#[test]
fn setup_not_git_repo_skips_project() {
    let mut machine = FakeMachine::default();
    let (report, _) = run(&mut machine, &FlowOptions::default(), Language::En);
    let json = report.to_json();
    assert_eq!(json["ok"], true);
    let project = step_of(&json, "project");
    assert_eq!(project["ok"], true);
    assert_eq!(project["detail"], "skipped: not_git_repo");
    assert!(machine.projects.is_empty());
}

#[test]
fn setup_models_failure_does_not_stop_project() {
    let mut machine = FakeMachine {
        fail: Some("models"),
        ..repo_machine()
    };
    let (report, _) = run(&mut machine, &FlowOptions::default(), Language::En);
    let json = report.to_json();
    assert_eq!(
        json["ok"], false,
        "a failed step makes the run fail (non-zero exit)"
    );
    assert_eq!(step_of(&json, "models")["ok"], false);
    assert_eq!(step_of(&json, "project")["ok"], true);
    assert_eq!(machine.projects.len(), 1);
}

#[test]
fn setup_signin_failure_does_not_open_project() {
    let mut machine = FakeMachine {
        fail: Some("signin"),
        ..repo_machine()
    };
    let (report, _) = run(&mut machine, &FlowOptions::default(), Language::En);
    assert!(!report.ok());
    assert!(machine.projects.is_empty());
    assert_eq!(step_of(&report.to_json(), "project")["detail"], "not_run");
}

#[test]
fn setup_sandbox_failure_stops_dependents() {
    let mut machine = FakeMachine {
        fail: Some("sandbox"),
        ..repo_machine()
    };
    let (report, _) = run(&mut machine, &FlowOptions::default(), Language::En);
    let json = report.to_json();
    assert_eq!(json["ok"], false);
    assert_eq!(step_of(&json, "sandbox")["ok"], false);
    for name in ["signin", "probe", "models", "project"] {
        assert_eq!(step_of(&json, name)["detail"], "not_run", "{name}");
        assert_eq!(step_of(&json, name)["ok"], false, "{name}");
    }
    assert_eq!(machine.calls, vec!["data_dir", "sandbox"]);
    assert_eq!(step_of(&json, "signin")["detail"], "not_run");
}

#[test]
fn setup_sandbox_group_removed_hint() {
    assert!(sandbox_removed_hint(Language::En).contains("wefton setup"));
    assert!(sandbox_removed_hint(Language::ZhTw).contains("wefton setup"));
    assert!(sandbox_removed_hint(Language::ZhTw).contains("請改用"));
}

#[test]
fn setup_texts_zh_tw() {
    let mut machine = repo_machine();
    let (report, progress) = run(&mut machine, &FlowOptions::default(), Language::ZhTw);
    assert_eq!(progress.lines().count(), 6);
    assert!(
        progress.lines().all(|line| line.starts_with("[設定]")),
        "{progress}"
    );
    assert!(progress.contains("[設定] 資料目錄: 完成"), "{progress}");
    let json = report.to_json();
    let mut keys: Vec<&String> = json.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["ok", "steps"]);
    let mut step_keys: Vec<&String> = json["steps"][0].as_object().unwrap().keys().collect();
    step_keys.sort();
    assert_eq!(step_keys, vec!["detail", "elapsed_ms", "ok", "step"]);
    assert_eq!(json["steps"][0]["step"], "data_dir");
    assert!(
        json["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["elapsed_ms"].as_u64().is_some())
    );
    let (_, english) = run(&mut repo_machine(), &FlowOptions::default(), Language::En);
    assert!(
        english.lines().all(|line| line.starts_with("[setup]")),
        "{english}"
    );
}

#[test]
fn machine_report_includes_elapsed_milliseconds() {
    let report = FlowReport {
        steps: vec![
            ("sandbox", StepState::AlreadyDone),
            ("project", StepState::NotRun),
        ],
        elapsed_ms: vec![37, 0],
    };
    let json = report.to_json();
    assert_eq!(json["steps"][0]["elapsed_ms"], 37);
    assert_eq!(json["steps"][1]["elapsed_ms"], 0);
}

fn failed_report(step: &'static str, detail: &str) -> FlowReport {
    failed_with(step, SetupFault::Other, detail)
}

fn failed_with(step: &'static str, fault: SetupFault, detail: &str) -> FlowReport {
    FlowReport {
        elapsed_ms: vec![0; STEP_ORDER.len()],
        steps: STEP_ORDER
            .iter()
            .map(|name| {
                if *name == step {
                    (*name, StepState::Failed(fault.clone(), detail.to_owned()))
                } else {
                    (*name, StepState::AlreadyDone)
                }
            })
            .collect(),
    }
}

#[test]
fn finish_line_finished_names_guide() {
    let report = FlowReport {
        elapsed_ms: vec![0; STEP_ORDER.len()],
        steps: STEP_ORDER
            .iter()
            .map(|name| (*name, StepState::AlreadyDone))
            .collect(),
    };
    let en = finish_line(&Language::En, &report, None, None);
    assert!(en.contains("Next: wefton guide"), "{en}");
    assert!(!en.contains('<') && !en.contains('>'), "{en}");
    let zh = finish_line(&Language::ZhTw, &report, None, None);
    assert!(zh.contains("下一步：wefton guide"), "{zh}");
    assert!(!zh.contains('<') && !zh.contains('>'), "{zh}");
}

#[test]
fn success_guide_prints_only_after_a_finished_human_run() {
    let guide = success_guide(true, false, &Language::En).expect("finished human run prints");
    assert!(guide.contains("wefton setup"), "{guide}");
    assert!(success_guide(false, false, &Language::En).is_none());
    assert!(success_guide(true, true, &Language::ZhTw).is_none());
    assert_eq!(
        success_guide(true, false, &Language::ZhTw),
        Some(wefton_feature_ports::commands::guide::FIRST_RUN_ZH)
    );
}

fn finish_line(
    lang: &Language,
    report: &FlowReport,
    runtime: Option<&str>,
    actor: Option<&str>,
) -> String {
    use crate::app_entry::readiness::{decide, flow_need};
    decide(flow_need(report, runtime, &[]), actor).screen(lang)
}

#[test]
fn finish_line_not_finished_names_the_missing_input() {
    let report = failed_with("signin", SetupFault::Answers, "missing input");
    let en = finish_line(&Language::En, &report, None, None);
    assert!(en.starts_with("Not ready yet:") && en.ends_with("then run `wefton setup`."));
    assert!(!en.ends_with("Next: wefton setup"), "{en}");
    let zh = finish_line(&Language::ZhTw, &report, None, None);
    assert!(zh.starts_with("尚未就緒：") && zh.ends_with("然後再執行 `wefton setup`。"));
    assert!(!zh.ends_with("下一步：wefton setup"), "{zh}");
}

#[test]
fn finish_line_signin_names_the_vendor_login() {
    let report = failed_with(
        "signin",
        SetupFault::SignIn {
            runtime: "meta.muse".into(),
        },
        "any words",
    );
    let line = finish_line(&Language::En, &report, None, None);
    // The missing sign-in names the one sentence.
    assert!(
        line.contains("\nNext: wefton login muse\n"),
        "a missing vendor sign-in names its copy-pasteable login command: {line}"
    );
    // ...and the lines after name every other fetch once, typed as
    // printed, with pi (your own API key) last.
    for other in ["openai.codex", "xai.grok", "github.copilot", "google.agy"] {
        let want = format!("wefton setup fetch --runtime {other}");
        assert_eq!(line.matches(&want).count(), 1, "{line}");
    }
    assert!(
        line.ends_with("wefton setup fetch --runtime pi.pi"),
        "{line}"
    );
    assert!(!line.contains('<') && !line.contains('>'), "{line}");
}

#[test]
fn finish_line_no_runtime_has_no_placeholders() {
    let report = failed_with("signin", SetupFault::NoRuntimeProbed, "any words");
    let line = finish_line(&Language::En, &report, Some("meta.muse"), None);
    assert!(
        line.ends_with("Next: wefton setup fetch --runtime meta.muse"),
        "{line}"
    );
    let line = finish_line(&Language::En, &report, None, None);
    assert!(
        line.ends_with("Next: wefton setup fetch --runtime openai.codex"),
        "{line}"
    );
    assert!(line.contains("no coding program is installed"), "{line}");
    assert!(
        line.contains("Wefton downloads about 60 to 565 MB"),
        "{line}"
    );
    assert_eq!(line.matches("wefton ").count(), 1);
    assert!(!line.contains(['<', '>']));
}

#[test]
fn finish_line_refused_runtime_names_its_setup_fetch_rerun() {
    let report = failed_with(
        "signin",
        SetupFault::Refused {
            runtime: "openai.codex".into(),
        },
        "any words",
    );
    let line = finish_line(&Language::En, &report, None, None);
    assert!(
        line.ends_with("Next: wefton setup fetch --runtime openai.codex"),
        "{line}"
    );
    assert!(!line.contains('<') && !line.contains('>'), "{line}");
}

#[test]
fn vendor_statuses_classify_all_states_without_placeholders() {
    let front = serde_json::json!({
        "runtimeAdmission": [
            {"runtime": "openai.codex", "status": "probed", "ready": true},
            {"runtime": "meta.muse", "status": "probed", "ready": true},
            {"runtime": "xai.grok", "status": "refused", "reason": "selected_launch_unverified"},
            {"runtime": "github.copilot", "status": "not_probed", "reason": "runtime binary not supplied"}
        ]
    });
    let statuses = vendor_statuses(Some(&front), &|id| id == "openai.codex");
    let find = |rt: &str| statuses.iter().find(|v| v.runtime == rt).unwrap();
    assert_eq!(find("openai.codex").status, "ready");
    assert_eq!(find("meta.muse").status, "checked_not_signed_in");
    assert_eq!(
        find("meta.muse").command.as_deref(),
        Some("wefton login muse")
    );
    assert_eq!(find("xai.grok").status, "refused");
    assert_eq!(
        find("xai.grok").command.as_deref(),
        Some("wefton setup fetch --runtime xai.grok")
    );
    assert_eq!(find("github.copilot").status, "not_installed");
    assert_eq!(
        find("github.copilot").command.as_deref(),
        Some("wefton setup fetch --runtime github.copilot")
    );
    for v in &statuses {
        let en = v.line(&Language::En);
        let zh = v.line(&Language::ZhTw);
        assert!(!en.contains('<') && !en.contains('>'), "{en}");
        assert!(!zh.contains('<') && !zh.contains('>'), "{zh}");
    }
}

#[test]
fn vendor_statuses_name_the_login_gate_checked_not_signed_in() {
    // Admission stopped only at the sign-in, so
    // the program is checked, not refused and not missing; the one
    // next step is the login, never setup again.
    let front = serde_json::json!({
        "runtimeAdmission": [
            {"runtime": "google.agy", "status": "refused", "reason": "human_login_required"}
        ]
    });
    let statuses = vendor_statuses(Some(&front), &|_| false);
    let agy = statuses.iter().find(|v| v.runtime == "google.agy").unwrap();
    assert_eq!(agy.status, "checked_not_signed_in");
    assert_eq!(agy.command.as_deref(), Some("wefton login agy"));
    let advice = vendor_statuses_with_presence(
        Some(&front),
        &|_| false,
        None,
        None,
        Some(std::path::Path::new("folder\n")),
    );
    let agy = advice.iter().find(|v| v.runtime == "google.agy").unwrap();
    let zh = agy.line(&Language::ZhTw);
    assert!(zh.contains("請重新命名") && !zh.contains("Rename"), "{zh}");
}

#[test]
fn vendor_statuses_never_call_a_ready_vendor_not_installed() {
    // Setup was asked about another vendor, so
    // the front probed nothing here; ground truth still says ready.
    let statuses = vendor_statuses_with_presence(
        None,
        &|id| id == "openai.codex",
        None,
        Some(&|id: &str| {
            if id == "openai.codex" {
                crate::app_entry::readiness::Need::Ready
            } else {
                crate::app_entry::readiness::Need::Missing(id.into())
            }
        }),
        None,
    );
    let codex = statuses
        .iter()
        .find(|v| v.runtime == "openai.codex")
        .unwrap();
    assert_eq!(codex.status, "ready");
    let muse = statuses.iter().find(|v| v.runtime == "meta.muse").unwrap();
    assert_eq!(muse.status, "not_installed");
}

#[test]
fn finish_line_project_names_the_actor() {
    let report = failed_report("project", "repo refused");
    let line = finish_line(&Language::En, &report, None, Some("human:op"));
    assert!(
        line.ends_with("Next: wefton project open --actor human:op"),
        "{line}"
    );
}

#[test]
fn setup_git_root_walks_up_to_dot_git() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("a").join("b");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    assert_eq!(git_root(&nested), Some(dir.path().to_path_buf()));
    assert_eq!(
        project_decision(Some(dir.path()), true),
        Err(StepState::AlreadyDone)
    );
    assert_eq!(
        project_decision(None, false),
        Err(StepState::Skipped("not_git_repo".into()))
    );
}

#[test]
fn sandbox_probe_line_names_the_probe_in_both_languages() {
    let en = sandbox_probe_line(&Language::En, "[doctor]", "[doctor]");
    assert!(en.contains("sandbox probe") && en.contains("60"), "{en}");
    assert!(
        !en.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "{en}"
    );
    let zh = sandbox_probe_line(&Language::ZhTw, "[setup]", "[設定]");
    assert!(zh.contains("沙盒探測") && zh.contains("60"), "{zh}");
    #[cfg(target_os = "linux")]
    {
        assert!(
            en.contains("equal weight (25)") && en.contains("runaway forks"),
            "{en}"
        );
        assert!(
            zh.contains("相同權重（25）") && zh.contains("防止程序無限衍生"),
            "{zh}"
        );
        assert!(en.contains("16 to 8192") && zh.contains("16 到 8192"));
    }
}

/// One fault, one repair. A failed `models` step names
/// the one repair command.
#[test]
fn failed_models_step_names_the_one_repair_command() {
    let repair = crate::app_entry::model_sync_repair::command();
    let report = failed_report("models", "vendor unreachable");
    for lang in [Language::En, Language::ZhTw] {
        let line = finish_line(&lang, &report, None, None);
        assert!(
            line.contains(repair),
            "models Next names `{repair}`: {line}"
        );
    }
}

/// Every failed other program gets its own progress
/// line, on the unchanged second run (AlreadyDone) too.
#[test]
fn model_notes_print_one_line_each_on_done_and_already_done() {
    let mut machine = repo_machine();
    machine.notes = vec![
        "two.cli: exec_failed. Next: wefton setup fetch --runtime two.cli / two.cli：exec_failed。下一步：wefton setup fetch --runtime two.cli".to_owned(),
    ];
    let (first_report, first) = run(&mut machine, &FlowOptions::default(), Language::En);
    assert!(first_report.ok());
    let note_lines: Vec<&str> = first
        .lines()
        .filter(|line| line.contains("two.cli"))
        .collect();
    assert_eq!(note_lines.len(), 1, "{first}");
    assert!(
        note_lines[0].starts_with("[setup] models sync: two.cli: exec_failed"),
        "{first}"
    );
    assert!(
        note_lines[0].contains("wefton setup fetch --runtime two.cli"),
        "{first}"
    );
    let (second_report, second) = run(&mut machine, &FlowOptions::default(), Language::En);
    assert!(second_report.ok());
    assert!(
        second.lines().any(|line| line.contains("already done")),
        "{second}"
    );
    assert_eq!(
        second
            .lines()
            .filter(|line| line.contains("two.cli"))
            .count(),
        1,
        "AlreadyDone keeps the note line: {second}"
    );
}

#[test]
fn finish_line_sandbox_without_bubblewrap_names_it() {
    // The sandbox step without bubblewrap asks for bubblewrap, as
    // doctor does, in both languages.
    let report = failed_with("sandbox", SetupFault::BwrapMissing, "PATH has no bwrap");
    let en = finish_line(&Language::En, &report, None, None);
    assert!(
        en.contains("Install bubblewrap and make bwrap available on PATH."),
        "{en}"
    );
    let zh = finish_line(&Language::ZhTw, &report, None, None);
    assert!(
        zh.contains("請安裝 bubblewrap，並將 bwrap 加入 PATH。"),
        "{zh}"
    );
}
