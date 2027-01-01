mod backup_command;

use std::io::Write;
use wefton_cli::cli_output::{ExitCode, exit_code};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

mod next_step;
#[cfg(target_os = "linux")]
mod worker_cli_command;
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod worker_host;

// The published program (engine/) calls this after its own hidden argument.
/// Whatever this process was started with beyond the three standard streams
/// stays with it: nothing it starts, a sandbox least of all, takes it along.
/// What wefton hands to a child on purpose it unmarks at that spawn.
#[cfg(target_os = "linux")]
fn keep_inherited_descriptors_here() -> std::io::Result<()> {
    // SAFETY: close_range with the close-on-exec flag closes nothing; it only
    // sets a flag on the descriptors in the range.
    #[allow(unsafe_code)]
    let done = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3_u32,
            u32::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    if done == 0 {
        return Ok(());
    }
    // Kernels below 5.11 do not know the flag, below 5.9 not the call.
    mark_listed_descriptors()
}

/// Set close-on-exec on every descriptor above 2 that /proc names.
#[cfg(target_os = "linux")]
fn mark_listed_descriptors() -> std::io::Result<()> {
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let Some(fd) = entry?
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
            .filter(|fd| *fd >= 3)
        else {
            continue;
        };
        // SAFETY: F_SETFD only sets a flag; a number that is closed by now
        // answers EBADF.
        #[allow(unsafe_code)]
        let set = unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        if set == -1 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EBADF) {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod descriptor_tests {
    #[test]
    #[allow(unsafe_code)]
    fn the_listing_marks_an_inherited_descriptor() {
        // SAFETY: dup of stdin and fcntl on the descriptor just made.
        unsafe {
            let fd = libc::dup(0);
            assert!(fd >= 3);
            assert_eq!(libc::fcntl(fd, libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            super::mark_listed_descriptors().unwrap();
            assert_ne!(libc::fcntl(fd, libc::F_GETFD) & libc::FD_CLOEXEC, 0);
            libc::close(fd);
        }
    }
}

pub(crate) fn main() -> std::process::ExitCode {
    use wefton_contracts::outside_text::{Outside, Screen};
    #[cfg(target_os = "linux")]
    wefton_process::scope_holder::enter();
    wefton_foundation::local_time::install(wefton_host_state::local_clock::utc_offset);
    wefton_messages::request::install_folder_reader(wefton::project_main::request_folder_mark);
    #[cfg(any(target_os = "linux", windows))]
    wefton::app_entry::install_seat_stand();
    #[cfg(target_os = "linux")]
    if keep_inherited_descriptors_here().is_err() {
        wefton_foundation::eprintln_clean!(
            "wefton cannot keep its open files from the programs it starts, so it does not start / 無法防止子程式繼承已開啟的檔案，因此不啟動"
        );
        return std::process::ExitCode::FAILURE;
    }
    remember_environment_secrets();
    scrub_crash_texts();
    wefton_messages::task_lifecycle::set_default_git_port(std::sync::Arc::new(
        wefton_process::worktree_git::GitRunAdapter,
    ));
    #[cfg(windows)]
    wefton_isolation_backends::win_mxc_os::set_grant_audit_mirror(mirror_grant_audit_line);
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new("--wefton-bwrap-exec")) {
            wefton_isolation_backends::bwrap_launch::exec_helper(args);
        }
    }
    // A turn's forwarder re-enters this executable inside the sandbox.
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref()
            == Some(std::ffi::OsStr::new(
                wefton::app_entry::turn_relay::FORWARD_FLAG,
            ))
        {
            wefton::app_entry::turn_relay::forward_main(args);
        }
    }
    // A test-only relay holder for the crash test; test builds only.
    #[cfg(all(target_os = "linux", feature = "test-runtime"))]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new("--wefton-relay-hold")) {
            wefton::app_entry::turn_relay::relay_hold_main(args);
        }
    }
    // The setup canary re-enters this executable inside the sandbox; it must
    // stay ahead of argument parsing and service composition.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            wefton_isolation_backends::sandbox_canary::PROBE_FLAG,
        ))
    {
        let rest: Vec<String> = std::env::args_os()
            .skip(2)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        std::process::exit(wefton_isolation_backends::sandbox_canary::run_inside(&rest));
    }
    // The browser holder re-enters this executable detached; it owns the
    // sandboxed browser between CLI calls and must stay ahead of dispatch.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--wefton-browser-watchdog"))
    {
        let Some(path) = std::env::args_os().nth(2) else {
            return std::process::ExitCode::from(2);
        };
        std::process::exit(wefton::browser_session::run_watchdog(std::path::Path::new(
            &path,
        )));
    }
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(wefton::turn_supervisor::DESKTOP_FLAG))
    {
        return if std::env::args_os()
            .nth(2)
            .and_then(|arg| wefton::turn_supervisor::desktop_start_main(arg.to_str()?).ok())
            .is_some()
        {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    // The turn supervisor re-enters this executable inside the sandbox;
    // it runs the agent as its child and keeps the browser door for the
    // turn. Must stay ahead of argument parsing and dispatch.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            wefton_isolation_backends::bwrap_launch::SUPERVISOR_FLAG,
        ))
    {
        let rest: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
        std::process::exit(wefton::turn_supervisor::run_supervisor(&rest));
    }
    // The turn reaper re-enters this executable as the supervisor's
    // child; it watches one supervisor and reclaims the turn folder
    // promptly when that supervisor is killed. Must stay ahead of
    // argument parsing and dispatch.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            wefton_isolation_backends::bwrap_launch::REAPER_FLAG,
        ))
    {
        let rest: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
        std::process::exit(wefton::turn_supervisor::run_reaper(&rest));
    }
    // The in-sandbox browser host re-enters this executable inside the
    // sandbox; it starts the browser and forwards its debugging socket.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--wefton-browser-in-sandbox"))
    {
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
        let (Some(sock), Some(token)) = (args.first(), args.get(1)) else {
            return std::process::ExitCode::from(2);
        };
        let Some(token) = token.to_str() else {
            return std::process::ExitCode::from(2);
        };
        let Some((env, browser)) = wefton::browser_session::split_in_sandbox_args(&args[2..])
        else {
            return std::process::ExitCode::from(2);
        };
        std::process::exit(wefton::browser_session::run_in_sandbox_host(
            std::path::Path::new(sock),
            token,
            &env,
            &browser,
        ));
    }
    // A desktop launch on a shared network re-enters this executable as the
    // guest entry: restrict the whole sandbox tree with Landlock, then exec
    // the runtime. Must stay ahead of dispatch (it runs inside the sandbox).
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            wefton_isolation_backends::desktop_launch::LANDLOCK_EXEC_FLAG,
        ))
    {
        let rest: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
        wefton_isolation_backends::desktop_launch::exec_landlocked(&rest);
    }
    // The process-container probe re-enters this executable inside the container.
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            wefton_isolation_backends::mxc_mode_child::CHILD_FLAG,
        ))
    {
        let rest: Vec<String> = std::env::args_os()
            .skip(2)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        std::process::exit(wefton_isolation_backends::mxc_mode_child::run_inside(&rest));
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--wefton-code-parse-child"))
    {
        let batch = std::env::args_os().nth(2).as_deref() == Some(std::ffi::OsStr::new("--batch"));
        let extractor = wefton_code_index::ts_extractor::TreeSitterExtractor::global();
        let code = if batch {
            wefton_code_index::bounds::run_parse_child_batch_stdio(extractor)
        } else {
            wefton_code_index::bounds::run_parse_child_stdio(extractor)
        };
        std::process::exit(code);
    }
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            wefton_isolation_backends::win_egress::relay::INTERNAL_FLAG,
        ))
    {
        #[cfg(target_os = "windows")]
        {
            let argv: Vec<String> = std::env::args_os()
                .skip(1)
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            wefton_isolation_backends::win_egress::relay::run_helper_and_exit(&argv);
        }
        #[cfg(not(target_os = "windows"))]
        {
            wefton_foundation::eprintln_clean!(
                "error: {} is not supported on this platform",
                wefton_isolation_backends::win_egress::relay::INTERNAL_FLAG
            );
            return std::process::ExitCode::FAILURE;
        }
    }
    let Ok(argv) = std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    else {
        wefton_foundation::eprintln_clean!("error: arguments must be valid UTF-8");
        return std::process::ExitCode::from(2);
    };
    // Batch lives in the CLI crate, which does not depend on the host translator.
    let mut argv = argv;
    // The interactive entry starts with the same live checks as status.
    // Redirected invocations retain the usage contract.
    if argv.is_empty() && std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        argv.push("status".to_owned());
    }
    if argv.first().is_some_and(|word| word == "batch") {
        for i in 1..argv.len().saturating_sub(1) {
            if argv[i] == "--file" {
                match wefton::context_defaults::translate_cli_path(&argv[i + 1]) {
                    Ok(path) => argv[i + 1] = path,
                    Err(error) => {
                        wefton_foundation::eprintln_clean!("error: {}", error.message);
                        return std::process::ExitCode::from(2);
                    }
                }
            }
        }
    }
    // Internal media-encoder child of this same executable (stdio frame
    // protocol only, like `--wefton-index-child`). It is not a command-table
    // command: it requires an explicit `--data-dir` and never dispatches.
    if argv.first().is_some_and(|arg| arg == "__media-child") {
        let mut data_dir: Option<std::path::PathBuf> = None;
        let mut it = argv.iter().skip(1);
        while let Some(arg) = it.next() {
            if let Some(val) = arg.strip_prefix("--data-dir=") {
                data_dir = Some(std::path::PathBuf::from(val));
            } else if arg == "--data-dir"
                && let Some(val) = it.next()
            {
                data_dir = Some(std::path::PathBuf::from(val));
            }
        }
        let Some(data_dir) = data_dir else {
            wefton_foundation::eprintln_clean!(
                "error: __media-child requires --data-dir / __media-child 需要 --data-dir"
            );
            return std::process::ExitCode::from(2);
        };
        let code = wefton_library::media::run_media_child_stdio(&data_dir);
        return std::process::ExitCode::from(code as u8);
    }
    // No role gate at the entry: inside a sandbox every command only
    // reaches sandbox-visible state, while channel wire routes ride
    // the turn's channel to the host, which gates them by the role it
    // bound at launch.
    #[cfg(target_os = "linux")]
    if let Some(exit) = worker_cli_command::run(&argv) {
        return exit;
    }
    // A wefton started inside an agent space is never the leader, whatever it claims with
    // --actor or its environment: refuse before any data folder, store or lock is opened.
    #[cfg(windows)]
    if !argv.first().is_some_and(|word| word == "version")
        && let Err(error) = wefton_process::win_process::refuse_caller_in_space()
    {
        // The `sandbox prove` canary probes from inside its space and reports what it saw.
        if let Some(exit) = wefton::win_sandbox_prove::probe_child_from_env(&argv) {
            return exit;
        }
        // The worker channel the launch named in this space's environment is the only way
        // out; its host side decides what the token admits.
        if let Some(exit) = wefton::app_entry::win_worker_cli::forward_from_env(&argv) {
            return exit;
        }
        let zh = match error.details.get("message_zh_tw") {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => format!(" / {text}"),
            _ => String::new(),
        };
        let detail = wefton_cli::cli_output::refusal_detail_suffix(&error);
        wefton_foundation::eprintln_clean!("error: {}{zh}{detail}", error.message);
        return std::process::ExitCode::FAILURE;
    }
    #[cfg(windows)]
    if argv
        .first()
        .is_some_and(|word| word == wefton::worker_cli_wire::HOST_FLAG)
    {
        return match worker_host::dispatch_host(&argv[1..]) {
            Ok(code) => code,
            Err(()) => {
                wefton_foundation::eprintln_clean!("{}", wefton::worker_cli_wire::REFUSED);
                std::process::ExitCode::FAILURE
            }
        };
    }
    // Never locked for longer than one write: the turn's heartbeat thread
    // writes its lines while the command runs, and a held lock left it waiting
    // until the end, so every turn over one heartbeat ended "unconfirmed".
    let stderr = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
    #[cfg(target_os = "linux")]
    if argv.iter().any(|arg| arg == "--wefton-index-child")
        && let Err(e) = rustix::process::setpriority_process(None, 19)
    {
        let mut stderr = stderr;
        let _ = writeln!(stderr, "error: cannot lower indexing priority: {e}");
        return std::process::ExitCode::FAILURE;
    }
    let handlers =
        wefton::installed_command_handlers(backup_command::run, wefton::task_close::dispatch);
    if argv.first().is_some_and(|word| word == "mcp") {
        return run_mcp(&argv, version, &handlers);
    }
    // Arguments are stored by several commands; they are masked once, here.
    let argv = wefton_foundation::redact::scrub_args(&argv);
    // `wait` is a delivery: its messages count as read only when they
    // went out whole, so the compacting preview writer never serves it.
    let route = (
        argv.first().map(String::as_str),
        argv.get(1).map(String::as_str),
    );
    let mail_reader = matches!(
        route,
        (Some("wait" | "inbox" | "status"), _)
            | (Some("message"), Some("show"))
            | (Some("runner"), Some("status"))
    );
    let compact = wefton::agent_output::text_reply(&argv)
        && !mail_reader
        && !matches!(
            route,
            (Some("task"), Some("show")) | (Some("review"), Some("verify"))
        )
        && (std::env::var_os("WEFTON_COMPACT_OUTPUT").is_some_and(|value| value == "1")
            || wefton_cli::sandbox_role::answer().evidence.is_some());
    let mut stdout = next_step::Tracked::new(wefton::agent_output::stdout(compact));
    if argv.first().map(String::as_str) == Some("wait") {
        stdout = stdout.strict_pipe();
    }
    let mut stderr = next_step::Tracked::new(stderr);
    let context = match wefton::context_command::resolve_installed_context(&argv) {
        Ok(context) => context,
        Err(error) => {
            #[cfg(unix)]
            if let Some(report) = wefton::app_entry::refused_folder_report(&argv, &error) {
                let _ = writeln!(stdout, "{report}");
                return std::process::ExitCode::FAILURE;
            }
            let usage = error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
                && matches!(
                    error.details.get("reason"),
                    Some(wefton_foundation::core_error::JsonValue::String(reason))
                    if reason == "usage_error"
                );
            // JSON output keeps the English message byte for byte.
            let shown = if argv.iter().any(|arg| arg == "--json") {
                error.message.clone()
            } else {
                wefton_cli::text_table::localize_error(&error).into_owned()
            };
            let _ = writeln!(stderr, "{}", Screen::refusal(Outside::read(shown)));
            let exit = if usage { 2 } else { 1 };
            // The JSON object keeps both languages, whatever language the line above has.
            let raw = format!("error: {}", error.message);
            if let Some(refusal) = next_step::json_refusal(&argv, exit, false, raw.as_bytes()) {
                let _ = writeln!(stdout, "{}", Screen::json(&refusal));
            }
            return std::process::ExitCode::from(exit);
        }
    };
    if let Some(error) = wefton::context_defaults::broken_pointer_refusal(&argv, &context) {
        wefton_foundation::eprintln_clean!("error: {}", error.message);
        return std::process::ExitCode::FAILURE;
    }
    if argv
        .first()
        .is_some_and(|word| matches!(word.as_str(), "help" | "--help" | "-h"))
    {
        let mut topic = wefton_cli::cli_help::help_topic(&argv);
        if topic.first().is_some_and(|word| word == "host-service") {
            topic.push("--help".to_owned());
            return wefton::app_entry::host_service_cli::run(&topic, &mut stdout, &mut stderr);
        }
    }
    if argv.first().is_some_and(|word| word == "host-service") {
        return wefton::app_entry::host_service_cli::run(&argv, &mut stdout, &mut stderr);
    }
    if context.data_source == "default"
        && let Some(folder) = wefton_host_state::core_locations::ignored_data_folder()
    {
        let folder = Screen::inline(Outside::read(folder.display().to_string()), usize::MAX);
        let _ = writeln!(
            stderr,
            "note: {folder} was not used; to use it on purpose: --data-dir {folder} / 未使用 {folder}；確定要用請加 --data-dir {folder}"
        );
    }
    let recovery = store_recovery(route);
    let install_only = recovery.is_none();
    if let Some(recovery) = recovery {
        wefton_storage::st_store::prepare_disk_space(&context.data_dir, recovery);
    }
    // No eager look note at program start: commands that consult the list
    // note their own event, and read-only commands (`status`, `setup fetch
    // --check`, dry runs) must not write. A lost event only delays one
    // opportunistic look.
    let guidance = wefton::guide_hint::Invocation::begin(&argv, &context);
    let set_by_pointer = context.data_source == "pointer";
    let data_dir = context.data_dir.clone();
    // Every scope this run starts joins the run slice named from this data
    // folder, carrying the pool; helper scopes that resolve no budget of
    // their own take the computed pool through this fallback.
    #[cfg(target_os = "linux")]
    wefton_isolation_backends::bwrap_launch::set_run_fallback(data_dir.clone());
    // No startup recovery of git admin entries: nothing of ours ever
    // restores, reverts or deletes an entry of a person's `.git`, so there
    // is nothing to finish after a crash.
    let stored_in = data_dir.clone();
    let data_source = context.data_source.clone();
    let fresh = !install_only && wefton::data_mark::is_fresh(&data_dir);
    let _mark = MarkMade(fresh.then_some(data_dir));
    let result = wefton_cli::compose::run_installed_command_with_ports(
        &argv,
        context.clone(),
        version,
        &handlers,
        &mut stdout,
        &mut stderr,
        Some(wefton_cli::cli_batch::BatchPorts {
            boundary: wefton::context_command::boundary_for,
            audit: |root| {
                Box::new(wefton_storage::st_audit_log::open_audit_log(
                    wefton_storage::st_audit_log::AuditLogOptions {
                        file: root.join("audit.log"),
                        lock_timeout: std::time::Duration::from_secs(10),
                        max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
                    },
                ))
            },
        }),
    );
    for rejection in wefton::app_entry::drain_acp_rejections() {
        let _ = writeln!(
            stderr,
            "{}",
            Screen::inline(Outside::read(rejection), usize::MAX)
        );
    }
    let exit = match result {
        Ok(outcome) => match exit_code(outcome) as u8 {
            0 => {
                renew_after_success(&argv, &context);
                0
            }
            code => failed_exit(&argv, code, false),
        },
        Err(mut failure) => {
            if let Some(call) = &guidance {
                call.refusal(&failure.cause);
            }
            if set_by_pointer {
                failure.cause = wefton_host_state::data_root::with_pointer_source(failure.cause);
            }
            #[cfg(target_os = "linux")]
            wefton::storage_words::explain(&mut failure.cause, &stored_in);
            let held = wefton_foundation::redact::held_value_registry();
            let lock_detail = wefton_cli::cli_output::lock_failure_suffix(&failure.cause);
            let detail = if lock_detail.is_empty() {
                wefton_cli::cli_output::refusal_detail_suffix(&failure.cause)
            } else {
                lock_detail
            };
            let message = wefton_foundation::redact::scrub_secrets(
                &format!("{}{detail}", failure.cause.message),
                &held,
            );
            // JSON output keeps the English message byte for byte.
            let shown = if argv.iter().any(|arg| arg == "--json") {
                message.clone()
            } else {
                wefton_foundation::redact::scrub_secrets(
                    &format!(
                        "{}{detail}",
                        wefton_cli::text_table::localize_error(&failure.cause)
                    ),
                    &held,
                )
            };
            if let Some(screen) = wefton::app_entry::refusal_screen(&context, &failure.cause, &argv)
            {
                let _ = writeln!(stderr, "{screen}");
            } else if matches!(
                (
                    argv.first().map(String::as_str),
                    argv.get(1).map(String::as_str)
                ),
                (Some("task"), Some("create" | "show"))
                    | (Some("dispatch"), Some("plan" | "launch"))
            ) && argv.iter().any(|arg| arg == "--json")
                && let Some(wefton_foundation::core_error::JsonValue::String(reason)) =
                    failure.cause.details.get("reason")
            {
                let mut refusal = serde_json::json!({"reason":reason,"message":message});
                if let Some(wefton_foundation::core_error::JsonValue::String(cause)) =
                    failure.cause.details.get("cause")
                {
                    refusal["cause"] = cause.clone().into();
                }
                let _ = writeln!(stderr, "{}", Screen::json(&refusal.to_string()));
            } else {
                let refusal = if matches!(
                    failure.cause.details.get("screen"),
                    Some(wefton_foundation::core_error::JsonValue::Bool(true))
                ) {
                    // This error already has separate command and outside lines.
                    Screen::steps(&format!("error: {message}"), &|command| {
                        wefton::command_at_data_dir(command, &stored_in, &data_source)
                    })
                } else {
                    Screen::refusal(Outside::read(shown))
                };
                let _ = writeln!(stderr, "{refusal}");
                // A refusal names the one command that helps after its
                // error, never before it, and only for a person: a machine
                // reader's stderr stays as it was on main.
                if !argv.iter().any(|arg| arg == "--json")
                    && let Some(wefton_foundation::core_error::JsonValue::String(next)) =
                        failure.cause.details.get("next")
                    && !next.trim().is_empty()
                {
                    let mut screen = Screen::default();
                    let next = wefton::command_at_data_dir(next.clone(), &stored_in, &data_source);
                    screen.ours(format!("next: {next}"));
                    let _ = writeln!(stderr, "{}", screen.render());
                }
            }
            failed_exit(
                &argv,
                1,
                wefton_state_ports::effects::is_suspended(&failure.cause),
            )
        }
    };
    let written = !stdout.copy.is_empty();
    if let Some(refusal) = next_step::json_refusal(&argv, exit, written, &stderr.copy) {
        let _ = writeln!(stdout, "{}", Screen::json(&refusal));
    }
    for rejection in wefton::app_entry::drain_acp_rejections() {
        let _ = writeln!(
            stderr,
            "{}",
            Screen::inline(Outside::read(rejection), usize::MAX)
        );
    }
    let _ = stdout.flush();
    // Keep the one-shot guide suggestion and the batch example.
    if let Some(call) = guidance {
        call.finish(exit == 0, &data_source);
    }
    next_step::hint(&argv, exit == 0);
    // The installed PTY test stops its own foreground command after
    // the final line, before normal teardown. Never affect a descendant.
    #[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
    if let Ok(value) = std::env::var("WEFTON_TEST_FIRSTDAY_STOP_PID")
        && std::process::id() > 1
        && value == std::process::id().to_string()
    {
        // SAFETY: raise targets only this calling thread. SIGKILL has
        // no user handler and takes no pointers or process numbers.
        #[allow(unsafe_code)]
        unsafe {
            libc::raise(libc::SIGKILL);
        }
    }
    std::process::ExitCode::from(exit)
}

/// Install-only commands leave the data folder alone even on a full disk.
/// Other commands may spend the ordinary reserve, and recovery commands
/// may also spend the emergency reserve.
fn store_recovery(route: (Option<&str>, Option<&str>)) -> Option<bool> {
    match route {
        (Some("update" | "uninstall"), _) => None,
        (Some("status" | "inbox" | "maintenance"), _)
        | (Some("task"), Some("close"))
        | (Some("runner"), Some("stop")) => Some(true),
        _ => Some(false),
    }
}

#[test]
fn install_commands_leave_both_disk_reserves_alone() {
    for command in ["uninstall", "update"] {
        assert_eq!(store_recovery((Some(command), None)), None);
        assert_eq!(store_recovery((Some(command), Some("--json"))), None);
    }
    assert_eq!(store_recovery((Some("task"), Some("create"))), Some(false));
    assert_eq!(store_recovery((Some("task"), Some("close"))), Some(true));
    assert_eq!(store_recovery((Some("runner"), Some("stop"))), Some(true));
    assert_eq!(store_recovery((Some("status"), None)), Some(true));
}

// Wait refreshes while polling and leader commands manage their own lease.
// Refresh other project commands only after success, including mail reads.
fn renew_after_success(argv: &[String], context: &GlobalContext) {
    // Help returns before dispatch and can name an arbitrary project.
    if matches!(
        argv.first().map(String::as_str),
        Some("help" | "update" | "uninstall" | "setup" | "status" | "wait" | "leader")
    ) || argv.iter().any(|arg| arg == "--help" || arg == "-h")
    {
        return;
    }
    wefton::app_entry::keep_acting_leader(argv, context);
}

/// The protocol's own input and output for `wefton mcp`. Commands the server
/// runs, and programs they start, get an empty input and write to the error
/// stream, so none of them can take a request or spoil a reply.
#[cfg(unix)]
fn protocol_streams() -> std::io::Result<(std::io::BufReader<std::fs::File>, std::fs::File)> {
    use std::os::fd::AsFd as _;
    let input = std::fs::File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let output = std::fs::File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    let empty = std::fs::File::open("/dev/null")?;
    rustix::stdio::dup2_stdin(&empty)?;
    rustix::stdio::dup2_stdout(std::io::stderr())?;
    Ok((std::io::BufReader::new(input), output))
}

#[cfg(not(unix))]
fn protocol_streams() -> std::io::Result<(std::io::BufReader<std::io::Stdin>, std::io::Stdout)> {
    Ok((std::io::BufReader::new(std::io::stdin()), std::io::stdout()))
}

/// Marks a data folder that this command made.
struct MarkMade(Option<std::path::PathBuf>);

impl Drop for MarkMade {
    fn drop(&mut self) {
        if let Some(data) = self.0.take() {
            let home = std::env::var_os("HOME").unwrap_or_default();
            wefton::data_mark::mark_if_made(&data, std::path::Path::new(&home));
        }
    }
}

/// A `session run` that fails before anything was sent ends with its own code,
/// so the runner does not count it against the message.
fn failed_exit(argv: &[String], code: u8, suspended: bool) -> u8 {
    let session_run = argv.first().is_some_and(|word| word == "session")
        && argv.get(1).is_some_and(|word| word == "run");
    if session_run
        && code != 2
        && std::env::var_os(wefton_feature_ports::turn_end::REPORT_ENV).is_some()
        && (suspended || !wefton_feature_ports::turn_end::send_begun())
    {
        wefton_feature_ports::turn_end::NOT_SENT_EXIT
    } else {
        code
    }
}

fn run_mcp(
    argv: &[String],
    version: wefton_cli::command_registry::OutputHandler,
    handlers: &[(&str, wefton_cli::command_registry::OutputHandler)],
) -> std::process::ExitCode {
    if argv[1..].iter().any(|arg| arg == "--help" || arg == "-h")
        || argv.get(1).is_some_and(|word| word == "help")
    {
        // Standard group help, like every other group: the parser-flag
        // table test holds `mcp --help` to the catalog usage.
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: Default::default(),
            data_source: "none".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let lang = wefton_cli::ui_text::lang();
        match wefton_cli::compose::installed_command_registry(context, version, handlers) {
            Ok(registry) => {
                let text = wefton_cli::cli_help::help_text(&registry, &["mcp".to_string()], lang);
                wefton_foundation::println_clean!("{}", text.trim_end());
            }
            Err(_) => {
                wefton_foundation::println_clean!(
                    "Usage: wefton mcp [--profile <role>] [--mcp-surface v1|legacy]\nRun MCP over stdin/stdout. Remote use: ssh user@host wefton mcp\nWEFTON_MCP_MAX_CALLS caps tool calls per session / 每個工作階段的呼叫上限由 WEFTON_MCP_MAX_CALLS 控制"
                );
            }
        }
        return std::process::ExitCode::from(0);
    }
    // Role profile and surface for the typed agent interface. The
    // launcher injects `--profile <role>` for launched agents; a bare
    // host invocation serves the typed leader tools.
    let mut profile = wefton_cli::agent_tools::AgentProfile::Leader;
    let mut surface = wefton_cli::agent_tools::McpSurface::V1;
    let mut saw_profile = false;
    let mut saw_surface = false;
    // A wrong call refuses like every other group (first_run_next_step):
    // one refusal object with --json, a usage line without it.
    let want_json = argv[1..].iter().any(|arg| arg == "--json");
    let refuse_unknown = |arg: &str| -> std::process::ExitCode {
        let message = format!(
            "unknown mcp argument: {arg}; usage: wefton mcp [--profile <role>] [--mcp-surface v1|legacy]"
        );
        let chinese = format!(
            "mcp 有未知的參數：{arg}；用法：wefton mcp [--profile <role>] [--mcp-surface v1|legacy]"
        );
        if want_json {
            wefton_foundation::println_clean!(
                "{{\"ok\":false,\"code\":\"usage_error\",\"reason\":\"usage_error\",\"message\":\"{message}\",\"messageZh\":\"{chinese}\"}}"
            );
        } else {
            wefton_foundation::eprintln_clean!("error: {message} / {chinese}");
        }
        std::process::ExitCode::from(2)
    };
    {
        let mut i = 1;
        while i < argv.len() {
            let arg = &argv[i];
            if let Some(value) = arg.strip_prefix("--profile=") {
                match wefton_cli::agent_tools::AgentProfile::parse(value) {
                    Some(parsed) => {
                        profile = parsed;
                        saw_profile = true;
                    }
                    None => {
                        wefton_foundation::eprintln_clean!(
                            "error: unknown --profile `{value}`; valid: worker, engineer, reviewer, researcher, dispatcher, integrator, leader, host"
                        );
                        return std::process::ExitCode::from(2);
                    }
                }
            } else if arg == "--profile" {
                let Some(value) = argv.get(i + 1) else {
                    wefton_foundation::eprintln_clean!("error: --profile requires a role value");
                    return std::process::ExitCode::from(2);
                };
                match wefton_cli::agent_tools::AgentProfile::parse(value) {
                    Some(parsed) => {
                        profile = parsed;
                        saw_profile = true;
                    }
                    None => {
                        wefton_foundation::eprintln_clean!(
                            "error: unknown --profile `{value}`; valid: worker, engineer, reviewer, researcher, dispatcher, integrator, leader, host"
                        );
                        return std::process::ExitCode::from(2);
                    }
                }
                i += 1;
            } else if let Some(value) = arg.strip_prefix("--mcp-surface=") {
                match wefton_cli::agent_tools::McpSurface::parse(value) {
                    Some(parsed) => {
                        surface = parsed;
                        saw_surface = true;
                    }
                    None => {
                        wefton_foundation::eprintln_clean!(
                            "error: unknown --mcp-surface `{value}`; valid: v1, legacy"
                        );
                        return std::process::ExitCode::from(2);
                    }
                }
            } else if arg == "--mcp-surface" {
                let Some(value) = argv.get(i + 1) else {
                    wefton_foundation::eprintln_clean!(
                        "error: --mcp-surface requires a value (v1 or legacy)"
                    );
                    return std::process::ExitCode::from(2);
                };
                match wefton_cli::agent_tools::McpSurface::parse(value) {
                    Some(parsed) => {
                        surface = parsed;
                        saw_surface = true;
                    }
                    None => {
                        wefton_foundation::eprintln_clean!(
                            "error: unknown --mcp-surface `{value}`; valid: v1, legacy"
                        );
                        return std::process::ExitCode::from(2);
                    }
                }
                i += 1;
            } else if arg == "--json" || arg == "--data-dir" {
                // Accepted and ignored: kept for uniform call shapes; the
                // server answers JSON on stdout and reads the data dir from
                // the environment.
                if arg == "--data-dir" {
                    i += 1;
                }
            } else {
                return refuse_unknown(arg);
            }
            i += 1;
        }
        // Role hint resolution: the `--profile` flag, then the
        // environment, then the bare-host default. The hint shapes the
        // offered tool list only and grants nothing: inside a sandbox
        // every tool call rides to the host, which decides from the
        // role it bound to the turn's own endpoint at launch. Hints
        // need no consistency (no conflict refusal); an unparseable
        // role word is a usage error.
        let declared_raw = std::env::var(wefton::agent_facade::PROFILE_ENV).ok();
        let declared = declared_raw
            .as_deref()
            .and_then(wefton_cli::agent_tools::AgentProfile::parse);
        if declared_raw.is_some() && declared.is_none() {
            wefton_foundation::eprintln_clean!(
                "error: unknown agent role in {}; valid: worker, engineer, reviewer, researcher, dispatcher, integrator, leader, host / {} 中的代理角色不明；可用值：worker、engineer、reviewer、researcher、dispatcher、integrator、leader、host",
                wefton::agent_facade::PROFILE_ENV,
                wefton::agent_facade::PROFILE_ENV
            );
            return std::process::ExitCode::from(2);
        }
        let legacy_asked = saw_surface && surface == wefton_cli::agent_tools::McpSurface::Legacy;
        if saw_profile {
            // The explicit flag stands as the hint.
        } else if let Some(env_profile) = declared {
            profile = env_profile;
        } else if saw_surface && surface == wefton_cli::agent_tools::McpSurface::V1 {
            // An explicit typed surface with no role: the leader surface.
            profile = wefton_cli::agent_tools::AgentProfile::Leader;
        } else if wefton_cli::sandbox_role::in_sandbox() {
            // A bare invocation inside a sandbox is an agent without a
            // launcher hint: the typed surface with the least hint. The
            // hint shapes the offered list only; every call still rides
            // to the host (over the channel) or reads mounted data, and
            // the host decides from the role it bound at launch.
            surface = wefton_cli::agent_tools::McpSurface::V1;
            profile = wefton_cli::agent_tools::AgentProfile::Dispatcher;
        } else if legacy_asked {
            profile = wefton_cli::agent_tools::AgentProfile::Host;
        }
        if profile.is_launched_agent() {
            // A launched hint is always served the typed surface, so
            // the offered list is exactly its typed tools. This shapes
            // the offer; it is not the boundary (calls are decided by
            // the host from its own binding).
            if legacy_asked {
                wefton_foundation::eprintln_clean!(
                    "error: the legacy surface is not available to a launched agent / 啟動的代理無法使用舊版介面"
                );
                return std::process::ExitCode::from(2);
            }
            surface = wefton_cli::agent_tools::McpSurface::V1;
        }
        // The host surface is the controlling leader's on the host; it
        // is never served inside a sandbox, whatever the flag or the
        // environment claims. Every call an MCP server makes re-enters
        // command dispatch with the dispatch's own gates, so this
        // refusal only keeps the offered list honest.
        if wefton_cli::sandbox_role::in_sandbox()
            && profile == wefton_cli::agent_tools::AgentProfile::Host
        {
            wefton_foundation::eprintln_clean!(
                "error: the host surface is not available inside a sandbox; run `wefton mcp` on the host, or without --profile here / 沙盒內無法使用主機介面；請在主機上執行 `wefton mcp`，或在此處不加 --profile 執行"
            );
            return std::process::ExitCode::from(2);
        }
        // Record the hint for this server process; inside a sandbox
        // the facade still forwards every call to the host.
        wefton::agent_facade::set_session_profile(profile);
    }
    let default_root = match wefton_cli::cli_dispatch::scan_global_argv(argv) {
        Ok(root) => root
            .map(|root| {
                wefton::context_defaults::translate_cli_path(&root.to_string_lossy())
                    .map(std::path::PathBuf::from)
            })
            .transpose(),
        Err(error) => {
            wefton_foundation::eprintln_clean!("error: {}", error.message);
            return std::process::ExitCode::from(2);
        }
    };
    let default_root = match default_root {
        Ok(root) => root,
        Err(error) => {
            wefton_foundation::eprintln_clean!("error: {}", error.message);
            return std::process::ExitCode::from(2);
        }
    };
    // Resolve against the working directory like the installed context
    // does, so a relative spelling is judged where it points.
    let default_root = match default_root
        .map(|root| {
            wefton::context_command::resolve_named(Some(&root)).map(|location| location.path)
        })
        .transpose()
    {
        Ok(root) => root,
        Err(error) => {
            wefton_foundation::eprintln_clean!("error: {}", error.message);
            return std::process::ExitCode::from(2);
        }
    };
    let resolve = |argv: &[String]| {
        if let Some(root) = &default_root
            && wefton_cli::cli_dispatch::scan_global_argv(argv)?.is_none()
        {
            let mut args = argv.to_vec();
            args.extend(["--data-dir".into(), root.to_string_lossy().into_owned()]);
            wefton::context_command::resolve_installed_context(&args)
        } else {
            wefton::context_command::resolve_installed_context(argv)
        }
    };
    let max_tool_calls = match std::env::var("WEFTON_MCP_MAX_CALLS") {
        Ok(value) if !value.trim().is_empty() => match value.trim().parse::<u64>() {
            Ok(cap) => cap,
            Err(_) => {
                wefton_foundation::eprintln_clean!(
                    "error: {}",
                    wefton_cli::ui_text::pick(
                        "WEFTON_MCP_MAX_CALLS must be a non-negative integer",
                        "WEFTON_MCP_MAX_CALLS 必須是非負整數",
                    )
                );
                return std::process::ExitCode::from(2);
            }
        },
        _ => wefton_cli::mcp_stdio::DEFAULT_MAX_TOOL_CALLS,
    };
    let context = wefton::context_defaults::global_context();
    if let Some(error) = wefton::context_defaults::broken_pointer_refusal(argv, &context) {
        wefton_foundation::eprintln_clean!("error: {}", error.message);
        return std::process::ExitCode::FAILURE;
    }
    let audit_path = default_root
        .as_ref()
        .map(|root| root.join(wefton_cli::mcp_stdio::MCP_AUDIT_FILE))
        .or_else(|| {
            if context.data_dir.as_os_str().is_empty() {
                None
            } else {
                Some(context.data_dir.join(wefton_cli::mcp_stdio::MCP_AUDIT_FILE))
            }
        });
    // A data directory on a Windows drive is refused before serving:
    // SQLite files cannot live there, and anything later fails with a
    // misleading audit error instead. The flag wins, then the
    // environment (translated like the flag, and only read when the
    // flag is absent), then the default. Native Windows has no WSL
    // drives, so this whole check stays off Windows.
    #[cfg(not(windows))]
    {
        let env_root = if default_root.is_none() {
            match wefton::context_command::translated_env_data_dir() {
                Ok(root) => root,
                Err(error) => {
                    wefton_foundation::eprintln_clean!("error: {}", error.message);
                    return std::process::ExitCode::from(2);
                }
            }
        } else {
            None
        };
        let effective_root = default_root.clone().or(env_root).or_else(|| {
            (!context.data_dir.as_os_str().is_empty()).then(|| context.data_dir.clone())
        });
        if let Some(root) = &effective_root
            && wefton_isolation_backends::wsl::path_targets_windows_drive(
                root,
                &wefton_isolation_backends::wsl::host_windows_drives(),
            )
        {
            let error = wefton::context_command::data_dir_on_windows_drive(root);
            wefton_foundation::eprintln_clean!("error: {}", error.message);
            return std::process::ExitCode::from(2);
        }
    }
    let config = wefton_cli::mcp_stdio::McpSessionConfig {
        after_success: renew_after_success,
        max_tool_calls,
        audit_path,
        audit_caller: wefton::context_command::mcp_audit_caller(),
        lang: wefton_cli::ui_text::lang(),
        profile,
        surface,
    };
    let registry = match wefton_cli::compose::installed_command_registry(context, version, handlers)
    {
        Ok(registry) => registry,
        Err(failure) => {
            let held = wefton_foundation::redact::held_value_registry();
            let message = wefton_foundation::redact::scrub_secrets(&failure.message, &held);
            wefton_foundation::eprintln_clean!("error: {message}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let (mut input, output) = match protocol_streams() {
        Ok(streams) => streams,
        Err(error) => {
            wefton_foundation::eprintln_clean!("error: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let mut output = wefton_foundation::redact::RedactingWriter::new(output);
    match wefton_cli::mcp_stdio::run_loop(&mut input, &mut output, &registry, &resolve, &config) {
        Ok(()) => std::process::ExitCode::from(0),
        Err(error) => {
            let held = wefton_foundation::redact::held_value_registry();
            let message = wefton_foundation::redact::scrub_secrets(&error.message, &held);
            wefton_foundation::eprintln_clean!("error: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn version(
    argv: &[String],
    _: &GlobalContext,
    stdout: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    use wefton_cli::cli_version_status::write_version;
    let args = &argv[1..];
    // The revision comes from the library, like `status --json`: the engine
    // binary compiles this same file without the build stamps, so reading
    // them here would print "unknown source" for the shipped program.
    let info = wefton::build_identity::version_info(args)?;
    write_version(args, &info, stdout)
}

/// Keys and tokens this process was given in its environment are masked in all
/// it prints and saves. Paths are not secrets.
fn remember_environment_secrets() {
    for (name, value) in std::env::vars_os() {
        let (Some(name), Some(value)) = (name.to_str(), value.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let secret = ["api_key", "apikey", "_token", "secret", "password"]
            .iter()
            .any(|word| lower.contains(word));
        let path = value.starts_with(['/', '.', '~']) || value.contains('\\');
        if secret && !path {
            wefton_foundation::redact::remember_secret(value);
        }
    }
}

/// Writes one stale-grant audit line into the main hash-chained audit log.
/// Registered once at startup; the isolation backend hands it every line it
/// writes to the ledger-local grant audit file.
#[cfg(windows)]
fn mirror_grant_audit_line(
    data_root: &std::path::Path,
    event: &wefton_state_ports::audit::SanitizedAuditEvent,
) -> Result<(), WeftonError> {
    use wefton_state_ports::audit::AuditPort as _;
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: data_root.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: std::time::Duration::from_secs(5),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    log.append(event, &mut |_| {})?;
    Ok(())
}

/// A crash text can quote the data it failed on; it is masked like any output.
fn scrub_crash_texts() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write as _;
        let mut out = wefton_foundation::redact::RedactingWriter::new(std::io::stderr());
        let _ = writeln!(out, "{info}");
    }));
}

#[cfg(windows)]
#[test]
fn mirror_grant_audit_line_appends_to_the_main_audit_log() {
    use wefton_foundation::core_error::JsonValue;
    let dir = std::env::temp_dir().join(format!("wefton-mirror-line-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system:grants",
        "grant.audit",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    mirror_grant_audit_line(&dir, &event).unwrap();
    let log = std::fs::read_to_string(dir.join(wefton_foundation::AUDIT_LOG_FILE)).unwrap();
    assert!(log.contains("grant.audit"), "{log}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn panic_hook_masks_planted_key_in_subprocess() {
    const KEY: &str = "sk-ant-api03-3333333333333333333333333333";
    if std::env::var_os("WEFTON_TEST_PANIC_CHILD").is_some() {
        scrub_crash_texts();
        panic!("planted: {KEY}");
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "panic_hook_masks_planted_key_in_subprocess",
            "--nocapture",
        ])
        .env("WEFTON_TEST_PANIC_CHILD", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(!stderr.contains(KEY), "{stderr}");
    assert!(stderr.contains("***"), "{stderr}");
}
