use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

// A hang guard, not a speed target: preparing a space measured 5-7 s per launch on a busy host.
pub const LAUNCH_CONTROL_BOUND_MS: u64 = 30_000;

/// Launch preparation exceeded its hang guard or the turn deadline. Checks run between
/// steps and during folder walks. A single blocked system call cannot be interrupted.
/// Cleanup has a separate budget so a timeout still requires proof that the job is empty.
pub const LAUNCH_DEADLINE: &str = "launch_deadline";

/// The `launch_deadline` refusal; `stage` names the phase that ran out (for example
/// `admission`, `identity_check`, `staging`, `precreate_budget`).
pub(crate) fn launch_deadline(stage: &str) -> WeftonError {
    let mut error = refusal(
        ErrorCode::IoError,
        LAUNCH_DEADLINE,
        "the launch ran out of time before the agent started; nothing was left running / 啟動在代理開始前逾時；沒有留下任何執行中的程序",
    );
    error
        .details
        .insert("stage".to_string(), JsonValue::String(stage.to_string()));
    error
}

pub const PLAN_CAPABILITIES: &[&str] = &["appcontainer", "job_objects", "junctions"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanNetworkPosture {
    NoRestriction,
    Deny,
    ProxyOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JunctionEntry {
    pub alias: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MxcExecPlan {
    pub profile_name: String,
    pub capabilities: Vec<String>,
    pub argv_line: String,

    pub env_block: Vec<(String, String)>,
    pub secret_ref_names: Vec<String>,
    pub junctions: Vec<JunctionEntry>,
    pub network_posture: PlanNetworkPosture,
    pub proxy_required: bool,
    pub signed_endpoint_ref: Option<String>,
    pub enforced_caps: EnforcedCaps,
    pub compose_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcedCaps {
    pub job_max_processes: u32,
    pub job_max_committed_bytes: u64,
    pub job_kill_on_close: bool,
    pub turn_max_ms: u64,
    pub launch_bound_ms: u64,
    pub cleanup_verify_ms: u64,
    pub transcript_max_bytes: u64,
    pub stderr_max_bytes: u64,
    pub disk_free_floor_bytes: u64,
    pub run_root_allowance_bytes: u64,
    pub disk_sample_ms: u64,
    pub clone_bound_ms: u64,
    pub bundle_max_bytes: u64,
    pub bundle_bound_ms: u64,
}

pub fn order_caps() -> EnforcedCaps {
    EnforcedCaps {
        job_max_processes: 32,
        job_max_committed_bytes: 6 * 1024 * 1024 * 1024,
        job_kill_on_close: true,
        turn_max_ms: 30 * 60 * 1000,
        launch_bound_ms: LAUNCH_CONTROL_BOUND_MS,
        cleanup_verify_ms: 5_000,
        transcript_max_bytes: 8 * 1024 * 1024,
        stderr_max_bytes: 1024 * 1024,
        disk_free_floor_bytes: 20 * 1024 * 1024 * 1024,
        run_root_allowance_bytes: 8 * 1024 * 1024 * 1024,
        disk_sample_ms: 2_000,
        clone_bound_ms: 120_000,
        bundle_max_bytes: 16 * 1024 * 1024,
        bundle_bound_ms: 60_000,
    }
}

pub const CODEX_RUNTIME_ID: &str = "openai.codex";
pub const CODEX_MODE_APP_SERVER: &str = "app-server";
pub const CODEX_PROFILE_REF: &str = "native-catalog:openai.codex:app-server";
pub const CODEX_ARGV_REF: &str = "native-catalog:openai.codex:app-server:argv";
pub const MUSE_RUNTIME_ID: &str = "meta.muse";
pub const MUSE_MODE_ONE_SHOT: &str = "one-shot";
pub const CODEX_AUTH_ARGS: [&str; 3] = ["-c", "cli_auth_credentials_store=file", "app-server"];
pub const TRUST_WORKSPACE_FLAG: &str = "--trust-workspace";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovedWindowsRuntime {
    CodexAppServer,
    MuseOneShot,
}

pub fn classify_windows_runtime(
    runtime_id: &str,
    mode: &str,
) -> Result<ApprovedWindowsRuntime, WeftonError> {
    match (runtime_id, mode) {
        (CODEX_RUNTIME_ID, CODEX_MODE_APP_SERVER) => Ok(ApprovedWindowsRuntime::CodexAppServer),
        (MUSE_RUNTIME_ID, MUSE_MODE_ONE_SHOT) => Ok(ApprovedWindowsRuntime::MuseOneShot),
        _ => Err(refusal(
            ErrorCode::Unsupported,
            "runtime_unsupported",
            "the Windows switch runs only Codex app-server and the Muse one-shot reviewer",
        )),
    }
}

pub struct ApprovedCodexLauncher {
    pub program: String,
    pub script: Option<String>,
}

fn file_stem_lower(path: &str) -> String {
    let segment = path
        .rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or("");
    let stem = segment.split('.').next().unwrap_or("");
    stem.to_ascii_lowercase()
}

pub fn check_windows_argv(program: &str, argv: &[String]) -> Result<(), WeftonError> {
    if program.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "argv_program_missing",
            "the authorized program is empty",
        ));
    }
    if program.bytes().any(|b| b == 0) || argv.iter().any(|arg| arg.bytes().any(|b| b == 0)) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "argv_nul_denied",
            "NUL bytes are never part of an authorized command",
        ));
    }
    let line = quote_argv(program, argv);
    if line.encode_utf16().count()
        >= wefton_transports::session_oneshot::windows_command_line_limit()
    {
        return Err(refusal(
            ErrorCode::LimitExceeded,
            "argv_limit_exceeded",
            "the native Windows command line plus its terminator exceeds the limit",
        ));
    }
    Ok(())
}

pub fn resolve_approved_codex_argv(
    launcher: &ApprovedCodexLauncher,
) -> Result<(String, Vec<String>), WeftonError> {
    if launcher.program.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "catalog_launch_executable_missing",
            "issued version names no authorized executable",
        ));
    }
    let auth: Vec<String> = CODEX_AUTH_ARGS.iter().map(ToString::to_string).collect();
    let resolved = match (
        &launcher.script,
        file_stem_lower(&launcher.program).as_str(),
    ) {
        (None, "node") => {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "node_launcher_pair_required",
                "node.exe launches only with its pinned script path ahead of the approved flags",
            ));
        }
        (None, _) => (launcher.program.clone(), auth),
        (Some(script), "node") if !script.is_empty() => {
            let mut argv = Vec::with_capacity(auth.len() + 1);
            argv.push(script.clone());
            argv.extend(auth);
            (launcher.program.clone(), argv)
        }
        (Some(_), _) => {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "unsigned_recipe",
                "a script pair is approved only for the pinned node.exe distribution",
            ));
        }
    };
    check_windows_argv(&resolved.0, &resolved.1)?;
    Ok(resolved)
}

pub fn check_reviewer_workspace(
    role: &str,
    work_access: &str,
    approved: &[String],
    review_roots: &[String],
    cwd: Option<&std::path::Path>,
) -> Result<(String, String), WeftonError> {
    if role != "reviewer" {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "reviewer_shape_mismatch",
            "reviewer workspace checks apply only to the reviewer role",
        ));
    }
    let mismatch = || {
        let mut error = refusal(
            ErrorCode::Forbidden,
            "reviewer_shape_mismatch",
            "reviewer launches seal exactly [copy] approved with [copy, scratch] review roots",
        );
        error
            .details
            .insert("field".into(), JsonValue::String("reviewCopy.dir".into()));
        error
    };
    let [copy] = approved else {
        return Err(mismatch());
    };
    let [first, scratch] = review_roots else {
        return Err(mismatch());
    };
    if first != copy || scratch == copy || work_access != "rw" {
        return Err(mismatch());
    }
    if cwd.is_some_and(|cwd| std::path::Path::new(copy) != cwd) {
        return Err(mismatch());
    }
    Ok((copy.clone(), scratch.clone()))
}

pub fn profile_name(runtime_id: &str, mode: &str) -> Result<String, WeftonError> {
    if runtime_id.is_empty() || mode.is_empty() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "runtime id and mode select the profile row",
        ));
    }
    Ok(format!("{runtime_id}:{mode}"))
}

pub fn capability_list() -> Vec<String> {
    PLAN_CAPABILITIES.iter().map(ToString::to_string).collect()
}

pub use wefton_process::win_process::{quote_windows_arg, serialize_windows_command as quote_argv};

pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    path.to_string()
}

pub fn filter_env(
    parent: &BTreeMap<String, String>,
    allowlist: &[String],
    secret_ref_names: &[String],
) -> Vec<(String, String)> {
    let secret = |name: &str| secret_ref_names.iter().any(|seen| seen == name);
    let mut kept: Vec<(String, String)> = allowlist
        .iter()
        .filter_map(|name| {
            if secret(name) {
                return None;
            }
            parent.get(name).map(|value| (name.clone(), value.clone()))
        })
        .collect();
    kept.sort();
    kept.dedup();
    kept
}

pub fn junction_plan(
    reference_roots: &[String],
    git_metadata_roots: &[String],
) -> Vec<JunctionEntry> {
    let mut plan = Vec::new();
    for target in reference_roots.iter().chain(git_metadata_roots.iter()) {
        let base = last_segment(target);
        if base.is_empty() {
            continue;
        }
        let mut alias = base.to_string();
        let mut suffix = 2;
        while plan
            .iter()
            .any(|entry: &JunctionEntry| entry.alias == alias)
        {
            alias = format!("{base}-{suffix}");
            suffix += 1;
        }
        plan.push(JunctionEntry {
            alias,
            target: target.clone(),
        });
    }
    plan
}

pub fn network_posture(mode: &NetworkMode) -> Result<PlanNetworkPosture, WeftonError> {
    match mode {
        NetworkMode::Full => Ok(PlanNetworkPosture::ProxyOnly),
        NetworkMode::None => Ok(PlanNetworkPosture::Deny),
        // Same sentence as every other Windows network refusal: the id stays in the details.
        NetworkMode::Allowlist => Err(refusal(
            ErrorCode::Forbidden,
            "network_allowlist_refused",
            NetworkMode::WINDOWS_FULL_ONLY,
        )),
    }
}

pub fn resolve_catalog_launch(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> Result<(String, Vec<String>), WeftonError> {
    if request.profile_ref != "native-catalog:openai.codex:app-server"
        || request.argv_template_ref != "native-catalog:openai.codex:app-server:argv"
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "catalog_launch_ref_mismatch",
            "spawn refs do not name the authorized catalog launch",
        ));
    }

    if request.profile_ref == "native-catalog:openai.codex:app-server"
        && request.argv_template_ref == "native-catalog:openai.codex:app-server:argv"
        && (request.runtime_id != "openai.codex" || request.mode != "app-server")
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "catalog_launch_ref_mismatch",
            "spawn refs do not name the authorized catalog launch",
        ));
    }

    verify_launch_binding(request, false)?;
    let program = request.version.canonical_executable_identity.clone();
    let script = if file_stem_lower(&program) == "node" {
        let mut candidates = request.version.asset_identities.iter().filter_map(|asset| {
            let (hash, path) = asset.split_once(':')?;
            (hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && env::absolute_windows_path(path)
                && path.to_ascii_lowercase().ends_with(".js"))
            .then_some(path)
        });
        let script = candidates.next();
        if candidates.next().is_some() {
            return Err(refusal(
                ErrorCode::Forbidden,
                "unsigned_recipe",
                "the admitted node entry script is ambiguous",
            ));
        }
        script.map(ToOwned::to_owned)
    } else {
        None
    };
    let launcher = ApprovedCodexLauncher { program, script };
    resolve_approved_codex_argv(&launcher)
}

fn verify_launch_binding(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    muse: bool,
) -> Result<(), WeftonError> {
    if request.runtime_id.is_empty()
        || request.mode.is_empty()
        || request.work.runtime_id != request.runtime_id
        || if muse {
            request.work.mode != "one-shot"
        } else {
            !matches!(request.work.mode.as_str(), "foreground" | "app-server")
        }
        || request.version.runtime_id != request.runtime_id
        || request.version.mode != request.mode
        || request.scope != request.work.scope
        || request.scope != request.version.scope
        || request.scope != request.lease.scope
        || request.scope != request.policy.scope
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "catalog_launch_binding_mismatch",
            "spawn runtime and mode do not bind work, version and request",
        ));
    }
    if request.scope.os != "windows" {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "scope_os_mismatch",
            "the Windows plan seals only windows scopes",
        ));
    }
    if request.lease.runtime_id != request.runtime_id
        || request.lease.install_id != request.version.install_id
        || request.policy.install_identity != request.version.install_id
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "lease_binding_mismatch",
            "lease does not bind the requested runtime and issued install",
        ));
    }
    if request.policy.stop_intent_revision != request.work.stop_intent_revision {
        return Err(refusal(
            ErrorCode::Forbidden,
            "stop_revision_mismatch",
            "the policy and work must bind the same stop revision",
        ));
    }
    if request.lease.owner_epoch != request.work.owner_epoch || request.lease.fencing_revision == 0
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "lease_fence_mismatch",
            "lease misses the work owner epoch or a live fence",
        ));
    }
    if request.lease.purpose != wefton_contracts::platform_policy_records::LeasePurpose::RunUse {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "lease_purpose_mismatch",
            "only a live RunUse lease starts a Windows runtime",
        ));
    }
    if request.version.artifact_identity.is_empty()
        || request.version.verification_record_ref.is_empty()
        || request.version.capability_record_ref.is_empty()
        || request.version.selected_version.is_empty()
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "unsigned_evidence",
            "issued version names no verified artifact, records and selected version",
        ));
    }
    let verified = match &request.version.integrity_evidence {
        wefton_contracts::platform_policy_records::IntegrityEvidence::PublishedVerified(
            evidence,
        ) => evidence.result && !evidence.evidence_ref.is_empty(),
        wefton_contracts::platform_policy_records::IntegrityEvidence::LocalWindowsVerified {
            executable_sha256,
        } => {
            // A locally verified executable carries no signed endpoint list. The restricted token
            // has no network boundary, so the only policy it can run under is the full network
            // the owner set for the project.
            use wefton_contracts::platform_policy_records::NetworkMode;
            !muse
                && request.runtime_id == "openai.codex"
                && request.policy.network.mode == NetworkMode::Full
                && request.policy.network.domain_policy_ref.is_none()
                && request.policy.network.native_cidr_policy_ref.is_none()
                && executable_sha256.len() == 64
                && executable_sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && request
                    .policy
                    .version_evidence
                    .as_ref()
                    .is_some_and(|evidence| evidence.binary_hash == *executable_sha256)
        }
        _ => false,
    };
    if !verified {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "unsigned_evidence",
            "unsigned compatibility evidence never starts a Windows runtime",
        ));
    }

    if request.lease.version_identity_ref != request.version.verification_record_ref
        || request
            .policy
            .version_evidence
            .as_ref()
            .is_some_and(|evidence| {
                evidence.runtime_id != request.runtime_id
                    || evidence.runtime_version != request.version.selected_version
                    || evidence.evidence_ref != request.version.verification_record_ref
                    || evidence.expires_at <= std::time::SystemTime::now()
            })
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "lease_binding_mismatch",
            "the selected version witness does not bind the lease and policy",
        ));
    }

    Ok(())
}

#[cfg(windows)]
pub(crate) fn verify_prepared_muse(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> Result<(), WeftonError> {
    let denied = || {
        refusal(
            ErrorCode::Forbidden,
            "muse_binding_mismatch",
            "the signed one-shot binding does not name the assigned review copy / 已簽署的單次執行綁定與指派的審查副本不符",
        )
    };
    let program = &request.version.canonical_executable_identity;
    if request.runtime_id != MUSE_RUNTIME_ID
        || request.mode != "one-shot"
        || request.profile_ref != "native-catalog:meta.muse:one-shot"
        || request.argv_template_ref != "native-catalog:meta.muse:one-shot:argv"
        || request.policy.role != "reviewer"
        || request.policy.work_access != "rw"
        || !request.policy.git_metadata_roots.is_empty()
        || request.policy.git_metadata_authority.is_some()
        || !request.policy.reference_roots.is_empty()
        || request.policy.sign_in_store_access_ref
            != format!("windows-muse:{}", request.lease.lease_id)
        || request.policy.version_evidence.is_none()
        || !env::absolute_windows_path(program)
        || !program.to_ascii_lowercase().ends_with(".exe")
        || file_stem_lower(program) == "node"
    {
        return Err(denied());
    }
    verify_launch_binding(request, true)?;
    check_reviewer_workspace(
        &request.policy.role,
        &request.policy.work_access,
        &request.policy.approved_root_identities,
        &request.policy.review_roots,
        None,
    )
    .map(|_| ())
}

fn signed_endpoint_ref(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
    posture: &PlanNetworkPosture,
) -> Result<Option<String>, WeftonError> {
    match posture {
        PlanNetworkPosture::ProxyOnly => {
            // The restricted-token launch starts no relay, so a full launch needs no endpoint
            // list; one that is present is still carried as the signed reference.
            if request.policy.network.native_cidr_policy_ref.is_some() {
                return Err(refusal(
                    ErrorCode::Forbidden,
                    "cidr_policy_unsupported",
                    "raw CIDR policy is not a signed catalog endpoint list",
                ));
            }
            Ok(request
                .policy
                .network
                .domain_policy_ref
                .as_deref()
                .filter(|endpoint| !endpoint.is_empty())
                .map(str::to_owned))
        }
        PlanNetworkPosture::Deny => Ok(None),
        PlanNetworkPosture::NoRestriction => Err(refusal(
            ErrorCode::Forbidden,
            "network_posture_unsealed",
            "unrestricted egress is never sealed on the Windows switch",
        )),
    }
}

pub fn build_mxc_plan(
    request: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> Result<MxcExecPlan, WeftonError> {
    let started = std::time::Instant::now();
    if request.policy.approved_root_identities.is_empty() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "the /work alias needs an approved root",
        ));
    }
    if request.deadline.remaining_ms == 0
        || request
            .deadline
            .absolute_not_after_utc
            .is_some_and(|deadline| deadline <= std::time::SystemTime::now())
    {
        return Err(launch_deadline("admission"));
    }
    match classify_windows_runtime(&request.runtime_id, &request.mode)? {
        ApprovedWindowsRuntime::MuseOneShot => {
            return Err(refusal(
                ErrorCode::Unsupported,
                "muse_uses_prepared_oneshot",
                "Windows Muse starts only through the prepared one-shot callback, never retained spawn",
            ));
        }
        ApprovedWindowsRuntime::CodexAppServer => {}
    }
    if request.policy.role == "reviewer" {
        if !request.policy.git_metadata_roots.is_empty()
            || request.policy.git_metadata_authority.is_some()
        {
            return Err(refusal(
                ErrorCode::Forbidden,
                "reviewer_git_denied",
                "the reviewer trusts no worker Git metadata or authority",
            ));
        }
        check_reviewer_workspace(
            &request.policy.role,
            &request.policy.work_access,
            &request.policy.approved_root_identities,
            &request.policy.review_roots,
            None,
        )?;
    }
    let profile = profile_name(&request.runtime_id, &request.mode)?;
    let (program, argv) = resolve_catalog_launch(request)?;
    let argv_line = quote_argv(&program, &argv);
    let posture = network_posture(&request.policy.network.mode)?;
    let signed_endpoint_ref = signed_endpoint_ref(request, &posture)?;
    let parent: BTreeMap<String, String> = BTreeMap::new();
    let env_block = filter_env(
        &parent,
        &request.policy.env_name_allowlist,
        &request.policy.secret_ref_names,
    );
    Ok(MxcExecPlan {
        profile_name: profile,
        capabilities: capability_list(),
        argv_line,
        env_block,
        secret_ref_names: request.policy.secret_ref_names.clone(),
        junctions: junction_plan(
            &request.policy.reference_roots,
            &request.policy.git_metadata_roots,
        ),
        network_posture: posture,
        proxy_required: signed_endpoint_ref.is_some(),
        signed_endpoint_ref,
        enforced_caps: order_caps(),
        compose_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
    })
}

#[path = "win_mxc_plan_env.rs"]
mod env;
#[path = "win_mxc_plan_login.rs"]
mod login;
#[path = "win_mxc_plan_one_shot.rs"]
mod one_shot;

pub use env::{
    CANONICAL_SYSTEM_NAMES, CODEX_HOME_NAME, CanonicalEnv, CanonicalEnvSpec, EnvValue,
    PROXY_ENV_NAMES, RuntimeCredential, canonical_runtime_env, check_proxy_url,
};
#[cfg(windows)]
pub(crate) use login::staged_codex_home;
pub use login::{
    STAGED_LOGIN_PREFIX, STAGED_LOGIN_TTL_MS, StagedWindowsLogin, WINDOWS_LOGIN_APPROVAL_FILE,
    WindowsLoginSelection, authorize_staged_windows_launch, host_now_ms, host_now_utc_secs,
    load_windows_approval, select_and_stage_codex_login, stage_windows_login,
    staged_key_from_access_ref, staged_windows_login_count, take_staged_windows_login,
};
#[cfg(windows)]
pub use login::{dir_identity_of, inspect_codex_login, reserve_windows_login_identity};
#[cfg(windows)]
pub(crate) use login::{select_codex_login, verify_staged_directory};
pub use one_shot::{CheckedMuseOneShot, MUSE_PROMPT_SLOT, MuseOneShotRequest, check_muse_oneshot};

fn last_segment(path: &str) -> &str {
    path.rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or("")
}

pub(crate) fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(code, message, &details, &held_value_registry())
}

#[cfg(test)]
#[path = "win_mxc_plan_tests.rs"]
mod plan_tests;
