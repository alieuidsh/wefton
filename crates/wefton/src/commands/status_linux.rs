//! `status` on Linux (moved verbatim from `n01_commands::imp`).
use crate::n01_commands::imp::{
    Flags, human_status, io_failure, status_bindings, usage, with_services,
};
use crate::n01_commands::{human_status_missing_dir, missing_data_dir_display};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

pub(crate) fn status(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(args) = super::runner_args(argv) {
        return crate::runner_command::runner(&args, context, out);
    }
    if let Some(result) = super::fast_read::try_fast(argv, context, out) {
        return result;
    }
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::STATUS,
    )?;
    if !flags.words.is_empty() || (flags.has("json") && flags.has("human")) {
        return Err(usage("status takes no arguments"));
    }
    let info = crate::build_identity::version_info(&[])?;
    let version = wefton_cli::cli_version_status::render_version(
        &info,
        true,
        wefton_cli::cli_output::Language::En,
    )?;
    let report = if !context.data_dir.is_dir() {
        format!(
            "{{\"data_dir_missing\":true,\"version\":{version},\"runtime_list\":{runtime_list}}}",
            runtime_list = crate::app_entry::runtime_fetch::list_status(&context.data_dir)
        )
    } else {
        let report = with_services(context, None, |set, handles| {
            use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
            let projects = handles.projects()?;
            let bindings = status_bindings(&projects, |id| handles.bindings(id))?;
            let quota = set
                .state_inputs()
                .map(|state| {
                    wefton_usage::quota_summary::saved_quota(state.state.clone(), &bindings)
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".into());
            let raw = crate::app_entry::n01_status::status_with_quota(
                &context.data_dir,
                handles.as_ref(),
                handles.as_ref(),
                &quota,
                &crate::app_entry::host_resource_provider::provider(context.data_dir.clone()),
            )?;
            let annotated = match set.state_inputs() {
                Some(inputs) => crate::app_entry::runtime_reporting::annotate(
                    raw,
                    crate::app_entry::runtime_reporting::inventory(inputs.state.as_ref())?,
                )?,
                None => raw,
            };
            let ids: Vec<String> = projects.iter().map(|p| p.id.clone()).collect();
            let waiting = set
                .state_inputs()
                .map(|state| {
                    crate::app_entry::n01_status::leader_waiting_json(state.state.as_ref(), &ids)
                })
                .unwrap_or_else(|| "[]".into());
            let report = crate::app_entry::n01_status::inject_leader_waiting(&annotated, &waiting);
            let queue = set
                .state_inputs()
                .map(|state| crate::leader_queue::status_json(state.state.clone(), &ids, context))
                .unwrap_or_else(|| "[]".into());
            let report = crate::leader_queue::inject_status(&report, &queue);
            let report = set.state_inputs().map_or_else(
                || report.clone(),
                |state| {
                    crate::app_entry::n01_status::inject_task_tiers(
                        &report,
                        state.state.as_ref(),
                        &ids,
                    )
                },
            );
            let report = set.state_inputs().map_or(report.clone(), |state| {
                crate::app_entry::n01_status::inject_wrong_copies(&report, state.state.as_ref())
            });
            let report = set.state_inputs().map_or(report.clone(), |state| {
                crate::leader_queue::inject_runner_waiting(
                    &report,
                    state.state.as_ref(),
                    &ids,
                    context,
                )
            });
            let report = crate::app_entry::n01_status::inject_runner_programs(
                &report,
                &context.data_dir,
                &ids,
            );
            let report = match set.state_inputs() {
                Some(state) => crate::app_entry::n01_status::inject_review_off(
                    report,
                    state.state.as_ref(),
                    &ids,
                )?,
                None => report,
            };
            let report = match set.state_inputs() {
                Some(state) => crate::app_entry::n01_status::inject_checks_trial(
                    report,
                    state.state.as_ref(),
                    &ids,
                    &context.data_dir,
                ),
                None => report,
            };
            let report = match set.state_inputs() {
                Some(state) => crate::app_entry::n01_status::inject_checks_none(
                    report,
                    state.state.as_ref(),
                    &ids,
                    &context.data_dir,
                ),
                None => report,
            };
            Ok(match set.state_inputs() {
                Some(state) => crate::app_entry::n01_login::inject_sign_in_waiting(
                    &report,
                    state.state.clone(),
                    &ids,
                    &context.data_dir,
                ),
                None => report,
            })
        })?;
        format!(
            "{{\"version\":{version},\"runtime_list\":{},{}",
            crate::app_entry::runtime_fetch::list_status(&context.data_dir),
            &report[1..]
        )
    };
    let report = crate::app_entry::n01_status::inject_build_cache(report, &context.data_dir);
    let report = crate::worker_copy::inject_status(report, &context.data_dir);
    if crate::app_entry::readiness::terminal(flags.has("json")) {
        // The opened projects and the rest first, then the one next step.
        let mut value: serde_json::Value =
            serde_json::from_str(&report).map_err(|_| usage("invalid status output"))?;
        if value.get("dataDir").is_none() {
            value["dataDir"] = if value["data_dir_missing"] == true {
                missing_data_dir_display(context)
            } else {
                context.data_dir.display().to_string()
            }
            .into();
        }
        let answer = crate::app_entry::readiness::assess(context, None);
        // Before setup there is no rest: the missing folder plus the one
        // next step, never a second "Next step" line nor a blank path.
        let head = if value["data_dir_missing"] == true {
            human_status_missing_dir(value["dataDir"].as_str().unwrap_or("unknown"))
        } else {
            human_status(&value)
        };
        writeln!(
            out,
            "{head}\n{}",
            answer.screen(&wefton_cli::ui_text::lang())
        )
        .map_err(io_failure)?;
        crate::app_entry::n01_status::write_build_cache(&value, out).map_err(io_failure)?;
        return Ok(ExitCode::Success);
    }
    let report = crate::app_entry::readiness::status(&report, context, flags.has("json"));
    if flags.has("human") && !crate::app_entry::readiness::terminal(false) {
        let mut value: serde_json::Value =
            serde_json::from_str(&report).map_err(|_| usage("invalid status output"))?;
        crate::leader_queue::prepare_status(&mut value, context);
        if value.get("dataDir").is_none() {
            value["dataDir"] = if value["data_dir_missing"] == true {
                missing_data_dir_display(context)
            } else {
                context.data_dir.display().to_string()
            }
            .into();
        }
        writeln!(out, "{}", human_status(&value)).map_err(io_failure)?;
        crate::app_entry::n01_status::write_build_cache(&value, out).map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "{}",
            wefton_contracts::outside_text::Screen::json(&report)
        )
        .map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}
