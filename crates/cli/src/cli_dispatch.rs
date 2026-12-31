use std::borrow::Cow;

use crate::text_table;

pub fn scan_global_argv(
    _argv: &[String],
) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
    let mut selected = None;
    let mut iter = _argv.iter();
    while let Some(arg) = iter.next() {
        let value = if arg == "--data-dir" {
            Some(iter.next().map(String::as_str).unwrap_or(""))
        } else {
            arg.strip_prefix("--data-dir=")
        };
        if let Some(value) = value {
            if value.is_empty() || value.starts_with("--") {
                return Err(dispatch_error(
                    wefton_foundation::core_error::ErrorCode::InvalidInput,
                    "option --data-dir needs a value",
                ));
            }
            selected = Some(std::path::PathBuf::from(value));
        }
    }
    Ok(selected)
}

fn help_command_word(argv: &[String]) -> Option<&str> {
    let mut iter = argv.iter();
    if argv.first().is_some_and(|s| s == "help") {
        iter.next();
    }
    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" || arg == "help" {
            continue;
        }
        if arg == "--data-dir" {
            iter.next();
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg.as_str());
    }
    None
}

/// The line under a usage refusal.
const USAGE_HINT: &str = "run \"wefton --help\" for usage";

/// What an unbound caller inside a channeled turn hears instead of the
/// generic wall: one sentence that names the channel verbs the agent
/// can use instead of the refused command.
pub const CHANNELED_SANDBOX_REFUSED_EN: &str = "this command is unavailable in this turn; see your role context for available tools (a local page: wefton browser open <url>; a program with a window, when enabled: wefton desktop start --app <command>)";
pub const CHANNELED_SANDBOX_REFUSED_ZH: &str = "此回合無法使用此指令；可用工具請見角色資訊（本機網頁：wefton browser open <url>；有視窗的程式，啟用時：wefton desktop start --app <command>）";

/// Commands that run locally inside a sandbox instead of stopping at
/// the person-or-agent wall: `version` and `doctor` name no actor,
/// `login` keeps its own person-only gate, `session` walls itself
/// with command-specific reasons, and the read verbs answer from what
/// is mounted (or say no channel exists) without consulting the actor.
/// The worker entry consults this too, so the two cannot drift apart.
pub fn local_in_sandbox(word: &str) -> bool {
    matches!(
        word,
        "version"
            | "guide"
            | "doctor"
            | "login"
            | "session"
            | "context"
            | "find"
            | "index"
            | "index-status"
            | "library"
            | "mcp"
            | "outline"
            | "relations"
            | "search"
    )
}

/// English for `--json` runs, the user's language otherwise.
fn human<'a>(json: bool, english: &'a str, text: impl FnOnce() -> Cow<'a, str>) -> Cow<'a, str> {
    if json { Cow::Borrowed(english) } else { text() }
}

pub fn dispatch(
    _argv: &[String],
    _registry: &dyn wefton_feature_ports::commands::CommandRegistry,
    _context: &wefton_feature_ports::commands::GlobalContext,
    _stdout: &mut dyn std::io::Write,
    _stderr: &mut dyn std::io::Write,
) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    use crate::cli_output::ExitCode;
    let clean_argv = wefton_foundation::redact::scrub_args(_argv);
    let _argv = clean_argv.as_slice();
    let lang = crate::ui_text::lang();
    let json = _argv.iter().any(|s| s == "--json");
    let selected = match scan_global_argv(_argv) {
        Ok(path) => path,
        Err(error) => {
            writeln!(
                _stderr,
                "error: {}\n{}",
                human(json, &error.message, || text_table::localize_error(&error)),
                human(json, USAGE_HINT, || text_table::localize("", USAGE_HINT)),
            )
            .map_err(sink_error)?;
            return Ok(ExitCode::UsageError);
        }
    };
    let help = _argv.first().is_some_and(|s| s == "help")
        || _argv.iter().any(|s| s == "--help" || s == "-h");
    let specs = _registry.commands();
    if help {
        let topic = crate::cli_help::help_topic(_argv);
        // The topic stops at the first flag, so `--help <command>` leaves an
        // empty topic. Fall back to the first positional word so a command
        // hiding behind flag-first help is still validated.
        let candidate = help_command_word(_argv).or_else(|| topic.first().map(String::as_str));
        let known = candidate.is_none_or(|word| {
            specs
                .iter()
                .any(|spec| spec.group.split_whitespace().next() == Some(word))
        });
        if known {
            // `--help <command>` leaves `topic` empty because the topic stops
            // at the first flag; render that command's help instead of the
            // full usage list.
            let fallback;
            let resolved: &[String] = if topic.is_empty() {
                match candidate {
                    Some(word) => {
                        fallback = vec![word.to_owned()];
                        &fallback
                    }
                    None => &topic,
                }
            } else {
                &topic
            };
            let text = crate::cli_help::help_text(_registry, resolved, lang.clone());
            _stdout.write_all(text.as_bytes()).map_err(sink_error)?;
            return Ok(ExitCode::Success);
        }
        // A real group missing on this platform still prints its usage
        // on stdout; exit 2 keeps the "not here" signal for scripts.
        // Only truly unknown words fall through to the refusal below.
        if let Some(word) = candidate
            && let Some(text) = crate::cli_help::off_platform_group_help(
                word,
                matches!(_context.platform.as_str(), "win32" | "windows"),
                lang.clone(),
            )
        {
            _stdout.write_all(text.as_bytes()).map_err(sink_error)?;
            return Ok(ExitCode::UsageError);
        }
        // Unknown command with --help/-h/help: refuse exactly like a bare
        // unknown command (exit 2) instead of printing usage with exit 0.
        // No usage dump either way: the first stderr line says unknown, then
        // at most three near commands.
        let word = candidate.expect("help holds the unknown command word");
        let valid = specs
            .iter()
            .filter_map(|s| s.group.split_whitespace().next().map(str::to_owned))
            .collect::<Vec<_>>();
        writeln!(
            _stderr,
            "{}",
            crate::cli_output::unknown_command(word, &valid, &_context.platform, lang.clone())
        )
        .map_err(sink_error)?;
        return Ok(ExitCode::UsageError);
    }
    let Some(command) = _argv.first() else {
        _stdout
            .write_all(crate::cli_output::usage(_registry, lang.clone()).as_bytes())
            .map_err(sink_error)?;
        return Ok(ExitCode::UsageError);
    };
    if command.starts_with('-') && command != "--version" && command != "-v" {
        let example =
            wefton_foundation::next_command::PrintedCommand::wefton(&["status"]).arg(command);
        let message = format!("{command} must come after the command word, for example: {example}");
        writeln!(
            _stderr,
            "error: {}\n{}",
            human(json, &message, || text_table::localize("", &message)),
            human(json, USAGE_HINT, || text_table::localize("", USAGE_HINT)),
        )
        .map_err(sink_error)?;
        return Ok(ExitCode::UsageError);
    }
    let word = if command == "--version" || command == "-v" {
        "version"
    } else {
        command
    };
    if !specs
        .iter()
        .any(|spec| spec.group.split_whitespace().next() == Some(word))
    {
        // No usage dump: the first stderr line says unknown, then at most
        // three near commands.
        let valid = specs
            .iter()
            .filter_map(|s| s.group.split_whitespace().next().map(str::to_owned))
            .collect::<Vec<_>>();
        writeln!(
            _stderr,
            "{}",
            crate::cli_output::unknown_command(command, &valid, &_context.platform, lang.clone())
        )
        .map_err(sink_error)?;
        return Ok(ExitCode::UsageError);
    }
    if word == "setup" {
        // Before stripping globals or routing to any setup subcommand.
        let mut seen = std::collections::BTreeSet::new();
        for arg in &_argv[1..] {
            if let Some(option) = arg.strip_prefix("--") {
                let name = option.split('=').next().unwrap_or_default();
                let name = if name == "confirmed" { "confirm" } else { name };
                if !seen.insert(name) {
                    let name: String = name.chars().take(64).collect();
                    return Err(dispatch_error(
                        wefton_foundation::core_error::ErrorCode::InvalidInput,
                        &format!("--{name} takes one value / --{name} 只接受一個值"),
                    ));
                }
            }
        }
    }
    let mut context = _context.clone();
    // Who is calling is decided here, for every command: a bound agent is
    // itself, and naming anyone else does nothing.
    // A bound caller can be refused before setup sees the request. Give
    // the person the Pi command even on these early diagnostic paths.
    let pi_hint = || {
        let pi = cfg!(target_os = "linux")
            && word == "setup"
            && !_argv.iter().any(|arg| {
                matches!(
                    arg.split('=').next(),
                    Some("--operation" | "--check" | "--candidate-probe")
                )
            })
            && _argv.iter().enumerate().any(|(i, arg)| {
                let value = if arg == "--runtime" {
                    _argv.get(i + 1).map(String::as_str)
                } else {
                    arg.strip_prefix("--runtime=")
                };
                value.is_some_and(|ids| {
                    ids.split(',').any(|id| {
                        wefton_contracts::runtime_list::aliases::canonical_runtime_id(id) == "pi.pi"
                    })
                })
            });
        pi.then(|| {
            let dir = selected.as_deref().or_else(|| {
                (_context.data_source == "env").then_some(_context.data_dir.as_path())
            });
            let line = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
                .flag("runtime", "pi")
                .opt_flag("data-dir", dir.and_then(std::path::Path::to_str));
            let en = format!("Have a person run `{line}` in a terminal outside the sandbox and answer y to paid use.");
            let zh = format!("請本人在沙盒外的終端機執行 `{line}`，並回答 y 同意按量付費。");
            human(json, &en, || Cow::Borrowed(crate::ui_text::pick(&en, &zh))).into_owned()
        })
    };
    let binding = crate::caller::binding();
    if !matches!(word, "version" | "doctor")
        && let Some(actor) = crate::caller::admit(_argv, &binding).map_err(|mut error| {
            if matches!(binding, crate::caller::Binding::Agent(_))
                && let Some(hint) = pi_hint()
            {
                error.message = hint;
            }
            error
        })?
    {
        context.actor = Some(actor);
    }
    if word == "setup" && !crate::cli_context::outside_sandbox() {
        let en = "Run wefton setup from a terminal outside the sandbox.";
        let zh = "請從沙盒外的終端機執行 wefton setup。";
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Forbidden,
            message: pi_hint().unwrap_or_else(|| {
                human(json, en, || Cow::Borrowed(crate::ui_text::pick(en, zh))).into_owned()
            }),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("sandbox_person_refused".into()),
            )]
            .into(),
        });
    }
    // Inside a sandbox or worker mode only a bound agent identity counts:
    // an unbound process names nobody the entry can believe, so it stops
    // here with one reason. The turn's channel does NOT lift this wall:
    // the worker entry forwards what the channel carries, and what it
    // does not carry is refused here — with the channel verbs the agent
    // can use instead. The read verbs below answer from what is mounted
    // (or say no channel exists) and never consult the actor, so the
    // person is not believed on that path and they stay open; `mcp`
    // only starts the tool server, and every call it serves re-enters
    // command dispatch with that dispatch's own gates. `login` keeps
    // its own person-only gate and `session` walls itself with
    // command-specific reasons, so both skip this generic wall.
    if !local_in_sandbox(word)
        && matches!(binding, crate::caller::Binding::Absent)
        && let Some(found) = crate::cli_context::sandbox_evidence()
    {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let channeled = crate::sandbox_role::channel_present();
        let found_zh = crate::cli_context::localize_sandbox_finding(&found);
        let (english, other) = if channeled {
            (
                CHANNELED_SANDBOX_REFUSED_EN.to_owned(),
                CHANNELED_SANDBOX_REFUSED_ZH.to_owned(),
            )
        } else {
            (
                format!(
                    "refused: a person at a terminal cannot act inside a sandbox or worker mode (found {found}); act from outside, or run bound as the agent"
                ),
                format!(
                    "已拒絕：在沙盒或工作模式內，終端機前的人員不能執行（發現{found_zh}）；請在外部執行，或以代理身分執行"
                ),
            )
        };
        return Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: human(json, &english, || {
                Cow::Borrowed(crate::ui_text::pick(&english, &other))
            })
            .into_owned(),
            details: [
                (
                    "reason".to_owned(),
                    JsonValue::String("sandbox_person_refused".into()),
                ),
                ("found".to_owned(), JsonValue::String(found)),
            ]
            .into(),
        });
    }
    if let Some(path) = selected.filter(|_| {
        !matches!(
            word,
            "context"
                | "find"
                | "index"
                | "library"
                | "search"
                | "relations"
                | "outline"
                | "index-status"
        )
    }) {
        context.data_dir = path;
        context.data_source = "flag".into();
    } else if matches!(context.data_source.as_str(), "env" | "default")
        && !matches!(
            word,
            // doctor reads a missing data directory the same as one named by
            // --data-dir: it changes nothing and its host checks need the path.
            "setup"
                | "doctor"
                | "context"
                | "find"
                | "index"
                | "library"
                | "search"
                | "relations"
                | "outline"
                | "index-status"
        )
        && !context.data_dir.is_dir()
    {
        context.data_dir = std::path::PathBuf::new();
        context.data_source = "none".into();
    }
    if !matches!(word, "version" | "guide" | "update") && restore_incomplete(&context.data_dir) {
        return Err(restore_incomplete_refusal(&context.data_dir));
    }
    match _registry.invoke(_argv, &context, _stdout) {
        Ok(0) => Ok(ExitCode::Success),
        Ok(1) => Ok(ExitCode::RuntimeFailure),
        Ok(2) => Ok(ExitCode::UsageError),
        Ok(3) => Ok(ExitCode::NotBuilt),
        Ok(6) => Ok(ExitCode::RefusedTerminal),
        Ok(_) => Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "command returned an invalid exit status",
        )),
        Err(error) => {
            use wefton_foundation::core_error::{ErrorCode, JsonValue};
            if let Some(JsonValue::String(reason)) = error.details.get("reason")
                && (word == "batch"
                    || (word == "dispatch" && reason.starts_with("dispatch_capacity_")))
            {
                let message = _registry.sanitized_output(&error.message).text;
                if _argv.iter().any(|a| a == "--json") {
                    writeln!(
                        _stderr,
                        "{}",
                        serde_json::json!({"reason":reason,"message":message})
                    )
                    .map_err(sink_error)?;
                } else {
                    let shown = crate::text_table::localize(reason, &message);
                    writeln!(_stderr, "error: {shown} (reason={reason})").map_err(sink_error)?;
                }
                return Ok(
                    if reason == "dispatch_capacity_threshold"
                        || (reason.starts_with("batch_")
                            && !matches!(reason.as_str(), "batch_output_io" | "batch_journal_io"))
                    {
                        ExitCode::UsageError
                    } else {
                        ExitCode::RuntimeFailure
                    },
                );
            }
            match (&error.code, error.details.get("reason")) {
                (ErrorCode::Unsupported, Some(JsonValue::String(reason)))
                    if reason == "not_built" =>
                {
                    writeln!(
                        _stderr,
                        "{}",
                        _registry.sanitized_output(&error.message).text
                    )
                    .map_err(sink_error)?;
                    Ok(ExitCode::NotBuilt)
                }
                (ErrorCode::InvalidInput, Some(JsonValue::String(reason)))
                    if reason == "usage_error" =>
                {
                    writeln!(
                        _stderr,
                        "error: {}",
                        _registry
                            .sanitized_output(&human(json, &error.message, || {
                                text_table::localize_error(&error)
                            }))
                            .text
                    )
                    .map_err(sink_error)?;
                    Ok(ExitCode::UsageError)
                }
                _ => Err(error),
            }
        }
    }
}

/// Whether `data_dir` was left by a restore that did not finish (its marker is still there).
fn restore_incomplete(data_dir: &std::path::Path) -> bool {
    !data_dir.as_os_str().is_empty()
        && std::fs::symlink_metadata(data_dir.join(wefton_foundation::RESTORE_INCOMPLETE_FILE))
            .is_ok()
}

fn restore_incomplete_refusal(
    data_dir: &std::path::Path,
) -> wefton_foundation::core_error::WeftonError {
    let dir = data_dir.display();
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: format!(
            "{dir} holds an unfinished restore and cannot be used; remove this folder and restore again into a new folder / {dir} 是未完成的還原，無法使用；請移除此資料夾，再還原到新的資料夾"
        ),
        details: [(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("data_dir_restore_incomplete".into()),
        )]
        .into(),
    }
}

fn dispatch_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_owned(),
        details: std::collections::BTreeMap::new(),
    }
}
fn sink_error(error: std::io::Error) -> wefton_foundation::core_error::WeftonError {
    dispatch_error(
        wefton_foundation::core_error::ErrorCode::IoError,
        &error.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dispatch_scrubs_free_text_before_invocation() {
        fn echo(
            args: &[String],
            _: &wefton_feature_ports::commands::GlobalContext,
            out: &mut dyn std::io::Write,
        ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError>
        {
            write!(out, "{}", args.join(" ")).map_err(sink_error)?;
            Ok(crate::cli_output::ExitCode::Success)
        }
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: std::env::temp_dir(),
            data_source: "default".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry = crate::command_registry::command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        crate::command_registry::register_output_group(
            &registry,
            wefton_feature_ports::commands::CommandSpec {
                group: "ask".into(),
                subcommands: vec![],
                usage: vec!["ask".into()],
            },
            echo,
        )
        .unwrap();
        let key = "sk-ant-api03-123456789012345678901234567890";
        let args = ["ask", "--task-text", key].map(str::to_owned);
        let mut out = Vec::new();
        dispatch(&args, &registry, &context, &mut out, &mut Vec::new()).unwrap();
        assert!(!String::from_utf8(out).unwrap().contains(key));
    }
    #[test]
    fn scans_both_data_dir_spellings_and_rejects_missing_values() {
        let args = ["status", "--data-dir", "a", "--data-dir=b"].map(str::to_owned);
        assert_eq!(
            scan_global_argv(&args).unwrap(),
            Some(std::path::PathBuf::from("b"))
        );
        let bad = ["status", "--data-dir", "--json"].map(str::to_owned);
        assert_eq!(
            scan_global_argv(&bad).unwrap_err().code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
    }

    fn echo_data_dir(
        _argv: &[String],
        context: &wefton_feature_ports::commands::GlobalContext,
        out: &mut dyn std::io::Write,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        write!(
            out,
            "{}|{}",
            context.data_dir.display(),
            context.data_source
        )
        .map_err(sink_error)?;
        Ok(crate::cli_output::ExitCode::Success)
    }

    fn data_dir_seen(word: &str, source: &str, data_dir: &std::path::Path) -> String {
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: data_dir.to_path_buf(),
            data_source: source.into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry = crate::command_registry::command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        crate::command_registry::register_output_group(
            &registry,
            wefton_feature_ports::commands::CommandSpec {
                group: word.into(),
                subcommands: vec![],
                usage: vec![word.into()],
            },
            echo_data_dir,
        )
        .unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = dispatch(&[word.to_owned()], &registry, &context, &mut out, &mut err).unwrap();
        assert_eq!(code, crate::cli_output::ExitCode::Success, "{err:?}");
        String::from_utf8(out).unwrap()
    }

    // A first `wefton doctor` before setup checks the default data directory
    // that does not exist yet; it must see that path, not an empty one, or the
    // protected-path list cannot be built and the host looks broken.
    #[test]
    fn doctor_keeps_a_missing_default_data_dir() {
        let missing = std::env::temp_dir().join("wefton-no-such-data-dir-for-doctor");
        assert!(!missing.exists());
        for source in ["default", "env"] {
            assert_eq!(
                data_dir_seen("doctor", source, &missing),
                format!("{}|{source}", missing.display())
            );
        }
        // Commands that read state still see no data directory.
        assert_eq!(data_dir_seen("status", "default", &missing), "|none");
    }

    // A real command group asking for help must still
    // print usage, even on a platform that does not register it. JOINFIVE
    // dropped livefinde-r3's real-group dump for firstday's no-dump: now
    // `find --help` on Windows (simulated here by a registry without find)
    // answers "unknown command" with empty stdout instead of usage.
    #[test]
    fn break_joinfive_p1_real_group_help_prints_usage() {
        fn echo(
            _args: &[String],
            _: &wefton_feature_ports::commands::GlobalContext,
            out: &mut dyn std::io::Write,
        ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError>
        {
            write!(out, "status-ok").map_err(sink_error)?;
            Ok(crate::cli_output::ExitCode::Success)
        }
        // `find` is a real group in the global catalog but lives in
        // NOT_ON_WINDOWS, so a Windows registry omits it.
        assert!(
            wefton_feature_ports::commands::catalog::group("find").is_some(),
            "precondition: find is a real group"
        );
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: std::env::temp_dir(),
            data_source: "default".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "windows".into(),
        };
        let registry = crate::command_registry::command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        crate::command_registry::register_output_group(
            &registry,
            wefton_feature_ports::commands::CommandSpec {
                group: "status".into(),
                subcommands: vec![],
                usage: vec!["status".into()],
            },
            echo,
        )
        .unwrap();
        let args = ["find".to_owned(), "--help".to_owned()];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = dispatch(&args, &registry, &context, &mut out, &mut err).unwrap();
        assert_eq!(code, crate::cli_output::ExitCode::UsageError);
        let stdout = String::from_utf8(out).unwrap();
        let stderr = String::from_utf8(err).unwrap();
        assert!(
            !stdout.is_empty(),
            "asking a real group for help must print usage on stdout (got empty stdout, stderr={stderr:?})"
        );
    }

    // Off-platform help is generic over groups, not just
    // find: any real group missing from the registry prints its usage
    // on stdout with exit 2.
    #[test]
    fn joinreads_second_group_help_prints_usage() {
        fn echo(
            _args: &[String],
            _: &wefton_feature_ports::commands::GlobalContext,
            out: &mut dyn std::io::Write,
        ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError>
        {
            write!(out, "status-ok").map_err(sink_error)?;
            Ok(crate::cli_output::ExitCode::Success)
        }
        assert!(
            wefton_feature_ports::commands::catalog::group("task").is_some(),
            "precondition: task is a real group"
        );
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: std::env::temp_dir(),
            data_source: "default".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry = crate::command_registry::command_registry(
            context.clone(),
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        crate::command_registry::register_output_group(
            &registry,
            wefton_feature_ports::commands::CommandSpec {
                group: "status".into(),
                subcommands: vec![],
                usage: vec!["status".into()],
            },
            echo,
        )
        .unwrap();
        let args = ["task".to_owned(), "--help".to_owned()];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = dispatch(&args, &registry, &context, &mut out, &mut err).unwrap();
        assert_eq!(code, crate::cli_output::ExitCode::UsageError);
        let stdout = String::from_utf8(out).unwrap();
        let stderr = String::from_utf8(err).unwrap();
        assert!(
            stdout.contains("task "),
            "asking a real group for help must print its usage on stdout (got stdout={stdout:?}, stderr={stderr:?})"
        );
    }
}
