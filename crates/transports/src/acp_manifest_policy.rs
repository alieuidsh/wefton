/// Check an admitted runtime version against the manifest's
/// `launch.version.supported` semver requirement.
pub fn version_supported(manifest: &AcpManifest, version: &str) -> Result<(), ManifestError> {
    let parsed = semver::Version::parse(version.trim_start_matches('v'))
        .map_err(|_| err("runtime_version_unsupported", "launch.version.supported"))?;
    let req = semver::VersionReq::parse(&manifest.launch.version.supported)
        .map_err(|_| err("bad_version_req", "launch.version.supported"))?;
    if req.matches(&parsed) {
        Ok(())
    } else {
        Err(err(
            "runtime_version_unsupported",
            "launch.version.supported",
        ))
    }
}

/// Read the version with `launch.version.pattern` applied
/// (capture group 1 when present, else the whole match). No match or an
/// invalid pattern yields `None` so the caller refuses the add.
pub fn extract_version(pattern: &str, output: &str) -> Option<String> {
    let re = regex::Regex::new(pattern).ok()?;
    let caps = re.captures(output)?;
    let value = caps
        .get(1)
        .or_else(|| caps.get(0))
        .map(|m| m.as_str().trim().trim_start_matches(['v', 'V']))?;
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Reporting uses checked admission evidence. Namespace policy remains
/// restrictive even when a runtime has no such evidence.
pub fn runtime_tier(runtime_id: &str, admission: Option<&str>) -> Option<Tier> {
    match wefton_contracts::acp_manifest_facts::acp_runtime_tier_label(runtime_id, admission) {
        Some("community") => Some(Tier::Community),
        Some("verified") => Some(Tier::Verified),
        _ => None,
    }
}

/// Stable `runtime_tier` JSON label.
pub fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Verified => "verified",
        Tier::Community => "community",
    }
}

/// Fixed community warning text (EN, zh-TW) shown wherever a community
/// runtime is labelled.
pub fn community_warning() -> (&'static str, &'static str) {
    (
        "This runtime is community / unverified; its output has not been verified.",
        "此 runtime 為社群／未驗證，其輸出未經驗證。",
    )
}

/// Human label for a runtime in status and report text.
pub fn runtime_display_label(runtime_id: &str, tier: Tier) -> String {
    match tier {
        Tier::Verified => runtime_id.to_owned(),
        Tier::Community => format!("{runtime_id} (community / unverified)"),
    }
}

/// Instruction files a review copy must protect for this tier.
/// Community manifests protect the union of every known instruction file
/// (fail-safe); verified manifests protect only their declared files.
pub fn protected_instruction_files(manifests: &[AcpManifest], tier: Tier) -> Vec<String> {
    let mut known: Vec<String> = vec![
        "AGENTS.md".into(),
        "agents.md".into(),
        ".github/copilot-instructions.md".into(),
        "gemini.md".into(),
        "CLAUDE.md".into(),
        // Keep in sync with acp_protected_instruction_files: the
        // project's MCP tool servers.
        "project-mcp-runtimes.json".into(),
    ];
    for m in manifests {
        for f in &m.instructions_files {
            if !known.contains(f) {
                known.push(f.clone());
            }
        }
    }
    match tier {
        Tier::Community => known,
        Tier::Verified => manifests
            .first()
            .map(|m| m.instructions_files.clone())
            .unwrap_or_default(),
    }
}

/// Inputs for the pre-write community-add checks. Nothing is
/// written by this function; any failure leaves the data dir untouched.
pub struct CommunityAddInputs {
    pub manifest_text: String,
    pub accept_unverified: bool,
    pub pin_matches: bool,
    pub signed_ids: Vec<String>,
    pub signed_hashes: Vec<String>,
    pub executable_sha256: String,
    pub excluded_agent_names: Vec<String>,
    /// File name of the actual `--runtime-binary` (exclusion applies
    /// to it independently of the declared `launch.command`).
    pub actual_executable_name: String,
}

/// Community admission checks, in order, each with a stable reason.
pub fn community_add_check(inputs: &CommunityAddInputs) -> Result<AcpManifest, ManifestError> {
    if !inputs.accept_unverified {
        return Err(err("community_accept_required", ""));
    }
    if !inputs.pin_matches {
        return Err(err("community_pin_mismatch", ""));
    }
    let manifest = parse_manifest(&inputs.manifest_text, ManifestSource::DataDir)?;
    if inputs.signed_ids.contains(&manifest.id)
        || manifest
            .legacy_ids
            .iter()
            .any(|id| inputs.signed_ids.contains(id))
    {
        return Err(err("community_reserved_runtime", "id"));
    }
    if manifest
        .agent_names
        .iter()
        .any(|name| inputs.excluded_agent_names.contains(name))
    {
        return Err(err("community_excluded_runtime", "agent_names"));
    }
    // Exclusion also applies independently to the executable name and id.
    let exe_name = manifest
        .launch
        .command
        .rsplit('/')
        .next()
        .unwrap_or(&manifest.launch.command);
    if inputs.excluded_agent_names.iter().any(|n| n == exe_name)
        || inputs.signed_ids.iter().any(|id| id == exe_name)
    {
        return Err(err("community_excluded_runtime", "launch.command"));
    }
    let actual = inputs.actual_executable_name.as_str();
    if !actual.is_empty()
        && (inputs.excluded_agent_names.iter().any(|n| n == actual)
            || inputs.signed_ids.iter().any(|id| id == actual)
            || actual == manifest.id && inputs.excluded_agent_names.iter().any(|n| n == actual))
    {
        return Err(err("community_excluded_runtime", "runtime_binary"));
    }
    // The runtime id itself is also checked against the exclusion list.
    if inputs
        .excluded_agent_names
        .iter()
        .any(|n| *n == manifest.id || manifest.id.ends_with(n))
    {
        return Err(err("community_excluded_runtime", "id"));
    }
    if inputs.signed_hashes.contains(&inputs.executable_sha256) {
        return Err(err("community_reserved_runtime", "executable_sha256"));
    }
    Ok(manifest)
}

/// The caller supplies ACP advertisements or CLI IDs decoded by the
/// named discovery parser. A static list comes only from the manifest.
pub fn discovered_models(manifest: &AcpManifest, reported: &[String]) -> Vec<String> {
    if manifest.models.kind == "none" {
        return Vec::new();
    }
    let raw = if manifest.models.discover == "static" {
        &manifest.models.ids[..]
    } else {
        reported
    };
    let mut out = Vec::new();
    for model in raw {
        if !model.trim().is_empty() && !model.chars().any(char::is_control) && !out.contains(model)
        {
            out.push(model.clone());
        }
    }
    out
}

/// refuse a model the runtime did not advertise. Spelling does not
/// count, like the start's own check: `M-A` names the advertised `m-a`.
pub fn refuse_unadvertised_model(
    manifest: &AcpManifest,
    model: Option<&str>,
    advertised: &[String],
) -> Option<&'static str> {
    let model = model?;
    if manifest.models.kind == "none" {
        return Some("runtime_model_id_unconfirmed");
    }
    if !advertised.iter().any(|m| m == model)
        && wefton_contracts::launch_answer::canonical_static_model(advertised, model).is_none()
    {
        return Some("runtime_model_id_unconfirmed");
    }
    None
}

#[path = "acp_publication.rs"]
pub mod publication;
pub use publication::{community_add_to_data_dir, community_remove_from_data_dir};

/// quota display state for a manifest. Empty `usage.quota`
/// means quota is unsupported (display "unsupported" / 不支援, never 0).
pub fn quota_state(manifest: &AcpManifest) -> &'static str {
    if manifest.usage.quota.is_empty() {
        "unsupported"
    } else {
        "reported"
    }
}

/// Bilingual quota-unsupported label (EN, zh-TW).
pub fn quota_unsupported_label() -> (&'static str, &'static str) {
    ("unsupported", "不支援")
}

/// Whether this manifest declares no per-space instruction
/// file, so role instructions must ride the turn with the
/// `l1_instruction_file_unsupported` signal. Community manifests always
/// count as null; legacy string-form manifests keep current behavior.
pub fn l1_space_file_unsupported(manifest: &AcpManifest) -> bool {
    if manifest.tier == Tier::Community {
        return true;
    }
    // Object-form instructions (empty legacy text) with a null space file
    // signal independently of how many project files are declared.
    manifest.instructions_space_file.is_none() && manifest.instructions.is_empty()
}

/// Whether a candidate manifest's login dirs overlap any in `existing`
/// (normalized, both directions). Used by single-manifest community add.
pub fn login_dirs_overlap(candidate: &AcpManifest, existing: &[AcpManifest]) -> bool {
    let mine = manifest_login_dirs(candidate);
    existing.iter().any(|m| {
        manifest_login_dirs(m).iter().any(|d| {
            mine.iter().any(|mine| {
                mine == d
                    || mine.starts_with(&format!("{d}/"))
                    || d.starts_with(&format!("{mine}/"))
            })
        })
    })
}

/// Isolated community probe: compare an isolated initialize probe result
/// against the manifest. The spawn itself (10 s bounded, inside the
/// sandbox) is done by the caller's isolated runtime port.
pub fn community_probe_check(
    manifest: &AcpManifest,
    agent_name: &str,
    _protocol_version: u32,
    load_session: bool,
    verified_agent_names: &[String],
) -> Result<(), ManifestError> {
    if verified_agent_names.iter().any(|n| n == agent_name) {
        return Err(err("community_reserved_runtime", "agent_names"));
    }
    if !manifest.agent_names.iter().any(|n| n == agent_name) {
        return Err(err("community_capability_mismatch", "agentInfo.name"));
    }
    if manifest.capabilities.resume && !load_session {
        return Err(err(
            "community_capability_mismatch",
            "agentCapabilities.loadSession",
        ));
    }
    Ok(())
}

/// How a manifest login check determines login state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginCheckKind {
    Command,
    FileExists,
    EnvPresent,
    AcpAuth,
}

/// Login-health outcome for manifest check kinds. Inputs are
/// presence facts only (file exists, env var set, last ACP open needed
/// auth) - file contents and secret values are never read.
pub fn login_check_outcome(
    kind: LoginCheckKind,
    file_exists: Option<bool>,
    env_present: Option<bool>,
    last_open_auth_ok: Option<bool>,
) -> &'static str {
    let fact = match kind {
        LoginCheckKind::Command => None,
        LoginCheckKind::FileExists => file_exists,
        LoginCheckKind::EnvPresent => env_present,
        LoginCheckKind::AcpAuth => last_open_auth_ok,
    };
    match fact {
        Some(true) => "logged_in",
        Some(false) => "not_logged_in",
        None => "unknown",
    }
}

/// The manifest login dir as a home-relative path (`~/.demo` ->
/// `.demo`), when the manifest declares one in object form.
pub fn login_relative_dir(manifest: &AcpManifest) -> Option<String> {
    manifest
        .login
        .linux_dir
        .as_deref()
        .and_then(|dir| dir.strip_prefix("~/"))
        .map(str::to_owned)
}

/// effort display text (EN, zh-TW). ACP effort tiers are
/// labels whose model effects vary by runtime; never shown as promised
/// model behaviour.
pub fn effort_display(manifest: &AcpManifest, tier: Option<&str>) -> (String, String) {
    // The varies-by-runtime note applies to tiers the manifest declares
    // (or when it declares none and the CLI defines its own labels).
    let _declared = tier.is_some_and(|t| {
        manifest.effort.levels.is_empty() || manifest.effort.levels.iter().any(|l| l == t)
    });
    match tier {
        Some(tier) => (
            format!("{tier} (model effects vary by runtime)"),
            format!("{tier}（模型效果依 runtime 而異）"),
        ),
        None => ("runtime default".to_owned(), "執行環境預設".to_owned()),
    }
}

/// Refusal reason when an ACP launch must not start because the
/// login mode runs the CLI outside isolation. `None` means launch may proceed.
pub fn acp_launch_refusal(manifest: &AcpManifest) -> Option<&'static str> {
    // Only the current OS login mode can run this launch outside isolation.
    let mode = if cfg!(target_os = "windows") {
        &manifest.login.windows
    } else {
        &manifest.login.linux
    };
    if mode == "hands_on_host" {
        Some("acp_login_mode_outside_isolation")
    } else {
        None
    }
}

/// Render a checked launch for the native catalog.
pub fn launch_record_json(manifest: &AcpManifest, launch: &ResolvedLaunch) -> serde_json::Value {
    let argv = crate::acp_manifest::sandbox_launch_argv(manifest, launch);
    serde_json::json!({
        "runtime_id": manifest.id,
        "mode": "acp",
        "capabilities": ["send_turn", "stream_events"],
        "executable_template": manifest.launch.command,
        "argv_template": argv,
        "cwd_alias": {"kind": "work"},
        "state_dir_ref": "policy:stateIdentity",
        "sign_in_access": "designated-store",
        "sign_in": {"destination": LOGIN_DIR, "access": "read-only", "state_link": "/state/auth", "link_target": LOGIN_DIR},
        "env_fixes": launch.env,
        "extra_read_roots": [],
        "extra_write_roots": launch.extra_write_roots,
        "enumerate_paths": [],
        "nested_sandbox": manifest.isolation.nested_sandbox.clone().unwrap_or_else(|| "disabled-for-run".to_owned()),
        "wrapper_choice": "direct",
        "prompt_input_route": "acp-session",
    })
}

/// The login directories declared by a manifest (Linux and Windows).
pub fn manifest_login_dirs(manifest: &AcpManifest) -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(d) = &manifest.login.linux_dir {
        dirs.push(d.clone());
    }
    if let Some(d) = &manifest.login.windows_dir
        && !dirs.contains(d)
    {
        dirs.push(d.clone());
    }
    dirs
}

/// Expand manifest login dirs (`~/...`) under every user home, for use as
/// host-mask inputs. Only ever adds mask entries; never removes any.
pub fn expanded_manifest_login_dirs(manifests: &[AcpManifest], homes: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for manifest in manifests {
        for dir in manifest_login_dirs(manifest) {
            if let Some(rest) = dir.strip_prefix("~/") {
                for home in homes {
                    out.push(format!("{}/{rest}", home.trim_end_matches('/')));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}
