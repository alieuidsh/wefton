use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_host_state::WindowsLoginFiles;
use wefton_isolation_backends::win_mxc_plan as plan;
use wefton_transports::windows_login::{AUTH_FILE_NAME, CODEX_RUNTIME_ID};

#[path = "windows_login_device.rs"]
mod device;

const MAX_SECONDS: u64 = 900;

type DeviceLogin =
    fn(&Path, &Path, Instant, &device::Cancellation, &mut dyn Write) -> Result<(), WeftonError>;

struct Runtime {
    command: &'static str,
    id: &'static str,
    directory: &'static str,
    approval: &'static str,
    credential: &'static str,
    device_login: DeviceLogin,
    status: fn(&Path, u64) -> Result<(), WeftonError>,
}

const RUNTIMES: &[Runtime] = &[Runtime {
    command: "codex",
    id: CODEX_RUNTIME_ID,
    directory: "login-codex",
    approval: plan::WINDOWS_LOGIN_APPROVAL_FILE,
    credential: AUTH_FILE_NAME,
    device_login: device::codex,
    status: plan::inspect_codex_login,
}];

pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let entry = Instant::now();
    let usage = || {
        failure(
            ErrorCode::InvalidInput,
            "usage_error",
            "Use wefton login codex, login status, or login revoke codex.",
            "請使用 wefton login codex、login status 或 login revoke codex。",
        )
    };
    let flags = super::review_support::Flags::parse_declared(
        &argv[1..],
        wefton_feature_ports::commands::flags::LOGIN,
    )
    .map_err(|_| usage())?;
    let words: Vec<&str> = flags.words.iter().map(String::as_str).collect();
    let confirmed = flags.has("confirmed");
    let seconds = flags
        .value("timeout")
        .map(|value| {
            value
                .parse::<u64>()
                .ok()
                .filter(|value| (1..=MAX_SECONDS).contains(value))
                .ok_or_else(usage)
        })
        .transpose()?;
    if flags.all("timeout").len() > 1 {
        return Err(usage());
    }
    checked_text(&context.data_dir)?;
    let resolved;
    let data_dir = if context.data_dir.is_relative() && !context.data_dir.as_os_str().is_empty() {
        resolved = wefton_host_state::core_locations::resolve_data_dir(Some(&context.data_dir))
            .map_err(root_error)?
            .path;
        &resolved
    } else {
        &context.data_dir
    };
    let runtime = |name: &str| {
        RUNTIMES
            .iter()
            .find(|runtime| runtime.command == name)
            .ok_or_else(usage)
    };
    match words.as_slice() {
        ["status"] if seconds.is_none() && !confirmed => {
            // Every chosen vendor with its state first, then the one next step.
            for runtime in RUNTIMES {
                if !crate::app_entry::readiness::present(data_dir, runtime.id) {
                    continue;
                }
                let text = match (runtime.status)(data_dir, plan::host_now_utc_secs()) {
                    Ok(()) => "approved / 已核准",
                    Err(error) if reason(&error) == Some("login_missing") => {
                        "no approval / 尚未核准"
                    }
                    Err(error) if reason(&error) == Some("approval_expired") => {
                        "approval expired / 核准已過期"
                    }
                    Err(error) if reason(&error) == Some("exclusive_use_not_held") => {
                        "login in use / 登入使用中"
                    }
                    Err(_) => "approval refused / 核准遭拒",
                };
                writeln!(out, "{}: {text}", runtime.command).map_err(output_error)?;
            }
            if crate::app_entry::readiness::terminal(flags.has("json")) {
                let answer = crate::app_entry::readiness::assess(context, None);
                writeln!(out, "{}", answer.screen(&wefton_cli::ui_text::lang()))
                    .map_err(output_error)?;
            }
        }
        ["revoke", name] if seconds.is_none() && !confirmed => {
            let runtime = runtime(name)?;
            require_login_person(context)?;
            let files = open_root(data_dir)?;
            let _operation = reserve(&files.identity().map_err(root_error)?)?;
            let removed = files.revoke(runtime.approval).map_err(|_| {
                failure(
                    ErrorCode::IoError,
                    "login_revoke_failed",
                    "The login approval could not be removed.",
                    "無法移除登入核准。",
                )
            })?;
            let message = if removed {
                "Login approval revoked. / 已撤銷登入核准。"
            } else {
                "There is no login approval to revoke. / 沒有可撤銷的登入核准。"
            };
            writeln!(out, "{}: {message}", runtime.command).map_err(output_error)?;
        }
        [name] => {
            let runtime = runtime(name)?;
            require_login_person(context)?;
            approve(
                runtime,
                data_dir,
                confirmed,
                entry + Duration::from_secs(seconds.unwrap_or(MAX_SECONDS)),
                out,
            )?
        }
        _ => return Err(usage()),
    }
    Ok(ExitCode::Success)
}

/// Signing in or revoking a sign-in is a person's act: the one
/// person question, so a made-up `human:<name>` over MCP, a channel,
/// a binding, or a sandbox signs nothing in or out. Without a
/// claimed actor the host user answers, as for every setup route.
fn require_login_person(context: &GlobalContext) -> Result<(), WeftonError> {
    let claim = context.actor.clone().or_else(|| {
        wefton_cli::cli_context::outside_sandbox().then(|| {
            let user = std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .unwrap_or_else(|_| "unknown".to_owned());
            format!("human:{user}")
        })
    });
    if wefton_cli::person::admit_person(claim.as_deref(), context.data_source == "worker-cli")
        .is_err()
    {
        return Err(failure(
            ErrorCode::Forbidden,
            "login_person_only",
            "only a person on the host can sign in or revoke a sign-in",
            "只有主機上的人員可以登入或撤銷登入",
        ));
    }
    Ok(())
}

fn approve(
    runtime: &Runtime,
    data_dir: &Path,
    confirmed: bool,
    deadline: Instant,
    out: &mut dyn Write,
) -> Result<(), WeftonError> {
    let console = if confirmed {
        None
    } else {
        Some(device::ConsoleInput::open()?)
    };
    let cancellation = device::Cancellation::install()?;
    cancellation.check(deadline)?;
    let files = open_root(data_dir)?;
    let root = files.identity().map_err(root_error)?;
    let _operation = reserve(&root)?;
    let prior = files
        .approval_identity(runtime.approval)
        .map_err(|_| approval_unavailable())?;
    let home = data_dir.join(runtime.directory);
    let (directory, identity) = files.open_directory(runtime.directory).map_err(|error| {
        if reason(&error) == Some("EUNSAFE") {
            failure(
                ErrorCode::Forbidden,
                "reparse_dir",
                "The dedicated login folder is a reparse point.",
                "專用登入資料夾為重解析點。",
            )
        } else {
            failure(
                error.code,
                "login_directory_unsafe",
                "The dedicated login folder could not be opened with an owner-only access list.",
                "無法以僅限擁有者的存取清單開啟專用登入資料夾。",
            )
        }
    })?;
    let canonical = std::fs::canonicalize(&home).map_err(root_error)?;
    let canonical = plan::strip_verbatim_prefix(checked_text(&canonical)?);
    let home = Path::new(&canonical);
    if plan::dir_identity_of(home).ok() != Some((identity.device, identity.inode)) {
        return Err(directory_changed());
    }
    let _credential_use = reserve(&identity)?;
    check_credential(&directory, runtime.credential, false)?;
    (runtime.device_login)(data_dir, home, deadline, &cancellation, out)?;
    check_credential(&directory, runtime.credential, true)?;

    if let Some(console) = console {
        writeln!(
            out,
            "Allow Wefton to use and refresh this login until revoked? Same-user descendants may access it. Press Y to approve or N to decline.\n允許 Wefton 使用及更新此登入，直到撤銷為止？同一使用者的子程序可能存取此資料。按 Y 核准或 N 拒絕。"
        ).and_then(|()| out.flush()).map_err(output_error)?;
        console.confirm(deadline, &cancellation)?;
    }

    cancellation.check(deadline)?;
    let (current, current_id) = files
        .open_directory(runtime.directory)
        .map_err(|_| directory_changed())?;
    if current_id != identity
        || plan::dir_identity_of(home).ok() != Some((identity.device, identity.inode))
    {
        return Err(directory_changed());
    }
    check_credential(&current, runtime.credential, true)?;
    if open_root(data_dir)?.identity().map_err(root_error)? != root {
        return Err(directory_changed());
    }
    let approval = serde_json::json!({
        "runtimeId": runtime.id,
        "approvedRoot": canonical,
        "volumeSerial": identity.device,
        "fileId": identity.inode,
        "allowRwRotate": true,
        "descendantAccessAccepted": true
    });
    cancellation.check(deadline)?;
    files
        .publish(runtime.approval, prior, approval.to_string().as_bytes())
        .map_err(|error| {
            if error.code == ErrorCode::Conflict {
                failure(
                    ErrorCode::Conflict,
                    "login_approval_changed",
                    "The existing login approval changed.",
                    "現有的登入核准已變更。",
                )
            } else {
                approval_unavailable()
            }
        })?;
    writeln!(
        out,
        "{}: login approved until revoked. / 登入已核准，直到撤銷為止。",
        runtime.command
    )
    .map_err(output_error)
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn check_credential(file: &std::fs::File, name: &str, required: bool) -> Result<(), WeftonError> {
    if WindowsLoginFiles::has_private_credential(file, name)
        .is_ok_and(|present| present || !required)
    {
        Ok(())
    } else {
        Err(failure(
            ErrorCode::Forbidden,
            "login_credential_unconfirmed",
            "The dedicated login credential could not be verified.",
            "無法驗證專用登入憑證。",
        ))
    }
}

fn reserve(
    identity: &wefton_state_ports::filesystem::EntryIdentity,
) -> Result<std::os::windows::io::OwnedHandle, WeftonError> {
    plan::reserve_windows_login_identity(identity.device, identity.inode).ok_or_else(|| {
        failure(
            ErrorCode::Conflict,
            "login_in_use",
            "Another operation is using the dedicated login or data directory.",
            "另一項操作正在使用專用登入或資料目錄。",
        )
    })
}

fn open_root(data_dir: &Path) -> Result<WindowsLoginFiles, WeftonError> {
    WindowsLoginFiles::open(data_dir).map_err(root_error)
}

fn root_error(_: impl std::fmt::Debug) -> WeftonError {
    failure(
        ErrorCode::Forbidden,
        "login_data_directory_unavailable",
        "The data directory could not be opened safely.",
        "無法安全開啟資料目錄。",
    )
}

fn approval_unavailable() -> WeftonError {
    failure(
        ErrorCode::IoError,
        "login_approval_unavailable",
        "The login approval could not be opened or saved safely.",
        "無法安全開啟或儲存登入核准。",
    )
}

fn directory_changed() -> WeftonError {
    failure(
        ErrorCode::Forbidden,
        "login_directory_changed",
        "The dedicated login directory changed.",
        "專用登入目錄已變更。",
    )
}

fn checked_text(path: &Path) -> Result<&str, WeftonError> {
    path.to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .ok_or_else(|| {
            failure(
                ErrorCode::InvalidInput,
                "login_path_invalid",
                "The login path must be text without control characters.",
                "登入路徑必須為不含控制字元的文字。",
            )
        })
}

fn output_error(_: std::io::Error) -> WeftonError {
    failure(
        ErrorCode::IoError,
        "login_output_failed",
        "Could not show the login prompt.",
        "無法顯示登入提示。",
    )
}

fn failure(code: ErrorCode, reason: &str, english: &str, traditional_chinese: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("[{reason}] {english} / {traditional_chinese}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}
