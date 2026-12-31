//! Pure ACP manifest facts for orchestration-layer crates.
//!
//! The full manifest parser lives in the transports adapter; the facts
//! here (instruction files, login check and hint, per-space file) are
//! portable records, so they live in contracts and the orchestration
//! crates never depend on the adapter.

fn find(runtime_id: &str) -> Option<&'static serde_json::Value> {
    crate::runtime_start::acp_profiles().iter().find(|m| {
        m["id"].as_str() == Some(runtime_id)
            || m["legacy_ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(runtime_id)))
    })
}

/// Whether an embedded ACP manifest exists for this id or legacy id.
pub fn acp_manifest_exists(runtime_id: &str) -> bool {
    find(runtime_id).is_some()
}

/// Whether role instructions must ride the turn for this runtime
/// (manifest instructions object with a null space file and declared
/// project files; legacy string-form manifests keep old behaviour).
pub fn acp_l1_space_file_unsupported(runtime_id: &str) -> bool {
    let Some(m) = find(runtime_id) else {
        return false;
    };
    let instructions = &m["instructions"];
    instructions.is_object() && instructions["space_file"].is_null()
}

/// Instruction files a review copy must protect for community runtimes:
/// the union of the built-in names and every manifest-declared file.
pub fn acp_protected_instruction_files() -> Vec<String> {
    let mut known: Vec<String> = vec![
        "AGENTS.md".into(),
        "agents.md".into(),
        ".github/copilot-instructions.md".into(),
        "gemini.md".into(),
        "CLAUDE.md".into(),
        // The project's MCP tool servers: a worker
        // must not hand the next session new tool servers by writing
        // this file; the review copy runs the base version.
        "project-mcp-runtimes.json".into(),
    ];
    for m in crate::runtime_start::acp_profiles() {
        if let Some(files) = m["instructions"]["project_files"].as_array() {
            for f in files {
                if let Some(f) = f.as_str()
                    && !known.iter().any(|k| k == f)
                {
                    known.push(f.to_owned());
                }
            }
        }
    }
    known
}

/// The canonical embedded manifest id for an id or legacy alias.
pub fn acp_canonical_id(runtime_id: &str) -> Option<String> {
    let m = find(runtime_id)?;
    m["id"].as_str().map(str::to_owned)
}

pub const TARGET_OS: &str = if cfg!(target_os = "linux") {
    "linux"
} else if cfg!(windows) {
    "windows"
} else {
    "other"
};

/// Session mode selection shared by dispatch and the session host.
/// Linux overrides the native record for the two migrated transports.
pub fn runtime_mode(os: &str, runtime: &str) -> Result<String, &'static str> {
    if os == "linux" && runtime.starts_with("unverified.") {
        return Ok("acp".into());
    }
    mode_from_profiles(crate::runtime_start::records(), os, runtime)
}

pub fn mode_from_records(source: &str, os: &str, runtime: &str) -> Result<String, &'static str> {
    let records: serde_json::Value =
        serde_json::from_str(source).map_err(|_| "runtime_mode_missing")?;
    let profiles = records["profiles"]
        .as_array()
        .ok_or("runtime_mode_missing")?;
    mode_from_profiles(profiles, os, runtime)
}

fn mode_from_profiles(
    profiles: &[serde_json::Value],
    os: &str,
    runtime: &str,
) -> Result<String, &'static str> {
    let mut matches = profiles
        .iter()
        .filter(|row| row["runtime_id"].as_str() == Some(runtime));
    let record = matches.next().ok_or("runtime_mode_missing")?;
    let selected = if os == "linux" {
        record.get("linux_mode")
    } else {
        None
    }
    .unwrap_or(&record["mode"])
    .as_str()
    .filter(|value| !value.is_empty())
    .ok_or("runtime_mode_missing")?;
    if matches.next().is_some() {
        return Err("runtime_mode_missing");
    }
    Ok(selected.into())
}

/// The factory routes by actual run mode, including on mixed-mode runtimes.
pub fn generic_acp_mode(os: &str, mode: &str) -> bool {
    os == "linux" && mode == "acp"
}

pub fn uses_generic_acp(runtime: &str) -> bool {
    uses_generic_acp_on(TARGET_OS, runtime)
}

pub fn uses_generic_acp_on(os: &str, runtime: &str) -> bool {
    let canonical = acp_canonical_id(runtime);
    runtime_mode(os, canonical.as_deref().unwrap_or(runtime))
        .is_ok_and(|mode| generic_acp_mode(os, &mode))
}

/// The declared login check kind (`command` when undeclared).
pub fn acp_login_check_kind(runtime_id: &str) -> &'static str {
    let Some(m) = find(runtime_id) else {
        return "command";
    };
    match m["login"]["check"]["kind"].as_str() {
        Some("file_exists") => "file_exists",
        Some("env_present") => "env_present",
        Some("acp_auth") => "acp_auth",
        _ => "command",
    }
}

/// Login outcome from presence facts only (never file contents).
pub fn acp_login_outcome(
    kind: &str,
    file_exists: Option<bool>,
    env_present: Option<bool>,
    last_open_auth_ok: Option<bool>,
) -> &'static str {
    let fact = match kind {
        "file_exists" => file_exists,
        "env_present" => env_present,
        "acp_auth" => last_open_auth_ok,
        _ => None,
    };
    match fact {
        Some(true) => "logged_in",
        Some(false) => "not_logged_in",
        None => "unknown",
    }
}

/// The manifest login check command and args for a runtime, if declared.
pub fn acp_login_check(runtime_id: &str) -> Option<(String, Vec<String>)> {
    let m = find(runtime_id)?;
    let command = m["login"]["check"]["command"].as_str()?.to_owned();
    let args = m["login"]["check"]["args"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|a| a.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Some((command, args))
}

/// The bilingual login hint declared by a runtime's manifest.
pub fn acp_login_hint(runtime_id: &str) -> Option<String> {
    let m = find(runtime_id)?;
    m["login"]["hint"].as_str().map(str::to_owned)
}

/// A missing or conflicting admission never supplies a tier.
pub fn acp_runtime_tier_label(runtime_id: &str, admission: Option<&str>) -> Option<&'static str> {
    match (runtime_id.starts_with("unverified."), admission) {
        (true, Some("community")) => Some("community"),
        (false, Some("signed" | "local_verified" | "user_confirmed")) if !runtime_id.is_empty() => {
            Some("verified")
        }
        _ => None,
    }
}

// The home mask and community admission must agree even on absent files.
pub const HOME_MASK_DIRS: [&str; 6] = ["logins", ".cargo", ".codex", ".ssh", "auth", "credentials"];
pub const CREDENTIAL_NAMES: [&str; 7] = [
    "credentials.json",
    ".credentials.json",
    "secret.key",
    "secrets.env",
    wefton_foundation::LEGACY_AUDIT_LOG_FILE,
    wefton_foundation::AUDIT_LOG_FILE,
    "audit-segments.json",
];

pub fn reserved_login_paths() -> impl Iterator<Item = &'static str> {
    HOME_MASK_DIRS.into_iter().chain(CREDENTIAL_NAMES).chain([
        ".aws",
        ".gnupg",
        ".config/gh",
        ".config/muse",
        ".local/share/muse",
        ".gemini",
        ".copilot",
        ".grok",
        ".pi",
        ".cursor",
    ])
}

/// Earlier manifests omit discovery and use the session response.
pub fn session_discovery_ids() -> Vec<String> {
    crate::runtime_start::acp_profiles()
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let models = &m["models"];
            let discovery = &models["discover"];
            let kind = discovery
                .as_str()
                .or_else(|| discovery["kind"].as_str())
                .unwrap_or("session");
            (uses_generic_acp(id)
                && models["kind"] != "none"
                && matches!(kind, "session" | "acp_session"))
            .then(|| id.to_string())
        })
        .collect()
}

/// Whether the embedded manifest takes no model (`models.kind == "none"`).
pub fn acp_models_none(runtime_id: &str) -> bool {
    find(runtime_id).is_some_and(|m| m["models"]["kind"] == "none")
}

/// Model ids a `static` embedded manifest lists; `None` when the
/// manifest takes any non-blank id.
pub fn acp_static_models(runtime_id: &str) -> Option<Vec<String>> {
    let m = find(runtime_id)?;
    let models = &m["models"];
    let discover = models["discover"]
        .as_str()
        .or_else(|| models["discover"]["kind"].as_str())
        .unwrap_or("session");
    if discover != "static" {
        return None;
    }
    Some(
        models["ids"]
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
    )
}

/// Whether the embedded launch template needs `{model}` even when no
/// model is named (mirrors the launch-side choice check).
pub fn acp_model_required(runtime_id: &str) -> bool {
    let Some(m) = find(runtime_id) else {
        return false;
    };
    let has = |v: &serde_json::Value| v.as_str().is_some_and(|s| s.contains("{model}"));
    m["launch"]["args"]
        .as_array()
        .is_some_and(|args| args.iter().any(has))
        || m["launch"]["env"]
            .as_object()
            .is_some_and(|env| env.values().any(has))
        || m["login"]["linux_env"]
            .as_object()
            .is_some_and(|env| env.values().any(has))
}

/// Whether the embedded manifest needs a named effort (`restart_arg`).
pub fn acp_effort_required(runtime_id: &str) -> bool {
    find(runtime_id).is_some_and(|m| m["effort"]["apply"]["kind"] == "restart_arg")
}

/// The embedded effort apply kind (`set_config_option`, `restart_arg`,
/// `model_setting`, `mode`, `none`); `None` when no embedded manifest
/// names this id.
pub fn acp_effort_apply_kind(runtime_id: &str) -> Option<String> {
    find(runtime_id)?
        .get("effort")?
        .get("apply")?
        .get("kind")?
        .as_str()
        .map(str::to_owned)
}

/// A profile may list levels for display even when the protocol cannot set one.
pub fn embedded_efforts(runtime_id: &str) -> Option<Vec<String>> {
    let profile = find(runtime_id)?;
    let effort = &profile["effort"];
    if effort["apply"]["kind"] == "none" {
        return Some(vec![]);
    }
    let levels = &effort["levels"];
    if let Some(map) = levels.as_object() {
        return Some(map.keys().cloned().collect());
    }
    Some(
        levels
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
    )
}

#[test]
fn set_model_routing_sees_copilot_acp_through_the_linux_row() {
    // `effort_switch_for_runtime` routes every runtime the records say
    // speaks ACP (an `acp` mode on either platform) through the manifest
    // helper, so Windows Copilot answers from its manifest too. If these
    // rows change, the routing changes with them.
    assert_eq!(
        runtime_mode("linux", "github.copilot"),
        Ok("acp".to_owned())
    );
    assert_eq!(
        runtime_mode("windows", "github.copilot"),
        Ok("acp".to_owned())
    );
}

#[test]
fn generic_route_tracks_operating_system_and_session_mode() {
    for (os, id, expected) in [
        ("linux", "xai.grok", true),
        ("windows", "xai.grok", false),
        ("linux", "github.copilot", true),
        ("windows", "github.copilot", false),
        ("linux", "unverified.demo", true),
        ("windows", "unverified.demo", false),
        ("linux", "openai.codex", false),
        ("linux", "google.agy", false),
    ] {
        assert_eq!(uses_generic_acp_on(os, id), expected);
    }
    assert!(!generic_acp_mode("windows", "acp"));
    assert!(!generic_acp_mode("linux", "one-shot"));
}
