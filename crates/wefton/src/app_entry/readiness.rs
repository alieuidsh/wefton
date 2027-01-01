//! Installation advice is a projection of the current checks. Nothing here
//! records a second copy of admission, login, project or task state.
use super::setup_flow::{self, VendorStatus};
#[cfg(any(target_os = "linux", test))]
use super::setup_flow::{FlowReport, SetupFault, StepState};
use std::io::IsTerminal;
use std::path::Path;
use wefton_cli::cli_output::Language;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_foundation::next_command::PrintedCommand;

pub(crate) fn terminal(json: bool) -> bool {
    !json && IsTerminal::is_terminal(&std::io::stdout())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Need {
    Initial,
    Sandbox,
    NoRuntimeSetup,
    NoProgram,
    Missing(String),
    Unchecked(String),
    Rejected(String),
    Refresh(String),
    Login(String),
    /// An own-key runtime (pi) with no stored API key route: the next step
    /// stores a key, never a vendor sign-in.
    ApiKey(String),
    Admission(String),
    #[cfg(any(target_os = "linux", test))]
    Answers(String),
    Platform(String),
    #[cfg(any(target_os = "linux", test))]
    Models,
    Project,
    Unknown(&'static str),
    /// Every check passed on files alone but no turn ever settled: the
    /// sandbox never demonstrably started and no sign-in demonstrably
    /// answered, so the report says "not tried" instead of ready.
    Untried,
    /// A turn settled with a reply once, but the latest settlement has
    /// no reply: the proof expired, so ready falls back until a turn
    /// answers again.
    NoReply,
    Ready,
}

#[derive(Debug)]
pub(crate) struct Readiness {
    pub(crate) state: Need,
    pub(crate) command: String,
    pub(crate) next_hint: Option<&'static str>,
    pub(crate) not_known: Option<&'static str>,
    project: Option<String>,
    /// The screen's project came from the person's `WEFTON_PROJECT` pin,
    /// which wins over the folder: the line says so in a few words.
    project_env: bool,
    /// `--data-dir` of the flag, when the caller named the data root with
    /// it: the alternative fetch lines carry the same flag, so a pasted
    /// line downloads into the same folder as the next step.
    dir_flag: Option<String>,
    /// The vendor the next step fetches when no program is installed, so
    /// the screen can name the others to choose from whatever it is.
    program: Option<&'static str>,
    /// One line the platform check asks to say once (for example that the
    /// CPU share is not limited), printed after the state line.
    notice: Option<String>,
}

/// Keep an implicit directory bare unless a command cannot name it.
/// In that case all renderers need the path to offer rename advice.
pub(crate) fn command_dir(context: &GlobalContext) -> Option<&Path> {
    (matches!(context.data_source.as_str(), "flag" | "env")
        || super::paid_models::untypeable(&context.data_dir))
    .then_some(context.data_dir.as_path())
}

impl Readiness {
    pub(crate) fn ready(&self) -> bool {
        self.state == Need::Ready
    }

    pub(crate) fn screen(&self, lang: &Language) -> String {
        let mut lines = self.screen_head(lang);
        lines.extend(self.next_lines(lang));
        lines.join("\n")
    }

    /// Terminal rendering with the observed fault detail: the head plus
    /// the repair block for the shown platform fault, else the plain
    /// screen. Setup and doctor call this; other callers lack details.
    /// Linux only, like the platform check whose faults it reads.
    #[cfg(target_os = "linux")]
    pub(crate) fn screen_with_detail(
        &self,
        faults: &[super::platform_check::faults::Item],
        lang: &Language,
    ) -> String {
        if let Need::Platform(code) = &self.state
            && self.command != super::paid_models::RENAME_DATA_DIR
            && let Some(item) = faults.iter().find(|item| item.code == code.as_str())
        {
            let mut lines = self.screen_head(lang);
            lines.extend(platform_next_lines(
                item.code,
                &item.detail,
                item.runtime.as_deref(),
                lang,
                &self.command,
            ));
            return lines.join("\n");
        }
        self.screen(lang)
    }

    /// The screen without its next step: setup and doctor print this head
    /// with the observed fault detail instead of the default one.
    pub(crate) fn screen_head(&self, lang: &Language) -> Vec<String> {
        macro_rules! t {
            ($en:expr,$zh:expr) => {
                wefton_cli::ui_text::pick_lang(lang.clone(), $en, $zh)
            };
        }
        let mut lines = vec![match &self.state {
            Need::Initial => t!(
                "Not ready yet: setup has not run.",
                "尚未就緒：尚未執行設定。"
            )
            .to_owned(),
            Need::Sandbox => t!(
                "Not ready yet: the sandbox needs setup.",
                "尚未就緒：需要設定沙盒。"
            )
            .to_owned(),
            Need::NoRuntimeSetup => t!(
                "Not ready yet: no runtime is set up, so there is no usage to read.",
                "尚未就緒：尚未設定任何執行環境，沒有可讀的使用量。"
            )
            .to_owned(),
            Need::Missing(id) => t!(
                &format!("Not ready yet: {id} is not installed."),
                &format!("尚未就緒：尚未安裝 {id}。")
            )
            .to_owned(),
            Need::NoProgram => t!(
                "Not ready yet: no coding program is installed.",
                "尚未就緒：尚未安裝程式設計工具。"
            )
            .to_owned(),
            Need::Unchecked(id) => t!(
                &format!("Not ready yet: {id} has not been checked."),
                &format!("尚未就緒：尚未檢查 {id}。")
            )
            .to_owned(),
            Need::Refresh(id) => t!(
                &format!("Not ready yet: {id} needs a current verified release list. Connect to the network and try again."),
                &format!("尚未就緒：{id} 需要有效的已驗證版本清單。請連線後再試。")
            ).to_owned(),
            Need::Rejected(id) => t!(
                &format!("Not ready yet: {id} failed verification."),
                &format!("尚未就緒：{id} 未通過驗證。")
            )
            .to_owned(),
            Need::Login(id) => t!(
                &format!("Not ready yet: sign in to {id}."),
                &format!("尚未就緒：請登入 {id}。")
            )
            .to_owned(),
            Need::ApiKey(id) => t!(
                &format!("Not ready yet: store an API key for {id}."),
                &format!("尚未就緒：請為 {id} 儲存 API 金鑰。")
            )
            .to_owned(),
            Need::Admission(id) => t!(
                &format!("Not ready yet: finish setup for {id}."),
                &format!("尚未就緒：請完成 {id} 的設定。")
            )
            .to_owned(),
            #[cfg(any(target_os = "linux", test))]
            Need::Answers(_) => t!(
                "Not ready yet: setup needs more information.",
                "尚未就緒：設定需要更多資訊。"
            )
            .to_owned(),
            Need::Platform(_) => t!(
                "Not ready yet: the platform check failed.",
                "尚未就緒：平台檢查失敗。"
            )
            .to_owned(),
            #[cfg(any(target_os = "linux", test))]
            Need::Models => t!(
                "Not ready yet: the model list needs a refresh.",
                "尚未就緒：需要更新模型清單。"
            )
            .to_owned(),
            Need::Project => t!(
                "Not ready yet: open a project in a Git repository.",
                "尚未就緒：請在 Git 儲存庫中開啟專案。"
            )
            .to_owned(),
            Need::Unknown(part) => match *part {
                "sign_in" => t!("Could not check sign-in.", "無法檢查登入狀態。"),
                "project" => t!("Could not check the project.", "無法檢查專案。"),
                _ => t!("Could not check the installed programs.", "無法檢查已安裝的程式。"),
            }.to_owned(),
            Need::Untried => t!(
                "Not tried yet: the sandbox and the sign-in are unproven.",
                "尚未試過：沙盒與登入尚未驗證。"
            )
            .to_owned(),
            Need::NoReply => t!(
                "Not ready yet: the last turn gave no reply, so run one that answers.",
                "尚未就緒：上一回合沒有回覆，請再跑一回合。"
            )
            .to_owned(),
            Need::Ready => t!("Ready.", "已就緒。").to_owned(),
        }];
        let progress = match &self.state {
            Need::Sandbox => t!("Data directory created.", "已建立資料目錄。"),
            Need::NoProgram | Need::Missing(_) | Need::Unchecked(_) | Need::Rejected(_) => {
                t!("Sandbox configured.", "已設定沙盒。")
            }
            Need::Login(_) | Need::ApiKey(_) => t!(
                "Sandbox configured. Program checked.",
                "已設定沙盒並檢查程式。"
            ),
            Need::Project | Need::Ready => t!(
                "Sandbox configured. Program checked and signed in.",
                "已設定沙盒、檢查程式並登入。"
            ),
            // Untried and NoReply never claim a sign-in beside an
            // unproven one: the proof is precisely what is missing.
            Need::Untried | Need::NoReply => t!(
                "Sandbox configured. Program checked.",
                "已設定沙盒並檢查程式。"
            ),
            Need::Platform(code) if code == "bwrap_missing" => t!(
                "Install bubblewrap and make bwrap available on PATH.",
                "請安裝 bubblewrap，並將 bwrap 加入 PATH。"
            ),
            _ => "",
        };
        if !progress.is_empty() {
            lines.push(progress.to_owned());
        }
        if let Some(notice) = &self.notice {
            lines.push(notice.clone());
        }
        #[cfg(target_os = "linux")]
        if let Need::Platform(code) = &self.state
            && progress.is_empty()
        {
            lines.push(super::platform_check::faults::cause(code, lang));
        }
        if matches!(self.state, Need::NoProgram | Need::Missing(_)) {
            lines.push(t!(
                "Wefton downloads about 60 to 565 MB for each vendor you choose and leaves your own programs alone.",
                "Wefton 會為您選擇的每家廠商下載約 60 至 565 MB，並保留您原有的程式。"
            ).to_owned());
        }
        if let Some(first) = self.program {
            lines.push(choose_tool_line(first, lang));
        }
        if let Some(id) = &self.project {
            if self.project_env {
                lines.push(
                    t!(
                        &format!("Project: {id} (from WEFTON_PROJECT)"),
                        &format!("專案：{id}（來自 WEFTON_PROJECT）")
                    )
                    .to_owned(),
                );
            } else {
                lines.push(format!("{}{id}", t!("Project: ", "專案：")));
            }
        }
        lines
    }

    /// The person's next step lines: repair commands (whole and copyable)
    /// with their password note and scope, or the fix prose. Never a bare
    /// rerun when running it again changes nothing.
    pub(crate) fn next_lines(&self, lang: &Language) -> Vec<String> {
        let next = wefton_cli::ui_text::pick_lang(lang.clone(), "Next: ", "下一步：");
        if self.command == super::paid_models::RENAME_DATA_DIR {
            let advice = wefton_cli::ui_text::pick_lang(
                lang.clone(),
                super::paid_models::RENAME_DATA_DIR,
                super::paid_models::RENAME_DATA_DIR_ZH,
            );
            return vec![format!("{next}{advice}")];
        }
        match &self.state {
            Need::Platform(code) => platform_next_lines(code, "", None, lang, &self.command),
            // Initial stays the pasteable setup command: on a fresh
            // directory setup does the work, so the rerun is not futile.
            // After a failed directory step the platform check names the
            // directory as its own fault (checked overrides), so a rerun
            // either progresses or surfaces that fault instead of looping.
            // A bare rerun is never the next step: the failed step printed
            // its sentence during the run, so the person fixes that first.
            #[cfg(any(target_os = "linux", test))]
            Need::Answers(rerun) if rerun == "wefton setup" => vec![format!(
                "{next}{}",
                wefton_cli::ui_text::pick_lang(
                    lang.clone(),
                    "Fix what the failed step reported above, then run `wefton setup`.",
                    "請先處理上方失敗步驟回報的問題，然後再執行 `wefton setup`。",
                )
            )],
            // Re-running the doctor re-reads the same unreadable state, so
            // the next step names what to check first, in both languages.
            Need::Unknown(part) => vec![format!(
                "{next}{}",
                wefton_cli::ui_text::pick_lang(
                    lang.clone(),
                    match *part {
                        "sign_in" => "Check the sign-in files, then run `wefton doctor`.",
                        _ =>
                            "Check the data directory and its permissions, then run `wefton doctor`.",
                    },
                    match *part {
                        "sign_in" => "請檢查登入檔案，然後執行 `wefton doctor`。",
                        _ => "請檢查資料目錄與權限，然後執行 `wefton doctor`。",
                    },
                )
            )],
            Need::Login(id) => vec![
                self.next_line(lang),
                without_account_line(id, lang, self.dir_flag.as_deref()),
            ],
            _ => vec![self.next_line(lang)],
        }
    }

    /// A successful last step must say that the person is ready,
    /// even when the command also prints a receipt.
    pub(crate) fn after_step(&self, lang: &Language) -> String {
        if self.ready() {
            self.screen(lang)
        } else {
            self.next_lines(lang).join("\n")
        }
    }

    fn next_line(&self, lang: &Language) -> String {
        format!(
            "{}{}",
            wefton_cli::ui_text::pick_lang(lang.clone(), "Next: ", "下一步："),
            self.command
        )
    }

    pub(crate) fn in_context(self, context: &GlobalContext) -> Self {
        self.with_dir(command_dir(context))
    }

    /// The next step uses the opened project unless the person pinned another.
    pub(crate) fn with_project(mut self, id: &str) -> Self {
        if !self.project_env {
            self.project = Some(id.to_owned());
        }
        self
    }
    pub(crate) fn with_dir(mut self, data: Option<&Path>) -> Self {
        let Some(data) = data else { return self };
        if super::paid_models::untypeable(data) {
            self.command = super::paid_models::RENAME_DATA_DIR.to_owned();
            self.program = None;
            self.next_hint = None;
            return self;
        }
        let dir = super::paid_models::dir_flag(data);
        self.command.push_str(" --data-dir ");
        self.command.push_str(&dir);
        self.dir_flag = Some(dir);
        self
    }

    fn members(&self) -> String {
        let mut out = format!("\"ready\":{}", self.ready());
        if !self.ready()
            || self.next_hint.is_some()
            || self.command == super::paid_models::RENAME_DATA_DIR
        {
            out.push_str(",\"next\":");
            out.push_str(&serde_json::Value::from(self.command.as_str()).to_string());
        }
        if let Some(hint) = self.next_hint {
            out.push_str(",\"nextHint\":");
            out.push_str(&serde_json::Value::from(hint).to_string());
        }
        if let Some(part) = self.not_known {
            out.push_str(&format!(",\"notKnown\":[\"{part}\"]"));
        }
        if self.state == Need::Untried {
            out.push_str(",\"notTried\":[\"sandbox\",\"sign_in\"]");
        }
        out
    }
}

/// With no program installed, the next step fetches one vendor; this line
/// names the others to choose from, whatever the first is.
fn choose_tool_line(first: &str, lang: &Language) -> String {
    use wefton_contracts::runtime_list::aliases::LOGIN_TOOLS;
    let others: Vec<&str> = LOGIN_TOOLS
        .iter()
        .map(|(id, _, _)| *id)
        .filter(|id| *id != first)
        .collect();
    let list = |sep: &str, last: &str| match others.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        _ => format!(
            "{}{last}{}",
            others[..others.len() - 1].join(sep),
            others[others.len() - 1]
        ),
    };
    wefton_cli::ui_text::pick_lang(
        lang.clone(),
        &format!(
            "To choose another tool, replace {first} with {}.",
            list(", ", " or ")
        ),
        &format!(
            "若要選用其他工具，請將 {first} 換成{}。",
            list("、", " 或 "),
        ),
    )
    .to_owned()
}

/// What to do without the account the next step asks to sign in with:
/// fetch another tool instead. Every remaining vendor is named once, in
/// the login-tools order, so the advice never sends the person round
/// between two vendors; pi, which runs on the person's own API key
/// rather than a vendor account, is last. Each line is exact and typed
/// as printed, carrying `--data-dir` when the next step does.
fn without_account_line(id: &str, lang: &Language, dir: Option<&str>) -> String {
    use wefton_contracts::runtime_list::aliases::{LOGIN_TOOLS, canonical_runtime_id};
    let id = canonical_runtime_id(id);
    let fetch = |runtime: &str| {
        let mut line = PrintedCommand::wefton(&["setup", "fetch"])
            .flag("runtime", runtime)
            .to_string();
        // `dir` is already quoted (bytes outside UTF-8 as octal).
        if let Some(dir) = dir {
            line.push_str(" --data-dir ");
            line.push_str(dir);
        }
        line
    };
    let mut lines = vec![
        wefton_cli::ui_text::pick_lang(
            lang.clone(),
            "Without that account, fetch another tool instead:",
            "沒有該帳號時，請改用其他工具：",
        )
        .to_owned(),
    ];
    for (other, _, _) in LOGIN_TOOLS {
        if canonical_runtime_id(other) != id {
            lines.push(fetch(other));
        }
    }
    if id != "pi.pi" {
        let key =
            wefton_cli::ui_text::pick_lang(lang.clone(), "your own API key", "您自己的 API 金鑰");
        lines.push(format!("{key}: {}", fetch("pi.pi")));
    }
    lines.join("\n")
}

/// The next-step lines for one platform fault: each repair command whole
/// on its own `Next:` line with its password note and scope, then the
/// step after it — or the fix prose when the fault has no command.
/// `setup_cmd` is the setup rerun in this context (`--data-dir` included),
/// so the step after the repair returns to the same directory.
pub(crate) fn platform_next_lines(
    code: &str,
    detail: &str,
    runtime: Option<&str>,
    lang: &Language,
    setup_cmd: &str,
) -> Vec<String> {
    // The platform check runs on Linux only; elsewhere the setup rerun
    // stays the next step, exactly as before.
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (code, detail, runtime);
        let next = wefton_cli::ui_text::pick_lang(lang.clone(), "Next: ", "下一步：");
        vec![format!("{next}{setup_cmd}")]
    }
    #[cfg(target_os = "linux")]
    platform_next_lines_linux(code, detail, runtime, lang, setup_cmd)
}

/// Linux repair rendering for [`platform_next_lines`].
#[cfg(target_os = "linux")]
fn platform_next_lines_linux(
    code: &str,
    detail: &str,
    runtime: Option<&str>,
    lang: &Language,
    setup_cmd: &str,
) -> Vec<String> {
    let next = wefton_cli::ui_text::pick_lang(lang.clone(), "Next: ", "下一步：");
    let Some(fix) = super::platform_check::faults::repair(code, detail, runtime) else {
        return vec![format!(
            "{next}{}",
            super::platform_check::faults::fix(code, detail, runtime, lang)
        )];
    };
    let mut lines: Vec<String> = fix
        .commands
        .iter()
        .map(|command| format!("{next}{command}"))
        .collect();
    let changes = wefton_cli::ui_text::pick_lang(lang.clone(), fix.changes_en, fix.changes_zh);
    if fix.password_once {
        lines.push(format!(
            "{} {}",
            wefton_cli::ui_text::pick_lang(
                lang.clone(),
                "It needs your password once.",
                "需要輸入一次密碼。"
            ),
            changes
        ));
    } else {
        lines.push(changes.to_owned());
    }
    let then = wefton_cli::ui_text::pick_lang(lang.clone(), fix.then_en, fix.then_zh);
    let then = then.replace("wefton setup", setup_cmd);
    lines.push(format!(
        "{} {then}",
        wefton_cli::ui_text::pick_lang(lang.clone(), "Then:", "然後：")
    ));
    lines
}

/// A vendor may be checked before it can be admitted. A sign-in file
/// alone never authorizes a program or makes it ready.
pub(crate) fn vendor_step(
    id: &str,
    present: bool,
    checked: bool,
    signed: bool,
    finished: bool,
) -> Need {
    if !present {
        Need::Missing(id.into())
    } else if !checked {
        Need::Unchecked(id.into())
    } else if !signed && !super::n01_status::runs_on_own_key(id) {
        Need::Login(id.into())
    } else if !signed {
        Need::ApiKey(id.into())
    } else if !finished {
        Need::Admission(id.into())
    } else {
        Need::Ready
    }
}

/// The only mapping from an observed state to an installation command.
pub(crate) fn decide(state: Need, actor: Option<&str>) -> Readiness {
    let setup = |id: &str| {
        PrintedCommand::wefton(&["setup"])
            .flag("runtime", id)
            .to_string()
    };
    let mut program = None;
    let command = match &state {
        Need::Initial | Need::Sandbox | Need::NoRuntimeSetup | Need::Platform(_) => {
            "wefton setup".into()
        }
        Need::NoProgram => {
            let table = super::setup_fetch::installed_fetch_table_text().ok();
            let runtime = wefton_contracts::runtime_list::aliases::LOGIN_TOOLS
                .iter()
                .map(|(id, _, _)| *id)
                .find(|id| {
                    table.as_deref().is_some_and(|table| {
                        wefton_artifacts::native_release::acquire::fetch::table_fetch_target(
                            table,
                            id,
                            std::env::consts::OS,
                            std::env::consts::ARCH,
                        )
                        .is_some()
                    })
                })
                .unwrap_or("openai.codex");
            program = Some(runtime);
            PrintedCommand::wefton(&["setup", "fetch"])
                .flag("runtime", runtime)
                .to_string()
        }
        Need::Refresh(id) => setup(id),
        Need::Missing(id) | Need::Rejected(id) => PrintedCommand::wefton(&["setup", "fetch"])
            .flag("runtime", id)
            .to_string(),
        Need::Unchecked(id) | Need::Login(id) if id.starts_with("unverified.") => {
            setup_flow::community_login_command(id, actor)
        }
        Need::Unchecked(id) => PrintedCommand::wefton(&["setup", "fetch"])
            .flag("runtime", id)
            .to_string(),
        Need::Login(id) => setup_flow::login_tool_name(id)
            .map(|tool| PrintedCommand::wefton(&["login"]).arg(tool).to_string())
            .unwrap_or_else(|| {
                wefton_contracts::runtime_list::aliases::login_command(id)
                    .map_or_else(|| setup(id), str::to_owned)
            }),
        Need::ApiKey(_) => {
            "wefton api-route set --provider <provider> --model <model> --actor human:<name>".into()
        }
        #[cfg(windows)]
        Need::Admission(_) => PrintedCommand::wefton(&["setup"])
            .flag("actor", setup_flow::human_actor())
            .to_string(),
        #[cfg(not(windows))]
        Need::Admission(id) => setup(id),
        #[cfg(any(target_os = "linux", test))]
        Need::Answers(rerun) => rerun.clone(),
        #[cfg(any(target_os = "linux", test))]
        Need::Models => {
            let actor = actor
                .map(str::to_owned)
                .unwrap_or_else(setup_flow::human_actor);
            format!(
                "{} --actor {}",
                super::model_sync_repair::command(),
                wefton_foundation::next_command::quote(&actor)
            )
        }
        Need::Unknown(_) => "wefton doctor".into(),
        Need::Project => setup_flow::project_open_command(actor),
        Need::Ready | Need::Untried | Need::NoReply => "wefton guide".into(),
    };
    Readiness {
        not_known: if let Need::Unknown(part) = state {
            Some(part)
        } else {
            None
        },
        next_hint: matches!(state, Need::Ready | Need::Untried | Need::NoReply)
            .then_some(setup_flow::FIRST_TASK_HINT),
        state,
        command,
        project: None,
        project_env: false,
        dir_flag: None,
        program,
        notice: None,
    }
}

pub(crate) fn vendor_need(vendor: &VendorStatus) -> Need {
    let id = vendor.runtime.to_owned();
    match vendor.status {
        "ready" => Need::Ready,
        "signed_in" => Need::Admission(id),
        "checked_not_signed_in" | "not_signed_in" => Need::Login(id),
        "present_not_checked" => Need::Unchecked(id),
        "refused"
            if matches!(
                vendor.reason.as_deref(),
                Some(
                    wefton_contracts::runtime_list::LIST_EXPIRED
                        | wefton_contracts::runtime_list::LIST_REJECTED
                )
            ) =>
        {
            Need::Refresh(id)
        }
        "refused" if vendor.runtime == "meta.muse" && vendor.explanation.is_some() => {
            Need::Admission(id)
        }
        "refused" => Need::Rejected(id),
        _ => Need::Missing(id),
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn flow_need(
    report: &FlowReport,
    selected: Option<&str>,
    vendors: &[VendorStatus],
) -> Need {
    let Some((step, state)) = report
        .steps
        .iter()
        .find(|(_, state)| matches!(state, StepState::Failed(..) | StepState::NotRun))
    else {
        return Need::Ready;
    };
    let selected = selected.map(wefton_contracts::runtime_list::aliases::canonical_runtime_id);
    match (*step, state) {
        ("data_dir", _) => Need::Initial,
        ("sandbox", StepState::Failed(SetupFault::BwrapMissing, _)) => {
            Need::Platform("bwrap_missing".into())
        }
        // Any other sandbox write failure names its own repair instead of
        // looping back to a bare rerun.
        ("sandbox", StepState::Failed(_, _)) => Need::Platform("sandbox_config_failed".into()),
        ("sandbox", _) => Need::Sandbox,
        ("models", _) => Need::Models,
        ("project", _) => Need::Project,
        (_, StepState::Failed(SetupFault::UseDefaults { rerun }, _)) => {
            Need::Answers(rerun.clone())
        }
        (_, StepState::Failed(SetupFault::RuntimeList { runtime }, _)) => {
            Need::Refresh(runtime.clone())
        }
        (_, StepState::Failed(SetupFault::SignIn { runtime }, _)) => Need::Login(runtime.clone()),
        (_, StepState::Failed(SetupFault::Blocked, _)) => Need::Unknown("runtime"),
        (_, StepState::Failed(SetupFault::NoRuntimeProbed | SetupFault::Refused { .. }, _)) => {
            if let Some(vendor) = vendors
                .iter()
                .filter(|v| selected.as_ref().is_none_or(|id| id == v.runtime))
                .filter(|v| !matches!(v.status, "ready" | "not_installed"))
                .min_by_key(|v| match v.status {
                    "checked_not_signed_in" => 0,
                    "present_not_checked" => 1,
                    _ => 2,
                })
            {
                return vendor_need(vendor);
            }
            if let StepState::Failed(SetupFault::Refused { runtime }, _) = state {
                return Need::Rejected(runtime.clone());
            }
            selected.map_or(Need::NoProgram, Need::Missing)
        }
        _ => Need::Answers("wefton setup".into()),
    }
}

fn valid_screen_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Read one page only. Opening a project is a separate action from
/// completing a setup run with --no-project.
fn first_project(data: &Path) -> Result<Option<String>, ()> {
    use wefton_state_ports::store::StorePort;
    let store = super::n01_status::open_store(data, data.to_path_buf()).map_err(|_| ())?;
    let rows = store.list_page("projects", "", 1).map_err(|_| ())?;
    rows.into_iter()
        .next()
        .map(|row| {
            if valid_screen_id(&row.id) {
                Ok(row.id)
            } else {
                Err(())
            }
        })
        .transpose()
}

/// What project id the screen speaks of.
#[derive(Debug)]
enum ScreenProject {
    /// Name this project.
    One(String),
    /// Projects exist but none is the folder's: name none, so the
    /// screen never points at another project.
    Any,
    /// No project exists: the next step opens one.
    None,
}

/// Follow the same selection as task creation. A tie or a folder outside
/// all registered projects has no selected project, even with one saved.
fn screen_project_at(context: &GlobalContext, cwd: Option<&Path>) -> Result<ScreenProject, ()> {
    match crate::context_defaults::project_guess_at(None, context, cwd) {
        Ok(crate::context_defaults::ProjectGuess::Found(id)) if valid_screen_id(&id) => {
            return Ok(ScreenProject::One(id));
        }
        Ok(crate::context_defaults::ProjectGuess::Found(_)) => return Err(()),
        Err(_) => return Err(()),
        Ok(_) => {}
    }
    match first_project(&context.data_dir)? {
        Some(_) => Ok(ScreenProject::Any),
        None => Ok(ScreenProject::None),
    }
}

fn screen_project(context: &GlobalContext) -> Result<ScreenProject, ()> {
    screen_project_at(context, std::env::current_dir().ok().as_deref())
}

pub(crate) fn present(data: &Path, id: &str) -> bool {
    setup_flow::login_tool_name(id).is_some()
        && (super::n01_setup::newest_present_fetched(data, id).is_some()
            || super::n01_setup::registered_program(data, id).is_some())
}

#[cfg(target_os = "linux")]
fn program_need(data: &Path) -> Need {
    use wefton_contracts::proto_vocab::PluginState;
    use wefton_plugins::registry::n01_registry_file::inventory;
    let rows =
        wefton_host_state::fs_boundary::host_filesystem_adapter(data).and_then(|fs| inventory(&fs));
    let Ok(rows) = rows else {
        return Need::Unknown("runtime");
    };
    let mut pending = None;
    for row in rows.iter().filter(|row| row.state == PluginState::Ready) {
        let id = &row.id;
        // Pi has no vendor login command or sign-in file. Only an
        // admitted program with the saved Yes may use a route key.
        if id == "pi.pi" {
            let need = if !super::platform_check::registered_executable_present(data, id) {
                Need::Missing(id.clone())
            } else if super::paid_models::stored_consent(data).is_none() {
                Need::Admission(id.clone())
            } else if !crate::api_route_command::pi_key_present(data) {
                Need::ApiKey(id.clone())
            } else {
                return Need::Ready;
            };
            pending.get_or_insert(need);
            continue;
        }
        if setup_flow::login_tool_name(id).is_some() {
            let vendor = crate::login_command::observe(data, id);
            if vendor.need == Need::Ready {
                return Need::Ready;
            }
            pending.get_or_insert(vendor.need);
            continue;
        }
        if signed_in(data, id)
            || (id == "google.agy"
                && super::platform_check::last_good_turn_time(data, id).is_some())
        {
            // Community add and login complete admission without running
            // the vendor setup front that writes context.json.
            return if id.starts_with("unverified.") || data.join("context.json").is_file() {
                Need::Ready
            } else {
                Need::Admission(id.clone())
            };
        }
        if checkable(data, id) {
            pending.get_or_insert_with(|| Need::Login(id.clone()));
        } else if pending.is_none() {
            pending = Some(Need::Unknown("sign_in"));
        }
    }
    if let Some(need) = pending {
        return need;
    }
    for (id, _, _) in wefton_contracts::runtime_list::aliases::LOGIN_TOOLS {
        if present(data, id) {
            return crate::login_command::observe(data, id).need;
        }
    }
    // A download can precede setup, or be left over from an earlier choice.
    let selected = super::n01_project::saved_setup_answers(data).and_then(|answers| {
        answers["runtime"]
            .as_str()
            .map(wefton_contracts::runtime_list::aliases::canonical_runtime_id)
            .filter(|id| !id.is_empty())
    });
    if let Some(id) = selected.as_deref()
        && id != "pi.pi"
    {
        return if setup_flow::login_tool_name(id).is_some() {
            Need::Missing(id.into())
        } else {
            Need::NoProgram
        };
    }
    if rows
        .iter()
        .any(|row| row.id == "pi.pi" && row.state == PluginState::Disabled)
    {
        return Need::NoProgram;
    }
    if super::n01_setup::newest_present_fetched(data, "pi.pi").is_some() {
        return Need::Admission("pi.pi".into());
    }
    selected.map_or(Need::NoProgram, Need::Missing)
}

#[cfg(windows)]
fn program_need(data: &Path) -> Need {
    let rows = crate::win_check::ready_inventory(data);
    let mut pending = None;
    for check in crate::win_check::runtime_checks(data) {
        let missing = check.missing();
        if !crate::win_check::first_run::admitted(&rows, check.id) {
            if missing.contains(&"install") {
                continue;
            }
            pending.get_or_insert_with(|| Need::Admission(check.id.into()));
        } else if check.id == "openai.codex" {
            use wefton_isolation_backends::win_mxc_plan as plan;
            if plan::inspect_codex_login(data, plan::host_now_utc_secs()).is_ok() {
                return Need::Ready;
            }
            pending = Some(Need::Login(check.id.into()));
        } else if missing.contains(&"META_API_KEY") {
            pending.get_or_insert_with(|| Need::Platform("META_API_KEY".into()));
        } else {
            return Need::Ready;
        }
    }
    pending.unwrap_or(Need::NoProgram)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn program_need(_: &Path) -> Need {
    Need::Unknown("runtime")
}

pub(crate) fn assess(context: &GlobalContext, observed: Option<Need>) -> Readiness {
    assess_inner(context, observed, false)
}

/// `status` alone requires a try behind ready: only a settled turn proves
/// the sandbox started and a sign-in answered, so legs that passed on
/// files alone report "not tried" there instead of ready. Every other
/// caller keeps its verdict: setup and doctor ran checks of their own.
fn assess_inner(context: &GlobalContext, observed: Option<Need>, require_try: bool) -> Readiness {
    let data = &context.data_dir;
    let mut need = observed.unwrap_or_else(|| {
        if !data.is_dir() {
            Need::Initial
        } else if !data.join("sandbox.json").is_file() {
            Need::Sandbox
        } else {
            program_need(data)
        }
    });
    let mut project = None;
    let mut project_env = false;
    if need == Need::Ready {
        match screen_project(context) {
            Ok(ScreenProject::One(id)) => {
                project_env = project_from_env(context, &id, pinned_project_env().as_deref());
                project = Some(id);
            }
            Ok(ScreenProject::Any) => {}
            Ok(ScreenProject::None) => need = Need::Project,
            Err(()) => need = Need::Unknown("project"),
        }
    }
    if require_try && need == Need::Ready {
        match latest_try(data) {
            TryState::None => need = Need::Untried,
            TryState::NoReply => need = Need::NoReply,
            TryState::Good => {}
        }
    }
    let actor = context.actor.as_deref().filter(|actor| {
        wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: None,
        })
    });
    let mut answer = decide(need, actor);
    if matches!(answer.state, Need::Ready | Need::Untried | Need::NoReply) && has_any_task(data) {
        answer.next_hint = None;
        // Tasks wait but nothing ever settled, or the latest try gave
        // no reply: something may block them and the doctor triages
        // (its canary tries the sandbox now).
        if matches!(answer.state, Need::Untried | Need::NoReply) {
            answer.command = "wefton doctor".into();
        }
    }
    let mut answer = answer.in_context(context);
    answer.project = project;
    answer.project_env = project_env;
    answer
}

/// A `WEFTON_PROJECT` pin the person set wins over the folder (main's
/// ruling, unchanged): the screen then names it as the pin's. The pin
/// counts only when the context carries the same id the screen names.
fn project_from_env(context: &GlobalContext, id: &str, env: Option<&str>) -> bool {
    context.project.as_deref() == Some(id) && env.is_some_and(|pinned| pinned == id)
}

fn pinned_project_env() -> Option<String> {
    std::env::var("WEFTON_PROJECT")
        .ok()
        .filter(|value| !value.is_empty())
}

#[cfg(target_os = "linux")]
pub(crate) fn checked(
    context: &GlobalContext,
    platform: &super::platform_check::PlatformReport,
    observed: Option<Need>,
) -> Readiness {
    let mut need = observed;
    if let Some(item) = platform.faults.iter().find(|item| {
        !matches!(
            item.code,
            "model_sync_failed" | "runtime_copy_unverified" | "setup_use_defaults_missing"
        )
    }) {
        need = Some(Need::Platform(item.code.into()));
    } else if !platform.ok() && need.as_ref().is_none_or(|n| *n == Need::Ready) {
        need = Some(Need::Platform(platform.faults[0].code.into()));
    }
    let mut found = assess(context, need);
    // The canary's one warning (that the CPU share is not limited) is
    // said once on the terminal when the run worked. A failed scope is
    // the fault itself, with its own cause and fix, not a caveat.
    let scope_failed = platform
        .faults
        .iter()
        .any(|item| item.code == "sandbox_user_scope_unavailable");
    if !scope_failed && let Some(warning) = platform.cgroup_warning() {
        found.notice = Some(warning.to_owned());
    }
    // Human steps also contain WSL performance advice. Only a missing
    // requirement for a selected runtime can hold up an otherwise ready host.
    if matches!(found.state, Need::Ready | Need::Project)
        && let Some(need) = platform.human_steps.iter().find_map(|item| {
            let id = item.runtime.as_ref()?;
            match item.code {
                "vendor_sign_in" if super::n01_status::runs_on_own_key(id) => {
                    super::paid_models::stored_consent(&context.data_dir)
                        .is_some()
                        .then(|| Need::ApiKey(id.clone()))
                }
                "vendor_sign_in" => Some(Need::Login(id.clone())),
                "runtime_binary_unavailable" => Some(Need::Missing(id.clone())),
                _ => None,
            }
        })
    {
        let mut rerouted = decide(need, None).in_context(context);
        rerouted.notice = found.notice;
        return rerouted;
    }
    found
}

/// Keep the original machine error. Only an absent project (not a tie or
/// another missing flag) can be a first-run problem.
pub(crate) fn missing_project(mut error: WeftonError) -> WeftonError {
    error
        .details
        .insert("missing_project".into(), JsonValue::Bool(true));
    error
}

/// Installed command refusals keep their reason and exit code. A terminal
/// gets one actionable line in place of an embedded, unscoped setup hint.
pub fn refusal_screen(
    context: &GlobalContext,
    error: &WeftonError,
    argv: &[String],
) -> Option<String> {
    if !terminal(argv.iter().any(|a| a == "--json")) || context.data_dir.as_os_str().is_empty() {
        return None;
    }
    let reason = if error.details.get("missing_project") == Some(&JsonValue::Bool(true)) {
        "missing_project"
    } else if let Some(JsonValue::String(reason)) = error.details.get("reason") {
        reason.as_str()
    } else {
        return None;
    };
    let need = match reason {
        "data_dir_missing" | "data_dir_not_found" if !context.data_dir.exists() => {
            Some(Need::Initial)
        }
        "data_dir_not_setup" | "sandbox_setup_required" => Some(Need::Sandbox),
        "missing_project" | "usage_project_context_unavailable"
            if !context.data_dir.join("sandbox.json").is_file()
                || matches!(first_project(&context.data_dir), Ok(None)) =>
        {
            None
        }
        "usage_no_runtime_setup" => Some(Need::NoRuntimeSetup),
        "dispatch_no_runtime"
        | "runtime_not_ready"
        | "runtime_not_admitted"
        | "usage_runtime_not_setup" => argv
            .iter()
            .enumerate()
            .find_map(|(index, arg)| {
                if arg == "--runtime" {
                    argv.get(index + 1).map(String::as_str)
                } else {
                    arg.strip_prefix("--runtime=")
                }
            })
            .map(|runtime| {
                let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
                #[cfg(target_os = "linux")]
                if setup_flow::login_tool_name(&id).is_some() {
                    return crate::login_command::observe(&context.data_dir, &id).need;
                }
                if present(&context.data_dir, &id) {
                    Need::Admission(id)
                } else {
                    Need::Missing(id)
                }
            }),
        wefton_contracts::runtime_list::LIST_EXPIRED
        | wefton_contracts::runtime_list::LIST_REJECTED
            if argv.first().is_some_and(|x| x == "login") =>
        {
            Some(Need::Refresh(
                wefton_contracts::runtime_list::aliases::canonical_runtime_id(argv.get(1)?),
            ))
        }
        "login_unverified" | "login_not_admitted" => {
            let id = wefton_contracts::runtime_list::aliases::canonical_runtime_id(argv.get(1)?);
            Some(if reason == "login_unverified" {
                Need::Rejected(id)
            } else {
                Need::Missing(id)
            })
        }
        _ => return None,
    };
    let answer = assess(context, need);
    (!answer.ready()).then(|| answer.screen(&wefton_cli::ui_text::lang()))
}

pub(crate) fn status(report: &str, context: &GlobalContext, json: bool) -> String {
    if let Ok(store) =
        crate::app_entry::n01_status::open_store(&context.data_dir, context.data_dir.clone())
        && let Ok(Some(pause)) = wefton_state_ports::effects::current(&store)
    {
        if terminal(json) {
            return wefton_contracts::outside_text::Screen::line(pause.message());
        }
        let suspension = serde_json::json!({
            "suspended": true, "since": pause.since, "by": pause.actor,
            "resume": pause.resume, "message": pause.message(),
        });
        let next = serde_json::Value::from(pause.resume.as_str()).to_string();
        return format!(
            "{{\"ready\":false,\"next\":{next},\"effectSuspension\":{suspension},{}",
            &report[1..]
        );
    }
    let answer = assess_inner(context, None, true);
    if terminal(json) {
        answer.screen(&wefton_cli::ui_text::lang())
    } else {
        format!("{{{},{}", answer.members(), &report[1..])
    }
}
/// A community runtime is signed in when its private store passes the
/// manifest's login check; vendor runtimes keep their sign-in files.
#[cfg(target_os = "linux")]
fn signed_in(data: &Path, id: &str) -> bool {
    use crate::app_entry::platform_check::runtime_login_present;
    if !id.starts_with("unverified.") {
        return runtime_login_present(data, id);
    }
    super::runtime_reporting::health(data, id).is_some_and(|(outcome, _)| outcome.class() == "ok")
}

#[cfg(target_os = "linux")]
fn checkable(data: &Path, id: &str) -> bool {
    use crate::app_entry::platform_check::runtime_login_checkable;
    if !id.starts_with("unverified.") {
        return runtime_login_checkable(id);
    }
    // A community login counts as checked only when its state is known:
    // unreadable admissions and not-yet-opened logins stay "not known".
    super::runtime_reporting::health(data, id)
        .is_some_and(|(outcome, _)| outcome.class() != "unknown")
}

fn readiness_projects(data: &Path) -> Vec<String> {
    use wefton_state_ports::store::StorePort;
    let Ok(store) = crate::app_entry::n01_status::open_store(data, data.to_path_buf()) else {
        return Vec::new();
    };
    // All projects, not the first page: a reply in the 65th project
    // is still a try. Sixteen pages of 64 bound the walk.
    let mut projects = Vec::new();
    let mut after = String::new();
    for _ in 0..16 {
        let Ok(page) = store.list_page("projects", &after, 64) else {
            return Vec::new();
        };
        let last = page.last().map(|row| row.id.clone());
        let short = page.len() < 64;
        projects.extend(page.into_iter().map(|row| row.id));
        match (last, short) {
            (_, true) => break,
            (Some(id), false) => after = id,
            (None, false) => break,
        }
    }
    projects.retain(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    });
    projects
}

#[cfg(target_os = "linux")]
fn has_any_task(data: &Path) -> bool {
    use wefton_state_ports::store::{Bounded, StorePort};
    if !data.join("sandbox.json").is_file() {
        return false;
    }
    for id in readiness_projects(data) {
        let dir = data.join("projects").join(&id);
        if !dir.is_dir() {
            continue;
        }
        if let Ok(pstore) = crate::app_entry::n01_status::open_store(data, dir)
            && match pstore.list_bounded("tasks", &|_| true, 1, 1) {
                Ok(Bounded::Complete(tasks)) => !tasks.is_empty(),
                Ok(Bounded::Exceeded { .. }) => true,
                Err(_) => false,
            }
        {
            return true;
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn has_any_task(_: &Path) -> bool {
    false
}

/// What the settled turns prove: none settled, the latest settlement
/// has no reply, or the latest settlement got a reply. Timestamps are
/// ISO stamps, so a string comparison orders them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TryState {
    None,
    NoReply,
    Good,
}

/// The latest settlement over all projects decides: a reply proves the
/// sandbox started and a sign-in answered, but only until a later turn
/// settles with no reply, which drops the proof back to unproven.
/// Read-only and bounded; anything unreadable counts as no try. Every
/// platform runs the same scan: a settled turn proves a try on
/// Windows too, never a stubbed no.
fn latest_try(data: &Path) -> TryState {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{Bounded, StorePort};
    let mut good: Option<String> = None;
    let mut early: Option<String> = None;
    for id in readiness_projects(data) {
        let dir = data.join("projects").join(id);
        if !dir.is_dir() {
            continue;
        }
        let Ok(pstore) = crate::app_entry::n01_status::open_store(data, dir) else {
            continue;
        };
        // Wide enough for years of turns: a reply behind hundreds
        // of settlements still counts, exactly ordered.
        match pstore.list_bounded(
            "settled-replies",
            &|row| {
                matches!(row.fields.get("settled_at"), Some(JsonValue::String(at)) if !at.is_empty())
            },
            2048,
            8192,
        ) {
            Ok(Bounded::Complete(rows)) => {
                for row in rows {
                    let Some(JsonValue::String(at)) = row.fields.get("settled_at") else {
                        continue;
                    };
                    let slot =
                        if row.fields.get("early") == Some(&JsonValue::Bool(true)) {
                            &mut early
                        } else {
                            &mut good
                        };
                    if slot.as_ref().is_none_or(|cur| at > cur) {
                        *slot = Some(at.clone());
                    }
                }
            }
            // Past the budget the oldest rows cannot order the latest
            // try, so a huge history keeps a seen reply as proof: any
            // seen reply still proves a try, and nothing seen proves
            // none. Only histories under the budget fall back on a
            // later settlement with no reply.
            Ok(Bounded::Exceeded { .. }) => {
                if good.is_some() {
                    continue;
                }
                let replies = pstore.list_bounded(
                    "settled-replies",
                    &|row| {
                        row.fields.get("early") != Some(&JsonValue::Bool(true))
                            && matches!(row.fields.get("settled_at"), Some(JsonValue::String(at)) if !at.is_empty())
                    },
                    1,
                    8192,
                );
                // Either limit can end the scan after evidence was found.
                let seen = match replies {
                    Ok(Bounded::Complete(rows)) => !rows.is_empty(),
                    Ok(Bounded::Exceeded { matches_seen, .. }) => matches_seen > 0,
                    Err(_) => false,
                };
                if seen {
                    // Minimal stamp: a proven later no-reply
                    // elsewhere still falls back (safe side).
                    good = Some(String::new());
                }
            }
            Err(_) => {}
        }
    }
    match (good, early) {
        (None, _) => TryState::None,
        (Some(_), None) => TryState::Good,
        (Some(at), Some(since)) if since > at => TryState::NoReply,
        (Some(_), Some(_)) => TryState::Good,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_names_the_folder_project_not_the_first() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let demo = root.path().join("demo");
        let calc = root.path().join("calc");
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&demo).unwrap();
        std::fs::create_dir_all(&calc).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let store = crate::app_entry::n01_status::open_store(&data, data.clone()).unwrap();
        // The first id belongs to the other folder: the screen must not take it.
        for (id, repo) in [
            ("proj_00000000000000000000000000000001", &demo),
            ("proj_ffffffffffffffffffffffffffffffff", &calc),
        ] {
            store
                .insert(
                    "projects",
                    &InsertRecord {
                        id: id.into(),
                        fields: [(
                            "repo".into(),
                            JsonValue::String(repo.to_str().unwrap().to_owned()),
                        )]
                        .into(),
                    },
                )
                .unwrap();
        }
        let context = GlobalContext {
            data_dir: data.clone(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let shown = |cwd: &Path| match screen_project_at(&context, Some(cwd)) {
            Ok(ScreenProject::One(id)) => Some(id),
            Ok(ScreenProject::Any) => None,
            result => panic!("{result:?}"),
        };
        assert_eq!(
            shown(&calc).as_deref(),
            Some("proj_ffffffffffffffffffffffffffffffff"),
            "in the second folder the screen names its project"
        );
        assert_eq!(
            shown(&demo).as_deref(),
            Some("proj_00000000000000000000000000000001"),
            "in the first folder the screen names its project"
        );
        assert_eq!(
            shown(&elsewhere),
            None,
            "outside every folder it names none"
        );
        // A lone project is selected only inside its folder.
        let lone = root.path().join("lone-data");
        std::fs::create_dir_all(&lone).unwrap();
        let store = crate::app_entry::n01_status::open_store(&lone, lone.clone()).unwrap();
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "proj_00000000000000000000000000000001".into(),
                    fields: [(
                        "repo".into(),
                        JsonValue::String(demo.to_str().unwrap().to_owned()),
                    )]
                    .into(),
                },
            )
            .unwrap();
        let context = GlobalContext {
            data_dir: lone,
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        assert!(
            matches!(
                screen_project_at(&context, Some(&elsewhere)),
                Ok(ScreenProject::Any)
            ),
            "outside the lone project's folder there is no selection"
        );
        assert!(matches!(
            screen_project_at(&context, Some(&demo)),
            Ok(ScreenProject::One(_))
        ));
    }

    #[test]
    fn screen_names_a_pinned_env_project_as_the_pin() {
        let context = GlobalContext {
            data_dir: std::path::PathBuf::new(),
            data_source: "flag".into(),
            actor: None,
            project: Some("proj_pinned".into()),
            json_output: false,
            platform: "linux".into(),
        };
        assert!(project_from_env(
            &context,
            "proj_pinned",
            Some("proj_pinned")
        ));
        assert!(!project_from_env(&context, "proj_pinned", None));
        assert!(!project_from_env(
            &context,
            "proj_pinned",
            Some("proj_other")
        ));
        assert!(!project_from_env(
            &context,
            "proj_other",
            Some("proj_other")
        ));
        let bare = GlobalContext {
            project: None,
            ..context.clone()
        };
        assert!(!project_from_env(&bare, "proj_pinned", Some("proj_pinned")));
        let mut pinned = decide(Need::Ready, None).with_project("proj_pinned");
        pinned.project_env = true;
        assert!(
            pinned
                .screen(&Language::En)
                .contains("(from WEFTON_PROJECT)")
        );
        // The receipt names the opened folder. The next step still uses the pin.
        let next = pinned.with_project("proj_opened").screen(&Language::En);
        assert!(
            next.contains("Project: proj_pinned (from WEFTON_PROJECT)"),
            "{next}"
        );
        for (pinned, note) in [(true, true), (false, false)] {
            let mut found = decide(Need::Ready, None).with_project("proj_pinned");
            found.project_env = pinned;
            for lang in [Language::En, Language::ZhTw] {
                let screen = found.screen(&lang);
                assert_eq!(screen.contains("WEFTON_PROJECT"), note, "{screen}");
                assert!(screen.contains("proj_pinned"), "{screen}");
            }
        }
    }

    #[test]
    fn exact_next_and_unknown_parts_are_serialized() {
        let login = decide(Need::Login("openai.codex".into()), None);
        assert_eq!(login.command, "wefton login codex");
        // Pi has no vendor login: the missing key's next step stores one.
        let key = decide(Need::ApiKey("pi.pi".into()), None);
        assert_eq!(
            key.command,
            "wefton api-route set --provider <provider> --model <model> --actor human:<name>"
        );
        assert_eq!(
            vendor_step("pi.pi", true, true, false, false),
            Need::ApiKey("pi.pi".into())
        );
        assert_eq!(
            vendor_step("openai.codex", true, true, false, false),
            Need::Login("openai.codex".into())
        );
        let project = decide(Need::Project, Some("human:op"));
        assert_eq!(project.command, "wefton project open --actor human:op");
        let ready = decide(Need::Ready, None);
        assert!(ready.ready() && ready.next_hint.is_some());
        assert_eq!(ready.command, "wefton guide");
        for part in ["runtime", "sign_in", "project"] {
            let found = decide(Need::Unknown(part), None);
            let value: serde_json::Value =
                serde_json::from_str(&format!("{{{}}}", found.members())).unwrap();
            assert_eq!(value["ready"], false);
            assert_eq!(value["next"], "wefton doctor");
            assert_eq!(value["notKnown"], serde_json::json!([part]));
        }
    }

    #[test]
    fn pisetup_r4_selected_default_pins_data_dir_unselected_stays_bare() {
        let context = |data_dir: std::path::PathBuf, data_source: &str| {
            wefton_feature_ports::commands::GlobalContext {
                data_dir,
                data_source: data_source.to_owned(),
                actor: None,
                project: None,
                json_output: false,
                platform: "linux".to_owned(),
            }
        };
        let line = |data_dir: std::path::PathBuf, data_source: &str| {
            decide(Need::ApiKey("pi.pi".into()), None)
                .in_context(&context(data_dir, data_source))
                .command
        };
        let default = wefton_host_state::core_locations::default_data_dir();
        // A flag or the environment pins, even when it names the default:
        // the copied line must reach the same folder in another shell.
        for source in ["flag", "env"] {
            let pinned = line(default.clone(), source);
            assert!(pinned.contains("--data-dir"), "{source}: {pinned}");
        }
        // Nothing selected it: the default folder stays bare.
        let bare = line(default, "default");
        assert!(!bare.contains("--data-dir"), "{bare}");
        // A folder no shell word can name gets no command, only one sentence.
        let renamed = line("/tmp/wefton-pisetup-r4-\n".into(), "flag");
        assert_eq!(renamed, crate::app_entry::paid_models::RENAME_DATA_DIR);
        for source in ["default", "pointer", "env", "flag"] {
            let context = context("folder\n".into(), source);
            for need in [
                Need::Login("openai.codex".into()),
                Need::Unknown("project"),
                Need::Platform("shell_git_too_old".into()),
                Need::Answers("wefton setup".into()),
            ] {
                let answer = decide(need, None).in_context(&context);
                for (lang, advice) in [
                    (Language::En, crate::app_entry::paid_models::RENAME_DATA_DIR),
                    (
                        Language::ZhTw,
                        crate::app_entry::paid_models::RENAME_DATA_DIR_ZH,
                    ),
                ] {
                    let lines = answer.next_lines(&lang);
                    assert_eq!(lines.len(), 1);
                    assert!(lines[0].ends_with(advice), "{lines:?}");
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gitold_terminal_shows_ppa_repair() {
        let found = decide(Need::Platform("shell_git_too_old".into()), None);
        for lang in [Language::En, Language::ZhTw] {
            let screen = found.screen(&lang);
            assert!(screen.contains("2.38"), "{screen}");
            assert!(
                screen.contains(
                    "sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git"
                ),
                "{screen}"
            );
            assert!(screen.ends_with("wefton setup"), "{screen}");
        }
    }

    #[test]
    fn untried_points_at_a_first_task_and_names_both_parts() {
        let found = decide(Need::Untried, None);
        assert!(!found.ready());
        assert_eq!(found.command, "wefton guide");
        assert!(found.next_hint.is_some());
        let value: serde_json::Value =
            serde_json::from_str(&format!("{{{}}}", found.members())).unwrap();
        assert_eq!(value["ready"], false);
        assert_eq!(value["next"], "wefton guide");
        assert_eq!(value["notTried"], serde_json::json!(["sandbox", "sign_in"]));
        assert!(value.get("notKnown").is_none());
        for lang in [Language::En, Language::ZhTw] {
            let screen = found.screen(&lang);
            assert!(screen.lines().count() <= 7 && screen.ends_with(&found.command));
        }
    }

    #[test]
    fn try_evidence_is_a_settled_turn_with_a_reply() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        assert_eq!(latest_try(data), TryState::None);
        std::fs::create_dir_all(data.join("projects").join("p1")).unwrap();
        let store = crate::app_entry::n01_status::open_store(data, data.to_path_buf()).unwrap();
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "p1".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        assert_eq!(latest_try(data), TryState::None);
        let pstore =
            crate::app_entry::n01_status::open_store(data, data.join("projects").join("p1"))
                .unwrap();
        // An early settlement (the turn said nothing) proves no try.
        pstore
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: "r1".into(),
                    fields: std::collections::BTreeMap::from([
                        ("early".into(), JsonValue::Bool(true)),
                        (
                            "settled_at".into(),
                            JsonValue::String("2026-12-29T00:00:00Z".into()),
                        ),
                    ]),
                },
            )
            .unwrap();
        assert_eq!(latest_try(data), TryState::None);
        // A reply behind the settlement: tried.
        pstore
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: "r2".into(),
                    fields: std::collections::BTreeMap::from([(
                        "settled_at".into(),
                        JsonValue::String("2026-12-29T00:00:01Z".into()),
                    )]),
                },
            )
            .unwrap();
        assert_eq!(latest_try(data), TryState::Good);
        // A later settlement with no reply drops the proof.
        pstore
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: "r3".into(),
                    fields: std::collections::BTreeMap::from([
                        ("early".into(), JsonValue::Bool(true)),
                        (
                            "settled_at".into(),
                            JsonValue::String("2026-12-29T00:00:02Z".into()),
                        ),
                    ]),
                },
            )
            .unwrap();
        assert_eq!(latest_try(data), TryState::NoReply);
        // A still later reply proves the try again.
        pstore
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: "r4".into(),
                    fields: std::collections::BTreeMap::from([(
                        "settled_at".into(),
                        JsonValue::String("2026-12-29T00:00:03Z".into()),
                    )]),
                },
            )
            .unwrap();
        assert_eq!(latest_try(data), TryState::Good);
    }

    #[test]
    fn every_missing_part_is_named_and_only_nothing_missing_is_ready() {
        for need in [
            Need::Initial,
            Need::Sandbox,
            Need::NoRuntimeSetup,
            Need::NoProgram,
            Need::Missing("openai.codex".into()),
            Need::Unchecked("meta.muse".into()),
            Need::Login("google.agy".into()),
            Need::Project,
            Need::Untried,
            Need::NoReply,
            Need::Platform("bwrap_missing".into()),
        ] {
            let login = matches!(need, Need::Login(_));
            let found = decide(need, None);
            assert!(!found.ready() && !found.command.contains(['<', '>']));
            for lang in [Language::En, Language::ZhTw] {
                let screen = found.screen(&lang);
                if login {
                    // The next step stays one; the lines after it are the
                    // exact fetch of every other tool, typed as printed,
                    // with pi (your own API key) last.
                    assert_eq!(screen.lines().count(), 9);
                    assert!(
                        screen.contains(&format!("\nNext: {}\n", found.command))
                            || screen.contains(&format!("\n下一步：{}\n", found.command))
                    );
                    assert!(screen.ends_with("wefton setup fetch --runtime pi.pi"));
                } else {
                    assert!(screen.lines().count() <= 7);
                    assert!(screen.contains("Next: ") || screen.contains("下一步："));
                    if !matches!(found.state, Need::Platform(_)) {
                        assert!(screen.ends_with(&found.command));
                    }
                }
                assert!(!screen.contains("Ready.") && !screen.starts_with("已就緒。"));
            }
        }
    }

    #[test]
    fn no_program_screen_names_other_vendors_to_choose_from() {
        // Whatever vendor the fetch table names first, the screen says
        // how to choose another tool instead of hiding the line.
        use wefton_contracts::runtime_list::aliases::LOGIN_TOOLS;
        let found = decide(Need::NoProgram, None);
        let first = found
            .command
            .split("--runtime ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or_default();
        assert!(!first.is_empty(), "{}", found.command);
        let others: Vec<&str> = LOGIN_TOOLS
            .iter()
            .map(|(id, _, _)| *id)
            .filter(|id| *id != first)
            .collect();
        assert!(!others.is_empty());
        for lang in [Language::En, Language::ZhTw] {
            let screen = found.screen(&lang);
            let mut choices = screen.lines().filter(|line| {
                line.contains(&format!("replace {first} with"))
                    || line.contains(&format!("將 {first} 換成"))
            });
            let line = choices
                .next()
                .unwrap_or_else(|| panic!("{lang:?}: {screen}"));
            assert!(choices.next().is_none(), "{lang:?}: {screen}");
            let mut remaining = line;
            for other in &others {
                assert_eq!(line.matches(other).count(), 1, "{lang:?}: {screen}");
                remaining = remaining
                    .split_once(other)
                    .unwrap_or_else(|| panic!("{lang:?}: {screen}"))
                    .1;
            }
        }
    }

    #[test]
    fn a_sign_in_next_step_names_every_other_fetch_once() {
        // Each remaining vendor once, in login-tools order, pi (your own
        // API key) last: the advice never pings between two vendors.
        for (id, others) in [
            (
                "openai.codex",
                vec!["meta.muse", "xai.grok", "github.copilot", "google.agy"],
            ),
            (
                "meta.muse",
                vec!["openai.codex", "xai.grok", "github.copilot", "google.agy"],
            ),
            (
                "unverified.demo",
                vec![
                    "openai.codex",
                    "meta.muse",
                    "xai.grok",
                    "github.copilot",
                    "google.agy",
                ],
            ),
        ] {
            let found = decide(Need::Login(id.into()), None);
            for lang in [Language::En, Language::ZhTw] {
                let screen = found.screen(&lang);
                assert_eq!(
                    screen.matches("Next: ").count() + screen.matches("下一步：").count(),
                    1
                );
                for other in &others {
                    let want = format!("wefton setup fetch --runtime {other}");
                    assert_eq!(screen.matches(&want).count(), 1, "{id} {lang:?}: {screen}");
                    assert!(!want.contains(['<', '>']));
                }
                assert!(
                    screen.ends_with("wefton setup fetch --runtime pi.pi"),
                    "{id} {lang:?}: {screen}"
                );
                assert!(
                    screen.contains("your own API key") || screen.contains("您自己的 API 金鑰"),
                    "{id} {lang:?}: {screen}"
                );
                // The short trailer after a step says it too.
                let trailer = found.after_step(&lang);
                for other in &others {
                    let want = format!("wefton setup fetch --runtime {other}");
                    assert_eq!(
                        trailer.matches(&want).count(),
                        1,
                        "{id} {lang:?}: {trailer}"
                    );
                }
                assert!(
                    trailer.ends_with("wefton setup fetch --runtime pi.pi"),
                    "{id} {lang:?}: {trailer}"
                );
            }
        }
    }

    #[test]
    fn without_account_alternatives_keep_the_data_dir() {
        // The review's repro: with --data-dir, pasting an alternative
        // must download into the same folder as the next step.
        let found =
            decide(Need::Login("openai.codex".into()), None).with_dir(Some(Path::new("/tmp/d")));
        assert!(
            found.command.ends_with("--data-dir /tmp/d"),
            "{}",
            found.command
        );
        for lang in [Language::En, Language::ZhTw] {
            let screen = found.screen(&lang);
            for line in screen.lines().skip_while(|line| {
                !line.contains("fetch another") && !line.contains("改用其他工具")
            }) {
                if line.contains("wefton setup fetch") {
                    assert!(line.ends_with("--data-dir /tmp/d"), "{lang:?}: {screen}");
                }
            }
            assert!(
                screen
                    .lines()
                    .filter(|line| line.contains("wefton setup fetch"))
                    .count()
                    >= 5,
                "{lang:?}: {screen}"
            );
            let trailer = found.after_step(&lang);
            assert!(
                trailer
                    .lines()
                    .filter(|line| line.contains("wefton setup fetch"))
                    .all(|line| line.ends_with("--data-dir /tmp/d")),
                "{lang:?}: {trailer}"
            );
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn unreadable_community_login_is_not_known_not_signed_out() {
        // A READY community runtime whose login state cannot be read
        // (no admission store yet) is "not known", never signed out:
        // what cannot be checked is never a login command.
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        std::fs::write(data.join("sandbox.json"), "{}").unwrap();
        std::fs::create_dir_all(data.join("runtimes")).unwrap();
        std::fs::write(
            data.join("runtimes/registry.json"),
            r#"{"version":1,"runtimes":[{"id":"unverified.demo","state":"READY"}]}"#,
        )
        .unwrap();
        let found = decide(program_need(data), None);
        assert_eq!(found.not_known, Some("sign_in"));
        assert_eq!(found.command, "wefton doctor");
    }

    /// The first next-step line without its `Next:` label, in either language.
    fn first_step(lines: &[String]) -> String {
        lines
            .iter()
            .find_map(|line| {
                line.strip_prefix("Next: ")
                    .or_else(|| line.strip_prefix("下一步："))
            })
            .expect("a next-step line")
            .to_owned()
    }

    /// POINT0: a platform fault never loops back to the command just run.
    /// Every fault code, shown by setup and by doctor, in both languages.
    /// Repair faults also carry their whole commands, the password note,
    /// the scope of the change, and the step after the repair. Linux only,
    /// like the platform check.
    #[cfg(target_os = "linux")]
    #[test]
    fn platform_next_step_is_never_the_command_just_run() {
        use super::super::platform_check::faults::{self, ALL_CODES, Item};
        const SETUP: &str = "wefton setup";
        const DOCTOR: &str = "wefton doctor";
        let langs = [Language::En, Language::ZhTw];
        // Platform faults, shown by setup (the checked override) and by
        // doctor (checked): the default detail and one observed detail.
        for code in ALL_CODES {
            for lang in &langs {
                let step = first_step(&decide(Need::Platform(code.into()), None).next_lines(lang));
                for own in [SETUP, DOCTOR] {
                    assert_ne!(step, own, "{code} via {own} ({lang:?})");
                }
                let item = Item::new(code, "probe");
                let shown = decide(Need::Platform(code.into()), None)
                    .screen_with_detail(std::slice::from_ref(&item), lang);
                let step = first_step(&shown.lines().map(str::to_owned).collect::<Vec<_>>());
                for own in [SETUP, DOCTOR] {
                    assert_ne!(step, own, "{code} observed via {own} ({lang:?})");
                }
                let lines = platform_next_lines(code, "probe", None, lang, "wefton setup");
                match faults::repair(code, "probe", None) {
                    Some(fix) => {
                        for (line, command) in lines.iter().zip(fix.commands.iter()) {
                            let step = line
                                .strip_prefix("Next: ")
                                .or_else(|| line.strip_prefix("下一步："))
                                .expect("repair command line");
                            assert_eq!(step, command, "{code} whole command ({lang:?})");
                        }
                        assert!(
                            lines.len() == fix.commands.len() + 2,
                            "{code} commands, note and then-step ({lang:?}): {lines:?}"
                        );
                        let note = &lines[fix.commands.len()];
                        if fix.password_once {
                            assert!(
                                note.contains("password") || note.contains("密碼"),
                                "{code} password note ({lang:?}): {note}"
                            );
                        }
                        let changes = wefton_cli::ui_text::pick_lang(
                            lang.clone(),
                            fix.changes_en,
                            fix.changes_zh,
                        );
                        assert!(
                            note.contains(changes),
                            "{code} scope note ({lang:?}): {note}"
                        );
                        let then = lines.last().unwrap();
                        assert!(
                            (then.starts_with("Then:") || then.starts_with("然後："))
                                && then.contains(SETUP),
                            "{code} step after ({lang:?}): {then}"
                        );
                    }
                    None => assert_eq!(
                        lines.len(),
                        1,
                        "{code} without a command is one prose step ({lang:?}): {lines:?}"
                    ),
                }
            }
        }
        // The use-defaults fault carries its rerun in the detail: the
        // flow's bare command (the real shape) and the prefixed form
        // both show the whole rerun, never a bare rerun.
        for detail in [
            "wefton setup --runtime openai.codex --defaults --confirm",
            "missing: useDefaults; rerun: wefton setup --runtime openai.codex --defaults --confirm",
        ] {
            let lines = platform_next_lines(
                "setup_use_defaults_missing",
                detail,
                None,
                &Language::En,
                "wefton setup",
            );
            assert_eq!(
                lines[0], "Next: wefton setup --runtime openai.codex --defaults --confirm",
                "{detail}"
            );
        }
        // The vendor fault carries its runtime: the Antigravity sample
        // shows the sign-in command, never a bare rerun.
        let lines = platform_next_lines(
            "vendor_sign_in",
            "probe",
            Some("google.agy"),
            &Language::En,
            "wefton setup",
        );
        assert_eq!(lines[0], "Next: wefton login agy");
        // The step after the repair returns to the same directory.
        let lines = platform_next_lines(
            "bwrap_missing",
            "probe",
            None,
            &Language::En,
            "wefton setup --data-dir '/tmp/x'",
        );
        assert_eq!(
            lines.last().unwrap(),
            "Then: wefton setup --data-dir '/tmp/x'"
        );
    }

    /// POINT0: every other not-ready reason names other work first, never
    /// the command just run, in both languages.
    #[test]
    fn reason_next_step_is_never_the_command_just_run() {
        const SETUP: &str = "wefton setup";
        const DOCTOR: &str = "wefton doctor";
        let langs = [Language::En, Language::ZhTw];
        // Every other not-ready reason with the command that shows it.
        // Sandbox: doctor shows it when no sandbox.json exists; bare
        // setup cannot (it runs the sandbox step), and the fetch path
        // prints no readiness screen.
        let mut reasons: Vec<(Need, Vec<&str>)> = vec![
            // Initial keeps the pasteable setup command (a fresh
            // directory: setup does the work). Setup itself is not
            // paired: conclude overrides with the platform
            // directory fault when the step failed, so a setup
            // rerun either progresses or surfaces that fault
            // instead of looping.
            (
                Need::Initial,
                vec![DOCTOR, "wefton status", "wefton login status"],
            ),
            (Need::Sandbox, vec![DOCTOR]),
            // Usage prints only the command in its error sentence.
            (Need::NoRuntimeSetup, vec!["wefton usage"]),
            (Need::NoProgram, vec![SETUP, DOCTOR]),
            (Need::Missing("openai.codex".into()), vec![SETUP, DOCTOR]),
            (Need::Unchecked("meta.muse".into()), vec![SETUP, DOCTOR]),
            (
                Need::Unchecked("unverified.demo".into()),
                vec![SETUP, DOCTOR],
            ),
            (Need::Rejected("openai.codex".into()), vec![SETUP, DOCTOR]),
            (Need::Refresh("openai.codex".into()), vec![SETUP, DOCTOR]),
            (Need::Login("openai.codex".into()), vec![SETUP, DOCTOR]),
            (Need::Login("unverified.demo".into()), vec![SETUP, DOCTOR]),
            (Need::Login("unknown.tool".into()), vec![SETUP, DOCTOR]),
            (Need::Admission("openai.codex".into()), vec![SETUP, DOCTOR]),
            // The bare-rerun fallback for unclassified setup failures.
            (Need::Answers(SETUP.into()), vec![SETUP]),
            (
                Need::Answers("wefton setup --runtime openai.codex --defaults --confirm".into()),
                vec![SETUP],
            ),
            (Need::Project, vec![SETUP, DOCTOR]),
            (Need::Unknown("runtime"), vec![SETUP, DOCTOR]),
            (Need::Unknown("sign_in"), vec![SETUP, DOCTOR]),
            (Need::Unknown("project"), vec![SETUP, DOCTOR]),
        ];
        // Models only comes from the setup flow.
        reasons.push((Need::Models, vec![SETUP]));
        for (need, printers) in &reasons {
            for lang in &langs {
                let found = decide(need.clone(), None);
                let step = if matches!(need, Need::NoRuntimeSetup) {
                    found.command.clone()
                } else {
                    first_step(&found.next_lines(lang))
                };
                for own in printers {
                    assert_ne!(&step, own, "{need:?} via {own} ({lang:?})");
                }
            }
        }
    }

    /// POINT0 agent relay: the machine JSON carries the same whole
    /// repair commands the terminal shows, so an agent running setup
    /// hands its person the exact lines. Linux only, like the faults.
    #[cfg(target_os = "linux")]
    #[test]
    fn agent_json_carries_the_terminal_repair_commands() {
        use super::super::platform_check::faults::{self, ALL_CODES, Item};
        for code in ALL_CODES {
            let json = Item::new(code, "probe").to_json();
            let shown = decide(Need::Platform(code.into()), None).screen_with_detail(
                std::slice::from_ref(&Item::new(code, "probe")),
                &Language::En,
            );
            match faults::repair(code, "probe", None) {
                Some(fix) => {
                    let commands = json["repair"]["commands"]
                        .as_array()
                        .unwrap_or_else(|| panic!("{code} json repair commands"));
                    let words: Vec<&str> = commands.iter().map(|v| v.as_str().unwrap()).collect();
                    assert_eq!(words, fix.commands, "{code} json repair");
                    for command in &fix.commands {
                        assert!(
                            shown.contains(command),
                            "{code} terminal shows the whole command: {command}\n{shown}"
                        );
                    }
                    assert_eq!(json["repair"]["passwordOnce"], fix.password_once);
                    assert_eq!(json["repair"]["changes"]["en"], fix.changes_en);
                    assert_eq!(json["repair"]["changes"]["zh-TW"], fix.changes_zh);
                }
                None => assert!(
                    json.get("repair").is_none(),
                    "{code} without a command has no repair key"
                ),
            }
        }
        // The runtime-carrying sample: the agent JSON names the same
        // sign-in command the terminal shows.
        let mut item = Item::new("vendor_sign_in", "probe");
        item.runtime = Some("google.agy".to_owned());
        let json = item.to_json();
        assert_eq!(
            json["repair"]["commands"],
            serde_json::json!(["wefton login agy"])
        );
        let shown = decide(Need::Platform("vendor_sign_in".into()), None)
            .screen_with_detail(std::slice::from_ref(&item), &Language::En);
        assert!(shown.contains("Next: wefton login agy"), "{shown}");
    }

    #[test]
    fn status_falls_back_when_the_latest_settlement_has_no_reply() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        std::fs::create_dir_all(data.join("projects").join("p1")).unwrap();
        let store = crate::app_entry::n01_status::open_store(data, data.to_path_buf()).unwrap();
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "p1".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let pstore =
            crate::app_entry::n01_status::open_store(data, data.join("projects").join("p1"))
                .unwrap();
        let settle = |id: &str, early: bool, at: &str| {
            let mut fields = std::collections::BTreeMap::from([(
                "settled_at".into(),
                JsonValue::String(at.into()),
            )]);
            if early {
                fields.insert("early".into(), JsonValue::Bool(true));
            }
            pstore
                .insert(
                    "settled-replies",
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .unwrap();
        };
        let context = GlobalContext {
            data_dir: data.to_path_buf(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        // Files alone say ready; one settled reply proves the try.
        settle("r1", false, "2026-12-29T00:00:01Z");
        let found = assess_inner(&context, Some(Need::Ready), true);
        assert_eq!(found.state, Need::Ready);
        // A later settlement with no reply falls back to unproven.
        settle("r2", true, "2026-12-29T00:00:02Z");
        let found = assess_inner(&context, Some(Need::Ready), true);
        assert_eq!(found.state, Need::NoReply);
        assert!(!found.ready());
        let status: serde_json::Value =
            serde_json::from_str(&format!("{{{}}}", found.members())).unwrap();
        assert!(status.get("notTried").is_none());
        assert!(
            wefton_contracts::outside_text::Screen::readiness(&status)
                .contains("Not ready / 尚未就緒")
        );
        // One sentence, and never "signed in" beside the unproven proof.
        for lang in [Language::En, Language::ZhTw] {
            let screen = found.screen(&lang);
            assert_eq!(
                screen.lines().next().unwrap().matches(['.', '。']).count(),
                1
            );
            assert!(!screen.contains("signed in") && !screen.contains("登入"));
        }
    }

    #[test]
    fn try_in_65th_project_counts_past_the_first_page() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let store = crate::app_entry::n01_status::open_store(data, data.to_path_buf()).unwrap();
        for n in 0..65u32 {
            let id = format!("p{n:02}");
            std::fs::create_dir_all(data.join("projects").join(&id)).unwrap();
            store
                .insert(
                    "projects",
                    &InsertRecord {
                        id: id.clone(),
                        fields: Default::default(),
                    },
                )
                .unwrap();
        }
        let pstore =
            crate::app_entry::n01_status::open_store(data, data.join("projects").join("p64"))
                .unwrap();
        pstore
            .insert(
                "settled-replies",
                &InsertRecord {
                    id: "r1".into(),
                    fields: std::collections::BTreeMap::from([(
                        "settled_at".into(),
                        JsonValue::String("2026-12-29T00:00:01Z".into()),
                    )]),
                },
            )
            .unwrap();
        #[cfg(target_os = "linux")]
        {
            std::fs::write(data.join("sandbox.json"), "{}").unwrap();
            assert!(!has_any_task(data));
            pstore
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: "task65".into(),
                        fields: Default::default(),
                    },
                )
                .unwrap();
            assert!(has_any_task(data));
        }
        assert_eq!(latest_try(data), TryState::Good);
        #[cfg(target_os = "linux")]
        {
            std::fs::write(data.join("sandbox.json"), "{}").unwrap();
            pstore
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: "task".into(),
                        fields: Default::default(),
                    },
                )
                .unwrap();
            let context = GlobalContext {
                data_dir: data.to_owned(),
                data_source: "flag".into(),
                actor: None,
                project: None,
                json_output: false,
                platform: "linux".into(),
            };
            let answer = assess(&context, Some(Need::Untried));
            assert!(answer.next_hint.is_none());
            assert!(
                answer.command.contains("wefton doctor"),
                "{}",
                answer.command
            );
        }
    }

    #[test]
    fn try_behind_513_settlements_counts_past_the_old_budget() {
        check_reply_history(513);
    }

    #[test]
    fn status_keeps_reply_evidence_in_2100_settlements() {
        check_reply_history(2098);
    }

    fn check_reply_history(early: u32) {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        std::fs::create_dir_all(data.join("projects").join("p1")).unwrap();
        let store = crate::app_entry::n01_status::open_store(data, data.to_path_buf()).unwrap();
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "p1".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let pstore =
            crate::app_entry::n01_status::open_store(data, data.join("projects").join("p1"))
                .unwrap();
        for n in 0..early {
            pstore
                .insert(
                    "settled-replies",
                    &InsertRecord {
                        id: format!("e{n:04}"),
                        fields: std::collections::BTreeMap::from([
                            ("early".into(), JsonValue::Bool(true)),
                            (
                                "settled_at".into(),
                                JsonValue::String("2026-12-29T00:00:00Z".into()),
                            ),
                        ]),
                    },
                )
                .unwrap();
        }
        assert_eq!(latest_try(data), TryState::None);
        for id in ["reply", "another"] {
            pstore
                .insert(
                    "settled-replies",
                    &InsertRecord {
                        id: id.into(),
                        fields: std::collections::BTreeMap::from([(
                            "settled_at".into(),
                            JsonValue::String("2026-12-29T00:00:01Z".into()),
                        )]),
                    },
                )
                .unwrap();
            assert_eq!(latest_try(data), TryState::Good);
        }
    }
}
