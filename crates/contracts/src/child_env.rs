use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};

pub type ChildEnvironment = std::collections::BTreeMap<String, String>;

/// Normalize Git diagnostics across host locales, including gettext's LANGUAGE override.
pub fn git_message_locale(env: &mut ChildEnvironment) {
    env.retain(|key, _| {
        !key.eq_ignore_ascii_case("LC_ALL") && !key.eq_ignore_ascii_case("LANGUAGE")
    });
    env.insert("LC_ALL".into(), "C".into());
}

const SECRET_PREFIX: &str = "WEFTON_";

const BASE_NAMES: [&str; 20] = [
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "COMSPEC",
    "windir",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramData",
    "LANG",
    "TZ",
    "CI",
];

/// Every person folder variable the daemon inherits: the seven
/// `PersonVars::from_map` reads first, in field order (the two XDG bases,
/// then the vendors' own folder variables), then the three daemon-only
/// XDG names (state, cache, session sockets). The daemon start passes
/// exactly these by name, so the daemon resolves the same folders as the
/// person's own commands; nothing else writes this list. These are NOT in
/// the base allowlist. Every helper gets only those it needs, named at
/// its own call site:
/// - `XDG_RUNTIME_DIR` is the session socket directory (`bus`, Wayland,
///   gpg-agent, wefton's own browser/desktop sockets). Only the daemon
///   itself, systemd-run scope assembly, and desktop/browser socket paths
///   get it by name. Never a vendor's or a plugin's program outside a
///   sandbox, never a turn environment.
/// - `XDG_CONFIG_HOME` / `XDG_DATA_HOME` locate vendor sign-ins. Native
///   (unsandboxed) vendor transports get these two for login detection;
///   sandboxed turns get them only as the guest overlay naming their
///   bound login files.
/// - `XDG_STATE_HOME` / `XDG_CACHE_HOME` go to the daemon only.
/// - `CODEX_HOME`, `GROK_HOME`, `COPILOT_HOME`, `GEMINI_HOME` and
///   `CURSOR_CONFIG_DIR` name a whole vendor login folder. They go to
///   the daemon only: never into a sandbox environment, never to a
///   vendor's or a plugin's program outside one.
pub const PERSON_FOLDER_VAR_NAMES: [&str; 10] = [
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "CODEX_HOME",
    "GROK_HOME",
    "COPILOT_HOME",
    "GEMINI_HOME",
    "CURSOR_CONFIG_DIR",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
];

/// The XDG names a native vendor transport needs: its sign-in lookup.
/// Everything else of the daemon list stays out of the vendor's
/// environment.
pub const LOGIN_XDG_DIR_NAMES: [&str; 2] = ["XDG_CONFIG_HOME", "XDG_DATA_HOME"];

/// The daemon-only XDG names: the session socket directory and the
/// state/cache folders. Not even a manifest literal carries them into
/// a vendor's environment.
pub const NON_LOGIN_XDG_DIR_NAMES: [&str; 3] =
    ["XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"];

fn is_secret_key(key: &str) -> bool {
    key.to_uppercase().starts_with(SECRET_PREFIX)
}

/// Variables that make a vendor's tool bill an API key instead of the user's
/// subscription sign-in.
pub const PAID_KEY_NAMES: [&str; 9] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CODEX_API_KEY",
    "CURSOR_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "META_API_KEY",
    "OPENAI_API_KEY",
    "XAI_API_KEY",
];

/// True when the host's value of `key` is never handed to a child. Windows is
/// left as it is: one vendor signs in with its key there.
fn is_withheld(key: &str) -> bool {
    is_secret_key(key)
        || (!cfg!(windows)
            && PAID_KEY_NAMES
                .iter()
                .any(|name| name.eq_ignore_ascii_case(key)))
}

fn refuse() -> WeftonError {
    let message = "child environment must not contain keys starting with WEFTON_ (any case)";
    let held = wefton_foundation::redact::held_value_registry();
    wefton_error(ErrorCode::InvalidInput, message, &Default::default(), &held)
}

pub fn child_env(
    parent: &crate::child_env::ChildEnvironment,
    extra: &crate::child_env::ChildEnvironment,
) -> Result<crate::child_env::ChildEnvironment, wefton_foundation::core_error::WeftonError> {
    validate_child_env(extra)?;
    let kept = parent.iter().filter(|(key, _)| !is_withheld(key));
    let mut env: ChildEnvironment = kept.map(|(k, v)| (k.clone(), v.clone())).collect();
    env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    Ok(env)
}

pub fn allowlisted_env(
    parent: &crate::child_env::ChildEnvironment,
    extra: &crate::child_env::ChildEnvironment,
    allow: &[String],
    prefixes: &[String],
) -> Result<crate::child_env::ChildEnvironment, wefton_foundation::core_error::WeftonError> {
    validate_child_env(extra)?;
    let upper = |text: &String| text.to_uppercase();
    let base = base_env_allowlist();
    let names: Vec<String> = base.iter().chain(allow.iter()).map(upper).collect();
    let base_prefixes = base_env_prefixes();
    let starts: Vec<String> = base_prefixes
        .iter()
        .chain(prefixes.iter())
        .map(upper)
        .collect();
    let mut env = ChildEnvironment::new();
    for (key, value) in parent {
        let key_upper = key.to_uppercase();
        if is_withheld(key) {
            continue;
        }
        if names.contains(&key_upper) || starts.iter().any(|p| key_upper.starts_with(p)) {
            env.insert(key.clone(), value.clone());
        }
    }
    env.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
    Ok(env)
}

pub fn base_env_allowlist() -> Vec<String> {
    BASE_NAMES.iter().map(|n| n.to_string()).collect()
}

pub fn base_env_prefixes() -> Vec<String> {
    vec!["LC_".to_string()]
}

pub fn validate_child_env(
    environment: &crate::child_env::ChildEnvironment,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if environment.keys().any(|k| is_secret_key(k)) {
        Err(refuse())
    } else {
        Ok(())
    }
}
