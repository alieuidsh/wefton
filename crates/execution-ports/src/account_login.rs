//! Selected-account login resolution for runtime failover.
//!
//! When session admission pins a per-vendor account for a turn, the open
//! request carries that account's login reference. The reference names the
//! account's login home directory (an absolute path). Every production
//! transport resolves it here, points the runtime's login environment at it
//! (in place: login files are never copied), and refuses an unknown reference
//! with a stable reason instead of running on the ambient login.
//!
//! This helper lives in the execution ports layer so orchestration crates
//! (for example `wefton-sessions`, which must refuse an unknown login before
//! any retained lease or spawn) can reach it without depending on the
//! adapter-layer `wefton-transports` crate. `wefton-transports` re-exports
//! this module, so existing transport paths keep working unchanged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Stable reason when a transport cannot resolve the selected account login.
pub const ACCOUNT_LOGIN_UNKNOWN_REASON: &str = "runtime_account_login_unknown";

fn unknown() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "Unknown runtime account login / 未知的執行環境帳號登入".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String(ACCOUNT_LOGIN_UNKNOWN_REASON.into()),
        )]),
    }
}

/// Resolve the selected account login to its login home directory. `None`
/// (the legacy single-login path) resolves to nothing. Any other value must
/// name an existing directory by absolute path with no NUL or control bytes,
/// or the turn is refused: a turn is never silently run on the ambient login
/// when an account was selected.
pub fn resolve_account_login_dir(
    account_login_ref: &Option<String>,
) -> Result<Option<PathBuf>, WeftonError> {
    let Some(login_ref) = account_login_ref else {
        return Ok(None);
    };
    if login_ref.is_empty()
        || login_ref.len() > 1024
        || !login_ref.bytes().all(|b| b >= 0x20 && b != 0x7f)
    {
        return Err(unknown());
    }
    let dir = PathBuf::from(login_ref);
    if !dir.is_absolute() || dir.to_str().is_none() || !dir.is_dir() {
        return Err(unknown());
    }
    Ok(Some(dir))
}

/// Login environment overlay pointing `runtime_id` at `home`. This is the
/// single shared helper for the selected-account login on every launch path:
/// the one-shot/native transports and the retained bubblewrap authorization
/// both call it, so the per-runtime login locations exist in exactly one
/// place.
pub fn account_login_env(runtime_id: &str, home: &Path) -> ChildEnvironment {
    let relative: &[(&str, &str)] = match runtime_id {
        "openai.codex" => &[("HOME", ""), ("CODEX_HOME", ".codex")],
        "meta.muse" => &[
            ("HOME", ""),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
        ],
        "xai.grok" => &[("HOME", ""), ("GROK_HOME", ".grok")],
        "github.copilot" => &[("HOME", ""), ("COPILOT_HOME", ".copilot")],
        "google.agy" => &[("HOME", ""), ("GEMINI_HOME", ".gemini/antigravity-cli")],
        _ => &[("HOME", "")],
    };
    relative
        .iter()
        .map(|(name, path)| {
            let value = if path.is_empty() {
                home.to_string_lossy().into_owned()
            } else {
                home.join(path).to_string_lossy().into_owned()
            };
            (name.to_string(), value)
        })
        .collect()
}

/// Resolve the selected account login to the environment overlay that runs
/// the turn with that login, or `None` on the legacy path. Unknown references
/// are refused with [`ACCOUNT_LOGIN_UNKNOWN_REASON`].
pub fn resolve_account_login_env(
    runtime_id: &str,
    account_login_ref: &Option<String>,
) -> Result<Option<ChildEnvironment>, WeftonError> {
    match resolve_account_login_dir(account_login_ref)? {
        Some(dir) => Ok(Some(account_login_env(runtime_id, &dir))),
        None => Ok(None),
    }
}
