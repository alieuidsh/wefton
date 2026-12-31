//! `wefton home open|close|list`: the files and folders of this computer that the
//! leader opened, read-only, to agents of one project or of one task. The list
//! belongs to the project: opened once, it holds for every seat and turn until it
//! is closed.
//!
//! Besides the project a sandbox shows nothing of the computer. A worker cannot
//! open anything: it asks its leader, and the command is refused inside a
//! sandbox. The list is kept in wefton's data folder; no file of a project is
//! ever read as one.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::home_openings::{FILE, Opening, read};
use wefton_isolation_backends::home_view as view;
use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};

const MAX_OPENINGS: usize = 256;
const LOCK: wefton_state_ports::store::LockOptions = wefton_state_ports::store::LockOptions {
    timeout: Duration::from_secs(10),
    stale_after: Duration::from_secs(60),
};
/// What an agent that misses a file or folder is told.
pub const ASK_LEADER: &str =
    "that path is not open: ask your leader to run `wefton home open <full path>`";
pub const ASK_LEADER_ZH: &str = "該路徑沒有開放：請向負責人提出執行 `wefton home open <完整路徑>`";
const USAGE: &str = "use: wefton home <open|close|list> [<path>] [--proposed [--only <path,path>]] [--task <id>] --project <id> [--actor <actor>] [--data-dir <path>] [--json] / 用法：wefton home <open|close|list> [<路徑>] [--proposed [--only <路徑,路徑>]] [--task <id>] --project <id>";

fn failure(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: if zh.is_empty() {
            en.to_owned()
        } else {
            format!("{en} / {zh}")
        },
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub(crate) fn write(data_dir: &Path, openings: &[Opening]) -> Result<(), WeftonError> {
    let stop = |_| {
        failure(
            ErrorCode::InvalidInput,
            "home_openings_unwritable",
            "the list of opened paths cannot be written",
            "無法寫入已開放的路徑清單",
        )
    };
    let text = serde_json::to_vec_pretty(openings).map_err(|e| stop(std::io::Error::other(e)))?;
    if wefton_foundation::redact::scrub_bytes(&text) != text {
        return Err(stop(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "secret in home opening",
        )));
    }
    let partial = data_dir.join(format!("{FILE}.new"));
    std::fs::write(&partial, text).map_err(stop)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600)).map_err(stop)?;
    }
    std::fs::rename(&partial, data_dir.join(FILE)).map_err(stop)
}

fn audit(data_dir: &Path, actor: &str, action: &str, opening: &Opening) -> Result<(), WeftonError> {
    let audit = open_audit_log(AuditLogOptions {
        file: data_dir.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(10),
        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
    });
    let mut data = BTreeMap::new();
    data.insert(
        "path".into(),
        JsonValue::String(opening.path.display().to_string()),
    );
    if let Some(task) = &opening.task {
        data.insert("taskId".into(), JsonValue::String(task.clone()));
    }
    let event = sanitize_audit_event(
        actor,
        action,
        &JsonValue::String(opening.project.clone()),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    audit.append(&event, &mut |_| {})?;
    Ok(())
}

/// Why a path stays closed, for a person.
pub fn refusal_texts(closed: view::Closed) -> (String, String) {
    let count = closed.count;
    let (en, zh) = match closed.reason {
        view::OPEN_UNFINISHED => {
            return (
                format!(
                    "wefton searches a folder for secrets before it opens it, and did not finish: {count} files in the time it has; open a smaller folder"
                ),
                format!(
                    "wefton 開放資料夾前會先搜尋其中的機密，但在時限內只搜尋了 {count} 個檔案，未能完成；請開放較小的資料夾"
                ),
            );
        }
        view::OPEN_TOO_MANY if count > 0 => {
            return (
                format!(
                    "it holds {count} or more secrets, sockets and pipes to hide, more than fit; open a smaller folder"
                ),
                format!(
                    "其中需要隱藏的機密、socket 與管道有 {count} 個以上，超過上限；請開放較小的資料夾"
                ),
            );
        }
        view::OPEN_TOO_MANY => (
            "everything in it would be hidden (secrets, sockets or pipes)",
            "其中的內容全都需要隱藏（機密、socket 或管道）",
        ),
        view::OPEN_WHOLE_HOME => (
            "it is a whole home folder or holds one; open one file or folder inside",
            "它是整個家目錄或包含家目錄；請開放其中的單一檔案或資料夾",
        ),
        view::OPEN_RUNTIME_FOLDER => (
            "it is or holds a live runtime folder of the system (/dev, /proc, /run, /sys, /tmp)",
            "它是或包含系統執行中的資料夾（/dev、/proc、/run、/sys、/tmp）",
        ),
        view::OPEN_DATA_FOLDER => (
            "it lies in wefton's data folder or holds it",
            "它位於 wefton 的資料目錄內或包含該目錄",
        ),
        view::OPEN_DRIVE_COVERS => (
            "it is on a Windows drive and holds protected files, which cannot be covered there; open a smaller folder",
            "它在 Windows 磁碟機上且含有受保護的檔案，那裡無法遮住；請開放較小的資料夾",
        ),
        view::OPEN_MOVED => (
            "you cannot read it, or a link put there later leads elsewhere",
            "你無法讀取它，或之後放在那裡的連結指向別處",
        ),
        view::ROW_RED_LISTED => ("it is on the protected list", "它在保護清單上"),
        view::OPEN_PIPE | view::OPEN_SOCKET => (
            "it is a pipe or a socket: an agent could write through it to a program outside; open a folder or a plain file",
            "它是管道或 socket：代理可以透過它寫入外面的程式；請開放資料夾或一般檔案",
        ),
        view::OPEN_DEVICE => (
            "it is a device; open a folder or a plain file",
            "它是裝置；請開放資料夾或一般檔案",
        ),
        view::OPEN_NO_ANSWER => (
            "its disk did not answer in time (a network disk that is gone?)",
            "它所在的磁碟沒有及時回應（網路磁碟已中斷？）",
        ),
        view::OPENING_UNCOVERABLE => (
            "it holds a socket or a pipe whose name cannot be covered; open a smaller folder",
            "其中有名稱無法遮住的 socket 或管道；請開放較小的資料夾",
        ),
        view::OPEN_UNSEARCHED => (
            "it could not be searched, so it is covered as a whole",
            "它無法被搜尋，因此整個被遮住",
        ),
        view::OPEN_SIGN_IN => (
            "it belongs to a sign-in, and every sandbox keeps it covered",
            "它屬於登入資料，任何沙盒都會遮住它",
        ),
        _ => (
            "it is too large to check; open a smaller folder",
            "它大到無法檢查；請開放較小的資料夾",
        ),
    };
    (en.into(), zh.into())
}

/// What the agent and the leader are told of an opened path that a sandbox does
/// not have.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn left_out_texts(
    project: &str,
    refused: &wefton_isolation_backends::home_view::OpeningRefusal,
) -> (String, String) {
    let path = refused.path.display();
    let open = wefton_foundation::next_command::PrintedCommand::wefton(&["home", "open"])
        .raw("<path>")
        .flag("project", project);
    let open_zh = wefton_foundation::next_command::PrintedCommand::wefton(&["home", "open"])
        .raw("<路徑>")
        .flag("project", project);
    let close = wefton_foundation::next_command::PrintedCommand::wefton(&["home", "close"])
        .arg(path.to_string())
        .flag("project", project);
    let (en, zh) = refusal_texts(refused.closed);
    (
        format!(
            "Not in your sandbox although it was opened: {path} ({en}). The leader has been told. / 已開放但不在你的沙盒裡：{path}（{zh}）。已通知領導者。"
        ),
        format!(
            "Opened, but the agents do not have it: {path} ({en}). To give them something else, run `{open}`; close this one with `{close}`. / 已開放，但代理看不到：{path}（{zh}）。若要改為開放別的內容，請執行 `{open_zh}`；用 `{close}` 關閉這一個。"
        ),
    )
}

/// What the agent and the leader are told of an opened path that the project's
/// files name by its own path.
#[cfg(target_os = "linux")]
pub(crate) fn elsewhere_texts(
    project: &Path,
    named: &crate::home_proposals::Proposal,
) -> (String, String) {
    let (path, by) = (named.path.display(), &named.named_by);
    let (project, source) = (
        project.display().to_string(),
        named.path.display().to_string(),
    );
    let (command, note, note_zh) = if named.path.join(".git").exists() {
        // Advice text, not a started process: the one-function guard
        // scans for the word git in double quotes, so this keeps the
        // literal line with quoted values.
        (
            format!(
                "git -C {} -c protocol.file.allow=always submodule add {}",
                wefton_foundation::next_command::quote(&project),
                wefton_foundation::next_command::quote(&source)
            ),
            " (and commit it)",
            "（並提交）",
        )
    } else {
        (
            wefton_foundation::next_command::PrintedCommand::new("cp", &["-r"])
                .arg(&source)
                .arg(format!("{project}/"))
                .to_string(),
            " (and commit it)",
            "（並提交）",
        )
    };
    (
        format!(
            "{by} names {path}. In your sandbox it stands at /host{path}: read it there. A build that needs it at its own path cannot run here; report it as not run. / {by} 指名 {path}。它在你的沙盒中位於 /host{path}，請在那裡讀取。需要它位於原路徑的建置無法在此執行；請回報為未執行。"
        ),
        format!(
            "{by} names {path}, which agents have at /host{path} only: a build that needs it at its own path fails in a sandbox. To make it build, bring it into the project: `{command}`{note}, and name it there in {by}. / {by} 指名 {path}，代理只在 /host{path} 看得到它：需要原路徑的建置在沙盒中會失敗。若要能建置，請把它放進專案：`{command}`{note_zh}，並在 {by} 中改指該處。"
        ),
    )
}

/// The home folders of this computer.
#[cfg(target_os = "linux")]
pub(crate) fn homes() -> Result<Vec<PathBuf>, WeftonError> {
    use wefton_isolation_backends::{home_view::hidden_homes, host_inventory::HostInventoryOwner};
    Ok(hidden_homes(
        &HostInventoryOwner::system().snapshot()?.user_homes,
    ))
}

/// Whether `path` lies under a login mask: the sign-in folders of the one
/// function stay covered in every host view, so `home open` refuses them.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn sign_in_masked(
    path: &Path,
    masks: &[wefton_isolation_backends::linux_exec::HostMask],
) -> bool {
    masks.iter().any(|mask| {
        path.starts_with(
            mask.path
                .canonicalize()
                .unwrap_or_else(|_| mask.path.clone()),
        )
    })
}

/// A sign-in folder is covered in every sandbox, on the protected list or not.
#[cfg(target_os = "linux")]
fn is_sign_in(path: &Path) -> Result<bool, WeftonError> {
    let inventory =
        wefton_isolation_backends::host_inventory::HostInventoryOwner::system().snapshot()?;
    Ok(inventory
        .bwrap_login_masks()
        .into_iter()
        .any(|mask| path.starts_with(mask.path.canonicalize().unwrap_or(mask.path))))
}

/// The path to open: it exists and the one judge lets it in, as at every launch.
#[cfg(target_os = "linux")]
fn openable(data_dir: &Path, raw: &str) -> Result<PathBuf, WeftonError> {
    let path =
        wefton_isolation_backends::home_view::real_path(Path::new(raw)).ok_or_else(|| {
            failure(
                ErrorCode::NotFound,
                "home_path_missing",
                &format!("'{raw}' does not exist"),
                &format!("「{raw}」不存在"),
            )
        })?;
    if is_sign_in(&path)? {
        return Err(failure(
            ErrorCode::Forbidden,
            "home_path_is_sign_in",
            &format!(
                "'{}' cannot be opened: it belongs to a sign-in, and every sandbox keeps it covered",
                path.display()
            ),
            &format!(
                "無法開放「{}」：它屬於登入資料，任何沙盒都會遮住它",
                path.display()
            ),
        ));
    }
    wefton_isolation_backends::home_view::judge_opening(&path, &homes()?, data_dir)
        .map(|_| path.clone())
        .map_err(|reason| {
            let (en, zh) = refusal_texts(reason);
            let mut refused = failure(
                ErrorCode::Forbidden,
                "home_path_refused",
                &format!("'{}' cannot be opened: {en}", path.display()),
                &format!("無法開放「{}」：{zh}", path.display()),
            );
            refused
                .details
                .insert("why".into(), JsonValue::String(reason.reason.into()));
            refused
        })
}

#[cfg(not(target_os = "linux"))]
fn openable(_: &Path, _: &str) -> Result<PathBuf, WeftonError> {
    Err(failure(
        ErrorCode::Unsupported,
        "home_open_unsupported",
        "opening paths is for Linux sandboxes",
        "開放路徑僅適用於 Linux 沙盒",
    ))
}

/// Change the list under its lock: two commands at once lose nothing. The
/// opened or closed entries are audited.
fn change(
    data_dir: &Path,
    actor: &str,
    action: &str,
    edit: impl FnOnce(&mut Vec<Opening>) -> Result<Vec<Opening>, WeftonError>,
) -> Result<Vec<Opening>, WeftonError> {
    let _lock = wefton_storage::st_store::acquire_file_lock(
        &std::path::absolute(data_dir)
            .unwrap_or_else(|_| data_dir.to_owned())
            .join(format!("{FILE}.lock")),
        &LOCK,
    )?;
    let mut openings = read(data_dir)?;
    let changed = edit(&mut openings)?;
    if openings.len() > MAX_OPENINGS {
        return Err(failure(
            ErrorCode::InvalidInput,
            "home_openings_full",
            "too many opened paths; close some first",
            "開放的路徑太多；請先關閉一些",
        ));
    }
    write(data_dir, &openings)?;
    for opening in &changed {
        audit(data_dir, actor, action, opening)?;
    }
    Ok(changed)
}

/// Open judged paths to a project (or to one task of it), once each.
pub(crate) fn open_paths(
    data_dir: &Path,
    actor: &str,
    project: &str,
    task: Option<&str>,
    paths: Vec<PathBuf>,
) -> Result<Vec<Opening>, WeftonError> {
    change(data_dir, actor, "home.opened", |openings| {
        let new: Vec<Opening> = paths
            .into_iter()
            .map(|path| Opening {
                project: project.to_owned(),
                task: task.map(str::to_owned),
                path,
                by: actor.to_owned(),
                at: wefton_usage_rules::present::quota_utc_timestamp(std::time::SystemTime::now()),
            })
            .collect();
        openings.retain(|known| {
            !new.iter().any(|one| {
                (&known.project, &known.task, &known.path) == (&one.project, &one.task, &one.path)
            })
        });
        openings.extend(new.iter().cloned());
        Ok(new)
    })
}

/// What the project's files name outside it and is not open yet.
#[cfg(target_os = "linux")]
fn proposed(
    data_dir: &Path,
    project: &str,
    openings: &[Opening],
) -> Result<Vec<crate::home_proposals::Proposal>, WeftonError> {
    let Some(folder) = crate::red_list_command::project_folder(data_dir, project) else {
        return Ok(Vec::new());
    };
    let mut list = crate::home_proposals::proposals(&folder, &homes()?, data_dir);
    list.retain(|one| {
        !openings.iter().any(|open| {
            open.project == project && open.task.is_none() && one.path.starts_with(&open.path)
        })
    });
    Ok(list)
}

/// The paths of `home open --proposed [--only <path,path>]`.
#[cfg(target_os = "linux")]
fn proposed_paths(
    data_dir: &Path,
    project: &str,
    only: Option<&str>,
) -> Result<Vec<PathBuf>, WeftonError> {
    let list: Vec<PathBuf> = proposed(data_dir, project, &read(data_dir)?)?
        .into_iter()
        .filter(|one| one.closed.is_none() && !is_sign_in(&one.path).unwrap_or(true))
        .map(|one| one.path)
        .collect();
    let Some(only) = only else {
        return Ok(list);
    };
    only.split(',')
        .map(|word| {
            list.iter()
                .find(|path| path.as_path() == Path::new(word.trim()))
                .cloned()
                .ok_or_else(|| {
                    failure(
                        ErrorCode::NotFound,
                        "home_path_not_proposed",
                        &format!("'{word}' is not on the proposed list (see `wefton home list`)"),
                        &format!("「{word}」不在提議清單上（見 `wefton home list`）"),
                    )
                })
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn proposed_paths(_: &Path, _: &str, _: Option<&str>) -> Result<Vec<PathBuf>, WeftonError> {
    openable(Path::new(""), "").map(|path| vec![path])
}

struct Request {
    sub: String,
    path: Option<String>,
    proposed: bool,
    only: Option<String>,
    task: Option<String>,
    project: Option<String>,
    actor: Option<String>,
    json: bool,
}

fn parse(argv: &[String], context: &GlobalContext) -> Result<Request, WeftonError> {
    let usage = || failure(ErrorCode::InvalidInput, "usage_error", USAGE, "");
    let mut words = argv.iter().skip_while(|word| *word != "home").skip(1);
    let mut request = Request {
        sub: words.next().cloned().ok_or_else(usage)?,
        path: None,
        proposed: false,
        only: None,
        task: None,
        project: context.project.clone(),
        actor: context.actor.clone(),
        json: false,
    };
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" => request.json = true,
            "--proposed" => request.proposed = true,
            "--only" => request.only = Some(words.next().cloned().ok_or_else(usage)?),
            "--task" => request.task = Some(words.next().cloned().ok_or_else(usage)?),
            "--project" => request.project = Some(words.next().cloned().ok_or_else(usage)?),
            "--actor" => request.actor = Some(words.next().cloned().ok_or_else(usage)?),
            "--data-dir" => {
                words.next();
            }
            _ if word.starts_with("--") => return Err(usage()),
            _ if request.path.is_none() => request.path = Some(word.clone()),
            _ => return Err(usage()),
        }
    }
    let open = request.sub == "open";
    if (request.proposed && (!open || request.path.is_some()))
        || (request.only.is_some() && !request.proposed)
    {
        return Err(usage());
    }
    Ok(request)
}

/// A path as one safe line for a person.
fn shown(path: &Path) -> String {
    wefton_contracts::outside_text::OutsideText::new(path.to_string_lossy().into_owned())
        .plain_for_person(
            &wefton_foundation::redact::held_value_registry(),
            wefton_contracts::outside_text::PersonStyle::OneLine,
            512,
        )
}

/// Entrypoint for `wefton home open|close|list`.
pub fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(signal) = crate::red_list_command::detect_sandbox_or_worker_mode(context) {
        return Err(failure(
            ErrorCode::Forbidden,
            "home_open_in_sandbox",
            &format!("refused inside a sandbox ({signal}); {ASK_LEADER}"),
            &format!("沙盒內拒絕執行（{signal}）；{ASK_LEADER_ZH}"),
        ));
    }
    let request = parse(argv, context)?;
    let data_dir = &context.data_dir;
    let io = |_| {
        failure(
            ErrorCode::InvalidInput,
            "output_failed",
            "cannot write output",
            "無法寫出結果",
        )
    };
    let openings = read(data_dir)?;
    let project = request.project.clone().ok_or_else(|| {
        failure(
            ErrorCode::InvalidInput,
            "usage_error",
            "pass --project <id>",
            "請提供 --project <id>",
        )
    })?;
    if request.sub == "list" {
        let mine: Vec<&Opening> = openings.iter().filter(|o| o.project == project).collect();
        #[cfg(target_os = "linux")]
        let waiting: Vec<(PathBuf, String, Option<view::Closed>)> =
            proposed(data_dir, &project, &openings)?
                .into_iter()
                .map(|one| (one.path, one.named_by, one.closed))
                .collect();
        #[cfg(not(target_os = "linux"))]
        let waiting: Vec<(PathBuf, String, Option<view::Closed>)> = Vec::new();
        if request.json {
            let waiting: Vec<_> = waiting
                .iter()
                .map(|(path, by, closed)| {
                    serde_json::json!({ "path": path, "namedBy": by, "closed": closed.map(|closed| closed.reason) })
                })
                .collect();
            let text = serde_json::json!({ "openings": mine, "proposed": waiting });
            writeln!(out, "{text}").map_err(io)?;
        } else {
            let shortened = mine.iter().any(|o| shown(&o.path).chars().count() > 512)
                || waiting
                    .iter()
                    .any(|(path, _, _)| shown(path).chars().count() > 512);
            if mine.is_empty() {
                writeln!(out, "nothing is opened / 沒有開放任何路徑").map_err(io)?;
            }
            for o in mine {
                let task = o
                    .task
                    .as_deref()
                    .map(|t| format!("  task {t}"))
                    .unwrap_or_default();
                writeln!(out, "{}{task}  {} {}", shown(&o.path), o.by, o.at).map_err(io)?;
            }
            for (path, by, closed) in waiting {
                let (path, by) = (shown(&path), shown(Path::new(&by)));
                let (en, zh) =
                    closed.map_or_else(|| ("proposed".into(), "提議開放".into()), refusal_texts);
                writeln!(out, "not open: {path} (named by {by}): {en} / 未開放：{zh}")
                    .map_err(io)?;
            }
            if shortened {
                writeln!(out, "Some paths are shortened; repeat home list with --json for full paths / 部分路徑已截短；以 --json 重跑 home list 取得完整路徑").map_err(io)?;
            }
        }
        return Ok(ExitCode::Success);
    }
    let actor = crate::red_list_command::authorize_leader(
        data_dir,
        request.actor.clone(),
        Some(&project),
        context.data_source == "worker-cli",
    )?;
    let raw = || {
        request
            .path
            .clone()
            .ok_or_else(|| failure(ErrorCode::InvalidInput, "usage_error", USAGE, ""))
    };
    let list = |openings: &[Opening]| {
        let paths: Vec<_> = openings.iter().map(|one| shown(&one.path)).collect();
        paths.join(", ")
    };
    let task = request.task.as_deref();
    let done = match request.sub.as_str() {
        "open" => {
            let paths = if request.proposed {
                proposed_paths(data_dir, &project, request.only.as_deref())?
            } else {
                vec![openable(data_dir, &raw()?)?]
            };
            if paths.is_empty() {
                "nothing is proposed / 沒有提議開放的路徑".to_owned()
            } else {
                let opened = open_paths(data_dir, &actor, &project, task, paths)?;
                format!("opened read-only / 已唯讀開放: {}", list(&opened))
            }
        }
        "close" => {
            let raw = raw()?;
            let path = Path::new(&raw)
                .canonicalize()
                .or_else(|_| std::path::absolute(&raw))
                .unwrap_or_else(|_| PathBuf::from(&raw));
            let named = std::path::absolute(&raw).unwrap_or_else(|_| path.clone());
            let closed = change(data_dir, &actor, "home.closed", |openings| {
                let (closed, kept) = openings.drain(..).partition(|o: &Opening| {
                    o.project == project
                        && (o.path == path || o.path == named)
                        && o.task == request.task
                });
                *openings = kept;
                if Vec::is_empty(&closed) {
                    return Err(failure(
                        ErrorCode::NotFound,
                        "home_path_not_open",
                        "that path is not open (pass the same --task)",
                        "該路徑沒有開放（請帶相同的 --task）",
                    ));
                }
                Ok(closed)
            })?;
            format!("closed / 已關閉: {}", list(&closed))
        }
        _ => return Err(failure(ErrorCode::InvalidInput, "usage_error", USAGE, "")),
    };
    if request.json {
        writeln!(
            out,
            "{}",
            serde_json::json!({ "ok": true, "message": done })
        )
        .map_err(io)?;
    } else {
        writeln!(out, "{done}").map_err(io)?;
    }
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod secret_gate_tests {
    use super::*;
    #[test]
    fn home_list_points_to_complete_json_for_a_long_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = format!("/srv/example/{}end", "component/".repeat(80));
        write(
            dir.path(),
            &[Opening {
                project: "p".into(),
                task: None,
                path: path.clone().into(),
                by: "human:test".into(),
                at: String::new(),
            }],
        )
        .unwrap();
        let context = GlobalContext {
            data_dir: dir.path().into(),
            data_source: "flag".into(),
            project: Some("p".into()),
            actor: Some("human:test".into()),
            json_output: false,
            platform: "linux".into(),
        };
        let args = ["home", "list"].map(str::to_owned);
        let mut out = Vec::new();
        run(&args, &context, &mut out).unwrap();
        let plain = String::from_utf8(out).unwrap();
        assert!(plain.contains("--json"), "{plain}");
        let json_args = ["home", "list", "--json"].map(str::to_owned);
        let mut out = Vec::new();
        run(&json_args, &context, &mut out).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json["openings"][0]["path"], path);
    }

    #[test]
    fn secret_bearing_opening_is_refused_before_writing() {
        let dir = std::env::temp_dir().join(format!("home-openings-secret-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let secret = vec![Opening {
            project: "p".into(),
            task: None,
            path: PathBuf::from("/home/u/sk-AbCdEfGh12345678"),
            by: "human:test".into(),
            at: String::new(),
        }];
        assert!(write(&dir, &secret).is_err());
        assert!(!dir.join(FILE).exists());
        let clean = vec![Opening {
            project: "p".into(),
            task: None,
            path: PathBuf::from("/home/u/docs"),
            by: "human:test".into(),
            at: String::new(),
        }];
        write(&dir, &clean).unwrap();
        assert!(dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_a_launch_leaves_out_is_said_with_the_number_and_the_command() {
        let refused = view::OpeningRefusal {
            path: "/srv/data".into(),
            closed: view::Closed {
                reason: view::OPEN_UNFINISHED,
                count: 700_000,
            },
        };
        let (own, leader) = left_out_texts("p1", &refused);
        for text in [&own, &leader] {
            assert!(text.contains("/srv/data") && text.contains("700000 files"));
            assert!(text.contains("700000 個檔案"), "{text}");
        }
        assert!(leader.contains("wefton home close /srv/data --project p1"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_leads_out_is_answered_with_its_place_and_a_command() {
        let named = crate::home_proposals::Proposal {
            path: "/srv/lib".into(),
            named_by: "Cargo.toml".into(),
            closed: None,
        };
        let (own, leader) = elsewhere_texts(Path::new("/home/a/my app"), &named);
        assert!(own.contains("/host/srv/lib") && own.contains("Cargo.toml"));
        assert!(
            leader.contains("cp -r /srv/lib '/home/a/my app/'"),
            "{leader}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_repository_suggestion_enables_file_transport_and_mentions_commit() {
        let root = std::env::temp_dir().join(format!(
            "wefton-home-repo-suggestion-{}",
            std::process::id()
        ));
        let source = root.join("source");
        let project = root.join("project");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(dir)
                    .args(args)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&source, &["init", "-q"]);
        git(
            &source,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "initial",
            ],
        );
        git(&project, &["init", "-q"]);
        let named = crate::home_proposals::Proposal {
            path: source,
            named_by: "Cargo.toml".into(),
            closed: None,
        };
        let (_, leader) = elsewhere_texts(&project, &named);
        let command = leader.split('`').nth(1).unwrap();
        let result = std::process::Command::new("sh")
            .args(["-c", command])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(result.success(), "{leader}");
        assert!(project.join(".gitmodules").exists());
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            leader.contains("and commit it") && leader.contains("並提交"),
            "{leader}"
        );
    }
}

#[cfg(test)]
mod sweepwordc_usage_test {
    #[test]
    fn usage_error_has_no_empty_translation_suffix() {
        let error = super::failure(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "usage_error",
            super::USAGE,
            "",
        );
        assert!(!error.message.ends_with(" / "));
    }
}
