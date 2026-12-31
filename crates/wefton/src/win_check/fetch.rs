//! Installed `setup fetch` on Windows: argument errors are refused before the
//! data dir is created, then the shared handler runs with production ports
//! (the same state, list and registry the Windows admission entry uses).

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use super::win_admission_state;
use crate::app_entry::setup_fetch::{
    SetupFetchInputs, emit_fetch_refusal, installed_fetch_table_text, run_setup_fetch_in,
    validate_fetch_request,
};

pub(super) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use std::sync::Arc;
    // Strip the global --data-dir pair; everything else (including --json) is
    // the fetch handler's to validate.
    let mut cleaned = vec!["fetch".to_owned()];
    let mut words = argv.get(2..).unwrap_or_default().iter();
    while let Some(word) = words.next() {
        if word == "--data-dir" {
            words.next();
        } else if !word.starts_with("--data-dir=") {
            cleaned.push(word.clone());
        }
    }
    let validated = match validate_fetch_request(&cleaned, &context.data_dir) {
        Ok(validated) => validated,
        Err(error) => {
            emit_fetch_refusal(out, &error)?;
            return Ok(ExitCode::UsageError);
        }
    };
    // Before any write: a misconfigured debug-only table override refuses
    // without creating the data dir.
    let table_text = installed_fetch_table_text()?;
    let root = context.data_dir.clone();
    if validated.check {
        let status = crate::app_entry::setup_fetch_ports::run_read_only_fetch_check(
            validated,
            &cleaned,
            &root,
            &table_text,
            true,
            out,
        )?;
        return Ok(match status {
            0 => ExitCode::Success,
            2 => ExitCode::UsageError,
            _ => ExitCode::RuntimeFailure,
        });
    }
    // Fetching stages bytes and records admission state: the one person
    // question, before the data folder is touched — the same gate as
    // the Linux fetch. Without a claimed actor the host user answers.
    // The read-only --check above stays open.
    let actor = {
        let named = cleaned
            .iter()
            .enumerate()
            .find_map(|(at, arg)| match arg.as_str() {
                "--actor" => cleaned.get(at + 1).map(String::as_str),
                _ => arg.strip_prefix("--actor="),
            });
        let claim = named
            .map(str::to_owned)
            .or_else(|| context.actor.clone())
            .or_else(|| {
                wefton_cli::cli_context::outside_sandbox()
                    .then(crate::app_entry::setup_flow::human_actor)
            });
        match wefton_cli::person::admit_person(
            claim.as_deref(),
            context.data_source == "worker-cli",
        ) {
            Ok(person) => Some(person.actor().to_owned()),
            Err(_) => {
                return Err(WeftonError {
                    code: ErrorCode::Forbidden,
                    message: "only a person on the host can fetch a runtime (`wefton setup fetch --runtime <id> --actor human:<name>`) / 只有主機上的人員可以下載執行環境（`wefton setup fetch --runtime <編號> --actor human:<名稱>`）"
                        .to_owned(),
                    details: [(
                        "reason".to_owned(),
                        wefton_foundation::core_error::JsonValue::String(
                            "setup_person_only".into(),
                        ),
                    )]
                    .into(),
                });
            }
        }
    };
    wefton_host_state::data_root::create_data_root(&root).map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: format!(
            "cannot prepare data dir {}: {}",
            root.display(),
            error.message
        ),
        details: Default::default(),
    })?;
    let state = win_admission_state(&root)?;
    let clock = wefton_process::clock::NativeClock;
    let http = Arc::new(wefton_artifacts::http_transfer::HttpAdapter);
    let (status, outcomes) = run_setup_fetch_in(
        SetupFetchInputs {
            argv: &cleaned,
            data_dir: &root,
            table_text: &table_text,
            actor: actor.as_deref(),
            ensure_sandbox: Arc::new(crate::app_entry::setup_sandbox_init::record_if_missing),
            state: state.as_ref(),
            clock: &clock,
            http: http.as_ref(),
            isolated: Arc::new(
                crate::app_entry::runtime_isolated::WindowsMxcRuntimeLaunch::new(root.clone()),
            ),
            list: crate::app_entry::runtime_fetch::RuntimeListInputs::production(Arc::new(
                crate::app_entry::runtime_fetch::HostFetch::new(
                    http.clone(),
                    root.join("runtimes"),
                ),
            )),
            registry: wefton_transports::runtime_identity::production_table()
                .entries()
                .to_vec(),
            data_dir_identity: state.filesystem().current_host_scope()?.data_dir_identity,
            timeout: std::time::Duration::from_secs(60),
            windows_rules: true,
            out,
        },
        Some(context),
        validated,
    )?;
    if outcomes.iter().any(|row| row.ready)
        && let Some(actor) = actor.as_deref()
        && super::win_sync_models(context, actor).is_err()
    {
        wefton_foundation::eprintln_clean!(
            "Could not refresh models. Retry with wefton maintenance --force. / 無法更新模型清單，請執行 wefton maintenance --force 重試。"
        );
    }
    Ok(match status {
        0 => ExitCode::Success,
        2 => ExitCode::UsageError,
        _ => ExitCode::RuntimeFailure,
    })
}
