use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::ProcessSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

use super::{
    CLOSE_MS, ELEVATED_CANCELLED, PROGRESS_COLLECTION, PROGRESS_ID, Res, RestartCommand,
    SYSTEM_DIR, deadline, fail, run_request,
};

pub(super) fn request_elevation(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    request: &wefton_execution_ports::process::ProcessSpawnRequest,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    match run_request(process, request, request.deadline.remaining_ms)? {
        Some((0, _)) => Ok(true),
        Some((ELEVATED_CANCELLED, _)) => Ok(false),
        Some((code, _)) => Err(fail(
            ErrorCode::IoError,
            format!("The elevated step failed with exit code {code}."),
        )),
        None => Err(fail(ErrorCode::IoError, "The elevated step timed out.")),
    }
}

pub(super) fn write_progress_marker(
    state: &dyn wefton_state_ports::store::StatePorts,
    marker: &crate::install::SetupProgressMarker,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "action".to_string(),
        JsonValue::String(marker.action.clone()),
    );
    if let Some(restarts) = marker.restarts {
        fields.insert(
            "restarts".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(restarts))),
        );
    }
    if let Some(boot_time) = marker.boot_time {
        fields.insert(
            "bootTime".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(boot_time)),
        );
    }
    let store = state.store();
    match store.get(PROGRESS_COLLECTION, PROGRESS_ID)? {
        None => {
            let record = InsertRecord {
                id: PROGRESS_ID.to_string(),
                fields,
            };
            drop(store.insert(PROGRESS_COLLECTION, &record)?);
        }
        Some(current) => {
            let mut mutate = |rec: &mut StoredRecord| -> Res<Option<StoredRecord>> {
                Ok(Some(StoredRecord {
                    id: rec.id.clone(),
                    version: rec.version,
                    fields: fields.clone(),
                }))
            };
            drop(store.update(
                PROGRESS_COLLECTION,
                PROGRESS_ID,
                Some(current.version),
                &mut mutate,
            )?);
        }
    }
    Ok(())
}

pub(super) fn restart_command() -> crate::install::RestartCommand {
    RestartCommand {
        file: format!("{SYSTEM_DIR}\\shutdown.exe"),
        args: vec!["/r".to_string(), "/t".to_string(), "0".to_string()],
    }
}

pub(super) fn request_restart(
    confirmed: bool,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if !confirmed {
        return Ok(false);
    }
    // The restart command is a Windows path; off Windows it is never
    // spawned, whatever caller asks.
    #[cfg(not(windows))]
    {
        let _ = process;
        Ok(false)
    }
    #[cfg(windows)]
    {
        let command = restart_command();
        let request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: command.file,
            argv: command.args,
            cwd: PathBuf::from(SYSTEM_DIR),
            environment: ChildEnvironment::new(),
            deadline: deadline("restart", CLOSE_MS),
        };
        drop(process.spawn_owned(&request).into_result()?);
        Ok(true)
    }
}

pub(super) fn refresh_path(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    env: &mut wefton_contracts::child_env::ChildEnvironment,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    const KEYS: [&str; 2] = [
        "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment",
        "HKCU\\Environment",
    ];
    let key = env
        .keys()
        .find(|k| k.eq_ignore_ascii_case("path"))
        .cloned()
        .unwrap_or_else(|| "Path".to_string());
    let have: Vec<String> = env
        .get(&key)
        .map(|v| {
            v.split(';')
                .filter(|e| !e.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let normal = |e: &str| {
        e.to_ascii_lowercase()
            .trim_end_matches(['\\', '/'])
            .to_string()
    };
    let mut known: BTreeSet<String> = have.iter().map(|e| normal(e)).collect();
    let mut added = Vec::new();
    for registry in KEYS {
        let request = ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "reg.exe".to_string(),
            argv: vec![
                "query".to_string(),
                registry.to_string(),
                "/v".to_string(),
                "Path".to_string(),
            ],
            cwd: PathBuf::from(SYSTEM_DIR),
            environment: env.clone(),
            deadline: deadline("path", CLOSE_MS),
        };
        let stdout = match run_request(process, &request, CLOSE_MS) {
            Ok(Some((0, stdout))) => stdout,
            Err(error)
                if wefton_execution_ports::process::is_spawn_uncertain(&error)
                    || matches!(
                        error.details.get("reason"),
                        Some(JsonValue::String(reason)) if reason == "step_cleanup_unconfirmed"
                    ) =>
            {
                return Err(error);
            }
            _ => continue,
        };
        let Some(value) = parse_reg_path(&stdout) else {
            continue;
        };
        for entry in expand_vars(&value, env)
            .split(';')
            .filter(|e| !e.is_empty())
        {
            if known.insert(normal(entry)) {
                added.push(entry.to_string());
            }
        }
    }
    if !added.is_empty() {
        let mut all = have;
        all.extend(added.iter().cloned());
        env.insert(key, all.join(";"));
    }
    Ok(added)
}

fn parse_reg_path(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let (name, rest) = line.trim().split_once(char::is_whitespace)?;
        if !name.eq_ignore_ascii_case("Path") {
            return None;
        }
        let rest = rest.trim_start();
        let value = rest
            .strip_prefix("REG_EXPAND_SZ")
            .or_else(|| rest.strip_prefix("REG_SZ"))?;
        value
            .starts_with(char::is_whitespace)
            .then(|| value.trim().to_string())
    })
}

fn expand_vars(text: &str, env: &ChildEnvironment) -> String {
    let parts: Vec<&str> = text.split('%').collect();
    let mut out = String::new();
    for (index, part) in parts.iter().enumerate() {
        let is_name = index % 2 == 1 && index + 1 < parts.len();
        if !is_name {
            if index % 2 == 1 {
                out.push('%');
            }
            out.push_str(part);
            continue;
        }
        match env.iter().find(|(k, _)| k.eq_ignore_ascii_case(part)) {
            Some((_, value)) => out.push_str(value),
            None => out.push_str(&format!("%{part}%")),
        }
    }
    out
}
