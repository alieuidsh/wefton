use super::*;

/// True when the in-sandbox host answers on the space socket with
/// the session token. This is the only readiness probe: there is no
/// debugging port to ask.
pub fn cdp_ready(lay: &BrowserSpacePaths, token: &str) -> bool {
    crate::browser_cdp::CdpClient::connect(&lay.sock, token)
        .and_then(|mut client| client.call("Target.getTargets", serde_json::json!({}), None))
        .is_ok()
}

fn wait_ready(lay: &BrowserSpacePaths, token: &str) -> Result<(), WeftonError> {
    let start = std::time::Instant::now();
    loop {
        if cdp_ready(lay, token) {
            return Ok(());
        }
        if let Some(reason) = read_session(&lay.session_file).and_then(|session| {
            session
                .get("start_error")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        }) {
            return Err(err(
                ErrorCode::IoError,
                &format!("The browser did not start: {reason}"),
                &format!("瀏覽器未能啟動：{reason}"),
                "engine_unavailable",
            ));
        }
        if start.elapsed() > std::time::Duration::from_secs(READY_LIMIT_SECS) {
            return Err(err(
                ErrorCode::IoError,
                "The browser did not become ready in time.",
                "瀏覽器未在期限內就緒。",
                "engine_unavailable",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

pub struct RunningBrowser {
    pub lay: BrowserSpacePaths,
    pub token: String,
    pub ref_epoch: u64,
}

/// One random per-session token for the debugging socket handshake.
pub(crate) fn new_token() -> Result<String, WeftonError> {
    let mut bytes = [0_u8; 16];
    // A guessable token would open the browser to any process: refuse instead.
    getrandom::fill(&mut bytes).map_err(engine_err)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Make sure a browser is running for this space and return its endpoint.
/// A kept profile is reused; the default profile is recreated fresh.
/// With `require_existing`, a missing session is an error instead of a
/// fresh launch, so `snap`, `act` and `shot` never start a browser that
/// nobody opened.
/// What one `open` resolved for its launch: who asks, and the project
/// folder the launch shows the browser read-only. Verbs that drive a
/// running browser (`snap`, `act`, ...) reuse whatever runs.
#[derive(Clone, Debug, Default)]
pub struct OpenScope {
    /// A person asks (not an agent actor).
    pub human: bool,
    /// The person's project folder, shown at the space's project view.
    pub file_root: Option<PathBuf>,
    /// The opened page is itself on loopback, so its session may reach
    /// private addresses. Any other page gets no private access at
    /// all, even by redirect or subresource.
    pub private_page: bool,
}

impl OpenScope {
    /// No launch constraints: reuse the running browser as it is.
    pub fn reuse() -> Self {
        Self::default()
    }
}

/// The launch scope one open needs for its checked page: the project
/// stays bound only for a page of the project, and private addresses
/// stay reachable only for a page on loopback itself. A running
/// browser launched for another kind relaunches (see
/// [`reusable_token`]), so a public page never inherits loopback
/// access from an earlier open, nor a loopback page a project bind.
pub(super) fn launch_scope(
    scope: &OpenScope,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    kind: crate::web_fetch::PageKind,
) -> OpenScope {
    use crate::web_fetch::PageKind;
    use wefton_contracts::platform_policy_records::NetworkMode;
    OpenScope {
        human: scope.human,
        file_root: if kind == PageKind::ProjectFile {
            scope.file_root.clone()
        } else {
            None
        },
        private_page: scope.human && network == NetworkMode::Full && kind == PageKind::Loopback,
    }
}

/// The folder the engine confines `file:` loads to: for a project
/// page the project's own view, so it cannot step sideways into the
/// space's other folders (`web/`, `downloads/`, `shots/`,
/// `profiles/`); the whole space otherwise.
pub(super) fn engine_work_folder(space_root: &Path, file_root: Option<&Path>) -> PathBuf {
    if file_root.is_some() {
        space_root.join(crate::web_fetch::PROJECT_VIEW)
    } else {
        space_root.to_path_buf()
    }
}

pub fn ensure_running(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    scope: &OpenScope,
) -> Result<RunningBrowser, WeftonError> {
    ensure_running_mode(data_dir, space, keep, false, network, scope)
}

pub fn ensure_existing(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
) -> Result<RunningBrowser, WeftonError> {
    ensure_running_mode(
        data_dir,
        space,
        keep,
        true,
        wefton_contracts::platform_policy_records::NetworkMode::Full,
        &OpenScope::reuse(),
    )
}

/// The layout one browser call drives. In a turn the debugging socket
/// lives in the turn folder, never in the shared socket base; every other
/// path stays the same, so the session state ends with the turn.
pub(crate) fn turn_lay(lay: BrowserSpacePaths) -> BrowserSpacePaths {
    if crate::turn_supervisor::door_present() {
        let mut turned = lay;
        turned.sock = crate::turn_supervisor::turn_sock_path();
        turned
    } else {
        lay
    }
}

fn ensure_running_mode(
    data_dir: &Path,
    space: &str,
    keep: Option<&str>,
    require_existing: bool,
    network: wefton_contracts::platform_policy_records::NetworkMode,
    scope: &OpenScope,
) -> Result<RunningBrowser, WeftonError> {
    let lay = turn_lay(layout(data_dir, space, keep));
    if require_existing && !lay.session_file.is_file() {
        return Err(err(
            ErrorCode::IoError,
            "No browser is open in this space; run wefton browser open <url> first.",
            "此空間尚未開啟瀏覽器，請先執行 wefton browser open <url>。",
            "engine_unavailable",
        ));
    }
    // Through the pin: a gone or replaced data folder fails instead of
    // being rebuilt for the browser. The space root belongs to the host;
    // everything below it is guest-writable, so it is created beneath the
    // root, links refused.
    let pin = wefton_storage::st_must_exist::pin_data_dir(data_dir)?;
    pin.create_below(&lay.root)?;
    let space_dir = crate::space_fs::SpaceDir::open_root(&lay.root)
        .map_err(|_| crate::web_fetch::space_escape(&lay.root))?;
    for dir in [&lay.downloads, &lay.shots] {
        let rel = dir.strip_prefix(&lay.root).map_err(engine_err)?;
        space_dir
            .dir(rel, true)
            .map_err(|_| crate::web_fetch::space_escape(dir))?;
    }
    pin.create_below(&lay.control_dir)?;
    let network_name = match network {
        wefton_contracts::platform_policy_records::NetworkMode::None => "none",
        _ => "full",
    };
    let turned = crate::turn_supervisor::door_present();
    // An open reuses only a browser that shows the same project folder
    // with the same private access; anything else relaunches. Verbs reuse.
    let wanted_root = (!require_existing).then(|| scope.file_root.clone());
    let wanted_private = (!require_existing).then_some(scope.private_page);
    if let Some(session) = read_session(&lay.session_file)
        && let Some(token) = reusable_token(
            &session,
            &lay,
            network_name,
            require_existing,
            wanted_root.as_ref(),
            wanted_private,
        )
    {
        if turned {
            // The turn folder is the whole trust boundary: it is the
            // private directory the supervisor keeps, so no shared socket
            // base is checked here.
            if crate::turn_supervisor::turn_dirs_ok() && cdp_ready(&lay, &token) {
                return Ok(RunningBrowser {
                    token,
                    ref_epoch: session
                        .get("ref_epoch")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    lay,
                });
            }
        } else {
            // A matching session whose socket base fails privacy or length
            // checks is refused with that reason on both launch and reuse,
            // and its session file is kept. A missing directory is not a
            // refusal and falls through to the stale-session handling.
            if let Some(refusal) = sock_dir_refusal(&lay.sock) {
                return Err(refusal);
            }
            if sock_dir_ok(&lay.sock) && cdp_ready(&lay, &token) {
                return Ok(RunningBrowser {
                    token,
                    ref_epoch: session
                        .get("ref_epoch")
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0),
                    lay,
                });
            }
        }
    }
    if require_existing {
        // In a turn the worker may have ended between calls (killed, idle,
        // over a limit): the door starts it again, and this call drives
        // the fresh page. Without a session nobody opened a page yet.
        if turned
            && lay.session_file.is_file()
            && let Some(revived) = revive_turn(&lay)
        {
            return revived;
        }
        // The holder is gone (killed, reboot): only an open starts a
        // browser, under the posture the project policy gives now.
        let _ = std::fs::remove_file(&lay.session_file);
        return Err(err(
            ErrorCode::IoError,
            "No browser is open in this space; run wefton browser open <url> first.",
            "此空間尚未開啟瀏覽器，請先執行 wefton browser open <url>。",
            "engine_unavailable",
        ));
    }
    // In a turn a fresh open drives the turn's worker through the door
    // (the supervisor starts it); it never prepares a second socket base
    // or launches a holder beside the turn. Only a door that vanished
    // mid-call falls through to the browser as before.
    if turned {
        match ensure_turn() {
            Ok(running) => return Ok(running),
            Err(TurnAttempt::Failed(error)) => return Err(error),
            Err(TurnAttempt::NoDoor) => {}
        }
    }
    // Verify and create the socket directory before anything is
    // closed, copied, or deleted, so a refused base destroys nothing.
    // The socket directory is short, private to the user (0700) and
    // never under a replaceable ancestor.
    prepare_sock_dir(&lay.sock)?;
    // A browser still running under another posture ends first.
    close_session(&lay)?;
    // Until the holder starts, a failed launch removes the socket
    // directory it prepared; from then on the holder owns it.
    let launch = || -> Result<(String, u64, serde_json::Value), WeftonError> {
        // A build with the built-in engine always uses it: this same
        // program re-entered as the browser worker, with no download
        // left on any path. Any other build downloads the headless
        // shell once, with the person's yes, and launches the copy.
        let exe = std::env::current_exe().map_err(engine_err)?;
        let (env, browser) = if crate::browser_embedded::embedded() {
            (
                InSandboxEnv {
                    // The engine confines file: loads to this folder.
                    work_folder: Some(engine_work_folder(&lay.root, scope.file_root.as_deref())),
                    // Only a page on loopback itself may reach private
                    // addresses; any other page gets no private access
                    // at all, even by redirect or subresource.
                    allow_private_network: scope.private_page,
                },
                engine_payload(&exe),
            )
        } else {
            crate::browser_bin::ensure_binary(data_dir)?;
            let in_space =
                crate::browser_bin::copy_into_space(data_dir, &lay.root, &lay.control_dir)?;
            // A build without the built-in engine names its missing
            // system libraries (and their packages) before the holder
            // starts, not after a silent timeout.
            if let Some(named) = crate::browser_bin::diagnose_missing_libraries(&in_space) {
                return Err(named);
            }
            (InSandboxEnv::default(), browser_args(&in_space, &lay))
        };
        let profile_rel = lay.profile.strip_prefix(&lay.root).map_err(engine_err)?;
        if keep.is_none() && std::fs::symlink_metadata(&lay.profile).is_ok() {
            // Removes a planted link itself, never what it points at.
            std::fs::remove_dir_all(&lay.profile)
                .or_else(|_| std::fs::remove_file(&lay.profile))
                .map_err(engine_err)?;
        }
        space_dir
            .dir(profile_rel, true)
            .map_err(|_| crate::web_fetch::space_escape(&lay.profile))?;
        // The mountpoint of the project view: a real directory, never a
        // planted link. The launch binds the project folder over it
        // read-only; the mount covers whatever sits here either way.
        if scope.file_root.is_some() {
            let view = lay.root.join(crate::web_fetch::PROJECT_VIEW);
            if std::fs::symlink_metadata(&view).is_ok_and(|meta| !meta.is_dir()) {
                std::fs::remove_file(&view).map_err(engine_err)?;
            }
            space_dir
                .dir(Path::new(crate::web_fetch::PROJECT_VIEW), true)
                .map_err(|_| crate::web_fetch::space_escape(&view))?;
        }
        let token = new_token()?;
        let argv = guest_argv_with_env(&exe, &lay, &token, &env, browser);
        let previous_epoch = read_session(&lay.session_file)
            .and_then(|value| value.get("ref_epoch").and_then(|item| item.as_u64()))
            .unwrap_or(0);
        // The browser is tied to the calling agent process: when that
        // process ends, the watchdog ends the browser with it.
        let owner_pid = parent_pid();
        let session = serde_json::json!({
            "space": space,
            "space_root": lay.root.to_string_lossy(),
            "profile": lay.profile.to_string_lossy(),
            "downloads": lay.downloads.to_string_lossy(),
            "cdp_token": token,
            "cdp_sock": lay.sock.to_string_lossy(),
            "network": network_name,
            "file_root": scope.file_root.as_ref().map(|root| root.to_string_lossy()),
            "private_network": scope.private_page,
            "pid": null,
            "pid_start": null,
            "owner_pid": owner_pid,
            "owner_start": proc_start_time(owner_pid as u32),
            "ref_epoch": previous_epoch + 1,
            "url": "about:blank",
            "title": "",
            "last_activity": now_secs(),
            "close_requested": false,
            "argv": argv,
        });
        write_session(&lay.session_file, &session)?;
        start_holder(&lay.session_file)?;
        Ok((token, previous_epoch, session))
    };
    let (token, previous_epoch, session) = launch().inspect_err(|_| release_sock_dir(&lay.sock))?;
    if let Err(timeout) = wait_ready(&lay, &token) {
        // When the downloaded engine never answers, its missing system
        // libraries (if any) are still the likelier cause than the wait.
        if !crate::browser_embedded::embedded() {
            let in_space = crate::browser_bin::in_space_binary(&lay.root);
            if let Some(named) = crate::browser_bin::diagnose_missing_libraries(&in_space) {
                return Err(named);
            }
        }
        return Err(timeout);
    }
    let current = read_session(&lay.session_file).unwrap_or(session);
    Ok(RunningBrowser {
        token: current
            .get("cdp_token")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned(),
        ref_epoch: current
            .get("ref_epoch")
            .and_then(|value| value.as_u64())
            .unwrap_or(previous_epoch + 1),
        lay,
    })
}

/// The token of a recorded session that this call may reuse. Every
/// call needs the recorded socket path; an open additionally needs the
/// same network posture and the same profile (a `--keep` name selects
/// its own profile, so a browser running another profile is never
/// reused for it), the same project folder when one is wanted, and the
/// same private access. Other verbs drive whatever browser the space
/// has.
pub fn reusable_token(
    session: &serde_json::Value,
    lay: &BrowserSpacePaths,
    network_name: &str,
    require_existing: bool,
    wanted_root: Option<&Option<PathBuf>>,
    wanted_private: Option<bool>,
) -> Option<String> {
    let text = |key: &str| session.get(key).and_then(|value| value.as_str());
    let same_posture = text("network") == Some(network_name)
        && text("profile") == Some(lay.profile.to_string_lossy().as_ref());
    let same_root = wanted_root.is_none_or(|wanted| {
        let recorded = text("file_root").map(PathBuf::from);
        match (wanted, &recorded) {
            (None, None) => true,
            // Sessions written before project folders carry no key.
            (None, Some(_)) => false,
            (Some(wanted), recorded) => Some(wanted) == recorded.as_ref(),
        }
    });
    // Sessions written before private access carry no key and never
    // match a wanted one: the first open relaunches them.
    let same_private = wanted_private.is_none_or(|wanted| {
        session
            .get("private_network")
            .and_then(|value| value.as_bool())
            == Some(wanted)
    });
    (text("cdp_sock") == Some(lay.sock.to_string_lossy().as_ref())
        && (require_existing || (same_posture && same_root && same_private)))
        .then(|| text("cdp_token").map(str::to_owned))
        .flatten()
}

pub fn touch_session(lay: &BrowserSpacePaths, patch: serde_json::Value) -> Result<(), WeftonError> {
    let mut session = read_session(&lay.session_file)
        .filter(serde_json::Value::is_object)
        .ok_or_else(|| engine_err("missing browser session"))?;
    if let (Some(object), Some(extra)) = (session.as_object_mut(), patch.as_object()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    session["last_activity"] = serde_json::json!(now_secs());
    write_session(&lay.session_file, &session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_reuse_requires_same_profile() {
        let data = Path::new("/tmp/wefton-reuse-data");
        let plain = layout(data, "space-a", None);
        let kept = layout(data, "space-a", Some("work"));
        let session = |lay: &BrowserSpacePaths, network: &str| {
            serde_json::json!({
                "cdp_token": "0123456789abcdef",
                "cdp_sock": lay.sock.to_string_lossy(),
                "network": network,
                "profile": lay.profile.to_string_lossy(),
            })
        };
        let running_kept = session(&kept, "full");
        assert!(reusable_token(&running_kept, &kept, "full", false, None, None).is_some());
        // An open without --keep never reuses the kept profile, nor the
        // reverse, nor another posture.
        assert!(reusable_token(&running_kept, &plain, "full", false, None, None).is_none());
        let running_plain = session(&plain, "full");
        assert!(reusable_token(&running_plain, &kept, "full", false, None, None).is_none());
        assert!(reusable_token(&running_plain, &plain, "none", false, None, None).is_none());
        // Other verbs drive whatever browser the space runs.
        assert!(reusable_token(&running_kept, &plain, "full", true, None, None).is_some());
    }

    #[test]
    fn unit_reuse_requires_same_private_access() {
        let data = Path::new("/tmp/wefton-reuse-private");
        let lay = layout(data, "space-a", None);
        let session = |private: Option<bool>| {
            let mut value = serde_json::json!({
                "cdp_token": "0123456789abcdef",
                "cdp_sock": lay.sock.to_string_lossy(),
                "network": "full",
                "profile": lay.profile.to_string_lossy(),
            });
            if let Some(private) = private {
                value["private_network"] = serde_json::json!(private);
            }
            value
        };
        // Same access reuses; a loopback page never inherits a public
        // session, nor a public page a private one.
        assert!(
            reusable_token(&session(Some(true)), &lay, "full", false, None, Some(true)).is_some()
        );
        assert!(
            reusable_token(
                &session(Some(false)),
                &lay,
                "full",
                false,
                None,
                Some(false)
            )
            .is_some()
        );
        assert!(
            reusable_token(&session(Some(true)), &lay, "full", false, None, Some(false)).is_none()
        );
        assert!(
            reusable_token(&session(Some(false)), &lay, "full", false, None, Some(true)).is_none()
        );
        // Sessions written before private access carry no key: the
        // first open relaunches them; verbs never compare.
        assert!(reusable_token(&session(None), &lay, "full", false, None, Some(false)).is_none());
        assert!(reusable_token(&session(None), &lay, "full", false, None, None).is_some());
        assert!(reusable_token(&session(Some(true)), &lay, "full", true, None, None).is_some());
    }

    #[test]
    fn unit_reuse_and_relaunch_keep_the_network_posture() {
        use std::io::{Read as _, Write as _};
        use wefton_contracts::platform_policy_records::NetworkMode;
        let base = tempfile::tempdir().unwrap();
        let data = base.path().join("data");
        // An unverified browser file: any relaunch stops at verification.
        let binary = crate::browser_bin::binary_path(&data);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(&binary, b"not the pinned browser").unwrap();
        let lay = layout(&data, "space-a", None);
        std::fs::create_dir_all(&lay.control_dir).unwrap();
        prepare_sock_dir(&lay.sock).unwrap();
        let session = |network: &str| {
            let value = serde_json::json!({
                "space": "space-a",
                "cdp_token": "0123456789abcdef",
                "network": network,
            });
            write_session(&lay.session_file, &value).unwrap();
        };
        // A live debugging endpoint of a browser running under `full`:
        // it answers the token handshake and one CDP call on the socket.
        let listener = std::os::unix::net::UnixListener::bind(&lay.sock).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut line = Vec::new();
                let mut byte = [0_u8; 1];
                while !line.ends_with(b"\n") {
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    line.push(byte[0]);
                }
                let mut frame = Vec::new();
                loop {
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    if byte[0] == 0 {
                        break;
                    }
                    frame.push(byte[0]);
                }
                let id = serde_json::from_slice::<serde_json::Value>(&frame)
                    .ok()
                    .and_then(|value| value["id"].as_u64())
                    .unwrap_or(0);
                let mut reply = serde_json::to_vec(
                    &serde_json::json!({"id": id, "result": {"targetInfos": []}}),
                )
                .unwrap();
                reply.push(0);
                let _ = stream.write_all(&reply);
            }
        });
        session("full");
        // A `none` open must not reuse the `full` browser; it tries to
        // relaunch and stops at the unverified browser file instead.
        let reused = ensure_running(
            &data,
            "space-a",
            None,
            NetworkMode::None,
            &OpenScope::reuse(),
        );
        assert!(reused.is_err(), "posture mismatch must not be reused");
        // A stale session is never relaunched by a command other than open.
        // The endpoint is gone now (its socket file removed), so the
        // session is stale even though its file remains.
        let _ = std::fs::remove_file(&lay.sock);
        session("none");
        let error = ensure_existing(&data, "space-a", None).err().unwrap();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("engine_unavailable".into())
        );
        assert!(!lay.session_file.exists(), "the stale session is cleared");
    }
}
