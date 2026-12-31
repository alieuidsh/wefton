use std::io::Write as _;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::{win_admission_state, win_models_line, win_sync_models, win_usage};

pub(super) fn run(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
    consent: Option<crate::app_entry::paid_models::PaidConsent>,
) -> Result<ExitCode, WeftonError> {
    use std::sync::Arc;
    if argv.iter().any(|word| word == "--candidate-probe") {
        let mut args: Vec<String> = Vec::new();
        let mut words = argv.get(1..).unwrap_or_default().iter();
        while let Some(word) = words.next() {
            if word == "--data-dir" {
                words.next();
            } else if word.starts_with("--data-dir=") || word == "--json" || word == "--machine" {
            } else {
                args.push(word.clone());
            }
        }
        return run_candidate_entry(&args, context, out, consent);
    }
    let root = context.data_dir.clone();
    let mut cleaned: Vec<String> = Vec::new();
    let mut words = argv.get(1..).unwrap_or_default().iter();
    while let Some(word) = words.next() {
        if word == "--data-dir" {
            words.next();
        } else if word.starts_with("--data-dir=") || word == "--json" || word == "--machine" {
        } else {
            cleaned.push(word.clone());
        }
    }
    let actor = {
        let mut found = context.actor.clone();
        let mut iter = cleaned.iter();
        while let Some(word) = iter.next() {
            if word == "--actor" {
                if let Some(value) = iter.next() {
                    found = Some(value.clone());
                }
            } else if let Some(value) = word.strip_prefix("--actor=") {
                found = Some(value.to_owned());
            }
        }
        found
    };
    // Admitting an explicit program is a person's trust decision: the
    // one person question, before anything is prepared. Without a
    // claimed actor the host user answers.
    {
        let claim = actor.clone().or_else(|| {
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
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "only a person on the host can admit an explicit program / 只有主機上的人員可以核准指定的程式"
                    .to_owned(),
                details: [(
                    "reason".to_owned(),
                    JsonValue::String("setup_person_only".into()),
                )]
                .into(),
            });
        }
    }
    check_prepared(&root)?;
    let state = win_admission_state(&root)?;
    let clock = wefton_process::clock::NativeClock;
    let fetch_pin = wefton_storage::st_must_exist::pin_data_dir(&root)?;
    let ports = crate::app_entry::host_probe::AdmissionPorts {
        expected_version: None,
        isolated: Arc::new(
            crate::app_entry::runtime_isolated::WindowsMxcRuntimeLaunch::new(root.clone()),
        ),
        list: crate::app_entry::runtime_fetch::RuntimeListInputs::production(Arc::new(
            crate::app_entry::runtime_fetch::HostFetch::new(
                Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
                root.join("runtimes"),
            )
            .with_pin(&fetch_pin),
        )),
        registry: wefton_transports::runtime_identity::production_table()
            .entries()
            .to_vec(),
        manifests: None,
        data_dir_identity: state.filesystem().current_host_scope()?.data_dir_identity,
        timeout: std::time::Duration::from_secs(60),
        windows_rules: true,
    };
    let write_line = |out: &mut dyn std::io::Write, line: &str| -> Result<(), WeftonError> {
        writeln!(out, "{line}").map_err(|error| WeftonError {
            code: ErrorCode::IoError,
            message: error.to_string(),
            details: Default::default(),
        })
    };
    // Without consent in hand, pi is refused inside admission before
    // anything is probed or admitted — no row is filtered after the fact.
    match crate::app_entry::host_probe::run_admission_entry(
        &cleaned,
        &ports,
        state.as_ref(),
        &clock,
        actor.as_deref(),
        None,
        consent,
    ) {
        Ok((report, _rest)) => {
            for line in report.result_json_lines() {
                write_line(out, &line)?;
            }
            for line in report.stderr_lines() {
                let _ = writeln!(
                    wefton_foundation::redact::RedactingWriter::new(std::io::stderr()),
                    "{line}"
                );
            }
            let admitted =
                !report.results.is_empty() && report.results.iter().all(|result| result.probed);
            if !admitted {
                return Ok(ExitCode::RuntimeFailure);
            }
            let synced = match actor.as_deref() {
                Some(actor) => win_sync_models(context, actor),
                None => Err(win_usage("models sync needs --actor human:<name>")),
            };
            let (line, ok) = win_models_line(synced);
            write_line(out, &line)?;
            Ok(if ok {
                ExitCode::Success
            } else {
                ExitCode::RuntimeFailure
            })
        }
        Err(error) => {
            let reason = match error.details.get("reason") {
                Some(JsonValue::String(value)) => value.clone(),
                _ => error.message.clone(),
            };
            let list_error = matches!(
                reason.as_str(),
                wefton_contracts::runtime_list::LIST_REJECTED
                    | wefton_contracts::runtime_list::LIST_EXPIRED
                    | wefton_contracts::runtime_list::LIST_OFFLINE
                    | "runtime_list_file_required"
            );
            let mut fields = std::collections::BTreeMap::from([
                ("outcome".to_string(), JsonValue::String("refused".into())),
                ("reason".to_string(), JsonValue::String(reason)),
            ]);
            if list_error {
                fields.insert("message".into(), JsonValue::String(error.message));
            }
            let line = JsonValue::Object(fields);
            write_line(out, &wefton_storage::st_audit_log::canonical_json(&line))?;
            Ok(ExitCode::RuntimeFailure)
        }
    }
}

/// Admission needs the data folder plain `wefton setup` prepares on Windows (the private
/// folder, its credential store and the sandbox config every project records). Before it
/// exists, say so and name that command in one line instead of opening the store on a missing
/// folder; nothing is created here.
fn check_prepared(root: &std::path::Path) -> Result<(), WeftonError> {
    if root.as_os_str().is_empty() {
        return Err(crate::context_defaults::missing_data_dir());
    }
    let refused = |en: String, zh: String| WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{en} / {zh}"),
        details: Default::default(),
    };
    if !root.is_absolute() {
        return Err(refused(
            format!(
                "the data directory must be an absolute path: {}",
                root.display()
            ),
            format!("資料目錄必須是絕對路徑：{}", root.display()),
        ));
    }
    if root.is_dir() {
        return Ok(());
    }
    let shown = root.display();
    let setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
        .flag("data-dir", root.to_string_lossy());
    Err(refused(
        format!(
            "the data directory {shown} is not set up yet: run `{setup}` first, then run this setup command again"
        ),
        format!("資料目錄 {shown} 尚未設定：請先執行 `{setup}`，再重新執行這個 setup 指令"),
    ))
}

fn run_candidate_entry(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
    consent: Option<crate::app_entry::paid_models::PaidConsent>,
) -> Result<ExitCode, WeftonError> {
    let status = match crate::app_entry::host_probe::run_candidate_probe_installed(
        args,
        &context.data_dir,
        &context.platform,
        consent,
    ) {
        Ok(report) => {
            for line in report.stderr_lines() {
                wefton_foundation::eprintln_clean!("{line}");
            }
            let mut emit = |line: &str| {
                let _ = writeln!(out, "{line}");
            };
            report.settle(&mut emit).unwrap_or(3)
        }
        Err(error) => {
            writeln!(
                out,
                "{}",
                crate::app_entry::host_probe::candidate_refusal_line(&error)
            )
            .map_err(|io| WeftonError {
                code: ErrorCode::IoError,
                message: io.to_string(),
                details: Default::default(),
            })?;
            2
        }
    };
    Ok(candidate_exit(status))
}

fn candidate_exit(status: i32) -> ExitCode {
    match status {
        0 => ExitCode::Success,
        2 => ExitCode::UsageError,
        3 => ExitCode::NotBuilt,
        6 => ExitCode::RefusedTerminal,
        _ => ExitCode::RuntimeFailure,
    }
}

#[cfg(test)]
mod tests {
    use wefton_feature_ports::commands::GlobalContext;

    #[test]
    fn win_candidate_probe_without_list_file_is_single_json_refusal() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let binary = root.path().join("fixture-bin");
        std::fs::write(&binary, b"fixture").unwrap();
        let argv: Vec<String> = [
            "setup",
            "--candidate-probe",
            "--runtime",
            "fixture.unreviewed",
            "--runtime-binary",
            binary.to_str().unwrap(),
        ]
        .iter()
        .map(|word| (*word).to_owned())
        .collect();
        let context = GlobalContext {
            data_dir: data.clone(),
            data_source: "flag".into(),
            actor: Some("human:test".into()),
            project: None,
            json_output: true,
            platform: "windows".into(),
        };
        let mut out = Vec::new();
        let code = crate::win_check::setup_check(&argv, &context, &mut out).unwrap();
        assert_eq!(
            format!("{code:?}"),
            "UsageError",
            "{}",
            String::from_utf8_lossy(&out)
        );
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text.lines().count(),
            1,
            "candidate stdout is one JSON document: {text}"
        );
        let parsed: serde_json::Value =
            serde_json::from_str(text.trim()).expect("one JSON document");
        assert_eq!(parsed["reason"], "runtime_list_file_required", "{text}");
        assert!(!data.exists(), "candidate probe creates no data directory");
    }
}
