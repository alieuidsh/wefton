use super::*;

/// The one browser space of an agent's sandbox.
pub const SANDBOX_SPACE: &str = "agent";

/// Where the browser of an agent's sandbox keeps its state: the sandbox's own
/// temporary folder, which ends with the turn.
pub fn sandbox_data_dir_path() -> PathBuf {
    std::env::temp_dir().join("wefton-browser-agent")
}

pub fn sandbox_data_dir() -> Result<PathBuf, WeftonError> {
    let dir = sandbox_data_dir_path();
    ensure_private_dir(&dir)?;
    Ok(dir)
}

/// The relay serializes CDP connections, but opening or acting and then
/// taking the reply snapshot uses several connections. Keep the same page
/// current for the whole command. The directory outlives session.json
/// (close removes it), and the kernel releases the lock on client death.
pub(crate) fn lock_sandbox_browser(dir: &Path) -> Result<std::fs::File, WeftonError> {
    use rustix::fs::{Mode, OFlags, open};
    use std::time::{Duration, Instant};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = std::fs::File::from(open(dir, flags, Mode::empty()).map_err(engine_err)?);
    let deadline = Instant::now() + Duration::from_secs(READY_LIMIT_SECS);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::Error(error)) => return Err(engine_err(error)),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(err(
                    ErrorCode::IoError,
                    "Another browser command is still running. Try again when it finishes.",
                    "其他瀏覽器指令仍在執行。請等它結束後再試。",
                    "browser_busy",
                ));
            }
        }
    }
}

pub(super) fn reason_path(control: &Path) -> PathBuf {
    control.join("ended")
}

/// Resolve an agent-set limit against the built-in cap: the environment
/// may only lower what the program allows, never raise it. A higher value
/// changes nothing; the launcher owns any higher cap once the worker
/// belongs to the turn.
pub fn limit_below(request: Option<u64>, cap: u64) -> u64 {
    request
        .filter(|value| *value > 0)
        .map(|value| value.min(cap))
        .unwrap_or(cap)
}

/// The named reason of a worker that ended itself over a limit.
pub fn why_it_ended(data_dir: &Path) -> Option<WeftonError> {
    let path = reason_path(&control_dir(data_dir, SANDBOX_SPACE));
    let why = std::fs::read_to_string(path).ok()?;
    let limit = why.strip_prefix("memory ")?;
    Some(err(
        ErrorCode::IoError,
        &format!(
            "The browser was ended: it used more than {limit} MB of memory. Open a page again, or a smaller one."
        ),
        &format!("瀏覽器已結束：使用的記憶體超過 {limit} MB。請重新開啟頁面，或改開較小的頁面。"),
        "browser_memory_limit",
    ))
}

/// Drive the turn's worker after it ended between calls: ask the door
/// for the running worker (the supervisor starts it again when it died),
/// record the fresh credentials, and return them. `None` means there is
/// no door or the door dropped the call, so the caller reports that no
/// browser is open.
pub(super) fn revive_turn(lay: &BrowserSpacePaths) -> Option<Result<RunningBrowser, WeftonError>> {
    let creds = match crate::turn_supervisor::request_turn_worker() {
        Ok(creds) => creds,
        Err(crate::turn_supervisor::DoorFailure::NoDoor) => return None,
        Err(crate::turn_supervisor::DoorFailure::NoWorker(reason)) => {
            return Some(Err(worker_ended_error(&reason)));
        }
    };
    let epoch = read_session(&lay.session_file)
        .and_then(|value| value.get("ref_epoch").and_then(|item| item.as_u64()))
        .unwrap_or(0)
        + 1;
    // A restarted worker is a fresh browser: old references name nothing.
    // No process id is recorded: the client never ends a process by an id
    // it was told; closing the worker is a door request.
    let fresh = serde_json::json!({
        "cdp_token": creds.token,
        "cdp_sock": creds.sock.to_string_lossy(),
        "url": "about:blank",
        "title": "",
        "ref_epoch": epoch,
    });
    if let Err(error) = touch_session(lay, fresh) {
        return Some(Err(error));
    }
    if !crate::turn_supervisor::turn_dirs_ok() {
        return Some(Err(engine_err("the turn's browser folder is unusable")));
    }
    // The call drives the socket the door answered (it lies in the turn
    // folder: the client checked), not a path of its own.
    let driven = BrowserSpacePaths {
        root: lay.root.clone(),
        profile: lay.profile.clone(),
        downloads: lay.downloads.clone(),
        shots: lay.shots.clone(),
        session_file: lay.session_file.clone(),
        control_dir: lay.control_dir.clone(),
        sock: creds.sock.clone(),
    };
    Some(match cdp_ready(&driven, &creds.token) {
        true => Ok(RunningBrowser {
            token: creds.token,
            ref_epoch: epoch,
            lay: driven,
        }),
        false => Err(worker_ended_error(
            "the turn's browser worker did not answer",
        )),
    })
}

/// The error of a turn call whose worker is gone for good: the door's
/// reason, so the call says why there is no worker. The advice works: an
/// explicit close resets the crash count, so closing and opening again
/// always starts a fresh worker.
pub(crate) fn worker_ended_error(reason: &str) -> WeftonError {
    err(
        ErrorCode::IoError,
        &format!(
            "The turn's browser worker is gone: {reason}. Close the browser and open a page again."
        ),
        &format!("本輪的瀏覽器工作程序已結束：{reason}。請關閉瀏覽器，然後重新開啟頁面。"),
        "worker_restart_limit",
    )
}

/// The error of a browser call inside a supervised turn without a door:
/// the page tool is off in this turn, with the supervisor's reason, in
/// one sentence.
pub(crate) fn turn_off_error(reason: &str) -> WeftonError {
    err(
        ErrorCode::IoError,
        &format!("The page tool is off in this turn: {reason}."),
        &format!("本輪的分頁工具已關閉：{reason}。"),
        "turn_browser_off",
    )
}

/// Start or reuse the turn's browser worker through the supervisor's
/// door. The session state lives in the turn folder and ends with the
/// turn; the debugging socket does too, never in the shared socket base.
/// Without a door this reports [`DoorFailure::NoDoor`] and the caller
/// runs the browser as before.
pub(super) fn ensure_turn() -> Result<RunningBrowser, TurnAttempt> {
    let turndir = crate::turn_supervisor::turn_dir();
    let mut lay = layout(&turndir, SANDBOX_SPACE, None);
    lay.sock = crate::turn_supervisor::turn_sock_path();
    ensure_private_dir(&turndir).map_err(TurnAttempt::Failed)?;
    let creds = match crate::turn_supervisor::request_turn_worker() {
        Ok(creds) => creds,
        Err(crate::turn_supervisor::DoorFailure::NoDoor) => {
            return Err(TurnAttempt::NoDoor);
        }
        Err(crate::turn_supervisor::DoorFailure::NoWorker(reason)) => {
            return Err(TurnAttempt::Failed(worker_ended_error(&reason)));
        }
    };
    if let Some(previous) = read_session(&lay.session_file)
        && previous.get("cdp_token").and_then(|value| value.as_str()) == Some(creds.token.as_str())
        && crate::turn_supervisor::turn_dirs_ok()
        && cdp_ready(&lay, &creds.token)
    {
        let epoch = previous
            .get("ref_epoch")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        return Ok(RunningBrowser {
            token: creds.token,
            ref_epoch: epoch,
            lay,
        });
    }
    let epoch = read_session(&lay.session_file)
        .and_then(|value| value.get("ref_epoch").and_then(|item| item.as_u64()))
        .unwrap_or(0)
        + 1;
    // The call drives the socket the door answered (it lies in the turn
    // folder: the client checked). No process id is recorded: closing the
    // worker is a door request, never a kill by a told id.
    lay.sock = creds.sock.clone();
    write_session(
        &lay.session_file,
        &serde_json::json!({
            "space": SANDBOX_SPACE,
            "cdp_token": creds.token,
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": "sandbox",
            "profile": lay.profile.to_string_lossy(),
            "ref_epoch": epoch,
            "url": "about:blank",
            "title": "",
            "last_activity": now_secs(),
            "close_requested": false,
        }),
    )
    .map_err(TurnAttempt::Failed)?;
    if !cdp_ready(&lay, &creds.token) {
        let mut tries = 0;
        while !cdp_ready(&lay, &creds.token) && tries < 150 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            tries += 1;
        }
        if !cdp_ready(&lay, &creds.token) {
            return Err(TurnAttempt::Failed(worker_ended_error(
                "the turn's browser worker did not answer",
            )));
        }
    }
    Ok(RunningBrowser {
        token: creds.token,
        ref_epoch: epoch,
        lay,
    })
}

/// How a turn open ends: the worker runs, the call falls back to the
/// browser as before, or the door said why there is no worker.
pub(super) enum TurnAttempt {
    NoDoor,
    Failed(WeftonError),
}

/// The folder whose files an agent's browser may open.
pub(super) fn work_folder() -> Result<PathBuf, WeftonError> {
    let work = Path::new("/work");
    if work.is_dir() {
        return Ok(work.to_owned());
    }
    std::env::current_dir().map_err(engine_err)
}

/// `browser open` inside an agent's sandbox. The network of the sandbox
/// decides which web addresses answer; a file is opened only below the work
/// folder.
pub fn open_in_sandbox(data_dir: &Path, url: &str) -> Result<SnapResult, WeftonError> {
    let root = work_folder()?;
    let address = match url::Url::parse(url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u.to_string(),
        parsed => {
            let local = parsed
                .ok()
                .or_else(|| url::Url::from_file_path(root.join(url)).ok());
            local.and_then(|u| crate::web_fetch::confined_file_url(&root, u.as_str()).ok())
                .ok_or_else(|| err(
                    ErrorCode::Forbidden,
                    "Use browser open https://example.org/ or browser open folder/page.html for a file below the work folder.",
                    "請用 browser open https://example.org/ 或 browser open folder/page.html 開啟工作資料夾內的檔案。",
                    "network_denied",
                ))?
        }
    };
    let running = ensure_embedded(data_dir)?;
    show(running, data_dir, SANDBOX_SPACE, None, &address).map_err(|error| {
        if error.message.contains("Network error") {
            err(
                ErrorCode::IoError,
                &format!(
                    "The page did not answer: {address}. The browser uses the network of this sandbox: what is not reachable from here does not open."
                ),
                &format!(
                    "網頁沒有回應：{address}。瀏覽器使用這個沙盒的網路：從這裡連不到的位址打不開。"
                ),
                "page_unreachable",
            )
        } else {
            error
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_agent_env_only_lowers_the_limit() {
        // A higher value changes nothing: the cap is fixed in the program.
        assert_eq!(limit_below(Some(999_999), 1024), 1024);
        // A lower value is honoured.
        assert_eq!(limit_below(Some(128), 1024), 128);
        // Missing, unparsable and zero values keep the cap.
        assert_eq!(limit_below(None, 1024), 1024);
        assert_eq!(limit_below(Some(0), 1024), 1024);
    }

    #[test]
    fn unit_browser_command_lock_is_private_to_the_turn() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let held = lock_sandbox_browser(first.path()).unwrap();
        let contender = std::fs::File::open(first.path()).unwrap();
        assert!(matches!(
            contender.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        let _other = lock_sandbox_browser(second.path()).unwrap();
        drop(held);
        contender.try_lock().unwrap();
    }
}
