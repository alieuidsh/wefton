//! `wefton login` on Linux: which coding tools are signed in, and the tool's own sign-in.
//!
//! wefton starts the vendor's program in the user's terminal and never reads, keeps or prints
//! what is typed there or what the tool writes. Afterwards it only checks whether a sign-in
//! file is present.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wefton_cli::cli_output::ExitCode;
use wefton_cli::ui_text::pick;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::kill_tree::{TreeEndMode, TreeEndOptions, TreeRegistry};

use crate::app_entry::platform_check::runtime_login_present;
use crate::app_entry::{host_pin, host_probe, runtime_fetch};

const DEFAULT_TIMEOUT_SECONDS: u64 = 900;

struct Tool {
    name: &'static str,
    runtime: &'static str,
    args: &'static [&'static str],
    /// Arguments of the tool's sign-in by code, for a machine without a browser.
    device_args: Option<&'static [&'static str]>,
    /// Arguments of the tool's own sign-out against wefton's isolated folder.
    logout_args: &'static [&'static str],
    /// What the user has to do inside the tool, if the command alone does not sign in.
    /// Printed before the command runs, and repeated when the command ended
    /// without a sign-in file.
    inside: Option<(&'static str, &'static str)>,
    /// What the user has to do in the no-browser way only (the generic
    /// "signing in with a code" line does not say it). Printed before the
    /// command runs, when the by-code plan is taken.
    device_inside: Option<(&'static str, &'static str)>,
}

/// Names and runtimes come from the one tool table
/// (`aliases::LOGIN_TOOLS`); only how each program is started lives here.
const TOOLS: [Tool; 5] = [
    Tool {
        name: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[0].1,
        runtime: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[0].0,
        args: &["-c", "cli_auth_credentials_store=file", "login"],
        device_args: Some(&[
            "-c",
            "cli_auth_credentials_store=file",
            "login",
            "--device-auth",
        ]),
        logout_args: &["-c", "cli_auth_credentials_store=file", "logout"],
        inside: None,
        device_inside: None,
    },
    Tool {
        name: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[1].1,
        runtime: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[1].0,
        args: &["login"],
        device_args: None,
        logout_args: &["logout"],
        inside: Some((
            "Sign in once for wefton: this stores credentials in wefton's own folder; your own terminal sign-in stays as it is.",
            "請為 wefton 登入一次：憑證會存入 wefton 自己的資料夾；您自己終端機的登入維持不變。",
        )),
        device_inside: None,
    },
    Tool {
        name: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[2].1,
        runtime: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[2].0,
        args: &["login"],
        device_args: Some(&["login", "--device-auth"]),
        logout_args: &["logout"],
        inside: None,
        device_inside: None,
    },
    Tool {
        name: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[3].1,
        runtime: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[3].0,
        args: &["login"],
        device_args: Some(&["login", "--device-code"]),
        logout_args: &["logout"],
        inside: Some((
            "wefton's sandbox cannot use the system credential store: when `copilot login` asks, approve plain-text storage in `<data>/logins/github.copilot/config.json`.",
            "wefton 的沙箱無法使用系統金鑰存放區：當 `copilot login` 詢問時，請同意以純文字存入 `<data>/logins/github.copilot/config.json`。",
        )),
        device_inside: None,
    },
    Tool {
        name: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[4].1,
        runtime: wefton_contracts::runtime_list::aliases::LOGIN_TOOLS[4].0,
        // Always the link and the pasted code: this sign-in runs with a home
        // folder of its own, where a browser would start as a new one. Stdin
        // stays the person's terminal, so the paste reaches the program.
        args: &["login", "--no-browser"],
        device_args: Some(&["login", "--no-browser"]),
        logout_args: &["logout"],
        device_inside: None,
        inside: Some((
            "Open the printed link on a machine with a browser, then paste the code back here.",
            "請在有瀏覽器的電腦上開啟顯示的連結，再把代碼貼回這裡。",
        )),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    NotInstalled,
    PresentNotChecked,
    CheckedNotSignedIn,
    SignedIn,
    Works,
    NotProvenYet,
}

impl State {
    fn code(self) -> &'static str {
        match self {
            State::NotInstalled => "not_installed",
            State::PresentNotChecked => "present_not_checked",
            State::CheckedNotSignedIn => "checked_not_signed_in",
            State::SignedIn => "signed_in",
            State::Works => "works",
            State::NotProvenYet => "not_proven_yet",
        }
    }
    fn text(self) -> &'static str {
        match self {
            State::NotInstalled => pick("not installed", "未安裝"),
            State::PresentNotChecked => pick("there, not checked", "已安裝，尚未檢查"),
            State::CheckedNotSignedIn => pick("checked, not signed in", "已檢查，尚未登入"),
            State::SignedIn => pick("signed in", "已登入"),
            State::Works => pick("works", "可用"),
            State::NotProvenYet => pick("not proven yet", "尚未驗證可用"),
        }
    }
}

fn state_of(tool: &Tool, installed: bool, signed_in: bool) -> State {
    state_of_with_proof(tool, installed, signed_in, false)
}

fn state_of_with_proof(
    tool: &Tool,
    installed: bool,
    signed_in: bool,
    has_good_turn: bool,
) -> State {
    if !installed {
        State::NotInstalled
    } else if tool.runtime == "google.agy" {
        if has_good_turn {
            State::Works
        } else {
            State::NotProvenYet
        }
    } else if signed_in {
        State::SignedIn
    } else {
        State::CheckedNotSignedIn
    }
}

use crate::app_entry::readiness::{self, Need};

/// Whether a fetched copy of this runtime is placed in the data dir
/// (any version for this platform), checked or not.
fn fetched_present(data_dir: &Path, runtime: &str) -> bool {
    crate::app_entry::n01_setup::newest_present_fetched(data_dir, runtime).is_some()
}

struct CheckedProgram {
    pin: host_pin::PinnedBinary,
    review: host_probe::ReviewedProgram,
    admitted: bool,
}

/// Locate candidates only. The work resolver owns the decision, including
/// locally verified installs whose evidence is bound to this machine.
fn checked_program(data: &Path, tool: &Tool) -> Result<Option<CheckedProgram>, &'static str> {
    use crate::app_entry::{n01_setup, runtime_launch};
    use wefton_contracts::runtime_list::LIST_REJECTED;
    use wefton_contracts::runtime_list::resolve::Target;
    if !data.is_dir() {
        return Ok(None);
    }
    let state = crate::web_fetch::open_state_ports(data).map_err(|_| LIST_REJECTED)?;
    let inputs =
        runtime_fetch::RuntimeListInputs::production(std::sync::Arc::new(runtime_fetch::NoFetch));
    let now = std::time::SystemTime::now();
    let list = runtime_fetch::refresh_list_at_readonly(&inputs, state.as_ref(), now);
    let document = list.current(now).map_err(|error| error.reason)?;
    let id = tool.runtime;
    let target = Target {
        runtime_id: id,
        os: inputs.os,
        arch: inputs.arch,
    };
    let registered = wefton_host_state::platform_scope::platform_scope(data)
        .ok()
        .and_then(|scope| {
            runtime_launch::resolve_admitted_from_list(
                state.as_ref(),
                &scope.data_dir_identity,
                &inputs,
                id,
                document,
            )
            .ok()
        });
    let mut candidates = Vec::new();
    if let Some(identity) = &registered
        && let Ok(path) = runtime_launch::registered_path(state.as_ref(), identity)
    {
        candidates.push((path, None, true));
    }
    let fetched = data.join("runtimes/fetched");
    let mut dirs = n01_setup::fetched_version_dirs(&fetched, id);
    dirs.sort_by(|a, b| wefton_contracts::runtime_list::resolve::compare_for(id, &b.0, &a.0));
    for (version, dir) in dirs {
        if let Some(receipt) = n01_setup::receipt_in(&fetched, &dir, id, &version)
            && let Some(executable) = receipt.executable
            && let Some(path) = n01_setup::fetched_executable_path(&dir, &executable)
        {
            candidates.push((path, Some(version), false));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    for (path, expected, admitted) in candidates {
        let Some(path) = host_pin::resolve_link(&path) else {
            continue;
        };
        let Ok(pin) = host_pin::pin_with_deadline(&path, deadline) else {
            continue;
        };
        let Ok(review) = host_probe::reviewed_program(
            &list,
            std::time::SystemTime::now(),
            &target,
            &pin,
            registered.as_ref().filter(|_| admitted),
            Some(deadline),
        ) else {
            continue;
        };
        if expected.is_some_and(|v| v != review.version) {
            continue;
        }
        return Ok(Some(CheckedProgram {
            pin,
            review,
            admitted,
        }));
    }
    Ok(None)
}

/// Facts for one rendering. Never reuse a display check for a start.
pub(crate) struct Observation {
    pub(crate) need: Need,
    pub(crate) version: Option<String>,
    pub(crate) admitted: bool,
    state: State,
    last_good: Option<String>,
}

impl Observation {
    pub(crate) fn state(&self) -> &'static str {
        self.state.code()
    }
}

pub(crate) fn observe(data: &Path, id: &str) -> Observation {
    let tool = TOOLS
        .iter()
        .find(|tool| tool.runtime == id)
        .expect("known login tool");
    let program = checked_program(data, tool);
    let invalid_list = program.is_err();
    let program = program.ok().flatten();
    let admitted = program.as_ref().is_some_and(|p| p.admitted);
    let version = program
        .as_ref()
        .map(|p| p.review.version.clone())
        .or_else(|| crate::app_entry::n01_setup::newest_present_fetched(data, id));
    let present = version.is_some()
        || super::app_entry::platform_check::registered_executable_present(data, id);
    let last_good = (id == "google.agy" && admitted)
        .then(|| crate::app_entry::platform_check::last_good_turn_time(data, id))
        .flatten();
    let signed = runtime_login_present(data, id) || last_good.is_some();
    let need = if invalid_list && present {
        Need::Refresh(id.into())
    } else {
        readiness::vendor_step(
            id,
            present,
            program.is_some(),
            signed,
            admitted && data.join("context.json").is_file(),
        )
    };
    let state = match need {
        Need::Missing(_) => State::NotInstalled,
        Need::Login(_) => State::CheckedNotSignedIn,
        Need::Unchecked(_) | Need::Refresh(_) => State::PresentNotChecked,
        Need::Ready if id == "google.agy" && last_good.is_some() => State::Works,
        Need::Ready if id == "google.agy" => State::NotProvenYet,
        _ => State::SignedIn,
    };
    Observation {
        need,
        version,
        admitted,
        state,
        last_good,
    }
}

fn refusal(reason: &str, message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.into()))].into(),
    }
}

/// Hold the installed program's shared lock for a sign-in: the one lock
/// the login entry takes, busy with the true sentence naming the login
/// to run again.
#[cfg(target_os = "linux")]
pub(crate) fn sign_in_start_guard(
    data_dir: &std::path::Path,
    runtime: &str,
    binary_digest: &str,
    tool: &str,
) -> Result<wefton_isolation_backends::run_lease_sync::StartGuard, WeftonError> {
    use wefton_isolation_backends::run_lease_sync::{InstalledStart, start_installed};
    let install =
        wefton_host_state::run_locks::install_for_digest(binary_digest).ok_or_else(|| {
            refusal(
                "login_unverified",
                "the sign-in binary is not verified / 登入程式未通過驗證".into(),
            )
        })?;
    start_installed(&InstalledStart {
        data_dir: data_dir.to_path_buf(),
        runtime: runtime.to_owned(),
        install: install.clone(),
    })
    .map_err(|_| {
        wefton_host_state::run_locks::install_busy_sentence(
            runtime,
            &install,
            wefton_host_state::run_locks::BusySide::SharedTaker,
            &wefton_foundation::next_command::PrintedCommand::wefton(&["login"])
                .arg(tool)
                .to_string(),
        )
    })
}

fn io_failure(error: std::io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("login: {error}"),
        details: Default::default(),
    }
}

/// One row per chosen vendor: the tool, its sign-in state, and its
/// own next command. Shared by the piped and terminal renderings; only
/// the terminal names vendors that were never fetched.
#[allow(clippy::type_complexity)]
fn vendor_rows(
    context: &GlobalContext,
    show_unfetched: bool,
) -> Vec<(&'static Tool, State, bool, Option<String>, Option<String>)> {
    let data_dir = &context.data_dir;
    let mut rows = Vec::new();
    for tool in &TOOLS {
        // The terminal names every vendor, fetched or not, so the person
        // sees what to choose before signing in; piped and JSON output
        // keep omitting what was never fetched.
        if !show_unfetched && !readiness::present(data_dir, tool.runtime) {
            continue;
        }
        let vendor = observe(data_dir, tool.runtime);
        let answer = readiness::assess(context, Some(vendor.need));
        rows.push((
            tool,
            vendor.state,
            vendor.admitted,
            Some(answer.command),
            vendor.last_good,
        ));
    }
    rows
}

#[allow(clippy::type_complexity)]
fn write_vendor_rows(
    data_dir: &Path,
    rows: &[(&'static Tool, State, bool, Option<String>, Option<String>)],
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    for (tool, state, _, next, last_good) in rows {
        let next = next
            .as_deref()
            .map_or(String::new(), |next| format!("  →  {next}"));
        let label = match (state, last_good) {
            (State::Works, Some(at)) => format!(
                "{} ({})",
                state.text(),
                pick(
                    &format!("last good turn {at}"),
                    &format!("上次成功回合 {at}")
                )
            ),
            _ => state.text().to_owned(),
        };
        let note = if matches!(state, State::CheckedNotSignedIn) {
            pick(
                " (sign in once for wefton; your own terminal sign-in stays as it is)",
                "（請為 wefton 登入一次；您自己終端機的登入維持不變）",
            )
        } else {
            ""
        };
        #[cfg(target_os = "linux")]
        let (rights_note, attention_note) = {
            let rights =
                wefton_isolation_backends::login_holder::check_rights(data_dir, tool.runtime)
                    .err()
                    .map_or(String::new(), |e| format!(" [{}]", e.message()));
            let attention =
                wefton_isolation_backends::login_holder::holder_status(data_dir, tool.runtime)
                    .attention
                    .map_or(String::new(), |msg| format!(" [{msg}]"));
            (rights, attention)
        };
        #[cfg(not(target_os = "linux"))]
        let (rights_note, attention_note) = (String::new(), String::new());
        writeln!(
            out,
            "{:8} {label}{note}{next}{rights_note}{attention_note}",
            tool.name
        )
        .map_err(io_failure)?;
    }
    writeln!(
            out,
            "{}",
            pick(
                "\"signed in\" means a sign-in file is present in wefton's data folder; it is not checked with the vendor.",
                "「已登入」表示 wefton 資料夾中有登入檔案；並未向廠商查驗。",
            )
        )
        .map_err(io_failure)
}

fn status(
    context: &GlobalContext,
    json: bool,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // Every chosen vendor with its state first, then the one next step.
    let data_dir = &context.data_dir;
    let terminal = readiness::terminal(json);
    let rows = vendor_rows(context, terminal);
    if terminal {
        write_vendor_rows(&context.data_dir, &rows, out)?;
        let answer = readiness::assess(context, None);
        writeln!(out, "{}", answer.screen(&wefton_cli::ui_text::lang())).map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    if json {
        let tools: Vec<serde_json::Value> = rows
            .iter()
            .map(|(tool, state, admitted, next, last_good)| {
                let mut row = serde_json::json!({
                    "tool": tool.name,
                    "runtime": tool.runtime,
                    "state": state.code(),
                    "admitted": admitted,
                    "next": next,
                });
                if let Some(at) = last_good {
                    row["lastGoodTurn"] = at.clone().into();
                }
                #[cfg(target_os = "linux")]
                {
                    let status = wefton_isolation_backends::login_holder::holder_status(
                        data_dir,
                        tool.runtime,
                    );
                    row["loginState"] = status.state.as_str().into();
                    row["way"] = status.way.into();
                    row["holderChanged"] = status.changed.into();
                    row["holderEnds"] = status.ends.into();
                    row["holder"] = status.holder.into();
                    row["holderSince"] = status.since.into();
                    if let Some(err) = status.rights_error {
                        row["rightsError"] = err.into();
                    }
                    if let Some(msg) = status.attention {
                        row["attention"] = msg.into();
                    }
                }
                row
            })
            .collect();
        let summary = readiness::assess(context, None);
        writeln!(out, "{}", serde_json::json!({"ok": true, "tools": tools, "ready":summary.ready(), "next":summary.command})).map_err(io_failure)?;
    } else {
        write_vendor_rows(&context.data_dir, &rows, out)?;
    }
    Ok(ExitCode::Success)
}

/// Whether this machine has no browser to open, so a sign-in by code is the way.
fn headless(env: &dyn Fn(&str) -> bool) -> bool {
    env("SSH_CONNECTION") || env("WSL_DISTRO_NAME") || !(env("DISPLAY") || env("WAYLAND_DISPLAY"))
}

#[derive(Debug, PartialEq, Eq)]
struct Plan {
    program: PathBuf,
    args: &'static [&'static str],
    by_code: bool,
}

/// What `login <tool>` may do; nothing is started when this refuses.
/// For a program that may be CHECKED rather than
/// admitted (see [`checked_program`]). A present program whose bytes
/// do not prove gets no sign-in and names the fetch that replaces it;
/// no program at all names the fetch that gets one. Admission is
/// never the next step from here, so sign-in cannot circle with it.
fn plan_present(
    tool: &Tool,
    agent: bool,
    program: Option<PathBuf>,
    present: bool,
    terminal: bool,
    headless: bool,
    data: Option<&Path>,
) -> Result<Plan, WeftonError> {
    let name = tool.name;
    let login = readiness::decide(Need::Login(tool.runtime.into()), None)
        .with_dir(data)
        .command;
    if agent {
        return Err(refusal(
            "login_human_only",
            format!(
                "an agent cannot sign in; ask the person to run `{login}` in their own terminal / 代理不能登入；請本人在自己的終端機執行 `{login}`"
            ),
        ));
    }
    let Some(program) = program else {
        let fetch = readiness::decide(Need::Missing(tool.runtime.into()), None)
            .with_dir(data)
            .command;
        return Err(if present {
            refusal(
                "login_unverified",
                format!(
                    "{name} is there but not checked: its bytes do not match a reviewed release, so nothing was started. Run `{fetch}` / {name} 已存在但未通過檢查：位元組與已審核版本不符，尚未啟動任何程式。請先執行 `{fetch}`"
                ),
            )
        } else {
            refusal(
                "login_not_admitted",
                format!(
                    "{name} is not installed yet: run `{fetch}` first / 尚未安裝 {name}；請先執行 `{fetch}`"
                ),
            )
        });
    };
    if !terminal {
        return Err(refusal(
            "login_needs_terminal",
            format!(
                "sign-in needs a terminal and nothing was started; run `{login}` there yourself / 登入需要終端機，尚未啟動任何程式；請自行在終端機執行 `{login}`"
            ),
        ));
    }
    let by_code = headless && tool.device_args.is_some();
    Ok(Plan {
        program,
        args: if by_code {
            tool.device_args.unwrap_or(tool.args)
        } else {
            tool.args
        },
        by_code,
    })
}

#[derive(Debug)]
enum Ran {
    Ended(ExitStatus),
    TimedOut,
    Interrupted,
}

/// Set when the person presses Ctrl+C or the process is asked to end.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

extern "C" fn note_interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// While this lives, Ctrl+C is noted and does not end wefton before the tool is cleaned up.
/// The tool starts with the default handling and gets the same Ctrl+C from the terminal.
struct NoteInterrupts {
    before: [(libc::c_int, libc::sighandler_t); 2],
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl NoteInterrupts {
    #[allow(unsafe_code)]
    fn start() -> Self {
        let guard = INTERRUPT_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        INTERRUPTED.store(false, Ordering::SeqCst);
        let handler = note_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        let before = [libc::SIGINT, libc::SIGTERM]
            .map(|signal| (signal, unsafe { libc::signal(signal, handler) }));
        Self {
            before,
            _guard: guard,
        }
    }
}

impl Drop for NoteInterrupts {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        for (signal, handler) in self.before {
            // SAFETY: puts back exactly what was there.
            unsafe { libc::signal(signal, handler) };
        }
    }
}

/// Points the vendor program at `<data_dir>/logins/<vendor>/` through the
/// one host-start function, so the person's own sign-in is never read
/// or replaced. A payload wefton already prepared for this exact
/// version and binary (Grok's `runtime/`, Copilot's package cache) is
/// linked into the own home, so the sign-in reuses it instead of
/// unpacking a second copy.
#[cfg(target_os = "linux")]
fn own_sign_in_place(
    command: &mut Command,
    runtime: &str,
    data_dir: &Path,
    version: &str,
    binary_identity: &str,
) -> std::io::Result<()> {
    let prepared = wefton_execution_ports::person_login::prepare_vendor_host_env(
        runtime,
        data_dir,
        wefton_execution_ports::person_login::VendorHomeNeed::OwnSignIn,
    )?;
    for key in &prepared.remove {
        command.env_remove(key);
    }
    for (key, value) in &prepared.env {
        command.env(key, value);
    }
    if let Some(home) = prepared.env.get("HOME") {
        let _ = wefton_isolation_backends::runtime_prepared::link_ready_payload(
            data_dir,
            runtime,
            version,
            binary_identity,
            Path::new(home),
        );
    }
    Ok(())
}

/// Ends the sign-in and its registered descendants, including orphans.
fn end_sign_in(child: &mut wefton_process::reap::Waited, registry: &TreeRegistry) {
    let _ = registry.end(
        child,
        &TreeEndOptions {
            prior: &Default::default(),
            cgroup: None,
            mode: TreeEndMode::Kill,
            reap_root: true,
            deadline: Instant::now() + Duration::from_secs(5),
            proc_root: None,
        },
    );
}

/// Runs the sign-in attached to this terminal. When the time is over, or after Ctrl+C, the
/// program and everything it started is killed.
fn run_attached(command: &mut Command, timeout: Duration) -> std::io::Result<Ran> {
    let _interrupts = NoteInterrupts::start();
    // The sign-in runs on the host itself: the same death signal as a
    // sandbox, so a killed `wefton login` never leaves the tool behind.
    wefton_process::die_with_parent::arm(command);
    let mut child =
        wefton_foundation::spawn_gate::exclusive(|| wefton_process::reap::Waited::spawn(command))?;
    let deadline = Instant::now() + timeout;
    // Everything the tool starts is watched from spawn, so the end below
    // reaches it even after its parent is gone.
    let registry = TreeRegistry::watch(child.id_for_words());
    let mut interrupted_at = None;
    loop {
        if INTERRUPTED.load(Ordering::SeqCst) {
            interrupted_at.get_or_insert_with(Instant::now);
        }
        if let Some(status) = child.try_wait()? {
            if interrupted_at.is_some() {
                end_sign_in(&mut child, &registry);
                return Ok(Ran::Interrupted);
            }
            return Ok(Ran::Ended(status));
        }
        // A short grace lets the tool leave on its own after Ctrl+C.
        let gave_up =
            interrupted_at.is_some_and(|at: Instant| at.elapsed() > Duration::from_secs(2));
        if gave_up || Instant::now() >= deadline {
            end_sign_in(&mut child, &registry);
            return Ok(if gave_up {
                Ran::Interrupted
            } else {
                Ran::TimedOut
            });
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "linux")]
fn launch_program(_path: &Path, pin: &crate::app_entry::host_pin::PinnedBinary) -> PathBuf {
    PathBuf::from(pin.launch())
}

fn sign_in(
    tool: &Tool,
    context: &GlobalContext,
    timeout: Duration,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // A person, or an unbound agent at the person's terminal. One detector says what is a
    // sandbox or a session bound to an agent, whichever variable binds it.
    if let Some(cause) = crate::red_list_command::detect_sandbox_or_worker_mode(context) {
        let cause_zh = wefton_cli::cli_context::localize_sandbox_finding(&cause);
        let login = readiness::decide(Need::Login(tool.runtime.into()), None)
            .in_context(context)
            .command;
        return Err(refusal(
            "login_human_only",
            format!(
                "sign-in cannot run in this sandbox ({cause}); run `{login}` yourself in a terminal outside the sandbox / 無法在此沙盒中登入（{cause_zh}）；請本人在沙盒外的終端機執行 `{login}`"
            ),
        ));
    }
    // Who may sign in is the one person question; a missing or invalid
    // claim still reaches the terminal check below, because on this one
    // command the terminal itself proves the person. Anything the
    // person check actively refuses (MCP, a channel, a bound agent, an
    // agent claim) cannot sign in.
    let agent = !matches!(
        wefton_cli::person::admit_person(
            context.actor.as_deref(),
            context.data_source == "worker-cli",
        ),
        Ok(_)
            | Err(wefton_cli::person::PersonRefused::MissingClaim
                | wefton_cli::person::PersonRefused::InvalidClaim,)
    );
    let checked = checked_program(&context.data_dir, tool).map_err(|reason| {
        let answer =
            readiness::decide(Need::Refresh(tool.runtime.into()), None).in_context(context);
        refusal(reason, answer.screen(&wefton_cli::ui_text::lang()))
    })?;
    let present = checked.is_some()
        || fetched_present(&context.data_dir, tool.runtime)
        || crate::app_entry::platform_check::registered_executable_present(
            &context.data_dir,
            tool.runtime,
        );
    let program = checked
        .as_ref()
        .map(|program| program.pin.path().to_owned());
    let plan = plan_present(
        tool,
        agent,
        program,
        present,
        std::io::IsTerminal::is_terminal(&std::io::stdin())
            && std::io::IsTerminal::is_terminal(&std::io::stdout()),
        headless(&|name| std::env::var_os(name).is_some_and(|value| !value.is_empty())),
        (context.data_source == "flag").then_some(&context.data_dir),
    )?;
    // One lock per (data_dir, runtime) inside `<data_dir>/locks/`.
    #[cfg(target_os = "linux")]
    let sign_in_hold = {
        wefton_isolation_backends::login_holder::ensure_private_dir(
            &context.data_dir,
            tool.runtime,
        )
        .map_err(|err| refusal(err.reason, err.message()))?;
        wefton_isolation_backends::login_holder::hold_for_sign_in(&context.data_dir, tool.runtime)
            .map_err(|reason| {
                crate::n01_session_command::failure(
                    ErrorCode::Conflict,
                    "a turn is using this sign-in; sign in when it has ended / 有回合正在使用這個登入，請在它結束後再登入",
                    &reason,
                )
            })?
    };
    #[cfg(not(target_os = "linux"))]
    let _lock = {
        let home = std::env::var_os("HOME");
        let pin = if home.is_none() {
            Some(wefton_storage::st_must_exist::pin_data_dir(
                &context.data_dir,
            )?)
        } else {
            None
        };
        let locks = login_lock_dir(&context.data_dir, home);
        lock(&locks, tool, pin.as_ref())?
    };
    let way = if plan.by_code {
        pick(
            "Signing in with a code (no browser on this machine).",
            "以代碼登入（此電腦沒有瀏覽器）。",
        )
    } else {
        pick("Starting the tool's own sign-in.", "啟動工具本身的登入。")
    };
    writeln!(out, "{way}").map_err(io_failure)?;
    // The tool runs with a home of wefton's own and never opens a
    // browser itself: the person opens the printed link by hand (a
    // localhost callback answers in the person's own browser too).
    writeln!(
        out,
        "{}",
        pick(
            "If the tool prints a link, open this link in your browser.",
            "如果工具顯示連結，請在您的瀏覽器中開啟這個連結。",
        )
    )
    .map_err(io_failure)?;
    if let Some((en, zh)) = tool.inside {
        writeln!(out, "{}", pick(en, zh)).map_err(io_failure)?;
    }
    if plan.by_code
        && let Some((en, zh)) = tool.device_inside
    {
        writeln!(out, "{}", pick(en, zh)).map_err(io_failure)?;
    }
    out.flush().map_err(io_failure)?;
    // The sign-in starts the installed program, so it holds the install's
    // shared lock like a turn until the tool has ended; an uninstall, fetch
    // or remove waits it out instead of pulling the install away.
    let checked = checked.expect("a planned sign-in has a pinned program");
    let pin = &checked.pin;
    let _start_guard = sign_in_start_guard(&context.data_dir, tool.runtime, pin.hash(), tool.name)?;
    if pin.rehash().as_deref() != Ok(pin.hash()) || !checked.review.unchanged() {
        let answer =
            readiness::decide(Need::Rejected(tool.runtime.into()), None).in_context(context);
        return Err(refusal(
            "login_unverified",
            answer.screen(&wefton_cli::ui_text::lang()),
        ));
    }
    #[cfg(target_os = "linux")]
    let program = launch_program(&plan.program, pin);
    #[cfg(not(target_os = "linux"))]
    let program = &plan.program;
    let mut command = Command::new(program);
    command.args(plan.args).env_remove("META_API_KEY");
    // Point the vendor CLI strictly at `<data_dir>/logins/<vendor>/` so the
    // person's own terminal sign-in is never touched.
    #[cfg(target_os = "linux")]
    own_sign_in_place(
        &mut command,
        tool.runtime,
        &context.data_dir,
        &checked.review.version,
        pin.hash(),
    )
    .map_err(io_failure)?;
    #[cfg(target_os = "linux")]
    let before_fp = hardened_before_fp(sign_in_hold.as_ref(), &context.data_dir, tool.runtime)?;
    let ran = run_attached(&mut command, timeout).map_err(io_failure)?;
    #[cfg(target_os = "linux")]
    if let Err(err) = wefton_isolation_backends::login_holder::harden_login_permissions(
        &context.data_dir,
        tool.runtime,
    ) {
        return Err(refusal(err.reason, err.message()));
    }
    #[cfg(target_os = "linux")]
    let after_fp = sign_in_hold
        .as_ref()
        .and_then(|hold| hold.holder_fingerprint());
    let signed_now = runtime_login_present(&context.data_dir, tool.runtime);
    #[cfg(target_os = "linux")]
    let store_changed = after_fp.is_some() && after_fp != before_fp;
    #[cfg(not(target_os = "linux"))]
    let store_changed = true;
    #[cfg(target_os = "linux")]
    if matches!(&ran, Ran::Ended(status) if status.success()) && signed_now && store_changed {
        clear_sign_in_refused(&context.data_dir, tool.runtime);
        if let Some(hold) = &sign_in_hold {
            hold.finish_sign_in(&context.data_dir);
        }
        drop(sign_in_hold);
        drop(_start_guard);
        crate::n01_commands::setup_real::refresh_models(context, tool.runtime, true);
    }
    let code = report(
        tool,
        &ran,
        signed_now,
        store_changed,
        out,
        (context.data_source == "flag").then_some(&context.data_dir),
    )?;
    // A good Codex sign-in lands in wefton's own place, so a pair an old
    // setup recorded outside it is stale: take it out with the one line.
    #[cfg(target_os = "linux")]
    if tool.runtime == "openai.codex"
        && crate::app_entry::current_policy::strip_stale_codex_pair_file(&context.data_dir)
    {
        writeln!(
            out,
            "{}",
            crate::app_entry::current_policy::stale_codex_pair_line()
        )
        .map_err(io_failure)?;
    }
    if !checked.admitted || readiness::terminal(false) {
        // Admission finishes at the end of a good login: this one
        // command runs it, now that the sign-in can be confirmed.
        let need = readiness::vendor_step(
            tool.runtime,
            true,
            true,
            signed_now,
            checked.admitted && context.data_dir.join("context.json").is_file(),
        );
        let answer = readiness::assess(context, Some(need));
        writeln!(out, "{}", answer.after_step(&wefton_cli::ui_text::lang())).map_err(io_failure)?;
    }
    Ok(code)
}

/// Fingerprint the holder AFTER putting the rights right: a holder with
/// too-wide rights reads as none, which would make a no-op sign-in look
/// new and drop the recovery files.
#[cfg(target_os = "linux")]
fn hardened_before_fp(
    sign_in_hold: Option<&wefton_isolation_backends::login_holder::SignInHold>,
    data_dir: &Path,
    runtime: &str,
) -> Result<Option<String>, WeftonError> {
    if let Err(err) =
        wefton_isolation_backends::login_holder::harden_login_permissions(data_dir, runtime)
    {
        return Err(refusal(err.reason, err.message()));
    }
    Ok(sign_in_hold.and_then(|hold| hold.holder_fingerprint()))
}

#[cfg(target_os = "linux")]
fn clear_sign_in_refused(data_dir: &Path, runtime: &str) {
    use wefton_state_ports::store::StorePort;
    if let Ok(store) = crate::app_entry::n01_status::open_store(data_dir, data_dir.to_path_buf())
        && let Ok(Some(row)) = store.get("sign-in-refused", runtime)
    {
        let _ = store.delete("sign-in-refused", runtime, Some(row.version));
    }
}

fn sign_out(
    tool: &Tool,
    context: &GlobalContext,
    timeout: Duration,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let logout_cmd = wefton_foundation::next_command::PrintedCommand::wefton(&["login", "logout"])
        .arg(tool.name)
        .to_string();
    if let Some(cause) = crate::red_list_command::detect_sandbox_or_worker_mode(context) {
        let cause_zh = wefton_cli::cli_context::localize_sandbox_finding(&cause);
        return Err(refusal(
            "login_human_only",
            format!(
                "sign-out cannot run in this sandbox ({cause}); run `{logout_cmd}` yourself outside the sandbox / 無法在此沙盒中登出（{cause_zh}）；請本人在沙盒外執行 `{logout_cmd}`"
            ),
        ));
    }
    if wefton_cli::person::admit_person(
        Some(context.actor.as_deref().unwrap_or("human:local")),
        context.data_source == "worker-cli",
    )
    .is_err()
    {
        return Err(refusal(
            "login_human_only",
            format!(
                "an agent cannot sign out; ask the person to run `{logout_cmd}` / 代理不能登出；請本人執行 `{logout_cmd}`"
            ),
        ));
    }
    let checked = checked_program(&context.data_dir, tool).map_err(|reason| {
        let answer =
            readiness::decide(Need::Refresh(tool.runtime.into()), None).in_context(context);
        refusal(reason, answer.screen(&wefton_cli::ui_text::lang()))
    })?;
    #[cfg(target_os = "linux")]
    let sign_in_hold = wefton_isolation_backends::login_holder::hold_for_sign_in(
        &context.data_dir,
        tool.runtime,
    )
    .map_err(|reason| {
        crate::n01_session_command::failure(
            ErrorCode::Conflict,
            "a turn is using this sign-in; sign out when it has ended / 有回合正在使用這個登入，請在它結束後再登出",
            &reason,
        )
    })?;
    let Some(checked) = checked else {
        #[cfg(target_os = "linux")]
        {
            let files = wefton_execution_ports::person_login::wefton_login_files(
                tool.runtime,
                &context.data_dir,
            );
            let mut removed = false;
            for file in files {
                if std::fs::remove_file(&file).is_ok() {
                    removed = true;
                }
            }
            if removed {
                if let Some(hold) = &sign_in_hold {
                    hold.finish_sign_out();
                }
                clear_sign_in_refused(&context.data_dir, tool.runtime);
                writeln!(
                    out,
                    "{}: {}",
                    tool.name,
                    pick("signed out of wefton", "已登出 wefton")
                )
                .map_err(io_failure)?;
                return Ok(ExitCode::Success);
            }
        }
        return Err(refusal(
            "login_not_admitted",
            format!(
                "{} is not installed/checked for wefton / 尚未安裝或核准 {}",
                tool.name, tool.name
            ),
        ));
    };
    let pin = &checked.pin;
    let _start_guard = sign_in_start_guard(&context.data_dir, tool.runtime, pin.hash(), tool.name)?;
    #[cfg(target_os = "linux")]
    let program = launch_program(pin.path(), pin);
    #[cfg(not(target_os = "linux"))]
    let program = pin.path();
    let mut command = Command::new(program);
    command.args(tool.logout_args).env_remove("META_API_KEY");
    #[cfg(target_os = "linux")]
    own_sign_in_place(
        &mut command,
        tool.runtime,
        &context.data_dir,
        &checked.review.version,
        pin.hash(),
    )
    .map_err(io_failure)?;
    let ran = run_attached(&mut command, timeout).map_err(io_failure)?;
    match ran {
        Ran::Ended(status) if status.success() => {
            #[cfg(target_os = "linux")]
            if let Some(hold) = &sign_in_hold {
                let primary_gone = wefton_execution_ports::person_login::wefton_login_primary_file(
                    tool.runtime,
                    &context.data_dir,
                )
                .is_some_and(|p| {
                    std::fs::symlink_metadata(p)
                        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                });
                if primary_gone {
                    hold.finish_sign_out();
                    clear_sign_in_refused(&context.data_dir, tool.runtime);
                }
            }
            writeln!(
                out,
                "{}: {}",
                tool.name,
                pick("signed out of wefton", "已登出 wefton")
            )
            .map_err(io_failure)?;
            Ok(ExitCode::Success)
        }
        Ran::Interrupted => Err(refusal(
            "login_interrupted",
            format!(
                "the sign-out was interrupted; run `{logout_cmd}` again / 登出已中斷；請重新執行 `{logout_cmd}`"
            ),
        )),
        Ran::TimedOut => Err(refusal(
            "login_timed_out",
            format!(
                "the sign-out timed out; run `{logout_cmd}` again / 登出逾時；請重新執行 `{logout_cmd}`"
            ),
        )),
        Ran::Ended(_) => Err(refusal(
            "logout_failed",
            format!(
                "the sign-out command failed for {} / {} 的登出指令失敗",
                tool.name, tool.name
            ),
        )),
    }
}

/// What is true after the sign-in command ended. Its exit code alone is not "signed in".
fn report(
    tool: &Tool,
    ran: &Ran,
    signed_in: bool,
    store_changed: bool,
    out: &mut dyn Write,
    data: Option<&Path>,
) -> Result<ExitCode, WeftonError> {
    let name = tool.name;
    let login = readiness::decide(Need::Login(tool.runtime.into()), None)
        .with_dir(data)
        .command;
    let ended_ok = matches!(ran, Ran::Ended(status) if status.success());
    if matches!(ran, Ran::Interrupted) {
        return Err(refusal(
            "login_interrupted",
            format!(
                "the sign-in was interrupted and stopped; run `{login}` again / 登入已中斷並停止；請重新執行 `{login}`"
            ),
        ));
    }
    if matches!(ran, Ran::TimedOut) {
        return Err(refusal(
            "login_timed_out",
            format!(
                "the sign-in did not finish in time and was stopped; run `{login}` again / 登入逾時，已停止；請重新執行 `{login}`"
            ),
        ));
    }
    if ended_ok && signed_in && !store_changed {
        return Err(refusal(
            "login_nothing_changed",
            format!(
                "nothing changed in wefton's {name} sign-in store; existing sign-in and recovery files were kept, run `{login}` again / wefton 的 {name} 登入存放區沒有變更；現有登入與復原檔案已原樣保留，請重新執行 `{login}`"
            ),
        ));
    }
    let state = state_of(tool, true, signed_in);
    if state == State::SignedIn && ended_ok {
        writeln!(out, "{name}: {}", state.text()).map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    if state == State::NotProvenYet && signed_in && ended_ok {
        writeln!(
            out,
            "{name}: {}",
            pick(
                "the sign-in command ended; not proven yet until a good turn runs",
                "登入指令已結束；在成功執行一回合前尚未驗證可用",
            )
        )
        .map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    let message = match tool.inside {
        Some((en, zh)) => format!(
            "the sign-in command ended but {name} is not signed in; run `{login}` again. {en} / 登入指令已結束，但 {name} 尚未登入；請重新執行 `{login}`。{zh}"
        ),
        None => format!(
            "the sign-in command ended but {name} is not signed in; run `{login}` again / 登入指令已結束，但 {name} 尚未登入；請重新執行 `{login}`"
        ),
    };
    Err(refusal("login_not_signed_in", message))
}

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut words = Vec::new();
    let mut json = false;
    let mut timeout = DEFAULT_TIMEOUT_SECONDS;
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            // Accepted for every system; here the person at the terminal is the confirmation.
            "--confirmed" => {}
            "--data-dir" => {
                args.next();
            }
            "--timeout" => {
                timeout = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .filter(|seconds| *seconds > 0)
                    .ok_or_else(|| usage("--timeout needs seconds / --timeout 需要秒數"))?;
            }
            other if other.starts_with("--data-dir=") => {}
            other if other.starts_with('-') => {
                return Err(usage(&format!("unknown flag {other} / 未知旗標 {other}")));
            }
            other => words.push(other),
        }
    }
    match words.as_slice() {
        ["status"] => status(context, json, out),
        ["logout", name] => match TOOLS.iter().find(|tool| tool.name == *name) {
            Some(tool) => sign_out(tool, context, Duration::from_secs(timeout), out),
            None => Err(usage(
                "usage: wefton login logout codex | muse | grok | copilot | agy / 用法：wefton login logout codex | muse | grok | copilot | agy",
            )),
        },
        [name] => match TOOLS.iter().find(|tool| tool.name == *name) {
            // A sign-in is a conversation with a person, so --json starts nothing.
            Some(tool) if json => Err(refusal(
                "login_needs_terminal",
                format!(
                    "sign-in cannot run with --json and nothing was started; run `{login}` in a terminal / 登入無法搭配 --json，尚未啟動任何程式；請在終端機執行 `{login}`",
                    login = readiness::decide(Need::Login(tool.runtime.into()), None)
                        .in_context(context)
                        .command,
                ),
            )),
            Some(tool) => sign_in(tool, context, Duration::from_secs(timeout), out),
            None => Err(usage(
                "usage: wefton login status | codex | muse | grok | copilot | agy | logout <tool> / 用法：wefton login status | codex | muse | grok | copilot | agy | logout <tool>",
            )),
        },
        _ => Err(usage(
            "usage: wefton login status | codex | muse | grok | copilot | agy | logout <tool> / 用法：wefton login status | codex | muse | grok | copilot | agy | logout <tool>",
        )),
    }
}

fn usage(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: [("reason".to_owned(), JsonValue::String("usage_error".into()))].into(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn vendor_rows_name_every_chosen_tool_with_its_state() {
        let tools: &'static [Tool; 5] = &TOOLS;
        let tool = tools.iter().next().unwrap();
        let rows = vec![
            (
                tool,
                State::CheckedNotSignedIn,
                true,
                Some("wefton login codex".to_owned()),
                None,
            ),
            (
                tool,
                State::Works,
                true,
                Some("wefton login codex".to_owned()),
                Some("2026-01-01".to_owned()),
            ),
        ];
        let mut out = Vec::new();
        write_vendor_rows(tempfile::tempdir().unwrap().path(), &rows, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("checked, not signed in"), "{text}");
        assert!(text.contains("works (last good turn 2026-01-01)"), "{text}");
        assert!(text.contains("wefton login codex"), "{text}");
        assert!(
            text.contains("\"signed in\" means a sign-in file is present"),
            "{text}"
        );
    }

    #[test]
    fn confirmed_is_accepted_before_sign_in_refusal() {
        let context = GlobalContext {
            data_dir: PathBuf::from("/nonexistent"),
            data_source: "worker-cli".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let args = ["login", "codex", "--confirmed"].map(str::to_owned);
        let error = run(&args, &context, &mut Vec::new()).unwrap_err();
        assert_eq!(reason(&error), "login_human_only");
    }
    #[test]
    fn lock_directory_is_per_data_directory() {
        let first = wefton_isolation_backends::login_holder::lock_path(
            Path::new("/tmp/data-one"),
            "openai.codex",
        );
        let second = wefton_isolation_backends::login_holder::lock_path(
            Path::new("/tmp/data-two"),
            "openai.codex",
        );
        assert_eq!(
            first,
            PathBuf::from("/tmp/data-one/locks/login-openai.codex.lock")
        );
        assert_ne!(first, second);
    }
    #[test]
    fn interrupt_handlers_do_not_overlap_between_sign_ins() {
        let first = NoteInterrupts::start();
        let (send, receive) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _second = NoteInterrupts::start();
            send.send(()).unwrap();
        });
        assert!(receive.recv_timeout(Duration::from_millis(200)).is_err());
        drop(first);
        receive.recv_timeout(Duration::from_secs(3)).unwrap();
        thread.join().unwrap();
    }
    #[test]
    fn sandbox_refusal_tells_person_to_sign_in_outside() {
        let context = GlobalContext {
            data_dir: PathBuf::from("/nonexistent"),
            data_source: "worker-cli".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let error =
            sign_in(codex(), &context, Duration::from_secs(1), &mut Vec::new()).unwrap_err();
        assert!(error.message.contains("worker-cli"), "{}", error.message);
        assert!(
            error.message.contains("outside the sandbox"),
            "{}",
            error.message
        );
        assert!(error.message.contains("沙盒外"), "{}", error.message);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn login_launch_keeps_checked_file_after_path_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tool");
        std::fs::copy("/bin/true", &path).unwrap();
        let pin = crate::app_entry::host_pin::pin(&path).unwrap();
        let replacement = dir.path().join("replacement");
        std::fs::copy("/bin/false", &replacement).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        let status = std::process::Command::new(super::launch_program(&path, &pin))
            .status()
            .unwrap();
        assert!(status.success());
        use std::os::unix::fs::PermissionsExt;
        let script = dir.path().join("script");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pin = crate::app_entry::host_pin::pin(&script).unwrap();
        std::fs::copy("/bin/false", &replacement).unwrap();
        std::fs::rename(&replacement, &script).unwrap();
        assert!(
            std::process::Command::new(super::launch_program(&script, &pin))
                .status()
                .unwrap()
                .success()
        );
    }
    use super::*;

    fn codex() -> &'static Tool {
        &TOOLS[0]
    }

    fn copilot() -> &'static Tool {
        TOOLS.iter().find(|tool| tool.name == "copilot").unwrap()
    }

    fn antigravity() -> &'static Tool {
        TOOLS
            .iter()
            .find(|tool| tool.runtime == wefton_contracts::runtime_list::aliases::AGY_CANONICAL_ID)
            .unwrap()
    }

    fn reason(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            _ => "",
        }
    }

    #[test]
    fn nothing_starts_without_a_person_an_admitted_tool_and_a_terminal() {
        let program = || Some(PathBuf::from("/opt/tool/codex"));
        for (agent, admitted, terminal, expected) in [
            (true, program(), true, "login_human_only"),
            (false, None, true, "login_not_admitted"),
            (false, program(), false, "login_needs_terminal"),
        ] {
            let refused =
                plan_present(codex(), agent, admitted, false, terminal, false, None).unwrap_err();
            assert_eq!(reason(&refused), expected);
            assert!(
                refused
                    .message
                    .contains(if expected == "login_not_admitted" {
                        "wefton setup fetch --runtime openai.codex"
                    } else {
                        "wefton login codex"
                    })
            );
        }
        let browser = plan_present(codex(), false, program(), false, true, false, None).unwrap();
        assert_eq!(
            (browser.args, browser.by_code),
            (
                &["-c", "cli_auth_credentials_store=file", "login"][..],
                false
            )
        );
        let code = plan_present(codex(), false, program(), false, true, true, None).unwrap();
        assert_eq!(
            code.args,
            [
                "-c",
                "cli_auth_credentials_store=file",
                "login",
                "--device-auth"
            ]
        );
        assert_eq!(code.program, PathBuf::from("/opt/tool/codex"));
    }

    #[test]
    fn grok_and_copilot_sign_in_with_their_real_login_commands() {
        let program = || Some(PathBuf::from("/opt/tool/tool"));
        let grok = TOOLS.iter().find(|tool| tool.name == "grok").unwrap();
        let copilot = TOOLS.iter().find(|tool| tool.name == "copilot").unwrap();
        // `grok auth login` does not exist; Copilot signs
        // in with `copilot login`, not by typing /login inside the TUI.
        // Its `inside` text is the approval prompt inside that login flow:
        // the sandbox cannot use the system credential store, so the
        // user must approve plain-text storage in config.json.
        assert!(grok.args == ["login"]);
        assert!(copilot.args == ["login"]);
        let (en, _) = copilot.inside.expect("copilot approval guidance");
        assert!(en.contains("credential store"), "{en}");
        assert!(en.contains("config.json"), "{en}");
        let browser = plan_present(grok, false, program(), false, true, false, None).unwrap();
        assert_eq!((browser.args, browser.by_code), (&["login"][..], false));
        let code = plan_present(grok, false, program(), false, true, true, None).unwrap();
        assert_eq!(code.args, ["login", "--device-auth"]);
        let browser = plan_present(copilot, false, program(), false, true, false, None).unwrap();
        assert_eq!((browser.args, browser.by_code), (&["login"][..], false));
        let code = plan_present(copilot, false, program(), false, true, true, None).unwrap();
        assert_eq!(code.args, ["login", "--device-code"]);
    }

    /// The real agy knows no variable for its folder: what it writes below
    /// its home must land in wefton's vendor folder, the person's stays.
    #[cfg(target_os = "linux")]
    #[test]
    fn agy_writes_its_sign_in_into_the_vendor_folder() {
        let data = tempfile::tempdir().unwrap();
        let vendor = data.path().join("logins/google.agy");
        for _ in 0..2 {
            let mut command = Command::new("/bin/sh");
            command.arg("-c").arg(
                "d=\"$HOME/.gemini/antigravity-cli\"; mkdir -p \"$d\" && umask 077 && \
                 printf x > \"$d/new\" && mv \"$d/new\" \"$d/antigravity-oauth-token-unified\"",
            );
            own_sign_in_place(
                &mut command,
                "google.agy",
                data.path(),
                "1.5.30",
                "test-digest",
            )
            .unwrap();
            assert!(command.status().unwrap().success());
        }
        let files =
            wefton_execution_ports::person_login::wefton_login_files("google.agy", data.path());
        assert!(files[0].starts_with(&vendor) && files[0].is_file());
        assert!(
            !std::fs::symlink_metadata(&files[0])
                .unwrap()
                .file_type()
                .is_symlink()
        );
        wefton_isolation_backends::login_holder::harden_login_permissions(
            data.path(),
            "google.agy",
        )
        .unwrap();
        // A foreign link in that place is refused, not used.
        let link = vendor.join("home/.gemini/antigravity-cli");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/tmp", &link).unwrap();
        let mut command = Command::new("/bin/true");
        assert!(
            own_sign_in_place(
                &mut command,
                "google.agy",
                data.path(),
                "1.5.30",
                "test-digest"
            )
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn agy_home_requires_existing_root_and_refuses_redirected_folder() {
        let data = tempfile::tempdir().unwrap();
        let mut command = Command::new("/bin/true");
        let missing = data.path().join("missing");
        assert!(
            own_sign_in_place(
                &mut command,
                "google.agy",
                &missing,
                "1.5.30",
                "test-digest"
            )
            .is_err()
        );
        assert!(!missing.exists());

        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), data.path().join("logins")).unwrap();
        assert!(
            own_sign_in_place(
                &mut command,
                "google.agy",
                data.path(),
                "1.5.30",
                "test-digest"
            )
            .is_err()
        );
        assert!(!outside.path().join("google.agy").exists());
    }

    #[test]
    fn agy_signs_in_by_a_pasted_code_without_a_browser() {
        // Seen in the 1.5.30 help: `login --no-browser` prints the link and
        // waits for the code; the plain `login` only opens a browser.
        let program = || Some(PathBuf::from("/opt/tool/antigravity"));
        let agy = TOOLS
            .iter()
            .find(|tool| tool.runtime == "google.agy")
            .unwrap();
        let browser = plan_present(agy, false, program(), false, true, false, None).unwrap();
        assert_eq!(browser.args, ["login", "--no-browser"]);
        let code = plan_present(agy, false, program(), false, true, true, None).unwrap();
        assert_eq!(
            (code.args, code.by_code),
            (&["login", "--no-browser"][..], true)
        );
        // The generic "signing in with a code" line does not say this
        // way: the link first, then the code pasted back into this
        // terminal (stdin stays the terminal, so the paste reaches
        // the program). Both languages say it.
        let (en, zh) = agy.inside.expect("agy names its link and code way");
        assert!(en.contains("link"), "{en}");
        assert!(en.contains("paste the code back"), "{en}");
        assert!(zh.contains("連結"), "{zh}");
        assert!(zh.contains("貼回"), "{zh}");
        for other in TOOLS.iter().filter(|tool| tool.runtime != "google.agy") {
            assert!(
                other.device_inside.is_none(),
                "{} has no reversed code way",
                other.name
            );
        }
    }

    #[test]
    fn copilot_sign_in_names_the_credential_store_and_the_file() {
        // The sandbox cannot use the system credential store, so the
        // user must approve plain-text storage when `copilot login`
        // asks. Printed before the command ...
        let (en, zh) = copilot().inside.expect("copilot prints sign-in guidance");
        assert!(en.contains("credential store"), "{en}");
        assert!(en.contains("config.json"), "{en}");
        assert!(zh.contains("config.json"), "{zh}");
        // ... and repeated when the command ended without a sign-in file.
        let ok = Ran::Ended(std::os::unix::process::ExitStatusExt::from_raw(0));
        let mut out = Vec::new();
        let refused = report(copilot(), &ok, false, true, &mut out, None).unwrap_err();
        assert_eq!(reason(&refused), "login_not_signed_in");
        assert!(
            refused.message.contains("credential store"),
            "{}",
            refused.message
        );
        assert!(
            refused.message.contains("config.json"),
            "{}",
            refused.message
        );
        // Other tools keep the plain retry line.
        let mut out = Vec::new();
        let refused = report(codex(), &ok, false, true, &mut out, None).unwrap_err();
        assert!(
            !refused.message.contains("credential store"),
            "{}",
            refused.message
        );
    }

    #[test]
    fn an_exit_code_alone_is_not_signed_in() {
        let ok = Ran::Ended(std::os::unix::process::ExitStatusExt::from_raw(0));
        let mut out = Vec::new();
        let refused = report(codex(), &ok, false, true, &mut out, None).unwrap_err();
        assert_eq!(reason(&refused), "login_not_signed_in");
        assert!(report(codex(), &ok, true, true, &mut out, None).is_ok());
    }

    #[test]
    fn a_hanging_sign_in_is_killed_with_everything_it_started() {
        let tmp = tempfile::tempdir().unwrap();
        let child_pid = tmp.path().join("child.pid");
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(format!(
            "sleep 30 & echo $! > '{}'; wait",
            child_pid.display()
        ));
        let ran = run_attached(&mut command, Duration::from_millis(700)).unwrap();
        assert!(matches!(ran, Ran::TimedOut), "{ran:?}");
        let pid = std::fs::read_to_string(&child_pid).unwrap();
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            std::fs::read_to_string(format!("/proc/{}/status", pid.trim()))
                .map_or(true, |status| status.contains("State:\tZ"))
        });
        assert!(gone, "the grandchild survived the timeout");
    }

    #[test]
    fn lock_below_a_removed_root_fails_and_recreates_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = wefton_storage::st_must_exist::pin_data_dir(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(pin.create_below(&root.join("locks")).is_err());
        assert!(!root.exists());
    }

    #[test]
    fn a_second_sign_in_for_the_same_tool_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let first =
            wefton_isolation_backends::login_holder::hold_for_sign_in(tmp.path(), "openai.codex")
                .unwrap();
        assert!(
            wefton_isolation_backends::login_holder::hold_for_sign_in(tmp.path(), "openai.codex")
                .is_err()
        );
        drop(first);
        wefton_isolation_backends::login_holder::hold_for_sign_in(tmp.path(), "openai.codex")
            .unwrap();
    }

    #[test]
    fn a_failing_sign_in_and_one_that_writes_nothing_are_not_signed_in() {
        for script in ["exit 3", "echo made-up-secret; exit 0"] {
            let mut command = Command::new("/bin/sh");
            command.arg("-c").arg(script);
            let ran = run_attached(&mut command, Duration::from_secs(4)).unwrap();
            let mut out = Vec::new();
            let refused = report(codex(), &ran, false, true, &mut out, None).unwrap_err();
            assert_eq!(reason(&refused), "login_not_signed_in", "{script}");
            // The tool writes to the terminal itself; wefton repeats none of it.
            let said = format!("{}{}", String::from_utf8_lossy(&out), refused.message);
            assert!(!said.contains("made-up-secret"), "{said}");
        }
    }

    #[test]
    fn ctrl_c_leaves_nothing_of_the_tool_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let child_pid = tmp.path().join("child.pid");
        // The tool ignores Ctrl+C and so does what it started.
        let mut command = Command::new("/bin/sh");
        command
            .current_dir(tmp.path())
            .args(["-c", "trap '' INT; sleep 120 & echo $! > child.pid; wait"]);
        let pressed = std::thread::spawn(move || {
            use std::io::Read;
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let mut text = String::new();
                if let Ok(file) = std::fs::File::open(&child_pid)
                    && file.take(32).read_to_string(&mut text).is_ok()
                    && let Some(line) = text.strip_suffix('\n')
                    && let Ok(pid) = line.parse::<u32>()
                    && pid > 1
                {
                    note_interrupt(libc::SIGINT);
                    return pid;
                }
                assert!(
                    Instant::now() < deadline,
                    "the tool never started its child"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let ran = run_attached(&mut command, Duration::from_secs(45)).unwrap();
        let pid = pressed.join().unwrap();
        assert!(matches!(ran, Ran::Interrupted), "{ran:?}");
        assert!(
            std::fs::read_to_string(format!("/proc/{pid}/status"))
                .map_or(true, |status| status.contains("State:\tZ"))
        );
    }

    /// The device-code way. A person without a browser
    /// on the machine (SSH, WSL, or no graphical session) is detected,
    /// and `wefton login codex` then runs the admitted program with the
    /// device arguments (pinned by
    /// `nothing_starts_without_a_person_an_admitted_tool_and_a_terminal`).
    #[test]
    fn headless_is_detected_without_a_browser_on_the_machine() {
        let present = |name: &str, names: &[&str]| names.contains(&name);
        assert!(headless(&|name| present(
            name,
            &["SSH_CONNECTION", "DISPLAY"]
        )));
        assert!(headless(&|name| present(
            name,
            &["WSL_DISTRO_NAME", "WAYLAND_DISPLAY"]
        )));
        assert!(headless(&|name| present(name, &[])));
        assert!(!headless(&|name| present(name, &["DISPLAY"])));
        assert!(!headless(&|name| present(name, &["WAYLAND_DISPLAY"])));
    }

    #[test]
    fn a_present_unproved_program_gets_no_sign_in() {
        // Sign-in needs a CHECKED program. One that
        // is there but whose bytes do not prove names the fetch, and
        // one that is not there names the fetch too: admission is
        // never the next step, so there is no circle.
        let tool = antigravity();
        let present = plan_present(tool, false, None, true, true, false, None).unwrap_err();
        assert_eq!(reason(&present), "login_unverified");
        assert!(
            present.message.contains("wefton setup fetch"),
            "{}",
            present.message
        );
        let absent = plan_present(tool, false, None, false, true, false, None).unwrap_err();
        assert_eq!(reason(&absent), "login_not_admitted");
        assert!(
            absent.message.contains("wefton setup fetch"),
            "{}",
            absent.message
        );
    }

    #[test]
    fn an_unproved_fetched_copy_is_not_checked() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir
            .path()
            .join("runtimes/fetched/google.agy/1.5.30-linux-x86_64");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join("antigravity"), b"not the reviewed bytes").unwrap();
        std::fs::write(
            tree.join("fetch-receipt.json"),
            r#"{"runtime_id":"google.agy","version":"1.5.30","sri":"sha512-x","executable":"antigravity","payload_sha256":"0","os":"linux","arch":"x86_64"}"#,
        )
        .unwrap();
        let tool = antigravity();
        // The fake tree never proves (a proved program found elsewhere
        // on a build host is a different candidate, not this tree).
        if let Ok(Some(program)) = checked_program(dir.path(), tool) {
            let path = program.pin.path();
            assert!(!path.starts_with(dir.path()), "{path:?}");
        }
        assert!(fetched_present(dir.path(), "google.agy"));
    }

    #[test]
    fn status_names_a_fetched_copy_there_not_checked() {
        // A reviewed installation on the builder can otherwise win
        // discovery after the unverified fetched copy is skipped.
        const CHILD: &str = "WEFTON_TEST_UNCHECKED_LOGIN_STATUS";
        if std::env::var_os(CHILD).is_none() {
            let home = tempfile::tempdir().unwrap();
            let bin = home.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            for name in ["codex", "muse", "copilot", "grok", "antigravity"] {
                wefton_testkit::exec_fixture::write_executable(
                    &bin.join(name),
                    b"#!/bin/sh\nexit 1\n",
                    0o700,
                )
                .unwrap();
            }
            use std::io::{Read, Seek};
            let mut log = tempfile::tempfile_in(home.path()).unwrap();
            let mut command = wefton_testkit::command_from(std::env::current_exe().unwrap());
            command
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", &bin)
                .env(wefton_testkit::made_up_home::ACCOUNT_HOME_VAR, home.path())
                .stdout(log.try_clone().unwrap())
                .env(CHILD, "1")
                .args([
                    "--exact",
                    "login_command::tests::status_names_a_fetched_copy_there_not_checked",
                ]);
            wefton_testkit::test_lang::pin_child_lang_after_clear(&mut command);
            let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
            assert!(child.id() > 1);
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    let mut output = String::new();
                    log.rewind().unwrap();
                    log.take(8192).read_to_string(&mut output).unwrap();
                    assert!(status.success() && output.contains("1 passed"), "{output}");
                    return;
                }
                assert!(Instant::now() < end, "login status timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let tree = dir
            .path()
            .join("runtimes/fetched/google.agy/1.5.30-linux-x86_64");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(
            tree.join("fetch-receipt.json"),
            r#"{"runtime_id":"google.agy","version":"1.5.30","executable":"antigravity"}"#,
        )
        .unwrap();
        assert!(!fetched_present(dir.path(), "google.agy"));
        std::fs::write(tree.join("antigravity"), b"bytes").unwrap();
        assert!(fetched_present(dir.path(), "google.agy"));
        let mut out = Vec::new();
        let context = GlobalContext {
            data_dir: dir.path().to_owned(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        status(&context, false, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let agy = text
            .lines()
            .find(|line| line.starts_with(antigravity().name))
            .unwrap();
        assert!(agy.contains("not checked"), "{text}");
        assert!(
            agy.contains("wefton setup fetch --runtime google.agy"),
            "{text}"
        );
    }

    /// The next step after "signed out" is the one
    /// sentence.
    #[test]
    fn signed_out_next_step_is_the_wefton_login_sentence() {
        assert_eq!(
            readiness::decide(
                readiness::vendor_step(codex().runtime, true, true, false, true),
                None
            )
            .command,
            "wefton login codex"
        );
    }

    #[test]
    fn r4_step4_noop_sign_in_exits_zero_without_store_change_says_nothing_changed_and_keeps_recovery()
     {
        use std::os::unix::fs::PermissionsExt;
        let grok = TOOLS.iter().find(|tool| tool.name == "grok").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let logins = data.join("logins");
        let dir = logins.join("xai.grok");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let holder = dir.join("auth.json");
        std::fs::write(&holder, br#"{"refresh_token":"rt-1"}"#).unwrap();
        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o600)).unwrap();
        let pending = dir.join("auth.json.wefton-pending");
        std::fs::write(&pending, b"{}").unwrap();
        std::fs::set_permissions(&pending, std::fs::Permissions::from_mode(0o600)).unwrap();
        let kept = dir.join("auth.json.wefton-kept-000000000001-abc");
        std::fs::write(&kept, br#"{"refresh_token":"rt-kept"}"#).unwrap();
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600)).unwrap();

        let hold = wefton_isolation_backends::login_holder::hold_for_sign_in(data, grok.runtime)
            .unwrap()
            .unwrap();
        let before_fp = hold.holder_fingerprint();

        // No-op program exits 0 without touching holder.
        let mut noop = Command::new("/bin/sh");
        noop.args(["-c", "exit 0"]);
        let ran_noop = run_attached(&mut noop, Duration::from_secs(5)).unwrap();
        let after_noop = hold.holder_fingerprint();
        let changed_noop = after_noop.is_some() && after_noop != before_fp;
        assert!(!changed_noop);
        assert!(!hold.finish_sign_in(data));
        assert!(pending.exists(), "pending must stay after no-op exit 0");
        assert!(kept.exists(), "kept must stay after no-op exit 0");
        let mut out = Vec::new();
        let refused = report(grok, &ran_noop, true, changed_noop, &mut out, None).unwrap_err();
        assert_eq!(reason(&refused), "login_nothing_changed");
        assert!(
            refused.message.contains("nothing changed"),
            "{}",
            refused.message
        );

        // Real sign-in writes new content and exits 0 -> clears recovery files and succeeds.
        let mut real = Command::new("/bin/sh");
        real.args([
            "-c",
            "printf '{\"refresh_token\":\"rt-fresh\"}' > \"$GROK_HOME/auth.json\"",
        ]);
        real.env("GROK_HOME", &dir);
        let ran_real = run_attached(&mut real, Duration::from_secs(5)).unwrap();
        wefton_isolation_backends::login_holder::harden_login_permissions(data, grok.runtime)
            .unwrap();
        let after_real = hold.holder_fingerprint();
        let changed_real = after_real.is_some() && after_real != before_fp;
        assert!(changed_real);
        assert!(hold.finish_sign_in(data));
        assert!(!pending.exists(), "pending must clear after new sign-in");
        assert!(!kept.exists(), "kept must clear after new sign-in");
        assert!(report(grok, &ran_real, true, changed_real, &mut out, None).is_ok());
    }

    /// R4 gap: a holder with too-wide rights reads as none, so the rights
    /// go right BEFORE the before-fingerprint. A no-op sign-in over such a
    /// holder then counts as unchanged and keeps the recovery files. This
    /// pins the helper's contract; the ordering inside the real `sign_in`
    /// is proven by `real_iso_rights_before_fingerprint_*` in
    /// `setup_admitted_message.rs`, which turns red when `sign_in`
    /// fingerprints before hardening.
    #[test]
    fn rights_before_fingerprint_wide_holder_noop_keeps_recovery() {
        use std::os::unix::fs::PermissionsExt;
        let grok = TOOLS.iter().find(|tool| tool.name == "grok").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let logins = data.join("logins");
        let dir = logins.join("xai.grok");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let holder = dir.join("auth.json");
        std::fs::write(&holder, br#"{"refresh_token":"rt-1"}"#).unwrap();
        std::fs::set_permissions(&holder, std::fs::Permissions::from_mode(0o644)).unwrap();
        let pending = dir.join("auth.json.wefton-pending");
        std::fs::write(&pending, b"{}").unwrap();
        let kept = dir.join("auth.json.wefton-kept-000000000001-abc");
        std::fs::write(&kept, br#"{"refresh_token":"rt-kept"}"#).unwrap();

        let hold = wefton_isolation_backends::login_holder::hold_for_sign_in(data, grok.runtime)
            .unwrap()
            .unwrap();
        // The trap: too-wide rights read as none.
        assert!(hold.holder_fingerprint().is_none());
        // Production order: rights first, then the fingerprint.
        let before_fp = hardened_before_fp(Some(&hold), data, grok.runtime).unwrap();
        assert!(before_fp.is_some());

        // No-op program exits 0 without touching holder.
        let mut noop = Command::new("/bin/sh");
        noop.args(["-c", "exit 0"]);
        let ran_noop = run_attached(&mut noop, Duration::from_secs(5)).unwrap();
        wefton_isolation_backends::login_holder::harden_login_permissions(data, grok.runtime)
            .unwrap();
        let after_noop = hold.holder_fingerprint();
        let changed_noop = after_noop.is_some() && after_noop != before_fp;
        assert!(!changed_noop, "a no-op over widened rights stays unchanged");
        assert!(pending.exists(), "pending must stay after no-op exit 0");
        assert!(kept.exists(), "kept must stay after no-op exit 0");
        let mut out = Vec::new();
        let refused = report(grok, &ran_noop, true, changed_noop, &mut out, None).unwrap_err();
        assert_eq!(reason(&refused), "login_nothing_changed");
    }
}
