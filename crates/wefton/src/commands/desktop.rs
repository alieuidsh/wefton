//! `desktop`: the private display session of one agent sandbox.
//!
//! Verbs: `start [--app CMD] [--display N] | tree | find <query> |
//! act [ref|x,y] <action> [value] | batch - | shot [--area x,y,w,h] [--out PATH] | stop`, each with `--json`.
//! The display lives inside the agent's sandbox: `run_local` below runs
//! there and drives the engine directly. The host-side `desktop` entry
//! keeps the command surface (verbs, flags, help, refusals) but runs no
//! display itself; other targets refuse with one bilingual line.
use super::{GroupEntry, WindowsState};
#[cfg(target_os = "linux")]
use crate::n01_commands::imp::io_failure;
use crate::n01_commands::review_support::{Flags, usage};
use std::io::Write;
use std::path::Path;
use wefton_cli::cli_output::ExitCode;
#[cfg(target_os = "linux")]
use wefton_desktop::steps::LIMIT;
use wefton_desktop::steps::{ACTIONS, Step, reference};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "desktop",
        linux: Some(desktop as super::OutputHandler),
        windows: Some(desktop as super::OutputHandler),
        windows_state: WindowsState::Pending("desktop_unsupported_on_platform"),
    }
}

const VERBS: &str = "start|tree|find|act|batch|shot|stop";

#[cfg(any(target_os = "linux", test))]
fn text(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?")
        .to_owned()
}

#[cfg(any(target_os = "linux", test))]
fn picture(v: &serde_json::Value) -> String {
    let mut out = v["path"].as_str().unwrap_or_default().to_owned();
    if let Some(area) = v["area"].as_str() {
        out.push_str(&format!(" · full-screen area {area}, {}×", v["scale"]))
    }
    if let Some(area) = v["changed_area"].as_str() {
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["desktop", "shot"])
            .flag("area", area);
        out.push_str(&format!(" · zoom: {command}"))
    }
    if let Some(reason) = v["picture_error"].as_str() {
        out.push_str(reason)
    }
    out
}

#[cfg(any(target_os = "linux", test))]
fn render_human(verb: &str, value: &serde_json::Value) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    let plain = |raw: &str| {
        wefton_contracts::outside_text::OutsideText::new(raw).plain_for_person(
            &held,
            wefton_contracts::outside_text::PersonStyle::OneLine,
            4096,
        )
    };
    match verb {
        "start" => {
            let pid = value
                .get("xvfb_pid")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let mut line = format!(
                "Desktop display {display} started (pid {pid}) / 桌面顯示 {display} 已啟動（pid {pid}）",
                display = text(value, "display"),
            );
            let shot = picture(value);
            if !shot.is_empty() {
                line.push_str(&format!(" · {}", plain(&shot)));
            }
            if let Some(view) = value.get("tree") {
                line.push('\n');
                line.push_str(&render_human("tree", view));
                if view["items"].as_array().is_some_and(Vec::is_empty) {
                    return line;
                }
            } else if let Some(hint) = value["hint"].as_str() {
                line.push('\n');
                line.push_str(&plain(hint));
                return line;
            }
            // A window program started any plain way lands on this display
            // by itself; the reply says where to look and how to type.
            line.push_str(
                "\nLook: wefton desktop shot --out <path> (full-size picture) or wefton desktop tree / 查看：wefton desktop shot --out <路徑>（原尺寸截圖）或 wefton desktop tree",
            );
            line.push_str(
                "\nType: wefton desktop act <ref> type <text> or wefton desktop act key ctrl+s / 輸入：wefton desktop act <參照> type <文字>",
            );
            line
        }
        "stop" => {
            if value.get("stopped") == Some(&serde_json::Value::Bool(true)) {
                format!(
                    "Desktop display {display} stopped / 桌面顯示 {display} 已停止",
                    display = text(value, "display"),
                )
            } else {
                "Desktop display is not running; nothing to stop / 桌面顯示尚未啟動；無需停止"
                    .to_owned()
            }
        }
        "tree" | "find" => {
            let key = if verb == "tree" { "items" } else { "matches" };
            let mut lines: Vec<String> = value[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| item.as_str().map(plain))
                .collect();
            if let Some(hint) = value["hint"].as_str() {
                lines.insert(0, plain(hint));
            } else if lines.is_empty() {
                lines.push(if verb == "find" {
                    "(no matches / 無符合)".to_owned()
                } else {
                    "(no readable elements. Try wefton desktop shot / 沒有可讀取的元素，請嘗試截圖)"
                        .to_owned()
                });
            }
            if let Some(windows) = value["windows"].as_array() {
                lines.splice(0..0, windows.iter().filter_map(|w| w.as_str().map(plain)));
            }
            if value["path"].is_string() || value["picture_error"].is_string() {
                lines.insert(0, plain(&picture(value)));
            }
            if value["truncated"] == true {
                lines.insert(
                    0,
                    format!(
                        "truncated, full: {path} / 已截斷，全文：{path}",
                        path = plain(&text(value, "full_path")),
                    ),
                );
            }
            lines.join("\n")
        }
        "batch" => {
            let mut lines = Vec::new();
            for row in value["steps"].as_array().into_iter().flatten() {
                lines.push(plain(&format!(
                    "{} {} {}",
                    row["line"],
                    text(row, "status"),
                    text(row, "change")
                )));
            }
            lines.push(format!(
                "{} {}",
                plain(&text(value, "change")),
                plain(&picture(value))
            ));
            if let Some(hint) = value["hint"].as_str() {
                lines.push(plain(hint));
            }
            lines.join("\n")
        }
        "act" => {
            let mut line = format!("{} {}", text(value, "ref"), text(value, "action"));
            if value["done"] == true {
                line.push_str(" (completed / 已執行)");
            } else {
                line.push_str(" (not completed / 未完成)");
            }
            if let Some(actual) = value["value"].as_str() {
                line.push_str(&format!(" value={actual:?}"));
            }
            let change = text(value, "change");
            if change.starts_with("WARNING:") {
                line = format!("{change}\n{line}");
            } else if matches!(change.as_str(), "unchanged" | "nothing changed") {
                line.push_str(" — nothing changed / 沒有變化");
            } else {
                line.push_str(&format!(" — {change}"));
            }
            let mut out = format!("{} {}", plain(&line), plain(&picture(value)));
            if let Some(hint) = value["hint"].as_str() {
                out.push_str(&format!("\n{}", plain(hint)));
            }
            out
        }
        "shot" => plain(&format!(
            "Saved {} {}x{} ({} bytes, {}) / 已儲存截圖（{}） {}",
            text(value, "format").to_uppercase(),
            value["width"],
            value["height"],
            value["bytes"],
            if value["nonblank"] == true {
                "nonblank"
            } else {
                "single color"
            },
            if value["nonblank"] == true {
                "非單色"
            } else {
                "單色"
            },
            picture(value)
        )),
        _ => String::new(),
    }
}

/// A parsed `desktop` invocation, shared by the host entry and the
/// in-sandbox worker: same verbs, flags, and usage errors on both sides.
/// `args` excludes the `desktop` group word on both paths.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Request {
    verb: String,
    json: bool,
    display: Option<u32>,
    app: Option<String>,
    out: Option<std::path::PathBuf>,
    area: Option<[u32; 4]>,
    query: Option<String>,
    reference: Option<String>,
    action: Option<String>,
    value: Option<String>,
}

/// Peel `--app` before the flag parser: everything past it is the program
/// and its arguments (one word is the one-string form, several are argv).
fn start_app(args: &[String]) -> Result<Option<(usize, String)>, WeftonError> {
    let mut head = args
        .iter()
        .enumerate()
        .take_while(|(_, w)| w.as_str() != "--");
    let Some(at) = head.find_map(|(i, w)| (w == "--app" || w.starts_with("--app=")).then_some(i))
    else {
        return Ok(None);
    };
    let tail = &args[at + 1..];
    let mut words: Vec<_> = args[at]
        .strip_prefix("--app=")
        .map(str::to_owned)
        .into_iter()
        .chain(tail.iter().cloned())
        .collect();
    let invalid = || usage("invalid --app command / --app 命令無效");
    if let [line] = words.as_slice() {
        // NUL cannot occur in argv. Protect # from shlex comment parsing.
        words = shlex::split(&line.replace('#', "\0")).ok_or_else(invalid)?;
        for word in &mut words {
            *word = word.replace('\0', "#");
        }
    }
    // The engine accepts an optional leading exec.
    let program = usize::from(words.len() > 1 && words[0] == "exec");
    if words.get(program).is_none_or(String::is_empty) {
        return Err(invalid());
    }
    let line = shlex::try_join(words.iter().map(String::as_str)).map_err(|_| invalid())?;
    Ok(Some((at, line)))
}

fn parse_request(args: &[String], json_default: bool) -> Result<Request, WeftonError> {
    let peeled = start_app(args)?;
    let head: &[String] = peeled.as_ref().map(|(at, _)| &args[..*at]).unwrap_or(args);
    let flags = Flags::parse_declared(head, wefton_feature_ports::commands::flags::DESKTOP)?;
    let verb = flags.words.first().map(String::as_str).unwrap_or("");
    let snap = matches!(verb, "snap" | "snapshot");
    let verb = if snap { "tree" } else { verb };
    let direct = matches!(
        verb,
        "click"
            | "double-click"
            | "right-click"
            | "key"
            | "press"
            | "type"
            | "scroll"
            | "drag"
            | "select"
            | "menu"
            | "set"
    );
    let verb = if direct { "act" } else { verb };
    if peeled.is_some() && verb != "start" {
        return Err(usage("unknown flag: --app / 未知旗標：--app"));
    }
    // Each verb takes only the flags it obeys; the catalog shows the
    // same lists. An unknown verb keeps its own usage error below.
    match verb {
        "start" => flags.refuse_unlisted(wefton_feature_ports::commands::flags::DESKTOP_START)?,
        "shot" => flags.refuse_unlisted(wefton_feature_ports::commands::flags::DESKTOP_SHOT)?,
        "act" => flags.refuse_unlisted(wefton_feature_ports::commands::flags::DESKTOP_ACT)?,
        "stop" | "tree" | "find" | "batch" => {
            flags.refuse_unlisted(wefton_feature_ports::commands::flags::DESKTOP_PLAIN)?;
        }
        _ => {}
    }
    let mut request = Request {
        verb: verb.to_owned(),
        json: flags.has("json") || json_default,
        display: None,
        app: None,
        out: None,
        area: None,
        query: None,
        reference: None,
        action: None,
        value: None,
    };
    match verb {
        "start" => {
            let rest = &flags.words[1..];
            if !rest.is_empty() {
                return Err(usage(
                    "desktop start takes no positional arguments; use: wefton desktop start [--app CMD] [--display N] / desktop start 不接受位置參數；用法：wefton desktop start [--app CMD] [--display N]",
                ));
            }
            request.display = match flags.value("display") {
                Some(text) => Some(text.parse::<u32>().map_err(|_| {
                    usage("flag --display needs a number 1-99 / 旗標 --display 需要 1-99 的數字")
                })?),
                None => None,
            };
            request.app = peeled.map(|(_, line)| line);
        }
        "stop" => {
            if flags.words.len() != 1 {
                return Err(usage(
                    "desktop stop takes no arguments / desktop stop 不接受參數",
                ));
            }
        }
        "tree" => {
            if flags.words.len() != 1 {
                return Err(usage(
                    "desktop tree takes no arguments / desktop tree 不接受參數",
                ));
            }
        }
        "find" => {
            let Some(query) = flags.words.get(1).map(String::as_str) else {
                return Err(usage(
                    "desktop find needs a query; use: wefton desktop find <text|/regex/> / desktop find 需要查詢；用法：wefton desktop find <文字|/正則/>",
                ));
            };
            if flags.words.len() != 2 {
                return Err(usage(
                    "desktop find takes one query / desktop find 只接受一個查詢",
                ));
            }
            request.query = Some(query.to_owned());
        }
        "act" => {
            let words = &flags.words[usize::from(!direct)..];
            let mut step = Step::parse(1, words, false).ok_or_else(|| {
                    if words.is_empty() {
                        return usage(&format!("desktop act [ref|x,y] {ACTIONS} / 請選擇桌面動作"));
                    }
                    usage(&format!(
                        "desktop act [ref|x,y] <action> [value] ({ACTIONS}). Quote multi-word text. desktop act <ref> clicks if click is the only action, otherwise it lists actions. / 請指定桌面動作，含空格的文字請加引號。只指定參照時，若唯一動作是點擊就會直接點擊，否則會列出可用動作。"
                    ))
                })?;
            for mode in ["append", "replace"].into_iter().filter(|m| flags.has(m)) {
                if step.action != "type" || reference(&step.target).is_none() {
                    return Err(usage("use REF type TEXT / 請指定欄位參照"));
                }
                step.action = mode.into();
            }
            request.reference = Some(step.target);
            request.action = (!step.action.is_empty()).then_some(step.action);
            request.value = step.value;
        }
        "batch" => {
            if flags.words[1..] != ["-"] {
                return Err(usage(
                    "use wefton desktop batch - / 請使用 wefton desktop batch -",
                ));
            }
        }
        "shot" => {
            if flags.words.len() != 1 {
                return Err(usage(
                    "desktop shot takes no positional arguments; use: wefton desktop shot [--out PATH] / desktop shot 不接受位置參數；用法：wefton desktop shot [--out 路徑]",
                ));
            }
            if let Some(area) = flags.value("area") {
                let bad =
                    || usage("--area needs x,y,w,h inside 1280x800 / 請提供螢幕範圍內的 x,y,w,h");
                let [x, y, w, h]: [u32; 4] = area
                    .split(',')
                    .take(5)
                    .map(|n| n.trim().parse::<u32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| bad())?
                    .try_into()
                    .map_err(|_| bad())?;
                if w == 0 || h == 0 || x.saturating_add(w) > 1280 || y.saturating_add(h) > 800 {
                    return Err(bad());
                }
                request.area = Some([x, y, w, h]);
            }
            request.out = flags.value("out").map(std::path::PathBuf::from);
        }
        _ => {
            return Err(usage(&format!(
                "desktop needs a verb ({VERBS}). Start with wefton desktop start --app <command> / desktop 需要動詞（{VERBS}），請先用 wefton desktop start --app <命令>"
            )));
        }
    }
    Ok(request)
}

#[cfg(target_os = "linux")]
fn render(
    request: &Request,
    value: &serde_json::Value,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if request.json {
        writeln!(out, "{value}").map_err(io_failure)?;
    } else {
        writeln!(out, "{}", render_human(&request.verb, value)).map_err(io_failure)?;
    }
    Ok(if value["ok"] == false {
        ExitCode::RuntimeFailure
    } else {
        ExitCode::Success
    })
}

pub(crate) fn desktop(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    desktop_with_sessions_root(argv, context, out, None)
}

/// [`desktop`] against an explicit sessions root: `None` reads the
/// host's real root, `Some` a scratch root for tests.
pub(crate) fn desktop_with_sessions_root(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    sessions_root: Option<&Path>,
) -> Result<ExitCode, WeftonError> {
    // Only the Linux block below reads the sessions root; the other
    // targets refuse before any record matters.
    #[cfg(not(target_os = "linux"))]
    let _ = sessions_root;
    let request = parse_request(argv.get(1..).unwrap_or_default(), context.json_output)?;
    if context.data_dir.as_os_str().is_empty() {
        return Err(usage(
            "desktop needs a data directory; run: wefton setup / desktop 需要資料目錄；請執行：wefton setup",
        ));
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (&request, out);
        Err(wefton_desktop::unsupported())
    }
    #[cfg(target_os = "linux")]
    {
        // The host runs no display: the display lives in the agent's
        // sandbox, so `start` refuses with the run-missing line, `stop`
        // reads as idempotent, and the other verbs read as not running.
        // The gate is the host's own session record, never the launch
        // inputs the agent can rewrite: anything but a recorded allowed
        // session keeps the existing refusal first.
        let display = match sessions_root {
            Some(root) => wefton_isolation_backends::desktop_launch::read_session_display_in(
                root,
                &context.data_dir,
            ),
            None => {
                wefton_isolation_backends::desktop_launch::read_session_display(&context.data_dir)
            }
        };
        match display.decision {
            wefton_isolation_backends::desktop_launch::DesktopLaunch::Enabled => {}
            wefton_isolation_backends::desktop_launch::DesktopLaunch::RefusedNeedsIsolation => {
                return Err(wefton_desktop::needs_isolation());
            }
            _ if display.reason == "desktop_packages_missing" => {
                return Err(wefton_desktop::packages_missing());
            }
            _ => return Err(wefton_desktop::not_enabled()),
        }
        match request.verb.as_str() {
            "start" => Err(wefton_desktop::run_missing()),
            "stop" => render(
                &request,
                &serde_json::json!({"ok": true, "stopped": false}),
                out,
            ),
            _ => Err(wefton_desktop::not_running()),
        }
    }
}

/// In-sandbox `wefton desktop` (Linux only): drive the engine on the given
/// roots. Startup uses the in-sandbox turn door. Other verbs run directly. `args` excludes
/// the `desktop` group word. `--data-dir` is accepted and ignored (it names
/// a host path, meaningless inside the sandbox); `--out` names an
/// in-sandbox path.
/// Validate in-sandbox `desktop` argv exactly as [`run_local`] will (same
/// verbs, flags, and usage errors) without touching the engine, so the
/// worker entry refuses usage errors before resolving sandbox roots.
/// `args` excludes the `desktop` group word.
#[cfg(target_os = "linux")]
pub fn check_args(args: &[String]) -> Result<(), WeftonError> {
    parse_request(args, false).map(|_| ())
}

#[cfg(target_os = "linux")]
pub fn run_local(
    args: &[String],
    roots: &wefton_desktop::DesktopRoots,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let request = parse_request(args, false)?;
    let mut steps = Vec::new();
    let mut next_line = None;
    if request.verb == "batch" {
        let ops;
        (ops, next_line) = wefton_cli::cli_batch::desktop_steps(LIMIT)?;
        for op in ops {
            let step=Step::parse(op.line,&op.cmd,true)
                .filter(|_|op.expect.exit==0)
                .ok_or_else(||usage(&format!("batch line {} invalid, nothing ran. Use {ACTIONS}, wait NAME / 批次格式錯誤，未執行",op.line)))?;
            steps.push(step);
        }
    }
    if !matches!(request.verb.as_str(), "start" | "stop")
        && roots.runtime == Path::new(wefton_desktop::RUNTIME_DIR)
        && !wefton_desktop::linux::running(roots)
        && let Err(error) = crate::turn_supervisor::request_desktop(None, None)
        && !wefton_desktop::linux::running(roots)
    {
        return Err(error);
    }
    let mut value = match request.verb.as_str() {
        "start" => {
            crate::turn_supervisor::request_desktop(request.app.as_deref(), request.display)?
        }
        "stop" => wefton_desktop::stop(roots)?,
        "tree" => wefton_desktop::tree(roots)?,
        "find" => wefton_desktop::find(roots, request.query.as_deref().unwrap_or_default())?,
        "act" => wefton_desktop::act_with_value(
            roots,
            request.reference.as_deref().unwrap_or_default(),
            request.action.as_deref().unwrap_or_default(),
            request.value.as_deref(),
        )?,
        "batch" => wefton_desktop::linux::batch(roots, &steps)?,
        "shot" => wefton_desktop::linux::shot_area(roots, request.out.as_deref(), request.area)?,
        _ => unreachable!("verb validated above"),
    };
    if let Some(line) = next_line.filter(|_| value["ok"] == true) {
        value["next_line"] = line.into();
        value["next_step"] = (LIMIT + 1).into();
        let next = format!("Next: step {} (line {line}) / 第 {line} 行", LIMIT + 1);
        value["change"] = format!("{next}. {}", text(&value, "change")).into();
    }
    render(&request, &value, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(data_dir: &std::path::Path) -> GlobalContext {
        GlobalContext {
            data_dir: data_dir.to_path_buf(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    fn run(argv: &[&str], data_dir: &std::path::Path) -> Result<String, WeftonError> {
        run_in(argv, data_dir, None)
    }

    fn run_in(
        argv: &[&str],
        data_dir: &std::path::Path,
        sessions_root: Option<&std::path::Path>,
    ) -> Result<String, WeftonError> {
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
        let mut out = Vec::new();
        desktop_with_sessions_root(&argv, &context(data_dir), &mut out, sessions_root)?;
        Ok(String::from_utf8(out).unwrap())
    }

    fn plain_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("context.json"),
            r#"{"answers":{"variant":"plain"}}"#,
        )
        .unwrap();
        dir
    }

    /// A data dir whose session the host recorded as allowed, with the
    /// scratch sessions root holding the record; both are removed with
    /// the struct, so the real root is never touched.
    struct RecordedDir {
        dir: tempfile::TempDir,
        sessions: tempfile::TempDir,
    }

    impl RecordedDir {
        fn new() -> Self {
            use wefton_isolation_backends::desktop_launch as launch;
            let sessions = tempfile::tempdir().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().canonicalize().unwrap();
            launch::write_session_record_in(
                sessions.path(),
                data.to_str().unwrap(),
                &launch::DesktopDecision {
                    plan: launch::DesktopLaunch::Enabled,
                    reason: "desktop_allowed",
                },
                u32::MAX,
            )
            .unwrap();
            Self { dir, sessions }
        }

        fn path(&self) -> &std::path::Path {
            self.dir.path()
        }

        fn run(&self, argv: &[&str]) -> Result<String, WeftonError> {
            run_in(argv, self.path(), Some(self.sessions.path()))
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn host_desktop_reports_recorded_isolation_refusal() {
        use wefton_isolation_backends::desktop_launch as launch;
        let data = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let identity = data.path().canonicalize().unwrap();
        launch::write_session_record_in(
            sessions.path(),
            identity.to_str().unwrap(),
            &launch::DesktopDecision {
                plan: launch::DesktopLaunch::RefusedNeedsIsolation,
                reason: "desktop_needs_isolation",
            },
            u32::MAX,
        )
        .unwrap();
        let error = run_in(&["desktop", "tree"], data.path(), Some(sessions.path())).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_needs_isolation".into()
            ))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn host_desktop_reports_recorded_missing_packages_with_the_install_line() {
        use wefton_isolation_backends::desktop_launch as launch;
        let data = tempfile::tempdir().unwrap();
        let sessions = tempfile::tempdir().unwrap();
        let identity = data.path().canonicalize().unwrap();
        launch::write_session_record_in(
            sessions.path(),
            identity.to_str().unwrap(),
            &launch::DesktopDecision {
                plan: launch::DesktopLaunch::Disabled,
                reason: "desktop_packages_missing",
            },
            u32::MAX,
        )
        .unwrap();
        let error = run_in(&["desktop", "start"], data.path(), Some(sessions.path())).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_packages_missing".into()
            ))
        );
        assert!(
            error
                .message
                .contains("sudo apt update && sudo apt install"),
            "{}",
            error.message
        );
        assert!(!error.message.contains("--variant"), "{}", error.message);
    }

    #[test]
    fn verb_forms_are_validated_before_any_engine() {
        let dir = plain_dir();
        for argv in [
            vec!["desktop"],
            vec!["desktop", "nope"],
            vec!["desktop", "find"],
            vec!["desktop", "act", "e1", "bogus"],
            vec!["desktop", "start", "extra"],
            vec!["desktop", "start", "--display", "soon"],
            vec!["desktop", "tree", "--unknown"],
        ] {
            let error = run(&argv, dir.path()).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "usage_error".into()
                )),
                "{argv:?}: {}",
                error.message
            );
        }
    }

    #[test]
    fn desktop_act_usage_explains_values_and_a_bare_reference() {
        let dir = plain_dir();
        let error = run(
            &["desktop", "act", "e1@4", "type", "two", "values"],
            dir.path(),
        )
        .unwrap_err();
        for part in [
            "[value]",
            "Quote",
            "desktop act <ref>",
            "clicks",
            "列出可用動作",
        ] {
            assert!(error.message.contains(part), "{}", error.message);
        }
    }

    #[test]
    fn desktop_act_preserves_one_literal_value_and_allows_action_discovery() {
        let request = |args: &[&str]| {
            parse_request(
                &args.iter().map(|word| word.to_string()).collect::<Vec<_>>(),
                false,
            )
        };
        for mode in ["append", "replace"] {
            let parsed = request(&["act", "e1@4", "type", "more", &format!("--{mode}")]).unwrap();
            assert_eq!(parsed.action.as_deref(), Some(mode));
            assert_eq!(parsed.value.as_deref(), Some("more"));
        }
        for value in ["Oslo 東京", "", "  spaces  ", "--json", "--append"] {
            let parsed = request(&["act", "e1@4", "type", "--", value]).unwrap();
            assert_eq!(parsed.value.as_deref(), Some(value));
            assert!(!parsed.json);
        }
        for args in [
            &["act", "type", "more", "--append"][..],
            &["act", "20,20", "type", "more", "--append"],
            &["act", "e1", "click", "--append"],
            &["tree", "--append"],
        ] {
            assert!(request(args).is_err(), "{args:?}");
        }
        assert!(request(&["act", "e1@4"]).unwrap().action.is_none());
        assert!(request(&["act", "e1@4", "click", "extra"]).is_err());
        assert!(request(&["act", "e1@4", "type", "two", "values"]).is_err());
        let line = render_human(
            "act",
            &serde_json::json!({"ref":"e1","action":"type","done":true,"value":"Oslo","change":"label Saved\nK28"}),
        );
        assert!(
            line.contains("Oslo") && line.contains("K28") && !line.contains('\n'),
            "{line}"
        );
    }

    #[test]
    fn start_quotes_unquoted_app_words_and_keeps_bare_words_an_error() {
        let request = |args: &[&str]| {
            parse_request(
                &args.iter().map(|word| word.to_string()).collect::<Vec<_>>(),
                false,
            )
        };
        // `--app python3 form.py` without quotes: argv, quoted verbatim.
        assert_eq!(
            request(&["start", "--app", "python3", "form.py"])
                .unwrap()
                .app
                .as_deref(),
            Some("python3 form.py")
        );
        // Everything past `--app` is the program's, even our flag names.
        let parsed = request(&["start", "--app=python3", "form.py", "--display", "12"]).unwrap();
        assert_eq!(parsed.app.as_deref(), Some("python3 form.py --display 12"));
        assert_eq!(parsed.display, None);
        // A single command line is split before crossing the supervisor door.
        assert_eq!(
            request(&["start", "--app", "python3 form.py"])
                .unwrap()
                .app
                .as_deref(),
            Some("python3 form.py")
        );
        // Bare words without `--app` stay a usage error.
        assert!(request(&["start", "python3", "form.py"]).is_err());
        assert!(
            request(&["start", "--display", "12"])
                .unwrap()
                .app
                .is_none()
        );
    }

    #[test]
    fn start_passes_app_flags_through_and_refuses_words_before_app() {
        let request = |args: &[&str]| {
            parse_request(
                &args.iter().map(|word| word.to_string()).collect::<Vec<_>>(),
                false,
            )
        };
        // The program's own flags never reach our flag parser.
        assert_eq!(
            request(&[
                "start", "--app", "python3", "panel.py", "--title", "FlagVal"
            ])
            .unwrap()
            .app
            .as_deref(),
            Some("python3 panel.py --title FlagVal")
        );
        // Our flags before `--app` still apply.
        let parsed = request(&["start", "--display", "12", "--app", "xcalc"]).unwrap();
        assert_eq!(parsed.display, Some(12));
        assert_eq!(parsed.app.as_deref(), Some("xcalc"));
        let global = request(&[
            "--json",
            "--data-dir",
            "/work",
            "start",
            "--app=./my python",
            "my form.py",
            "--help",
        ])
        .unwrap();
        assert!(global.json);
        assert_eq!(
            shlex::split(global.app.as_deref().unwrap()).unwrap(),
            ["./my python", "my form.py", "--help"]
        );
        assert!(request(&["start", "--app=", "python3"]).is_err());
        assert!(request(&["stop", "--app", "xcalc"]).is_err());
        for invalid in [" ", "''", "exec ''", "python3 'oops"] {
            assert!(request(&["start", "--app", invalid]).is_err());
        }
        let color = request(&[
            "start",
            "--app",
            "exec python3 panel.py #ff0022 --title Demo",
        ])
        .unwrap();
        assert_eq!(
            shlex::split(color.app.as_deref().unwrap()).unwrap(),
            ["exec", "python3", "panel.py", "#ff0022", "--title", "Demo"]
        );
        // Bare words before `--app` are a usage error.
        assert!(request(&["start", "extra", "--app", "xcalc"]).is_err());
        // An empty `--app` is a usage error before any display starts.
        assert!(request(&["start", "--app"]).is_err());
        assert!(request(&["start", "--app="]).is_err());
        assert!(request(&["start", "--app", ""]).is_err());
    }

    #[test]
    fn start_reply_names_the_display_how_to_look_and_how_to_type() {
        let line = render_human(
            "start",
            &serde_json::json!({"display": ":10", "xvfb_pid": 123}),
        );
        assert!(line.contains(":10"), "{line}");
        assert!(line.contains("wefton desktop shot --out <path>"), "{line}");
        assert!(line.contains("wefton desktop tree"), "{line}");
        assert!(
            line.contains("wefton desktop act <ref> type <text>"),
            "{line}"
        );
    }

    #[test]
    fn disabled_space_refuses_with_one_bilingual_line() {
        let dir = plain_dir();
        for argv in [
            vec!["desktop", "start"],
            vec!["desktop", "tree"],
            vec!["desktop", "find", "x"],
            vec!["desktop", "act", "e1", "click"],
            vec!["desktop", "shot"],
            vec!["desktop", "stop"],
        ] {
            let error = run(&argv, dir.path()).unwrap_err();
            assert!(!error.message.contains('\n'), "{}", error.message);
            assert!(error.message.contains(" / "), "{}", error.message);
        }
    }

    #[test]
    fn recorded_but_stopped_reports_not_running() {
        // Linux serves the verbs against the (stopped) session; the Windows
        // stub refuses every verb up front with the platform reason.
        #[cfg(target_os = "linux")]
        let want = "desktop_not_running";
        #[cfg(not(target_os = "linux"))]
        let want = "desktop_unsupported_on_platform";
        let dir = RecordedDir::new();
        for argv in [
            vec!["desktop", "tree"],
            vec!["desktop", "find", "x"],
            vec!["desktop", "act", "e1@1", "click"],
            vec!["desktop", "shot"],
        ] {
            let error = dir.run(&argv).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    want.into()
                )),
                "{argv:?}"
            );
        }
        // `stop` is idempotent on Linux: success, one bilingual line.
        #[cfg(target_os = "linux")]
        {
            let out = dir.run(&["desktop", "stop"]).unwrap();
            assert!(out.contains(" / "));
        }
        #[cfg(not(target_os = "linux"))]
        {
            let error = dir.run(&["desktop", "stop"]).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    want.into()
                )),
            );
        }
    }

    #[test]
    fn human_rendering_covers_every_verb() {
        assert!(
            render_human(
                "start",
                &serde_json::json!({"display": ":12", "xvfb_pid": 7})
            )
            .contains(":12")
        );
        assert!(
            render_human(
                "stop",
                &serde_json::json!({"stopped": true, "display": ":12"})
            )
            .contains(":12")
        );
        assert!(render_human("stop", &serde_json::json!({"stopped": false})).contains(" / "));
        assert!(
            render_human(
                "tree",
                &serde_json::json!({"items": [], "truncated": false})
            )
            .contains(" / ")
        );
        assert_eq!(
            render_human(
                "tree",
                &serde_json::json!({"items": ["e1 push button"], "truncated": false})
            ),
            "e1 push button"
        );
        assert!(render_human("find", &serde_json::json!({"matches": []})).contains(" / "));
        for (done, status) in [(true, "已執行"), (false, "未完成")] {
            let line = render_human(
                "act",
                &serde_json::json!({"ref": "e1", "action": "click", "done": done, "change": "nothing changed"}),
            );
            assert!(
                line.contains("e1 click") && line.contains(status) && line.contains("沒有變化"),
                "{line}"
            );
        }
        assert_eq!(
            render_human(
                "shot",
                &serde_json::json!({"path": "/tmp/a.png","width":1280,"height":800,"format":"png","bytes":3249,"nonblank":true})
            ),
            "Saved PNG 1280x800 (3249 bytes, nonblank) / 已儲存截圖（非單色） /tmp/a.png"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn host_start_refuses_with_the_run_line() {
        // The host runs no display: `start` refuses, writes no session, and
        // the bilingual line tells the caller to run it inside a turn.
        // The data dir stays empty: the session record lives outside it.
        let dir = RecordedDir::new();
        let error = dir
            .run(&["desktop", "start", "--app", "xclock"])
            .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_run_missing".into()
            ))
        );
        assert!(!error.message.contains('\n'));
        assert!(error.message.contains(" / "));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_disabled_and_refused_markers_refuse() {
        // No runtime dir: disabled. Refused marker: needs isolation. Both
        // refuse before any engine work.
        let missing = std::path::Path::new("/nonexistent-wefton-desktop-roots");
        let error = wefton_desktop::resolve_roots(missing, missing).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_not_enabled".into()
            ))
        );
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        std::fs::create_dir_all(runtime.join("refused")).unwrap();
        let error = wefton_desktop::resolve_roots(&runtime, dir.path()).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "desktop_needs_isolation".into()
            ))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_verbs_reach_the_engine_on_temp_roots() {
        // Temp roots with no session: verbs parse and reach the engine,
        // which reports not running (stop stays idempotent).
        let words = |argv: &[&str]| argv.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        let x11 = dir.path().join("x11");
        std::fs::create_dir_all(&runtime).unwrap();
        let roots = wefton_desktop::resolve_roots(&runtime, &x11).unwrap();
        for argv in [vec!["tree"], vec!["find", "x"], vec!["shot"]] {
            let mut out = Vec::new();
            let error = run_local(&words(&argv), &roots, &mut out).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "desktop_not_running".into()
                )),
                "{argv:?}"
            );
        }
        let mut out = Vec::new();
        run_local(&words(&["stop"]), &roots, &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains(" / "));
        // The host-only data dir is accepted and ignored in the sandbox.
        let mut out = Vec::new();
        run_local(
            &words(&["stop", "--data-dir", "/host/data"]),
            &roots,
            &mut out,
        )
        .unwrap();
        assert!(String::from_utf8(out).unwrap().contains(" / "));
        // Unknown flags usage-error, exactly like the host entry.
        let mut out = Vec::new();
        let error =
            run_local(&words(&["stop", "--actor", "agent:x"]), &roots, &mut out).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "usage_error".into()
            ))
        );
    }

    #[test]
    fn render_human_escapes_and_scrubs_desktop_tree_and_find() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let tree = serde_json::json!({
            "items": [format!("btn\x1b[2J\nFORGED {secret}")],
            "truncated": true,
            "full_path": "/tmp/a\x1b[31m"
        });
        let rendered = render_human("tree", &tree);
        assert!(!rendered.contains('\x1b'), "{rendered:?}");
        assert!(!rendered.contains("\nFORGED"), "{rendered:?}");
        assert!(!rendered.contains(secret), "{rendered:?}");
        assert!(rendered.contains("\\x1b[2J"), "{rendered:?}");
    }
}
