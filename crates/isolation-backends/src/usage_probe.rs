//! The sign-in a usage probe is given: sourced ONLY from wefton's own
//! `<data_dir>/logins/<vendor>/`, coordinated through `<data_dir>/locks/`.
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bwrap_launch::login;

/// The probe's own state folder, inside its private `/tmp`.
const STATE: &str = "/tmp/wefton-usage-home";

pub(crate) struct ProbeLogin {
    /// Options of bubblewrap, to put before the program.
    pub args: Vec<String>,
    /// Sign-in lock held for the whole probe run (declared BEFORE `lock` so
    /// it releases BEFORE `usage-<vendor>.lock`, matching `login_holder`).
    #[allow(dead_code)]
    pub folder_lock: Option<File>,
    /// One probe of a runtime at a time, for as long as this is kept.
    #[allow(dead_code)]
    pub lock: Option<File>,
    /// Private copy or exclusive loan for copy/loan vendors; dropped cleanly.
    seeded: Option<crate::login_holder::SeededLogin>,
    seat_dir: Option<PathBuf>,
}

impl Drop for ProbeLogin {
    fn drop(&mut self) {
        // An uncollected probe keeps its seat folder: the seat file and
        // the host-side record stay for the next seed's crash recovery.
        let keep_dir = if let Some(seeded) = &self.seeded {
            match seeded.collect() {
                Ok(
                    crate::login_holder::TakeBack::Unchanged | crate::login_holder::TakeBack::Taken,
                ) => false,
                Ok(
                    crate::login_holder::TakeBack::KeptBeside { .. }
                    | crate::login_holder::TakeBack::Uncollected,
                )
                | Err(_) => true,
            }
        } else {
            false
        };
        if !keep_dir && let Some(dir) = self.seat_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "The usage source was not asked / 未查詢用量來源".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]
        .into(),
    }
}

fn open_lock(path: &Path) -> Result<File, WeftonError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .mode(0o600)
        .open(path)
        .map_err(|_| refused("usage_probe_lock_unavailable"))?;
    let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    Ok(file)
}

/// Never waits: while another probe or a turn holding the sign-in runs, the
/// last reading stands. Uses `<data_dir>/logins/<vendor>/` and
/// `<data_dir>/locks/`.
pub(crate) fn prepare(runtime: &str, data_dir: &Path) -> Result<ProbeLogin, WeftonError> {
    let canonical = wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime);
    let locks = data_dir.join("locks");
    std::fs::create_dir_all(&locks).map_err(|_| refused("usage_probe_lock_unavailable"))?;
    let lock = open_lock(&crate::login_holder::usage_lock_path(data_dir, &canonical))?;
    lock.try_lock()
        .map_err(|_| refused("usage_probe_running"))?;

    // Check permissions before touching the holder. A concurrent
    // renewal replaces the file mid-check, so a bad first look is
    // judged only under the shared vendor lock, after a fresh open
    // and stat — and the probe never waits: a held lock means a
    // renewal is running, not bad permissions. Lock
    // order is usage lock, then vendor lock; the guard drops before
    // the probe takes any further lock (one process never holds two
    // flocks on one file).
    if crate::login_holder::check_rights(data_dir, &canonical).is_err() {
        let _recheck = match crate::login_holder::lock_holder(
            data_dir,
            &canonical,
            false,
            std::time::Duration::ZERO,
            crate::login_holder::LockCaller::Probe,
        ) {
            Ok(guard) => guard,
            Err(_) => return Err(refused("usage_probe_sign_in_running")),
        };
        if crate::login_holder::check_rights(data_dir, &canonical).is_err() {
            return Err(refused(crate::login_holder::BAD_RIGHTS));
        }
        drop(_recheck);
    }

    // Outside renewal before probing for Codex only; non-blocking so a probe never waits.
    if crate::login_holder::is_stripped_copy(&canonical)
        && matches!(
            crate::codex_renew::ensure_fresh_for_probe(data_dir),
            crate::codex_renew::FreshOutcome::SignInRequired
        )
    {
        return Err(refused("usage_probe_sign_in_required"));
    }

    // Non-blocking exclusive lock for `SharedReadOnly` (agy); never waits.
    let folder_lock = if crate::login_holder::uses_seat_copies(&canonical) {
        None
    } else {
        crate::login_holder::try_lock_for_probe(data_dir, &canonical).map_err(refused)?
    };

    // Private copy or loan for copy/loan vendors; probe uses Duration::ZERO
    // and LockCaller::Probe so it NEVER waits out its own `usage-*.lock`.
    let (seeded, seat_dir) = if crate::login_holder::uses_seat_copies(&canonical) {
        let dir = probe_seat_dir(data_dir).ok_or_else(|| WeftonError {
            code: ErrorCode::Unsupported,
            message: "no durable probe folder is free (all probe slots are in use); the usage source was not asked / 沒有可用的持久探測資料夾（探測槽位皆在使用中）；未查詢用量來源".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "usage_probe_lock_unavailable".into(),
                ),
            )]
            .into(),
        })?;
        match crate::login_holder::seed_for_probe(&dir, Path::new(""), data_dir, &canonical) {
            Ok(login) => (login, Some(dir)),
            Err(reason) if reason.starts_with(crate::login_holder::IN_USE) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(refused("usage_probe_sign_in_running"));
            }
            Err(reason) if reason.starts_with(crate::login_holder::BAD_RIGHTS) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(refused(crate::login_holder::BAD_RIGHTS));
            }
            Err(_) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(refused("usage_probe_lock_unavailable"));
            }
        }
    } else {
        (None, None)
    };

    let state = Path::new(STATE);
    let binds = login::declared_binds_for_data(&canonical, data_dir, state, login::uid())
        .map_err(refused)?;
    let mut args = Vec::new();
    let mut set = |key: &str, value: &str| {
        args.extend(["--setenv".into(), key.into(), value.into()]);
    };
    for (key, value) in login::environment(&canonical, state) {
        set(&key, &value);
    }
    set("HOME", STATE);
    set("CODEX_HOME", STATE);
    if canonical == "xai.grok" {
        set("GROK_HOME", &format!("{STATE}/.grok"));
    }
    if canonical == "meta.muse" {
        set("XDG_CONFIG_HOME", &format!("{STATE}/.config"));
    }
    if canonical == "github.copilot" {
        set("COPILOT_HOME", &format!("{STATE}/.copilot"));
    }
    if canonical == "google.agy" {
        set("GEMINI_HOME", &format!("{STATE}/.gemini/antigravity-cli"));
        set("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1");
    }
    for (key, value) in wefton_contracts::runtime_start::no_update_env(&canonical) {
        set(&key, &value);
    }
    args.extend(["--dir".into(), STATE.into()]);
    if canonical == "xai.grok" {
        args.extend(["--dir".into(), format!("{STATE}/.grok")]);
    }
    if canonical == "meta.muse" {
        args.extend(["--dir".into(), format!("{STATE}/.config")]);
    }
    if canonical == "github.copilot" {
        args.extend(["--dir".into(), format!("{STATE}/.copilot")]);
    }
    if canonical == "google.agy" {
        args.extend(["--dir".into(), format!("{STATE}/.gemini")]);
        args.extend(["--dir".into(), format!("{STATE}/.gemini/antigravity-cli")]);
    }
    for bind in binds {
        args.push("--ro-bind".into());
        args.push(bind.source.to_string_lossy().into_owned());
        args.push(bind.destination.to_string_lossy().into_owned());
    }
    if let Some(dir) = seat_dir.as_ref() {
        args.push("--bind".into());
        args.push(dir.to_string_lossy().into_owned());
        args.push(STATE.into());
    }
    let mut network = std::process::Command::new("bwrap");
    crate::bwrap_launch::network_files::bind_at_paths(&mut network)
        .map_err(|_| refused("usage_probe_network_files"))?;
    args.extend(
        network
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned()),
    );
    Ok(ProbeLogin {
        args,
        folder_lock,
        lock: Some(lock),
        seeded,
        seat_dir,
    })
}

fn probe_seat_dir(data_dir: &Path) -> Option<PathBuf> {
    let tmp = data_dir.join("tmp");
    std::fs::create_dir_all(&tmp).ok()?;
    let (protected, any_unreadable) = crate::login_holder::pending_seat_roots(data_dir);
    if !any_unreadable && let Ok(read) = std::fs::read_dir(&tmp) {
        for entry in read.take(64).flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("usage-probe-") {
                continue;
            }
            let path = entry.path();
            if protected.iter().any(|p| p == &path) {
                continue;
            }
            let old = path
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|mtime| {
                    std::time::SystemTime::now()
                        .duration_since(mtime)
                        .is_ok_and(|age| age > std::time::Duration::from_secs(24 * 3600))
                });
            if old {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    for slot in 0..64u32 {
        let dir = tmp.join(format!("usage-probe-{}-{slot}", std::process::id()));
        if std::fs::create_dir(&dir).is_ok() {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            return Some(dir);
        }
    }
    None
}

#[cfg(test)]
#[path = "usage_probe_tests.rs"]
mod tests;
