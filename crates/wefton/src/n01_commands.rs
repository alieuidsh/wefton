use wefton_cli::command_registry::OutputHandler;

#[cfg(windows)]
#[path = "windows_login_command.rs"]
pub(crate) mod windows_login_command;

#[cfg(target_os = "linux")]
#[path = "project_limits_command.rs"]
pub(crate) mod project_limits_command;

#[path = "project_checks_command.rs"]
pub(crate) mod project_checks_command;

#[path = "app_entry/usage_status.rs"]
pub(crate) mod usage_status;

#[path = "app_entry/scorecard_status.rs"]
pub(crate) mod scorecard_status;

#[cfg(any(target_os = "linux", windows))]
#[path = "n01_commands_review.rs"]
pub(crate) mod review_commands;
#[cfg(target_os = "linux")]
pub use review_commands::dispatch_integrator_with_binding;
#[cfg(target_os = "linux")]
pub use review_commands::dispatch_integrator_with_stdin;
#[cfg(any(target_os = "linux", windows))]
#[doc(hidden)]
pub use review_commands::review_refs::integrate::{CALLERS, Caller};
#[cfg(any(target_os = "linux", windows))]
#[doc(hidden)]
pub use review_commands::review_refs::integrate::{RUN_OUTCOMES, RunOutcome};
#[cfg(target_os = "linux")]
pub use review_commands::review_with_git;

#[cfg(target_os = "linux")]
pub fn run_report_checks(
    data_dir: &std::path::Path,
    task: &wefton_state_ports::store::StoredRecord,
    report_revision: u64,
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    crate::app_entry::n01_checks::after_report(data_dir, task, report_revision, state)
}

#[cfg(target_os = "linux")]
pub fn process_report_checks(
    context: &wefton_feature_ports::commands::GlobalContext,
    project: &str,
    task: &str,
    revision: u64,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let hold = crate::n01_session_command::with_services_no_bootstrap(
        context,
        Some(project),
        |set, _| {
            let (state, _) = crate::n01_session_command::inputs_of(set)?;
            crate::app_entry::n01_check_return::process(
                &context.data_dir,
                state.state.clone(),
                project,
                task,
                Some(revision),
                true,
            )
        },
    )?;
    if let Some(hold) = hold
        && hold.failed.is_empty()
        && !hold.pending
    {
        return Err(hold.error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn waive_report_checks(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: &str,
    task: &str,
    actor: &str,
    reason: &str,
) -> Result<wefton_state_ports::store::StoredRecord, wefton_foundation::core_error::WeftonError> {
    crate::app_entry::n01_check_return::waive(state, project, task, actor, reason)
}

pub fn sandbox(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    crate::app_entry::setup_sandbox_init::run(argv, context, out)
}

pub fn handlers() -> Vec<(&'static str, OutputHandler)> {
    crate::commands::n01_handlers()
}

pub(crate) fn context_dispatch(
    argv: &[String],
    context: &wefton_feature_ports::commands::GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    if crate::win_check::handler_target_for_argv(&context.platform, "context", argv)
        == crate::win_check::HandlerTarget::Native
    {
        crate::context_command::run_context(argv, context, out)
    } else {
        linux_only(argv, context, out)
    }
}

/// The refusal for a command form that only the Linux build serves. It names the command
/// words the user typed (at most the command and one subcommand, never option values).
pub(crate) fn linux_only(
    argv: &[String],
    _: &wefton_feature_ports::commands::GlobalContext,
    _: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
    let words: Vec<&str> = argv
        .iter()
        .take(2)
        .take_while(|word| !word.starts_with('-'))
        .map(String::as_str)
        .collect();
    let command = if words.is_empty() {
        "wefton".to_owned()
    } else {
        wefton_foundation::next_command::PrintedCommand::wefton(&words).to_string()
    };
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: format!(
            "This use of `{command}` is available only on Linux in this release / 此版本僅在 Linux 上提供這個 `{command}` 用法"
        ),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("linux_only".into()),
        )]
        .into(),
    })
}

#[cfg(test)]
mod linux_only_tests {
    fn refusal(argv: &[&str]) -> wefton_foundation::core_error::WeftonError {
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: "data".into(),
            data_source: "flag".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "win32".into(),
        };
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
        let mut out = Vec::new();
        let error = super::linux_only(&argv, &context, &mut out).unwrap_err();
        assert!(out.is_empty());
        error
    }

    /// The refusal names the command the user typed and where it runs, not an internal
    /// composition detail; the machine-readable reason stays `linux_only`.
    #[test]
    fn refusal_names_the_command_and_where_it_runs() {
        for (argv, command) in [
            (&["maintenance", "--dry-run"][..], "wefton maintenance"),
            (&["project", "limits", "show"][..], "wefton project limits"),
            (&["setup", "--lang", "zh-TW"][..], "wefton setup"),
            (&["runner", "start", "--once"][..], "wefton runner start"),
        ] {
            let error = refusal(argv);
            assert_eq!(
                error.message,
                format!(
                    "This use of `{command}` is available only on Linux in this release / 此版本僅在 Linux 上提供這個 `{command}` 用法"
                ),
                "{argv:?}"
            );
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "linux_only".into()
                ))
            );
        }
    }
}

pub use crate::app_entry::n01_compose::discovery_capture;

#[cfg(target_os = "linux")]
#[path = "app_entry/setup_real.rs"]
pub(crate) mod setup_real;

#[cfg(target_os = "linux")]
#[path = "fast_read.rs"]
pub(crate) mod fast_read;

#[cfg(any(target_os = "linux", windows))]
pub(crate) mod review_support {
    use std::sync::Arc;
    use wefton_feature_ports::agents::AgentService;
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::compose::{BoundService, ServiceHandles, ServiceSlot, bound_service};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    #[cfg(target_os = "linux")]
    pub(crate) use crate::n01_session_command::{failure, io_failure};

    #[cfg(windows)]
    pub(crate) fn failure(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
        WeftonError {
            code,
            message: message.into(),
            details: [("reason".into(), JsonValue::String(reason.into()))].into(),
        }
    }

    #[cfg(windows)]
    pub(crate) fn io_failure(error: std::io::Error) -> WeftonError {
        failure(ErrorCode::IoError, &error.to_string(), "io_error")
    }

    pub(crate) fn usage(message: &str) -> WeftonError {
        failure(ErrorCode::InvalidInput, message, "usage_error")
    }

    /// The store's bare English `project not found` / `message not found` as
    /// one bilingual line (English first) with a stable reason; every other
    /// error is unchanged.
    pub(crate) fn not_found_refusal(error: WeftonError) -> WeftonError {
        let (message, reason) = match error.message.as_str() {
            "project not found" => ("project not found / 找不到專案", "project_not_found"),
            "message not found" => ("message not found / 找不到訊息", "message_not_found"),
            _ => return error,
        };
        if error.code != ErrorCode::NotFound {
            return error;
        }
        let mut details = error.details;
        details
            .entry("reason".into())
            .or_insert_with(|| JsonValue::String(reason.into()));
        WeftonError {
            code: ErrorCode::NotFound,
            message: message.into(),
            details,
        }
    }

    /// One JSON object on one line, keys in canonical order.
    pub(crate) fn line(
        out: &mut dyn std::io::Write,
        fields: Vec<(&str, JsonValue)>,
    ) -> Result<(), WeftonError> {
        let object = JsonValue::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        );
        writeln!(
            out,
            "{}",
            wefton_storage::st_audit_log::canonical_json(&object)
        )
        .map_err(io_failure)
    }

    pub(crate) struct Flags {
        pub(crate) words: Vec<String>,
        pairs: Vec<(String, String)>,
        switches: Vec<String>,
    }

    impl Flags {
        /// `--json` is accepted for every command: the parse keeps it as a
        /// switch even where no table declares it.
        pub(crate) fn has_json(&self) -> bool {
            self.switches.iter().any(|name| name == "json")
        }
    }

    impl Flags {
        pub(crate) fn parse(
            args: &[String],
            valued: &[&str],
            switches: &[&str],
        ) -> Result<Self, WeftonError> {
            Self::parse_with(
                args,
                |name| {
                    if switches.contains(&name) {
                        Some(false)
                    } else if valued.contains(&name) {
                        Some(true)
                    } else {
                        None
                    }
                },
                |_| false,
            )
        }

        pub(crate) fn parse_declared(
            args: &[String],
            flags: &[wefton_feature_ports::commands::flags::Flag],
        ) -> Result<Self, WeftonError> {
            let mut parsed = Self::parse_with(
                args,
                |name| {
                    wefton_feature_ports::commands::flags::find(flags, name)
                        .map(|flag| flag.value.is_some())
                },
                |name| {
                    wefton_feature_ports::commands::flags::find(flags, name)
                        .is_some_and(|flag| flag.repeatable)
                },
            )?;
            parsed.translate_paths(flags)?;
            Ok(parsed)
        }

        /// Refuse the flags the caller's verb ignores, with the same
        /// sentence the parse uses for an unknown flag. For commands
        /// whose verb is known only after parsing with the union list:
        /// help shows each verb's own list, and this enforces it. `--json`
        /// and `--data-dir` stay global (the parse accepts them for every
        /// command) and are never refused here.
        pub(crate) fn refuse_unlisted(
            &self,
            allowed: &[wefton_feature_ports::commands::flags::Flag],
        ) -> Result<(), WeftonError> {
            let listed = |name: &str| {
                name == "json" || name == "data-dir" || allowed.iter().any(|flag| flag.name == name)
            };
            for (name, _) in &self.pairs {
                if !listed(name) {
                    return Err(usage(&format!(
                        "unknown flag: --{name} / 未知旗標：--{name}"
                    )));
                }
            }
            for name in &self.switches {
                if !listed(name) {
                    return Err(usage(&format!(
                        "unknown flag: --{name} / 未知旗標：--{name}"
                    )));
                }
            }
            Ok(())
        }

        pub(crate) fn translate_paths(
            &mut self,
            flags: &[wefton_feature_ports::commands::flags::Flag],
        ) -> Result<(), WeftonError> {
            for (name, value) in &mut self.pairs {
                if wefton_feature_ports::commands::flags::find(flags, name)
                    .is_some_and(|flag| flag.value == Some("path"))
                {
                    *value = crate::context_defaults::translate_cli_path(value)?;
                }
            }
            Ok(())
        }

        pub(crate) fn parse_with(
            args: &[String],
            takes_value: impl Fn(&str) -> Option<bool>,
            repeatable: impl Fn(&str) -> bool,
        ) -> Result<Self, WeftonError> {
            // An option given twice is refused here, for every command and
            // over MCP (which reuses these parsers): only an option the
            // catalog marks repeatable may repeat.
            let mut flags = Flags {
                words: Vec::new(),
                pairs: Vec::new(),
                switches: Vec::new(),
            };
            let mut seen: Vec<String> = Vec::new();
            let mut items = args.iter();
            while let Some(arg) = items.next() {
                if arg == "--" {
                    flags.words.extend(items.cloned());
                    break;
                }
                let Some(name) = arg.strip_prefix("--") else {
                    flags.words.push(arg.clone());
                    continue;
                };
                if let Some((name, value)) = name.split_once('=') {
                    if name == "data-dir" {
                        continue;
                    }
                    if takes_value(name) == Some(true) && !value.is_empty() {
                        if !repeatable(name) && seen.iter().any(|seen| seen == name) {
                            return Err(usage(&format!(
                                "--{name} takes one value / --{name} 只接受一個值"
                            )));
                        }
                        seen.push(name.to_owned());
                        flags.pairs.push((name.to_owned(), value.to_owned()));
                        continue;
                    }
                    return Err(usage(&format!("unknown or invalid flag: --{name}")));
                }
                if name.starts_with("data-dir=") {
                    continue;
                }
                if name == "json" {
                    if seen.iter().any(|seen| seen == "json") {
                        return Err(usage("--json takes one value / --json 只接受一個值"));
                    }
                    seen.push(name.to_owned());
                    flags.switches.push(name.to_owned());
                    continue;
                }
                if name == "data-dir" {
                    items.next();
                    continue;
                }
                let kind = takes_value(name);
                if kind == Some(false) {
                    if seen.iter().any(|seen| seen == name) {
                        return Err(usage(&format!(
                            "--{name} takes one value / --{name} 只接受一個值"
                        )));
                    }
                    seen.push(name.to_owned());
                    flags.switches.push(name.to_owned());
                } else if kind == Some(true) {
                    match items.next() {
                        Some(value) if !value.starts_with("--") && !value.is_empty() => {
                            if !repeatable(name) && seen.iter().any(|seen| seen == name) {
                                return Err(usage(&format!(
                                    "--{name} takes one value / --{name} 只接受一個值"
                                )));
                            }
                            seen.push(name.to_owned());
                            flags.pairs.push((name.to_owned(), value.clone()));
                        }
                        _ => return Err(usage(&format!("flag needs a value: --{name}"))),
                    }
                } else {
                    return Err(usage(&format!(
                        "unknown flag: --{name} / 未知旗標：--{name}"
                    )));
                }
            }
            Ok(flags)
        }

        pub(crate) fn value(&self, name: &str) -> Option<&str> {
            self.pairs
                .iter()
                .find(|(seen, _)| seen == name)
                .map(|(_, value)| value.as_str())
        }

        pub(crate) fn all(&self, name: &str) -> Vec<String> {
            self.pairs
                .iter()
                .filter(|(seen, _)| seen == name)
                .map(|(_, value)| value.clone())
                .collect()
        }

        pub(crate) fn has(&self, name: &str) -> bool {
            self.switches.iter().any(|seen| seen == name)
        }

        pub(crate) fn actor(&self, context: &GlobalContext) -> Result<String, WeftonError> {
            self.value("actor")
                .map(str::to_owned)
                .or_else(|| context.actor.clone())
                .ok_or_else(crate::context_defaults::missing_actor)
        }

        pub(crate) fn project(&self, context: &GlobalContext) -> Option<String> {
            crate::context_defaults::optional_project(self.value("project"), context)
        }

        pub(crate) fn project_required(
            &self,
            context: &GlobalContext,
        ) -> Result<String, WeftonError> {
            crate::context_defaults::required_project(self.value("project"), context)
        }
    }

    pub(crate) fn text(value: &str) -> JsonValue {
        JsonValue::String(value.to_owned())
    }

    pub(crate) fn agents_of(
        handles: &ServiceHandles,
    ) -> Result<Arc<dyn AgentService>, WeftonError> {
        match bound_service(handles, ServiceSlot::Agents)? {
            BoundService::Agents(agents) => Ok(agents),
            _ => Err(failure(
                ErrorCode::IntegrityFailure,
                "the agents slot holds another service",
                "slot_mismatch",
            )),
        }
    }

    pub(crate) fn models_of(
        handles: &ServiceHandles,
    ) -> Result<Arc<dyn wefton_feature_ports::models::ModelService>, WeftonError> {
        match bound_service(handles, ServiceSlot::Models)? {
            BoundService::Models(models) => Ok(models),
            _ => Err(failure(
                ErrorCode::IntegrityFailure,
                "the models slot holds another service",
                "slot_mismatch",
            )),
        }
    }

    /// One word for one thing: an `agent:<name>` actor names the same seat
    /// the guide seated under that name, so it resolves to `agent:<id>`
    /// before the checks below see it. Human and other actors pass through
    /// unchanged, and so does a reference that does not resolve (unknown or
    /// ambiguous): the checks then refuse exactly as before, and no
    /// permission, review or sandbox rule is touched.
    pub(crate) fn canonical_actor(
        agents: &dyn AgentService,
        actor: &str,
        project: Option<&str>,
    ) -> String {
        let canonical = canonical_actor_with(
            &|reference, project| agents.resolve_agent_id(reference, project),
            actor,
            project,
        );
        // A different id counts only when that agent's recorded seat name
        // is the reference: a resolve that maps every word to a live seat
        // must not turn an unknown identity into that seat.
        let (Some(reference), Some(resolved)) = (
            actor.strip_prefix("agent:"),
            canonical.strip_prefix("agent:"),
        ) else {
            return canonical;
        };
        if reference.is_empty() || resolved == reference {
            return canonical;
        }
        let named = matches!(
            agents.get_agent(resolved),
            Ok(JsonValue::Object(record))
                if matches!(record.get("name"), Some(JsonValue::String(name)) if name.eq_ignore_ascii_case(reference))
        );
        if named { canonical } else { actor.to_owned() }
    }

    /// Seat-name lookup behind [`canonical_actor_with`].
    pub(crate) type ResolveAgentId<'a> =
        dyn Fn(&str, Option<&str>) -> Result<String, WeftonError> + 'a;

    /// [`canonical_actor`] over a bare resolve function, for callers that
    /// hold lookups instead of the service.
    pub(crate) fn canonical_actor_with(
        resolve: &ResolveAgentId<'_>,
        actor: &str,
        project: Option<&str>,
    ) -> String {
        let Some(reference) = actor.strip_prefix("agent:") else {
            return actor.to_owned();
        };
        if reference.is_empty() {
            return actor.to_owned();
        }
        match resolve(reference, project) {
            Ok(id) => format!("agent:{id}"),
            Err(_) => actor.to_owned(),
        }
    }

    /// [`canonical_actor`] when the agents slot is bound; the actor unchanged
    /// otherwise, so a composition without seats keeps refusing as before.
    pub(crate) fn canonical_actor_of(
        handles: &ServiceHandles,
        actor: &str,
        project: Option<&str>,
    ) -> String {
        match agents_of(handles) {
            Ok(agents) => canonical_actor(agents.as_ref(), actor, project),
            Err(_) => actor.to_owned(),
        }
    }

    #[cfg(test)]
    mod flags_tests {
        use super::Flags;

        fn args(words: &[&str]) -> Vec<String> {
            words.iter().map(|word| word.to_string()).collect()
        }

        #[test]
        fn a_repeated_option_is_refused_in_both_forms() {
            for argv in [
                args(&["--actor", "a", "--actor", "b"]),
                args(&["--actor=a", "--actor=b"]),
                args(&["--actor", "a", "--actor=b"]),
            ] {
                let error = match Flags::parse(&argv, &["actor"], &[]) {
                    Err(error) => error,
                    Ok(_) => panic!("a repeat must fail"),
                };
                assert!(
                    error.message.contains("--actor takes one value"),
                    "{}",
                    error.message
                );
            }
        }

        #[test]
        fn a_repeated_switch_is_refused() {
            let error = match Flags::parse(&args(&["--json", "--json"]), &[], &["json"]) {
                Err(error) => error,
                Ok(_) => panic!("a repeated switch must fail"),
            };
            assert!(
                error.message.contains("--json takes one value"),
                "{}",
                error.message
            );
        }

        #[test]
        fn only_a_repeatable_catalog_option_may_repeat() {
            use wefton_feature_ports::commands::flags::MAINTENANCE;
            let kept = Flags::parse_declared(
                &args(&["--kind", "a", "--kind", "b", "--actor", "human:x"]),
                MAINTENANCE,
            )
            .expect("a repeatable option repeats");
            assert_eq!(kept.all("kind"), vec!["a".to_string(), "b".to_string()]);
            let error = match Flags::parse_declared(
                &args(&["--actor", "human:x", "--actor", "human:y"]),
                MAINTENANCE,
            ) {
                Err(error) => error,
                Ok(_) => panic!("a singleton must fail"),
            };
            assert!(
                error.message.contains("--actor takes one value"),
                "{}",
                error.message
            );
        }

        #[test]
        fn single_options_still_parse() {
            let flags = Flags::parse(&args(&["--actor", "a", "--json"]), &["actor"], &["json"])
                .expect("single options parse");
            assert_eq!(flags.value("actor"), Some("a"));
            assert!(flags.has("json"));
        }
    }
}

/// What a command handler that serves both Linux and Windows composes its services with.
/// Every name means the same on both systems and is bound to the build target's own
/// service composition, so the handler body (flags, refusals, JSON) is one copy.
#[cfg(any(target_os = "linux", windows))]
pub(crate) mod shared {
    #[cfg(target_os = "linux")]
    pub(crate) use super::imp::leadership_of;
    pub(crate) use super::review_support::{
        Flags, agents_of, canonical_actor, canonical_actor_of, failure, io_failure, line,
        models_of, not_found_refusal, text, usage,
    };
    #[cfg(target_os = "linux")]
    pub(crate) use crate::n01_session_command::{inputs_of, with_services, with_services_inner};
    #[cfg(windows)]
    pub(crate) use crate::win_check::{
        win_inputs_of as inputs_of, win_leadership_of as leadership_of,
        win_with_services as with_services, win_with_services_inner as with_services_inner,
    };
}

/// The missing-data-directory line on its own: the terminal status
/// branches print this plus the readiness screen, so there is one
/// accurate next step instead of two. Ungated: Linux and Windows share it.
pub(crate) fn human_status_missing_dir(data_dir: &str) -> String {
    format!("Data directory / 資料目錄: {data_dir} (missing / 不存在)")
}

/// The data folder to name when it is missing: the one the caller
/// gave, else the resolved default (dispatch clears a missing
/// default to empty), else `unknown` when that cannot resolve.
pub(crate) fn missing_data_dir_display(
    context: &wefton_feature_ports::commands::GlobalContext,
) -> String {
    if !context.data_dir.as_os_str().is_empty() {
        return context.data_dir.display().to_string();
    }
    crate::context_command::resolve_named(None)
        .map(|resolved| resolved.path.display().to_string())
        .unwrap_or_else(|_| "unknown".to_owned())
}

#[cfg(target_os = "linux")]
pub mod imp {
    use std::sync::Arc;
    use wefton_cli::cli_output::ExitCode;
    use wefton_cli::compose::ServiceSet;
    #[cfg(test)]
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::compose::ServiceHandles;
    use wefton_foundation::core_error::WeftonError;

    pub(crate) use super::review_support::{
        Flags, agents_of, canonical_actor, canonical_actor_of, line, models_of, text, usage,
    };
    pub use crate::n01_session_command::ensure_bootstrap_directories;
    pub(crate) use crate::n01_session_command::{
        failure, inputs_of, io_failure, record_m15_count, with_services,
    };

    /// Test builds only: forcing the full graph is a measurement switch no
    /// release build names.
    #[cfg(feature = "test-runtime")]
    pub(crate) fn force_full_m15() -> bool {
        let Ok(value) = std::env::var("WEFTON_OPT_M15_FORCE_FULL") else {
            return false;
        };
        !value.is_empty()
    }

    /// Release builds always take the fast path.
    #[cfg(not(feature = "test-runtime"))]
    pub(crate) fn force_full_m15() -> bool {
        false
    }

    pub(crate) fn choice_inputs_of(
        set: &ServiceSet,
        handles: &ServiceHandles,
        project: Option<&str>,
    ) -> Result<crate::app_entry::dispatch_choice::ChoiceInputs, WeftonError> {
        let (state, _) = inputs_of(set)?;
        crate::app_entry::dispatch_choice::production_inputs(
            state.state.clone(),
            models_of(handles)?.spawn_model_policy()?,
            project,
        )
    }

    pub(crate) fn lifecycle_of(
        set: &ServiceSet,
        handles: &Arc<ServiceHandles>,
    ) -> Result<wefton_agents::agent_lifecycle::AgentLifecycle, WeftonError> {
        let (state, execution) = inputs_of(set)?;
        let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
            state.state.clone(),
            execution.clock.clone(),
        ));
        Ok(wefton_agents::agent_lifecycle::agent_lifecycle(
            state.state.clone(),
            handles.clone(),
            models_of(handles)?,
            handles.clone(),
            registry,
            execution.clock.clone(),
        ))
    }

    pub(super) fn without_data_dir(args: &[String]) -> Vec<String> {
        let mut kept = Vec::new();
        let mut items = args.iter();
        while let Some(arg) = items.next() {
            if arg == "--data-dir" {
                items.next();
            } else if !arg.starts_with("--data-dir=") {
                kept.push(arg.clone());
            }
        }
        kept
    }

    pub(super) fn setup_exit(status: i32) -> ExitCode {
        match status {
            0 => ExitCode::Success,
            2 => ExitCode::UsageError,
            3 => ExitCode::NotBuilt,
            6 => ExitCode::RefusedTerminal,
            _ => ExitCode::RuntimeFailure,
        }
    }

    pub(crate) fn desktop_human(value: &serde_json::Value) -> String {
        // Show machine readiness between turns and the actual launch
        // decision while a session is alive.
        let desktop = &value["desktop"];
        let display = desktop.get("display").and_then(serde_json::Value::as_str);
        let reason = desktop.get("reason").and_then(serde_json::Value::as_str);
        let alive = desktop
            .get("session_alive")
            .and_then(serde_json::Value::as_bool);
        let state = match (display, reason) {
            (Some("ready"), Some("desktop_restart_session")) => (
                "ready (restart the session to use the desktop)".to_owned(),
                "已就緒（重新啟動工作階段後即可使用桌面）".to_owned(),
            ),
            (Some("ready"), _) => ("ready".to_owned(), "已就緒".to_owned()),
            (Some("missing"), _) => (
                "missing packages (see wefton doctor)".to_owned(),
                "缺少套件（請見 wefton doctor）".to_owned(),
            ),
            (Some("allowed"), _) => ("allowed".to_owned(), "已允許".to_owned()),
            (Some("disabled"), Some(reason)) => (
                format!("disabled ({reason})"),
                format!("已停用（{reason}）"),
            ),
            (Some("refused"), Some(reason)) => {
                (format!("refused ({reason})"), format!("已拒絕（{reason}）"))
            }
            _ => return "unknown".to_owned(),
        };
        let liveness = match alive {
            Some(true) => ("session alive", "工作階段執行中"),
            Some(false) => ("session stopped", "工作階段已停止"),
            None => ("session unknown", "工作階段不明"),
        };
        format!("{}, {} / {}，{}", state.0, liveness.0, state.1, liveness.1)
    }

    pub(crate) fn human_status(value: &serde_json::Value) -> String {
        if value["data_dir_missing"] == true {
            return format!(
                "{}\nNext step / 下一步: {}",
                super::human_status_missing_dir(value["dataDir"].as_str().unwrap_or("unknown")),
                value["next"].as_str().unwrap_or("wefton setup")
            );
        }
        let notices: String = value["policyNotices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(|line| format!("Policy / 政策: {line}\n"))
            .collect();
        let review_off = value["reviewOff"]
            .as_array()
            .map(|ids| {
                let ids: Vec<&str> = ids.iter().filter_map(|id| id.as_str()).collect();
                format!("\nReview off / 已關閉審查: {}", ids.join(", "))
            })
            .unwrap_or_default();
        // Raw fields (retention, mods, project settings) stay in --json
        // only: a person reads sentences here, not dumps.
        let review_off = review_off
            + &value["mods"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(project, row)| {
                    let mode = &row["reviewMode"];
                    let selected = row["id"]
                        .as_str()
                        .filter(|id| *id != "builtin")
                        .map(|id| format!("\nMods / 模組: {project} → {id}"))
                        .unwrap_or_default();
                    Some(format!(
                        "{selected}\nReview / 審查: {project}: {} / {}",
                        mode["sentence"].as_str()?,
                        mode["sentenceZh"].as_str()?
                    ))
                })
                .collect::<String>();
        let mut text = format!(
            "{notices}Data directory / 資料目錄: {}\nProjects / 專案: {}\nPlugins / 外掛: {}\nResources / 資源: {}\nQuota / 配額: {}\nDesktop / 桌面: {}\nWaiting for own agent / 等待自己的代理: {}{review_off}",
            value["dataDir"].as_str().unwrap_or("unknown"),
            value["projects"],
            value["plugins"],
            value["resources"].as_str().unwrap_or("unknown"),
            value["quota"].as_str().unwrap_or("unknown"),
            desktop_human(value),
            crate::app_entry::n01_status::human_leader_waiting(value)
        ) + &crate::app_entry::runtime_reporting::warning(value)
            + &crate::app_entry::n01_status::human_home(value)
            + &crate::app_entry::client_notice::human(value);
        text.push_str(&crate::app_entry::n01_status::human_wrong_copies(value));
        text.push_str(&crate::app_entry::n01_status::human_api_key_billing(value));
        text.push_str(&crate::app_entry::n01_status::human_api_routes(value));
        text.push_str(&crate::app_entry::n01_status::human_vendor_seats(value));
        text.push_str(&crate::app_entry::runtime_reporting::human_update_waits(
            value,
        ));
        text.push_str(&crate::app_entry::n01_status::human_code_index(value));
        #[cfg(target_os = "linux")]
        if let Some(copies) = value["workerCopies"].as_array() {
            for copy in copies {
                text.push('\n');
                text.push_str(&crate::worker_copy::status_text(copy));
            }
        }
        if let Some(waits) = value
            .get("signInWaiting")
            .and_then(|value| value.as_array())
        {
            for wait in waits {
                if let (Some(project), Some(runtime), Some(command)) = (
                    wait["project"].as_str(),
                    wait["runtime"].as_str(),
                    wait["command"].as_str(),
                ) {
                    text.push_str(&format!(
                        "\nSign-in required / 需要登入: {project} {runtime}: {command}"
                    ));
                }
            }
        }
        if let Some(pending) = value
            .get("checksTrialPending")
            .and_then(|value| value.as_object())
        {
            let mut projects: Vec<&String> = pending.keys().collect();
            projects.sort_unstable();
            for project in projects {
                let mut entries: Vec<(&str, &str, &str)> = pending[project]
                    .as_array()
                    .map(|checks| {
                        checks
                            .iter()
                            .filter_map(|entry| {
                                Some((
                                    entry["check"].as_str()?,
                                    entry["outcome"].as_str().unwrap_or(""),
                                    entry["command"].as_str()?,
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                entries.sort_unstable();
                for (check, outcome, command) in entries {
                    if outcome == "trial_running" {
                        text.push_str(&format!(
                            "\nChecks trial running / 檢查試跑中: {project} {check}: {command}"
                        ));
                    } else {
                        text.push_str(&format!(
                            "\nChecks awaiting approval / 等待核准的檢查: {project} {check}: {command}"
                        ));
                    }
                }
            }
        }
        if let Some(none) = value.get("checksNone").and_then(|value| value.as_array()) {
            let mut entries: Vec<(&str, &str)> = none
                .iter()
                .filter_map(|entry| Some((entry["project"].as_str()?, entry["command"].as_str()?)))
                .collect();
            entries.sort_unstable();
            for (project, command) in entries {
                text.push_str(&format!(
                    "\nNo project checks configured / 未設定專案檢查: {project}: {command}"
                ));
            }
        }
        for wait in ["signInUnchecked", "endedNotCleared"]
            .iter()
            .filter_map(|key| value[*key].as_array())
            .flatten()
        {
            if let (Some(project), Some(en), Some(zh)) = (
                wait["project"].as_str(),
                wait["message"].as_str(),
                wait["message_zh_tw"].as_str(),
            ) {
                text.push_str(&format!("\n{project} {en} / {zh}"));
            }
        }
        for line in crate::app_entry::n01_status::human_runner_waiting(value) {
            text.push('\n');
            text.push_str(&line);
        }
        if let Some(programs) = value.get("runnerPrograms") {
            for row in programs["rows"].as_array().into_iter().flatten() {
                if let (Some(project), Some(en), Some(zh)) = (
                    row["project"].as_str(),
                    row["message"].as_str(),
                    row["message_zh_tw"].as_str(),
                ) {
                    text.push_str(&format!("\n{project}: {en} / {zh}"));
                }
            }
            if programs["truncated"] == true {
                text.push_str("\nRunner program check limited to 16 projects / 執行器程式檢查僅涵蓋 16 個專案");
            }
        }
        for line in crate::app_entry::n01_status::human_task_tiers(value) {
            text.push('\n');
            text.push_str(&line);
        }
        for line in crate::leader_queue::human_status(value) {
            text.push('\n');
            text.push_str(&line);
        }
        text.push_str(&wefton_contracts::outside_text::Screen::readiness(value));
        text
    }

    pub(crate) fn status_bindings(
        projects: &[wefton_feature_ports::projects::ProjectRecord],
        mut read: impl FnMut(
            &str,
        )
            -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError>,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        let mut bindings = Vec::new();
        for project in projects {
            bindings.extend(read(&project.id)?);
        }
        Ok(bindings)
    }

    #[cfg(test)]
    mod status_tests {
        use super::*;
        #[test]
        fn human_status_names_the_data_folder_for_pending_checks() {
            let value = serde_json::json!({
                "dataDir": "/work/project data",
                "checksTrialPending": {"demo": [
                    {"check": "test", "outcome": "failed",
                     "message": "found check test on demo did not pass on main; to require it: wefton project checks require --project demo --check test --actor human:<name> --data-dir '/work/project data'",
                     "message_zh_tw": "在 demo 找到檢查 test，於 main 未通過；若要採用，請執行：wefton project checks require --project demo --check test --actor human:<name> --data-dir '/work/project data'",
                     "command": "wefton project checks require --project demo --check test --actor human:<name> --data-dir '/work/project data'"},
                    {"check": "slow", "outcome": "trial_running",
                     "message": "found check slow on demo, trial running; to change it: wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'",
                     "message_zh_tw": "在 demo 找到檢查 slow，正在試跑；若要變更，請執行：wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'",
                     "command": "wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'"},
                ]},
            });
            let text = human_status(&value);
            assert!(text.contains("Checks awaiting approval / 等待核准的檢查: demo test: wefton project checks require --project demo --check test --actor human:<name> --data-dir '/work/project data'"), "{text}");
            assert!(text.contains("Checks trial running / 檢查試跑中: demo slow: wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'"), "{text}");
        }

        #[test]
        fn human_status_names_the_set_command_for_projects_without_checks() {
            let value = serde_json::json!({
                "dataDir": "/work/project data",
                "checksNone": [{"project": "demo",
                    "message": "no project checks configured for demo: only a reviewer looks at the work, unless a task says what to run. Describe your checks in checks.json (see docs/checks.md), then run: wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'",
                    "message_zh_tw": "專案 demo 未設定專案檢查：除非任務指定要執行的指令，否則只有審查者會檢視成果。請在 checks.json 中定義檢查（見 docs/checks.zh-TW.md），然後執行：wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'",
                    "command": "wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'"}],
            });
            let text = human_status(&value);
            assert!(text.contains("No project checks configured / 未設定專案檢查: demo: wefton project checks set --project demo --file checks.json --actor human:<name> --data-dir '/work/project data'"), "{text}");
        }

        #[test]
        fn human_status_shows_one_code_index_line() {
            let value = serde_json::json!({
                "dataDir":"/data",
                "projects":1,
                "plugins":0,
                "retention":{},
                "resources":"r",
                "quota":"q",
                "codeIndex":[{"project":"p1","line":"Code index failed (parser_missing); agents continue without it. / 程式碼索引失敗（parser_missing），代理在沒有索引的情況下繼續。"}]
            });
            let text = human_status(&value);
            assert!(
                text.contains("Code index failed (parser_missing)"),
                "{text}"
            );
            assert_eq!(
                text.lines()
                    .filter(|line| line.contains("Code index failed"))
                    .count(),
                1
            );
        }

        #[test]
        fn human_status_marks_quota_continuations() {
            let mut value = serde_json::json!({"dataDir":"/data", "projects":2, "plugins":1, "retention":{}, "resources":"cpu 4 cores", "quota":"one used 42%\ntwo unknown"});
            wefton_contracts::outside_text::Screen::status_fields(
                &mut value,
                &std::convert::identity,
            );
            let text = human_status(&value);
            assert!(text.contains("Quota / 配額: one used 42%\n| two unknown"));
            assert!(text.contains("Projects / 專案: 2"));
        }

        #[test]
        fn human_status_says_not_tried_yet_for_untried() {
            let value = serde_json::json!({"dataDir":"/data", "ready": false, "next": "wefton guide", "notTried": ["sandbox", "sign_in"]});
            let text = human_status(&value);
            assert!(
                text.contains("Not tried yet / 尚未試過.\nNext / 下一步: wefton guide"),
                "{text}"
            );
            let value =
                serde_json::json!({"dataDir":"/data", "ready": false, "next": "wefton setup"});
            assert!(
                human_status(&value).contains("Not ready / 尚未就緒.\nNext / 下一步: wefton setup")
            );
        }

        #[test]
        fn human_status_of_a_missing_data_dir_names_it_and_the_next_step() {
            let value = serde_json::json!({"data_dir_missing": true, "dataDir": "/no/such/data", "version": {"version": "0.1.0"}});
            assert_eq!(
                human_status(&value),
                "Data directory / 資料目錄: /no/such/data (missing / 不存在)\nNext step / 下一步: wefton setup"
            );
        }

        #[test]
        fn human_status_shows_fixed_provider_figures() {
            let fixed = "cpu 16 cores, load 1.2; ram 12034/32000 MB free; disk 210000 MB free";
            let value = serde_json::json!({"dataDir":"/data", "projects":2, "plugins":1, "retention":{}, "resources":fixed, "quota":"rt used 42%"});
            let text = human_status(&value);
            assert!(text.contains(&format!("Resources / 資源: {fixed}")));
            for figure in [
                "cpu 16 cores",
                "load 1.2",
                "ram 12034/32000 MB free",
                "disk 210000 MB free",
            ] {
                assert!(text.contains(figure), "{text}");
            }
        }

        #[test]
        fn human_status_reports_host_display_state() {
            for (desktop, want) in [
                (
                    serde_json::json!({"display":"ready","session_alive":false}),
                    "ready, session stopped",
                ),
                (
                    serde_json::json!({"display":"missing","session_alive":false}),
                    "missing packages (see wefton doctor), session stopped",
                ),
                (
                    serde_json::json!({"display": "allowed", "reason": "desktop_allowed", "session_alive": true}),
                    "allowed, session alive",
                ),
                (
                    serde_json::json!({"display": "allowed", "reason": "desktop_allowed", "session_alive": false}),
                    "allowed, session stopped",
                ),
                (
                    serde_json::json!({"display": "ready", "reason": "desktop_restart_session", "session_alive": true}),
                    "ready (restart the session to use the desktop), session alive",
                ),
                (
                    serde_json::json!({"display": "refused", "reason": "shared_network_no_scoping", "session_alive": true}),
                    "refused (shared_network_no_scoping), session alive",
                ),
            ] {
                let value = serde_json::json!({"dataDir": "/data", "projects": 0, "plugins": 0, "retention": {}, "resources": "r", "quota": "q", "desktop": desktop});
                let text = human_status(&value);
                let line = text
                    .lines()
                    .find(|line| line.starts_with("Desktop / 桌面:"))
                    .unwrap_or_default()
                    .to_owned();
                assert!(line.contains(want), "{text}");
                assert!(!line.contains("running"), "{text}");
                assert!(!line.contains("agent said"), "{text}");
            }
            let bare = serde_json::json!({"dataDir": "/data", "projects": 0, "plugins": 0, "retention": {}, "resources": "r", "quota": "q"});
            assert!(human_status(&bare).contains("Desktop / 桌面: unknown"));
            let (en, zh) = wefton_mods::review_mode_sentence("t3-only", true);
            let mut with_mode = bare.clone();
            with_mode["mods"] =
                serde_json::json!({"p1": {"reviewMode": {"sentence": en, "sentenceZh": zh}}});
            assert!(
                human_status(&with_mode).contains(
                    "Review / 審查: p1: t3-only (chosen): only T3 tasks are reviewed, but a change of an instruction file or a dot file is always reviewed / t3-only（已選定）：只審查 T3 任務，但指示檔或以點開頭檔案的變更一律審查"
                ),
                "{}",
                human_status(&with_mode)
            );
        }

        #[test]
        fn status_propagates_binding_errors() {
            let p = wefton_feature_ports::projects::ProjectRecord {
                id: "p".into(),
                name: "P".into(),
                repo: None,
                policy: wefton_foundation::core_error::JsonValue::Null,
                created_at: std::time::UNIX_EPOCH,
            };
            let result = status_bindings(&[p], |_| Err(usage("binding failure")));
            assert!(result.is_err());
        }
    }

    pub(crate) fn leadership_of(
        set: &ServiceSet,
    ) -> Result<
        (
            wefton_agents::leadership::Leadership,
            Arc<dyn wefton_execution_ports::clock::ClockPort>,
        ),
        WeftonError,
    > {
        let (state, execution) = inputs_of(set)?;
        let leases = wefton_agents::lease_store::lease_store(
            state.state.clone(),
            std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
        )?;
        let lc = wefton_agents::leadership::LeaderLifecycle::new(
            set.handles(),
            execution.clock.clone(),
            execution.runner_host.clone(),
            execution.platform_scope.clone(),
        );
        Ok((
            wefton_agents::leadership::leadership(state.state.clone(), leases).with_lifecycle(lc),
            execution.clock.clone(),
        ))
    }

    pub(crate) use crate::commands::project::project_linux::project;

    pub(crate) use super::review_commands::review;

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn quote_flags_accept_leading_dash_values_and_end_of_options() {
            let args = ["--actor=--named", "--project", "p", "--", "--task"].map(str::to_owned);
            let flags = Flags::parse(&args, &["actor", "project"], &[]).unwrap();
            assert_eq!(flags.value("actor"), Some("--named"));
            assert_eq!(flags.value("project"), Some("p"));
            assert_eq!(flags.words, vec!["--task"]);
        }

        #[test]
        fn surf_retire_removed_switches_unknown() {
            for flag in ["--remove-worktree", "--remove-state", "--force", "--all"] {
                let args = vec!["agent".to_owned(), flag.to_owned()];
                let error =
                    Flags::parse(&args, &["actor", "project"], &["keep-refs", "keep-state"])
                        .err()
                        .unwrap();
                assert_eq!(
                    error.message,
                    format!("unknown flag: {flag} / 未知旗標：{flag}")
                );
            }
        }

        #[test]
        fn setup_preserves_refused_terminal_status() {
            assert_eq!(wefton_cli::cli_output::exit_code(setup_exit(6)), 6);
        }

        const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";

        #[test]
        fn skill_route_handler_ranks_through_composed_services() {
            use wefton_state_ports::store::InsertRecord;
            let root = std::env::temp_dir().join(format!(
                "wefton-sklcmd-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|nanos| nanos.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
            let context = GlobalContext {
                data_dir: root.clone(),
                data_source: "test".into(),
                actor: None,
                project: None,
                json_output: false,
                platform: "linux".into(),
            };
            with_services(&context, None, |set, _| {
                let (state, _) = inputs_of(set)?;
                state.state.store().insert(
                    "projects",
                    &InsertRecord {
                        id: PROJECT.into(),
                        fields: std::collections::BTreeMap::new(),
                    },
                )?;
                let project = state.state.project_store(PROJECT)?;
                for (id, description) in [
                    (
                        "pdf",
                        "assembles prompt tables; use when a task needs prompt tables",
                    ),
                    (
                        "csv",
                        "reads comma-separated values; use when a task needs csv rows",
                    ),
                ] {
                    let dir = root.with_extension("skills").join(id);
                    std::fs::create_dir_all(&dir).map_err(io_failure)?;
                    let body =
                        format!("---\nname: {id}\ndescription: {description}\n---\n# {id}\nbody\n");
                    std::fs::write(dir.join("SKILL.md"), &body).map_err(io_failure)?;
                    let tree = wefton_skills::SkillFolders::read(
                        &crate::app_entry::seat_folders::HostSkillFolders::with_data_dir(&root),
                        &dir,
                    )?;
                    wefton_skills::approve(project, PROJECT, &dir, &tree, None, "human:t", 1)?;
                }
                Ok(())
            })
            .expect("seeded skills");
            let (_, handler) = crate::n01_commands::handlers()
                .into_iter()
                .find(|(group, _)| *group == "skill")
                .expect("skill stays bound");
            let argv: Vec<String> = [
                "skill",
                "route",
                "--project",
                PROJECT,
                "--task",
                "assembled prompt tables",
                "--top",
                "3",
            ]
            .iter()
            .map(|word| word.to_string())
            .collect();
            let mut out = Vec::new();
            let code = handler(&argv, &context, &mut out).expect("route runs");
            assert!(
                matches!(code, ExitCode::Success),
                "the installed handler succeeds: {code:?}"
            );
            let text = String::from_utf8(out).expect("the handler prints UTF-8 pack lines");
            assert_eq!(
                text.lines().count(),
                1,
                "only the matching entry ranks: {text}"
            );
            assert!(
                text.starts_with("pdf | ") && text.contains("shares words"),
                "the line names the skill and why: {text}"
            );
            std::fs::remove_dir_all(&root).unwrap();
            let _ = std::fs::remove_dir_all(root.with_extension("skills"));
        }
    }
}
