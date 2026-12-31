use crate::win_launch::{OneShotAudit, win_usage_query_error};
use crate::win_restricted_oneshot::RestrictedOneShot;
use crate::win_rt_acl::ops::{GrantAccess, LaunchGrant};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const ROOTS_DIR: &str = "tls-roots";
const OUTPUT_CAP: usize = 1 << 20;

fn roots_bundle(data: &Path) -> Result<(PathBuf, PathBuf), WeftonError> {
    let pem = crate::win_tls_roots::pem_bundle(&crate::win_tls_roots::trusted_roots()?);
    let digest = sha2::Sha256::digest(pem.as_bytes());
    let name = format!(
        "roots-{}.pem",
        digest[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let folder = data.join(ROOTS_DIR);
    let file = folder.join(&name);
    let failed = |_| {
        win_usage_query_error(
            ErrorCode::IoError,
            "usage_tls_roots_unwritable",
            "The trust roots for the usage query could not be written / 無法寫入用量查詢的信任根憑證",
        )
    };
    if std::fs::read(&file).ok().as_deref() != Some(pem.as_bytes()) {
        std::fs::create_dir_all(&folder).map_err(failed)?;
        let staging = folder.join(format!(".{name}.{}", std::process::id()));
        std::fs::write(&staging, pem.as_bytes()).map_err(failed)?;
        std::fs::rename(&staging, &file).map_err(|error| {
            let _ = std::fs::remove_file(&staging);
            failed(error)
        })?;
    }
    Ok((folder, file))
}

fn reservation_end(start: Instant, timeout_ms: u64) -> Instant {
    start + Duration::from_millis(timeout_ms.clamp(1, 10_000))
}

fn reserve_login(
    data: &Path,
    end: Instant,
) -> Result<crate::win_mxc_plan::StagedWindowsLogin, WeftonError> {
    wait_for_login(end, || {
        crate::win_mxc_plan::select_codex_login(
            data,
            crate::win_mxc_plan::host_now_utc_secs(),
            crate::win_mxc_plan::host_now_ms(),
        )
    })
}

fn wait_for_login<T>(
    end: Instant,
    mut reserve: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    loop {
        match reserve() {
            Err(error)
                if Instant::now() < end
                    && matches!(error.details.get("reason"),
                        Some(wefton_foundation::core_error::JsonValue::String(reason))
                            if reason == "exclusive_use_not_held") =>
            {
                std::thread::sleep(
                    Duration::from_millis(200).min(end.saturating_duration_since(Instant::now())),
                );
            }
            other => return other,
        }
    }
}

fn at(phase: &'static str) -> impl FnOnce(WeftonError) -> WeftonError {
    move |mut error| {
        error.details.insert(
            "usage_phase".into(),
            wefton_foundation::core_error::JsonValue::String(phase.into()),
        );
        error
    }
}

pub fn run(
    data: &Path,
    request: &UsageQueryLaunchRequest,
    audit: Option<&OneShotAudit>,
) -> Result<String, WeftonError> {
    if request.runtime_id != crate::win_mxc_plan::CODEX_RUNTIME_ID {
        return run_with_login(data, request, None, audit);
    }
    let start = Instant::now();
    crate::win_restricted_oneshot::retry_pending(data);
    let staged =
        reserve_login(data, reservation_end(start, request.timeout_ms)).map_err(at("login"))?;
    let home = crate::win_mxc_plan::staged_codex_home(&staged).ok_or_else(|| {
        win_usage_query_error(
            ErrorCode::Unsupported,
            "usage_login_unavailable",
            "Codex has no dedicated login folder / Codex 沒有專用登入資料夾",
        )
    })?;
    let home = PathBuf::from(crate::win_mxc_plan::strip_verbatim_prefix(
        &home.to_string_lossy(),
    ));
    query(
        data,
        request,
        Some(&home),
        audit,
        Some(staged.into_reservation()),
        start,
    )
}

pub fn run_with_login(
    data: &Path,
    request: &UsageQueryLaunchRequest,
    login: Option<&Path>,
    audit: Option<&OneShotAudit>,
) -> Result<String, WeftonError> {
    query(data, request, login, audit, None, Instant::now())
}

fn query(
    data: &Path,
    request: &UsageQueryLaunchRequest,
    login: Option<&Path>,
    audit: Option<&OneShotAudit>,
    reservation: Option<std::os::windows::io::OwnedHandle>,
    start: Instant,
) -> Result<String, WeftonError> {
    let end = start + Duration::from_millis(request.timeout_ms.clamp(1, 45_000));
    let preparation =
        end.min(start + Duration::from_millis(crate::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS));
    let (roots, bundle) = roots_bundle(data).map_err(at("trust_roots"))?;
    let image = crate::win_restricted_oneshot::helper_image(
        data,
        Path::new(&request.executable),
        request.executable_digest.as_deref(),
        preparation,
    )
    .map_err(at("image"))?;
    let mut grants = vec![
        LaunchGrant {
            path: image.path().to_path_buf(),
            access: GrantAccess::Execute,
        },
        LaunchGrant {
            path: roots,
            access: GrantAccess::Read,
        },
    ];
    grants.extend(login.map(|home| LaunchGrant {
        path: home.to_path_buf(),
        access: GrantAccess::Write,
    }));
    let mut run = match (audit, login) {
        (Some(audit), _) => RestrictedOneShot::acquire_audited(
            data,
            "usage-query",
            grants,
            audit.clone(),
            request.turn.as_ref(),
            preparation,
        ),
        (None, None) => RestrictedOneShot::acquire(data, "usage-query", grants, preparation),
        (None, Some(_)) => {
            return Err(win_usage_query_error(
                ErrorCode::Unsupported,
                "usage_audit_unavailable",
                "A login grant for the usage query needs the audit log / 用量查詢的登入授權需要稽核紀錄",
            ));
        }
    }.map_err(at("acquire"))?;
    if let Some(reservation) = reservation {
        run.hold_login(reservation);
    }
    let output = (|| {
        let mut env = run.environment()?;
        let space = run.space().to_path_buf();
        for (name, folder) in [
            ("APPDATA", "appdata"),
            ("LOCALAPPDATA", "localappdata"),
            ("USERPROFILE", "home"),
            ("HOME", "home"),
            ("CODEX_SQLITE_HOME", "state"),
        ] {
            let path = space.join(folder);
            std::fs::create_dir_all(&path).map_err(|_| {
                win_usage_query_error(
                    ErrorCode::IoError,
                    "usage_source_context_invalid",
                    "The usage query folder could not be prepared / 無法準備用量查詢資料夾",
                )
            })?;
            env.insert(name.to_owned(), path.to_string_lossy().into_owned());
        }
        if let Some(home) = login {
            env.insert(
                crate::win_mxc_plan::CODEX_HOME_NAME.to_owned(),
                home.to_string_lossy().into_owned(),
            );
        }
        for name in crate::win_tls_roots::BUNDLE_ENV {
            env.insert(name.to_owned(), bundle.to_string_lossy().into_owned());
        }
        let spawn = wefton_execution_ports::process::ProcessSpawnRequest {
            command: image.path().to_string_lossy().into_owned(),
            argv: request.args.clone(),
            cwd: space,
            environment: env,
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "usage-query".to_owned(),
                phase: "spawn".to_owned(),
                remaining_ms: preparation
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        };
        let input = if request.stdin.is_empty() {
            Vec::new()
        } else {
            format!("{}\n", request.stdin.join("\n")).into_bytes()
        };
        run.run(&spawn, &input, request.until.as_deref(), OUTPUT_CAP, end)
    })();
    run.close(Instant::now() + Duration::from_secs(5))
        .map_err(at("close"))?;
    let output = output.map_err(|error| {
        if Instant::now() >= end {
            win_usage_query_error(
                ErrorCode::IoError,
                "usage_source_timed_out",
                "Usage source query timed out / 用量來源查詢逾時",
            )
        } else {
            at("execute")(error)
        }
    })?;
    if !output.until_seen {
        match output.exit_code {
            None => {
                return Err(win_usage_query_error(
                    ErrorCode::IoError,
                    "usage_source_timed_out",
                    "Usage source query timed out / 用量來源查詢逾時",
                ));
            }
            Some(code) if code != 0 => {
                return Err(win_usage_query_error(
                    ErrorCode::IoError,
                    "usage_source_nonzero_exit",
                    "Usage source exited non-zero / 用量來源以非零狀態結束",
                ));
            }
            Some(_) => {}
        }
    }
    let text = String::from_utf8(output.stdout).map_err(|_| {
        win_usage_query_error(
            ErrorCode::IntegrityFailure,
            "usage_source_output_unsafe",
            "Usage source returned non-UTF-8 output / 用量來源回傳非 UTF-8 輸出",
        )
    })?;
    if request
        .credential_reference
        .as_deref()
        .is_some_and(|secret| !secret.is_empty() && text.contains(secret))
    {
        return Err(win_usage_query_error(
            ErrorCode::IntegrityFailure,
            "usage_source_output_unsafe",
            "Usage source output exposed credential reference / 用量來源輸出洩露憑證參考",
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_queries_wait_for_a_longer_than_three_second_login_hold() {
        let id = u64::from(std::process::id());
        let reserve = move || {
            crate::win_mxc_plan::reserve_windows_login_identity(id, 1).ok_or_else(|| {
                win_usage_query_error(ErrorCode::Conflict, "exclusive_use_not_held", "busy")
            })
        };
        let first = reserve().unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3800));
            drop(first);
        });
        std::thread::sleep(Duration::from_millis(500));
        let second = wait_for_login(reservation_end(Instant::now(), 30_000), reserve).unwrap();
        release.join().unwrap();
        assert!(reserve().is_err());
        drop(second);
        assert!(reserve().is_ok());
    }
}
