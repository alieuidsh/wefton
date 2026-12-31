use std::io::Write;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[cfg(target_os = "linux")]
fn usage_error(en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String("usage_error".into()))].into(),
    }
}

/// Shown in the help and in every refusal on platforms where host-service does not run.
#[cfg(not(target_os = "linux"))]
const NOT_ON_THIS_PLATFORM: &str = "On Windows this release has no host-service; it runs on Linux. / 此版本的 Windows 不提供 host-service；請在 Linux 上執行。\n";
#[cfg(target_os = "linux")]
const NOT_ON_THIS_PLATFORM: &str = "";

fn help_text() -> String {
    // Each row is its own literal: a `\` line continuation would strip the row indent.
    [
        "Usage: wefton host-service <serve|supervise|health|status|trees|relaunch|stop> [options]\n",
        "用法：wefton host-service <serve|supervise|health|status|trees|relaunch|stop> [選項]\n",
        NOT_ON_THIS_PLATFORM,
        "\n",
        "Subcommands / 子命令:\n",
        "  serve      Run the host lifecycle service over a per-user Unix socket (Linux) / 透過每使用者 Unix 通訊端執行主機生命週期服務\n",
        "  supervise  Launch and crash-relaunch host-service serve under relaunch policy / 依重啟原則監管並重啟主機服務\n",
        "  health     Read-only health probe via thin client / 透過精簡用戶端進行唯讀健康探測\n",
        "  status     Read-only project-scoped lifecycle status via thin client / 透過精簡用戶端查詢專案範圍生命週期狀態\n",
        "  trees      Read-only project-scoped registered trees via thin client / 透過精簡用戶端列出專案已註冊處理程序樹\n",
        "  relaunch   Read-only project-scoped relaunch ledger summary via thin client / 透過精簡用戶端查詢專案重啟帳本摘要\n",
        "  stop       Gracefully quiesce and stop host-service (mutating control) / 優雅靜止並停止主機服務（變更控制）\n",
        "\n",
        "Options / 選項:\n",
        "  --project <id>      Project identifier / 專案識別碼\n",
        "  --data-dir <path>   Data directory / 資料目錄\n",
        "  --idle-ms <ms>      Idle shutdown timeout for serve; default 600000, 0 stays resident / serve 閒置關閉逾時（毫秒），預設 600000，0 為常駐\n",
        "  --ready-file <path> Write server PID once listening / 監聽就緒後寫入伺服器 PID\n",
        "  --max-restarts <n>  Crash relaunch cap for supervise (default 3) / supervise 重啟上限\n",
        "  --spacing-ms <ms>   Crash relaunch spacing for supervise (default 10000) / supervise 重啟間隔（毫秒）\n",
    ]
    .concat()
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ParsedFlags {
    data_dir: Option<PathBuf>,
    project: Option<String>,
    idle_ms: Option<u64>,
    ready_file: Option<PathBuf>,
    max_restarts: Option<u32>,
    spacing_ms: Option<u64>,
    parent_pid: Option<u32>,
    expected_stop_revision: Option<u64>,
    parent_start_identity: Option<String>,
    parent_eof_stdin: bool,
    resume_stop_intent: bool,
}

#[cfg(target_os = "linux")]
fn parse_flags(sub: &str, args: &[String]) -> Result<ParsedFlags, WeftonError> {
    let mut parsed = ParsedFlags::default();
    let allow_serve = matches!(sub, "serve" | "supervise");
    let serve_only = sub == "serve";
    let allow_supervise = sub == "supervise";
    let allow_project = sub != "health";
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next_val = |idx: usize, name: &str| -> Result<&str, WeftonError> {
            let val = args.get(idx + 1).map(String::as_str).ok_or_else(|| {
                usage_error(
                    &format!("flag needs a value: {name}"),
                    &format!("旗標需要值：{name}"),
                )
            })?;
            if val.is_empty() || val.starts_with("--") {
                return Err(usage_error(
                    &format!("flag needs a value: {name}"),
                    &format!("旗標需要值：{name}"),
                ));
            }
            Ok(val)
        };
        match flag {
            "--data-dir" => {
                if parsed.data_dir.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --data-dir",
                        "重複旗標：--data-dir",
                    ));
                }
                parsed.data_dir = Some(PathBuf::from(next_val(i, "--data-dir")?));
                i += 2;
            }
            "--project" if allow_project => {
                if parsed.project.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --project",
                        "重複旗標：--project",
                    ));
                }
                parsed.project = Some(next_val(i, "--project")?.to_owned());
                i += 2;
            }
            "--idle-ms" if allow_serve => {
                if parsed.idle_ms.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --idle-ms",
                        "重複旗標：--idle-ms",
                    ));
                }
                let raw = next_val(i, "--idle-ms")?;
                parsed.idle_ms = Some(raw.parse::<u64>().map_err(|_| {
                    usage_error("--idle-ms must be an integer", "--idle-ms 必須為整數")
                })?);
                i += 2;
            }
            "--ready-file" if allow_serve => {
                if parsed.ready_file.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --ready-file",
                        "重複旗標：--ready-file",
                    ));
                }
                parsed.ready_file = Some(PathBuf::from(next_val(i, "--ready-file")?));
                i += 2;
            }
            "--max-restarts" if allow_supervise => {
                if parsed.max_restarts.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --max-restarts",
                        "重複旗標：--max-restarts",
                    ));
                }
                let raw = next_val(i, "--max-restarts")?;
                parsed.max_restarts = Some(raw.parse::<u32>().map_err(|_| {
                    usage_error(
                        "--max-restarts must be an integer",
                        "--max-restarts 必須為整數",
                    )
                })?);
                i += 2;
            }
            "--spacing-ms" if allow_supervise => {
                if parsed.spacing_ms.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --spacing-ms",
                        "重複旗標：--spacing-ms",
                    ));
                }
                let raw = next_val(i, "--spacing-ms")?;
                parsed.spacing_ms = Some(raw.parse::<u64>().map_err(|_| {
                    usage_error("--spacing-ms must be an integer", "--spacing-ms 必須為整數")
                })?);
                i += 2;
            }
            "--expected-stop-revision" if serve_only => {
                if parsed.expected_stop_revision.is_some() {
                    return Err(usage_error("duplicate stop revision", "重複的停止修訂版本"));
                }
                parsed.expected_stop_revision = Some(
                    next_val(i, "--expected-stop-revision")?
                        .parse()
                        .map_err(|_| usage_error("invalid stop revision", "停止修訂版本無效"))?,
                );
                i += 2;
            }
            "--parent-pid" if serve_only => {
                if parsed.parent_pid.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --parent-pid",
                        "重複旗標：--parent-pid",
                    ));
                }
                let raw = next_val(i, "--parent-pid")?;
                parsed.parent_pid = Some(raw.parse::<u32>().map_err(|_| {
                    usage_error("--parent-pid must be an integer", "--parent-pid 必須為整數")
                })?);
                i += 2;
            }
            "--parent-start-identity" if serve_only => {
                if parsed.parent_start_identity.is_some() {
                    return Err(usage_error(
                        "duplicate flag: --parent-start-identity",
                        "重複旗標：--parent-start-identity",
                    ));
                }
                parsed.parent_start_identity =
                    Some(next_val(i, "--parent-start-identity")?.to_owned());
                i += 2;
            }
            "--parent-eof-stdin" if serve_only => {
                if parsed.parent_eof_stdin {
                    return Err(usage_error(
                        "duplicate flag: --parent-eof-stdin",
                        "重複旗標：--parent-eof-stdin",
                    ));
                }
                parsed.parent_eof_stdin = true;
                i += 1;
            }
            "--resume-stop-intent" if serve_only => {
                if parsed.resume_stop_intent {
                    return Err(usage_error(
                        "duplicate flag: --resume-stop-intent",
                        "重複旗標：--resume-stop-intent",
                    ));
                }
                parsed.resume_stop_intent = true;
                i += 1;
            }
            other => {
                return Err(usage_error(
                    &format!("unknown or disallowed option for host-service {sub}: {other}"),
                    &format!("host-service {sub} 不支援或未知的選項：{other}"),
                ));
            }
        }
    }
    if (parsed.parent_pid.is_some()
        || parsed.parent_start_identity.is_some()
        || parsed.parent_eof_stdin)
        && (parsed.parent_pid.is_none() || parsed.parent_start_identity.is_none())
    {
        return Err(usage_error(
            "--parent-pid and --parent-start-identity must be supplied together",
            "--parent-pid 與 --parent-start-identity 必須同時提供",
        ));
    }
    Ok(parsed)
}

#[cfg(target_os = "linux")]
fn wire_error_code(code: &str) -> ErrorCode {
    match code {
        "InvalidInput" => ErrorCode::InvalidInput,
        "NotFound" => ErrorCode::NotFound,
        "Forbidden" => ErrorCode::Forbidden,
        "Conflict" => ErrorCode::Conflict,
        "Unsupported" => ErrorCode::Unsupported,
        "IoError" => ErrorCode::IoError,
        "IntegrityFailure" => ErrorCode::IntegrityFailure,
        _ => ErrorCode::Conflict,
    }
}

pub fn run(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> std::process::ExitCode {
    // No sandbox gate: inside a sandbox this command only reaches
    // sandbox-visible state (its data dir, processes, and mounts),
    // which the host already confines; the host's services are not
    // mounted into any sandbox.
    // No actor or lease check either, on purpose: the service
    // socket is per-user, so every caller is a same-user process that
    // already holds equivalent power over its own services. A worker's
    // sandbox never reaches this far: the worker gate in `main` refuses
    // the word before dispatch.
    match dispatch(argv, out) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(
                err,
                "error: {}",
                wefton_cli::text_table::localize_error(&error)
            );
            if error.code == ErrorCode::InvalidInput {
                std::process::ExitCode::from(2)
            } else {
                std::process::ExitCode::FAILURE
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn dispatch(argv: &[String], out: &mut dyn Write) -> Result<(), WeftonError> {
    let sub = argv.get(1).map(String::as_str).unwrap_or("--help");
    if matches!(sub, "--help" | "-h" | "help") {
        let _ = write!(out, "{}", help_text());
        return Ok(());
    }
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "host-service is not available on Windows in this release; it runs on Linux / 此版本的 Windows 不提供 host-service；請在 Linux 上執行".into(),
        details: [(
            "reason".into(),
            JsonValue::String("host_service_windows_named_pipe_pending".into()),
        )]
        .into(),
    })
}

#[cfg(target_os = "linux")]
fn dispatch(argv: &[String], out: &mut dyn Write) -> Result<(), WeftonError> {
    use super::host_service_ipc::{
        self, HostServiceClient, ParentBinding, ServeOptions, WireResponse,
    };
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_lifecycle::relaunch_ledger::{RelaunchPolicy, default_relaunch_policy};

    let sub = argv.get(1).map(String::as_str).unwrap_or("--help");
    if matches!(sub, "--help" | "-h" | "help") {
        let _ = write!(out, "{}", help_text());
        return Ok(());
    }
    if !matches!(
        sub,
        "serve" | "supervise" | "health" | "status" | "trees" | "relaunch" | "stop"
    ) {
        return Err(usage_error(
            &format!("unknown host-service subcommand: {sub}"),
            &format!("未知的 host-service 子命令：{sub}"),
        ));
    }
    let rest = argv.get(2..).unwrap_or_default();
    if rest.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        let _ = write!(out, "{}", help_text());
        return Ok(());
    }
    let flags = parse_flags(sub, rest)?;
    let data_dir = match flags.data_dir {
        Some(dir) => dir,
        None => crate::context_command::resolve_installed_context(argv)?.data_dir,
    };
    let project = flags.project;

    let emit_wire = |resp: WireResponse, out: &mut dyn Write| -> Result<(), WeftonError> {
        if let WireResponse::Error {
            code,
            reason,
            message,
        } = &resp
        {
            return Err(WeftonError {
                code: wire_error_code(code),
                message: message.clone(),
                details: [("reason".into(), JsonValue::String(reason.clone()))].into(),
            });
        }
        let text = serde_json::to_string(&resp).map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: format!("serialize failed / 序列化失敗: {e}"),
            details: Default::default(),
        })?;
        writeln!(out, "{text}").map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: format!("write failed / 寫入失敗: {e}"),
            details: Default::default(),
        })
    };

    match sub {
        "health" => {
            let resp = HostServiceClient::new(&data_dir).health()?;
            emit_wire(resp, out)
        }
        "status" => {
            let project_id = project.ok_or_else(|| {
                usage_error(
                    "host-service status requires --project",
                    "host-service status 需要 --project",
                )
            })?;
            let resp = HostServiceClient::new(&data_dir).status(&project_id)?;
            emit_wire(resp, out)
        }
        "trees" => {
            let project_id = project.ok_or_else(|| {
                usage_error(
                    "host-service trees requires --project",
                    "host-service trees 需要 --project",
                )
            })?;
            let resp = HostServiceClient::new(&data_dir).trees(&project_id)?;
            emit_wire(resp, out)
        }
        "relaunch" => {
            let project_id = project.ok_or_else(|| {
                usage_error(
                    "host-service relaunch requires --project",
                    "host-service relaunch 需要 --project",
                )
            })?;
            let resp = HostServiceClient::new(&data_dir).relaunch(&project_id)?;
            emit_wire(resp, out)
        }
        "stop" => {
            let project_id = project.ok_or_else(|| {
                usage_error(
                    "host-service stop requires --project",
                    "host-service stop 需要 --project",
                )
            })?;
            let resp = HostServiceClient::new(&data_dir).stop(&project_id)?;
            emit_wire(resp, out)
        }
        "serve" | "supervise" => {
            let project_id = project.ok_or_else(|| {
                usage_error(
                    &format!("host-service {sub} requires --project"),
                    &format!("host-service {sub} 需要 --project"),
                )
            })?;
            let context = GlobalContext {
                data_dir: data_dir.clone(),
                data_source: "cli".into(),
                actor: None,
                project: Some(project_id.clone()),
                json_output: true,
                platform: "linux".into(),
            };
            crate::n01_session_command::with_services_no_bootstrap(
                &context,
                Some(&project_id),
                |set, handles| {
                    let (state, execution) = crate::n01_session_command::inputs_of(set)?;
                    if sub == "serve" {
                        let parent_binding = match (flags.parent_pid, flags.parent_start_identity) {
                            (Some(pid), Some(start_identity)) => Some(ParentBinding {
                                pid,
                                start_identity,
                                exit_on_stdin_eof: flags.parent_eof_stdin,
                            }),
                            _ => None,
                        };
                        host_service_ipc::serve_at_revision(
                            state,
                            execution,
                            handles,
                            ServeOptions {
                                project_id: project_id.clone(),
                                idle_timeout: host_service_ipc::idle_timeout_of(flags.idle_ms),
                                ready_file: flags.ready_file,
                                shutdown: Arc::new(AtomicBool::new(false)),
                                parent_binding,
                                resume_stop_intent: flags.resume_stop_intent,
                            },
                            flags.expected_stop_revision,
                            || {
                                crate::n01_session_command::drain_runner_queue(
                                    set, handles, &context,
                                )
                            },
                        )?;
                        writeln!(out, "{{\"stopped\":true}}").map_err(|e| WeftonError {
                            code: ErrorCode::IoError,
                            message: format!("write failed / 寫入失敗: {e}"),
                            details: Default::default(),
                        })
                    } else {
                        let mut policy: RelaunchPolicy = default_relaunch_policy();
                        if let Some(max) = flags.max_restarts {
                            policy.count = max;
                        }
                        if let Some(spacing) = flags.spacing_ms {
                            policy.spacing_ms = spacing;
                        }
                        let exe = std::env::current_exe().map_err(|e| WeftonError {
                            code: ErrorCode::IoError,
                            message: format!("current_exe failed / 無法取得執行檔路徑: {e}"),
                            details: Default::default(),
                        })?;
                        let summary = host_service_ipc::supervise_child(
                            state,
                            execution,
                            handles,
                            host_service_ipc::SuperviseOptions {
                                exe: &exe,
                                project_id: &project_id,
                                policy: &policy,
                                idle_ms: flags.idle_ms,
                                ready_file: flags.ready_file.as_deref(),
                            },
                        )?;
                        let text = serde_json::to_string(&summary).map_err(|e| WeftonError {
                            code: ErrorCode::IoError,
                            message: format!("serialize failed / 序列化失敗: {e}"),
                            details: Default::default(),
                        })?;
                        writeln!(out, "{text}").map_err(|e| WeftonError {
                            code: ErrorCode::IoError,
                            message: format!("write failed / 寫入失敗: {e}"),
                            details: Default::default(),
                        })
                    }
                },
            )
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    fn help() -> String {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let _ = super::run(
            &["host-service".to_owned(), "--help".to_owned()],
            &mut out,
            &mut err,
        );
        assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
        String::from_utf8(out).expect("utf8 help")
    }

    #[test]
    fn help_lists_subcommands_and_options_indented() {
        let help = help();
        for name in [
            "serve",
            "supervise",
            "health",
            "status",
            "trees",
            "relaunch",
            "stop",
        ] {
            assert!(
                help.lines()
                    .any(|line| line.starts_with(&format!("  {name} "))),
                "subcommand {name} is not an indented row:\n{help}"
            );
        }
        assert!(
            help.lines()
                .any(|line| line.starts_with("  --data-dir <path> ")),
            "options are not indented rows:\n{help}"
        );
    }

    /// On Windows every host-service form is refused; the refusal and the help say so in
    /// product terms.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn windows_refusal_and_help_say_it_runs_on_linux() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let _ = super::run(
            &["host-service".to_owned(), "status".to_owned()],
            &mut out,
            &mut err,
        );
        assert!(out.is_empty());
        assert_eq!(
            String::from_utf8(err).expect("utf8 error"),
            "error: host-service is not available on Windows in this release; it runs on Linux / 此版本的 Windows 不提供 host-service；請在 Linux 上執行\n"
        );
        let help = help();
        assert!(
            help.contains(
                "On Windows this release has no host-service; it runs on Linux. / 此版本的 Windows 不提供 host-service；請在 Linux 上執行。"
            ),
            "{help}"
        );
    }

    #[test]
    fn help_prints_real_line_breaks() {
        let help = super::help_text();
        assert!(
            !help.contains('\\'),
            "help text must not contain a literal backslash"
        );
        let ready = help
            .lines()
            .find(|line| line.contains("--ready-file"))
            .expect("help documents --ready-file");
        assert!(
            !ready.contains("--max-restarts"),
            "--ready-file stays on its own line"
        );
    }
}
