use std::io::Write;
use std::path::PathBuf;

use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::SqliteClassification;

fn invalid(message: &str) -> WeftonError {
    super::usage(message)
}

fn absolute(path: PathBuf) -> Result<PathBuf, WeftonError> {
    if path.is_absolute() {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|_| invalid("backup verify paths must be absolute or relative to the working directory / 備份驗證路徑必須是絕對路徑或相對於工作目錄"))
    }
}

pub(super) fn run_verify(
    argv: &[String],
    _context: &GlobalContext,
    stdout: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let mut backup: Option<PathBuf> = None;
    let mut key_file: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut args = argv[2..].iter();
    while let Some(arg) = args.next() {
        if arg == "--key-file" {
            let value = args.next().ok_or_else(|| {
                invalid("backup verify needs --key-file <file> / 備份驗證需要 --key-file <file>")
            })?;
            if value.starts_with("--") {
                return Err(invalid(
                    "backup verify needs --key-file <file> / 備份驗證需要 --key-file <file>",
                ));
            }
            if key_file
                .replace(PathBuf::from(wefton::context_defaults::translate_cli_path(
                    value,
                )?))
                .is_some()
            {
                return Err(invalid(
                    "backup option given more than once / 備份選項重複給定",
                ));
            }
        } else if let Some(value) = arg.strip_prefix("--key-file=") {
            if value.is_empty() || value.starts_with("--") {
                return Err(invalid(
                    "backup verify needs --key-file <file> / 備份驗證需要 --key-file <file>",
                ));
            }
            if key_file
                .replace(PathBuf::from(wefton::context_defaults::translate_cli_path(
                    value,
                )?))
                .is_some()
            {
                return Err(invalid(
                    "backup option given more than once / 備份選項重複給定",
                ));
            }
        } else if arg == "--data-dir" {
            let value = args.next().ok_or_else(|| {
                invalid("backup verify needs --data-dir <dir> / 備份驗證需要 --data-dir <dir>")
            })?;
            if value.starts_with("--") {
                return Err(invalid(
                    "backup verify needs --data-dir <dir> / 備份驗證需要 --data-dir <dir>",
                ));
            }
            if data_dir
                .replace(PathBuf::from(wefton::context_defaults::translate_cli_path(
                    value,
                )?))
                .is_some()
            {
                return Err(invalid(
                    "backup option given more than once / 備份選項重複給定",
                ));
            }
        } else if let Some(value) = arg.strip_prefix("--data-dir=") {
            if data_dir
                .replace(PathBuf::from(wefton::context_defaults::translate_cli_path(
                    value,
                )?))
                .is_some()
            {
                return Err(invalid(
                    "backup option given more than once / 備份選項重複給定",
                ));
            }
        } else if !arg.starts_with('-') && backup.is_none() {
            backup = Some(PathBuf::from(wefton::context_defaults::translate_cli_path(
                arg,
            )?));
        } else {
            return Err(invalid("unknown backup option / 未知的備份選項"));
        }
    }
    let backup = absolute(backup.ok_or_else(|| {
        invalid("backup verify needs <backup-dir> --key-file <file> / 備份驗證需要 <backup-dir> --key-file <file>")
    })?)?;
    let key_file = absolute(key_file.ok_or_else(|| {
        invalid("backup verify needs <backup-dir> --key-file <file> / 備份驗證需要 <backup-dir> --key-file <file>")
    })?)?;
    let data_dir = data_dir.map(absolute).transpose()?;
    let key = super::read_backup_key(&key_file)?;
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(&backup)?;
    let verdict = wefton_storage::st_backup::verify_backup(
        &filesystem,
        &SqliteClassification,
        &backup,
        &key,
        data_dir.as_deref(),
    )?;
    let problems: Vec<serde_json::Value> = verdict
        .problems
        .iter()
        .map(|problem| {
            serde_json::Value::String(wefton_storage::st_backup::verify_problem_text(problem))
        })
        .collect();
    let problem_codes: Vec<serde_json::Value> = verdict
        .problems
        .iter()
        .map(|problem| {
            serde_json::Value::String(wefton_storage::st_backup::verify_problem_code(problem))
        })
        .collect();
    let mut object = serde_json::Map::new();
    object.insert("ok".to_string(), serde_json::Value::Bool(verdict.ok));
    object.insert("problems".to_string(), serde_json::Value::Array(problems));
    object.insert(
        "problemCodes".to_string(),
        serde_json::Value::Array(problem_codes),
    );
    if let Some(warnings) = &verdict.warnings {
        object.insert(
            "warnings".to_string(),
            serde_json::Value::Array(
                warnings
                    .iter()
                    .map(|warning| serde_json::Value::String(warning.clone()))
                    .collect(),
            ),
        );
    }
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(object)).map_err(|_| {
        WeftonError {
            code: ErrorCode::IoError,
            message: "backup output failed / 備份輸出失敗".to_string(),
            details: [(
                "reason".to_string(),
                JsonValue::String("output_failed".to_string()),
            )]
            .into(),
        }
    })?;
    writeln!(stdout, "{text}").map_err(|_| WeftonError {
        code: ErrorCode::IoError,
        message: "backup output failed / 備份輸出失敗".to_string(),
        details: [(
            "reason".to_string(),
            JsonValue::String("output_failed".to_string()),
        )]
        .into(),
    })?;
    if !verdict.ok {
        let incomplete = verdict
            .problems
            .contains(&wefton_storage::st_backup::BackupProblem::Incomplete);
        let (message, reason) = if incomplete {
            let shown = backup.display();
            (
                format!(
                    "incomplete backup: {shown} has no manifest.json, so the backup did not finish; make a new backup / 備份不完整：{shown} 沒有 manifest.json，表示備份未完成；請重新建立備份"
                ),
                "backup_incomplete",
            )
        } else {
            let lines = verdict
                .problems
                .iter()
                .map(wefton_storage::st_backup::verify_problem_text)
                .collect::<Vec<_>>()
                .join("\n");
            (
                format!("backup verification failed / 備份驗證失敗\n{lines}"),
                "backup_verify_failed",
            )
        };
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message,
            details: [
                ("reason".to_string(), JsonValue::String(reason.to_string())),
                (
                    "problems".to_string(),
                    JsonValue::Array(
                        verdict
                            .problems
                            .iter()
                            .map(|problem| {
                                JsonValue::String(wefton_storage::st_backup::verify_problem_text(
                                    problem,
                                ))
                            })
                            .collect(),
                    ),
                ),
                (
                    "problemCodes".to_string(),
                    JsonValue::Array(
                        verdict
                            .problems
                            .iter()
                            .map(|problem| {
                                JsonValue::String(wefton_storage::st_backup::verify_problem_code(
                                    problem,
                                ))
                            })
                            .collect(),
                    ),
                ),
            ]
            .into(),
        });
    }
    Ok(ExitCode::Success)
}
