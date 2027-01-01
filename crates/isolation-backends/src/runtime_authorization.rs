#![allow(clippy::result_large_err)]
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wefton_contracts::platform_policy_records::{PolicyDecisionResult, PolicyDecisionStatus};
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError, PlatformErrorClass};
#[rustfmt::skip]
use wefton_execution_ports::linux_launch_inputs::{AdmittedLinuxProfile, AuthorizedLinuxValues, LinuxAuthorizationPort, LinuxAuthorizedValues, LinuxBind, LinuxCredentialProjection, LinuxLaunchLease, LinuxMountAccess, VerifiedLinuxExecutable};
use crate::bwrap_launch::login;
use crate::runtime_owner_common::RuntimeCatalog;
use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
use wefton_feature_ports::isolation::{IsolationService, LaunchAuthorization, RetainedLaunchOwner};
use wefton_foundation::core_error::JsonValue;
use wefton_host_state::agent_codex::{AgentCodexLease, AgentCodexOwner};
use wefton_state_ports::filesystem::{EntryKind, FilesystemPort, PinnedEntry};

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthorizationRow {
    sign_in_none: bool,
    whole_home: bool,
    destination: PathBuf,
    credential_file: String,
    link_target: PathBuf,
    credential_read_only: bool,
    secret_env_from: Vec<(String, String)>,
}

#[rustfmt::skip]
pub struct RuntimeAuthorizationOwner { authorization: Authorization, agents: Arc<AgentCodexOwner>, filesystem: Arc<dyn FilesystemPort>, catalog: Arc<dyn RuntimeCatalog>, runtime_id: String, mode: String, row: AuthorizationRow, host_home: Option<PathBuf>, person_vars: login::PersonVars, manifest: Option<wefton_transports::acp_manifest::AcpManifest>, identity: Option<wefton_execution_ports::git_identity::GitIdentity> }
struct Admission {
    seeded: Option<crate::login_holder::SeededLogin>,
    turn_lock: Option<std::fs::File>,
    codex_fresh: Option<crate::codex_renew::CodexFresh>,
    request: BackendSpawnRequest,
    scope: LaunchScope,
    values: LinuxAuthorizedValues,
    agents: AgentCodexLease,
    work: Box<dyn PinnedEntry>,
    scratch: Option<Box<dyn PinnedEntry>>,
    auth: Option<(Box<dyn PinnedEntry>, PathBuf)>,
    row: AuthorizationRow,
    host_home: Option<PathBuf>,
    person_vars: login::PersonVars,
    host_login_pins: Vec<Box<dyn PinnedEntry>>,
    authorization: Authorization,
    manifest: Option<wefton_transports::acp_manifest::AcpManifest>,
}
#[derive(Clone)]
enum Authorization {
    Legacy(Arc<dyn LaunchAuthorization>),
    Retained(Arc<dyn IsolationService>, Arc<dyn RetainedLaunchOwner>),
}
impl Authorization {
    fn decided(&self, r: &BackendSpawnRequest) -> bool {
        match self {
            Self::Legacy(service) => service.authorize(&r.policy),
            Self::Retained(service, owner) => service.authorize_launch_retained(r, owner.as_ref()),
        }
        .is_ok_and(|decision| decided(r, &decision))
    }
}
/// Name a failed authorization decision with a machine-safe token. A retained
/// launch whose current run lease is gone names the missing lease so the
/// retry loop can re-grant instead of failing; every other shape stays a
/// plain decision failure. Only known reason tokens pass through so the
/// value always survives redaction and rendering.
fn retained_step(authorization: &Authorization, r: &BackendSpawnRequest) -> String {
    let Authorization::Retained(service, owner) = authorization else {
        return "acquire_decision".into();
    };
    let reason = service
        .authorize_launch_retained(r, owner.as_ref())
        .err()
        .and_then(|error| error.details.get("reason").cloned())
        .and_then(|value| match value {
            JsonValue::String(text) => Some(text),
            _ => None,
        });
    match reason.as_deref() {
        Some("native_run_lease_missing") => "retained_run_lease_missing".into(),
        Some("native_run_lease_unconfirmed") => "retained_run_lease_unconfirmed".into(),
        _ => "acquire_decision".into(),
    }
}
fn fail(r: &BackendSpawnRequest, reason: &str) -> PlatformError {
    crate::runtime_owner_common::error(r, PlatformErrorClass::Unconfirmed, reason)
}

/// Seed the seat and convert its refusal at the authorization boundary.
pub fn seed_login(
    request: &BackendSpawnRequest,
    data: &Path,
    state: &Path,
) -> Result<Option<crate::login_holder::SeededLogin>, PlatformError> {
    crate::login_holder::seed_for_turn(
        data,
        state,
        data,
        &request.runtime_id,
        &request.work.agent_id,
    )
    .map_err(|reason| login_refusal(request, &reason))
}

/// Login failures sometimes carry context after the code. Keep only
/// structured holder metadata. In particular a rights error can include
/// a local path and a suggested shell command after the colon.
fn login_refusal(request: &BackendSpawnRequest, reason: &str) -> PlatformError {
    let code = reason
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .trim_end_matches(':');
    let mut refusal = fail(request, code);
    if code == crate::login_holder::IN_USE
        && let Some(rest) = reason.strip_prefix("linux_login_lock_busy holder=")
        && let Some((holder, since)) = rest.split_once(" since=")
        && (1..=64).contains(&holder.len())
        && holder
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && since.len() <= 20
        && since.parse::<u64>().is_ok()
    {
        for (key, value) in [("holder", holder), ("since", since)] {
            refusal
                .message_args
                .insert(key.into(), JsonValue::String(value.into()));
        }
    }
    refusal
}

#[rustfmt::skip]
fn decided(r: &BackendSpawnRequest, d: &PolicyDecisionResult) -> bool {
    d.status == PolicyDecisionStatus::Authorized && d.scope == r.scope && d.request_id == r.policy.request_id && d.effective_policy_revision == r.policy.policy_revision
}
#[rustfmt::skip]
fn scope(r: &BackendSpawnRequest) -> Option<LaunchScope> {
    Some(LaunchScope { project_id: r.work.project_id.clone(), agent_id: r.work.agent_id.clone(), session_id: r.work.session_id.clone(), mode: match r.policy.work_access.as_str() { "rw" => RuntimeWriteAccess::Write, "ro" => RuntimeWriteAccess::Read, _ => return None } })
}
fn env_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_'))
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn string_field(row: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}
fn authorization_row(row: &JsonValue, runtime_id: &str, mode: &str) -> Option<AuthorizationRow> {
    let JsonValue::Object(row) = row else {
        return None;
    };
    if string_field(row, "runtime_id").as_deref() != Some(runtime_id)
        || string_field(row, "mode").as_deref() != Some(mode)
    {
        return None;
    }
    let access = string_field(row, "sign_in_access")?;
    let mut secret_env_from = Vec::new();
    if let Some(map) = row.get("secret_env_from") {
        let JsonValue::Object(map) = map else {
            return None;
        };
        for (host, guest) in map {
            let JsonValue::String(guest) = guest else {
                return None;
            };
            if !env_name(host) || !env_name(guest) {
                return None;
            }
            secret_env_from.push((host.clone(), guest.clone()));
        }
    }
    if access == "none" {
        if row.contains_key("sign_in") {
            return None;
        }
        return Some(AuthorizationRow {
            sign_in_none: true,
            whole_home: false,
            destination: PathBuf::new(),
            credential_file: String::new(),
            link_target: PathBuf::new(),
            credential_read_only: true,
            secret_env_from,
        });
    }
    if access != "designated-store" {
        return None;
    }
    let JsonValue::Object(sign_in) = row.get("sign_in")? else {
        return None;
    };
    let destination = string_field(sign_in, "destination")?;
    if !destination.starts_with('/') {
        return None;
    }
    let credential_read_only = match string_field(sign_in, "access").as_deref() {
        Some("read-only") => true,
        Some("read-write") => false,
        _ => return None,
    };

    let (whole_home, credential_file, link_target) =
        match (sign_in.get("state_link"), sign_in.get("link_target")) {
            (None, None) => (true, String::new(), PathBuf::new()),
            (Some(JsonValue::String(state_link)), Some(JsonValue::String(link_target))) => {
                let credential_file = match Path::new(state_link)
                    .file_name()
                    .and_then(|name| name.to_str())
                {
                    Some(name) if !name.is_empty() && name != "." && name != ".." => {
                        name.to_string()
                    }
                    _ => return None,
                };
                if Path::new(link_target)
                    .file_name()
                    .and_then(|name| name.to_str())
                    != Some(credential_file.as_str())
                {
                    return None;
                }
                (false, credential_file, PathBuf::from(link_target))
            }
            _ => return None,
        };
    Some(AuthorizationRow {
        sign_in_none: false,
        whole_home,
        destination: PathBuf::from(destination),
        credential_file,
        link_target,
        credential_read_only,
        secret_env_from,
    })
}
fn select_row(
    catalog: &dyn RuntimeCatalog,
    runtime_id: &str,
    mode: &str,
) -> Option<AuthorizationRow> {
    let rows = catalog.profiles().ok()?;
    let mut selected = rows
        .iter()
        .filter_map(|row| authorization_row(row, runtime_id, mode));
    let row = selected.next()?;
    if selected.next().is_some() {
        return None;
    }
    Some(row)
}
#[rustfmt::skip]
impl RuntimeAuthorizationOwner {
    pub fn new(authorization: Arc<dyn LaunchAuthorization>, agents: Arc<AgentCodexOwner>, filesystem: Arc<dyn FilesystemPort>, catalog: Arc<dyn RuntimeCatalog>, runtime_id: String, mode: String) -> Option<Self> {
        let row = select_row(catalog.as_ref(), &runtime_id, &mode)?;
        Some(Self { authorization: Authorization::Legacy(authorization), agents, filesystem, catalog, runtime_id, mode, row, host_home: None, person_vars: login::PersonVars::none(), manifest: None, identity: None })
    }
    pub fn new_retained(authorization: Arc<dyn IsolationService>, owner: Arc<dyn RetainedLaunchOwner>, agents: Arc<AgentCodexOwner>, filesystem: Arc<dyn FilesystemPort>, catalog: Arc<dyn RuntimeCatalog>, runtime_id: String, mode: String) -> Option<Self> {
        let row = select_row(catalog.as_ref(), &runtime_id, &mode)?;
        Some(Self { authorization: Authorization::Retained(authorization, owner), agents, filesystem, catalog, runtime_id, mode, row, host_home: None, person_vars: login::PersonVars::none(), manifest: None, identity: None })
    }
    /// Who the commits of every launch of this owner are by. Without it, the
    /// wefton identity that names the agent.
    pub fn with_git_identity(mut self, identity: wefton_execution_ports::git_identity::GitIdentity) -> Self {
        self.identity = Some(identity);
        self
    }
    /// The git environment of the identity handed over (observed by tests).
    pub fn added_environment(&self) -> BTreeMap<String, String> {
        self.identity.as_ref().map(wefton_execution_ports::git_identity::launch_env).unwrap_or_default()
    }
    #[allow(missing_docs)]
    pub fn with_host_login(mut self, home: PathBuf) -> Self {
        self.host_home = Some(home);
        self
    }
    /// The person's folder variables for login lookup: a vendor sign-in
    /// under them is found for the turn as by the person's own commands.
    /// A chosen failover account passes [`login::PersonVars::none`], so
    /// nothing ambient is mixed into its login.
    pub fn with_person_vars(mut self, vars: login::PersonVars) -> Self {
        self.person_vars = vars;
        self
    }
    /// Carry the admitted manifest so its declared login dir
    /// reaches construction and revalidation (never the static table).
    pub fn with_manifest(mut self, manifest: wefton_transports::acp_manifest::AcpManifest) -> Self {
        self.manifest = Some(manifest);
        self
    }
}
fn credential_is_private(path: &Path, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_file()
            && meta.uid() == uid
            && meta.nlink() == 1
            && meta.len() > 0
            && meta.mode() & 0o7777 == 0o600
    })
}

fn credential_mountpoint(path: &Path, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && meta.uid() == uid && meta.nlink() == 1 && meta.len() == 0,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

#[rustfmt::skip]
impl LinuxAuthorizationPort for RuntimeAuthorizationOwner {
    fn acquire_authorized_values(&self, r: &BackendSpawnRequest, profile: &dyn AdmittedLinuxProfile, executable: &dyn VerifiedLinuxExecutable) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        use std::os::unix::fs::MetadataExt;
        if !crate::runtime_owner_common::deadline(r) { return Err(crate::runtime_owner_common::error(r, PlatformErrorClass::Deadline, "linux_authorization_deadline")); }
        profile.revalidate(r)?; executable.revalidate(r)?;
        // Name the failing check so the refusal tells which invariant broke
        // instead of only the reason code. Values stay machine-safe so they
        // survive the user-visible suffix renderer.
        let unconfirmed = |step: &str| {
            let mut error = fail(r, "linux_authorization_unconfirmed");
            error
                .message_args
                .insert("unconfirmed_step".into(), JsonValue::String(step.into()));
            error
        };
        if r.runtime_id != self.runtime_id || r.mode != self.mode { return Err(unconfirmed("acquire_runtime")); }
        let row = select_row(self.catalog.as_ref(), &self.runtime_id, &self.mode).filter(|current| current == &self.row).ok_or_else(|| unconfirmed("acquire_row"))?;
        if !self.authorization.decided(r) { return Err(unconfirmed(&retained_step(&self.authorization, r))); }
        if r.policy.state_identity.is_empty() || r.policy.actor_ref.is_empty() { return Err(unconfirmed("acquire_identity")); }
        if self.host_home.is_none() && !row.sign_in_none && r.policy.sign_in_store_access_ref.is_empty() { return Err(unconfirmed("acquire_signin")); }
        if r.runtime_id == "google.agy" && self.host_home.is_none() { return Err(fail(r, "linux_login_path_unconfirmed")); }
        let scope = scope(r).ok_or_else(|| fail(r, "linux_work_access_unconfirmed"))?;
        let work = PathBuf::from(r.policy.approved_root_identities.first().ok_or_else(|| fail(r, "linux_work_unconfirmed"))?);
        let pin = self.filesystem.checked_path(&work, false).map_err(|_| fail(r, "linux_work_unconfirmed"))?;
        if !work.is_absolute() || pin.check().is_err() || !matches!(pin.identity().map(|i| i.kind), Some(EntryKind::Directory)) { return Err(fail(r, "linux_work_unconfirmed")); }
        let destination = profile.values().state_destination.clone();
        if self.host_home.is_none() && destination != std::path::Path::new("/var/lib/wefton-state") { return Err(fail(r, "linux_profile_unconfirmed")); }
        let root = self.filesystem.bound_data_root().map_err(|_| fail(r, "agent_codex_scope_mismatch"))?;
        if root != std::path::Path::new(&r.scope.data_dir_identity) || self.agents.data_root() != root || r.scope.user_identity != format!("uid:{}", std::fs::metadata(&root).map_err(|_| fail(r, "agent_codex_scope_mismatch"))?.uid()) { return Err(fail(r, "agent_codex_scope_mismatch")); }
        let agents = self.agents.acquire(&scope).map_err(|_| fail(r, "agent_codex_unconfirmed"))?;
        let path = agents.path();
        let uid = std::fs::metadata(path).map_err(|_| fail(r, "agent_codex_unconfirmed"))?.uid();
        if path.ancestors().nth(3) != Some(std::path::Path::new(&r.scope.data_dir_identity)) || r.scope.user_identity != format!("uid:{uid}") || self.filesystem.bound_data_root().ok().as_deref() != Some(std::path::Path::new(&r.scope.data_dir_identity)) { return Err(fail(r, "agent_codex_scope_mismatch")); }
        let mut mounts = vec![LinuxBind { source_identity: r.policy.state_identity.clone(), source: path.to_path_buf(), destination: destination.clone(), access: LinuxMountAccess::ReadWrite }];
        if Path::new(&r.policy.state_identity) != path {
            return Err(fail(r, "agent_codex_scope_mismatch"));
        }
        let scratch = if r.policy.role == "reviewer" {
            let [copy, scratch] = r.policy.review_roots.as_slice() else {
                return Err(fail(r, "retained_review_copy_unconfirmed"));
            };
            let scratch = PathBuf::from(scratch);
            if Path::new(copy) != work || !scratch.is_absolute() || scratch == work {
                return Err(fail(r, "retained_review_copy_unconfirmed"));
            }
            let pinned = self.filesystem.checked_path(&scratch, false)
                .map_err(|_| fail(r, "retained_review_copy_unconfirmed"))?;
            if pinned.check().is_err() || pinned.check_parents().is_err()
                || !matches!(pinned.identity().map(|i| i.kind), Some(EntryKind::Directory))
            {
                return Err(fail(r, "retained_review_copy_unconfirmed"));
            }
            mounts.push(LinuxBind {
                source_identity: scratch.to_string_lossy().into_owned(),
                source: scratch,
                destination: "/tmp".into(),
                access: LinuxMountAccess::ReadWrite,
            });
            Some(pinned)
        } else {
            None
        };
        let mut runtime_environment = BTreeMap::new();
        runtime_environment.insert(profile.values().state_home_env.clone(), destination.to_string_lossy().into_owned());
        for (_, guest) in &row.secret_env_from {
            runtime_environment.insert(guest.clone(), String::new());
        }
        // Who commits is the host's to say. Laid over the environment last, so
        // no profile or manifest value can undo it, and git prefers these
        // variables over any config file the agent may have written.
        let identity = self.identity.clone().unwrap_or_else(|| {
            wefton_execution_ports::git_identity::wefton_identity(&r.work.agent_id)
        });
        let identity = wefton_execution_ports::git_identity::launch_env(&identity);
        let with_identity = |mut env: BTreeMap<String, String>| {
            env.extend(identity.clone());
            env
        };
        if let Some(home) = &self.host_home {
            let data = Path::new(&r.scope.data_dir_identity);
            let login_uid = login::uid();
            if uid != login_uid {
                return Err(fail(r, "linux_login_uid_mismatch"));
            }
            if login::RUNTIMES.iter().flat_map(|runtime| login::login_targets(runtime, home, &self.person_vars, data)).any(|target| {
                target.starts_with(&work) || work.starts_with(&target)
            }) {
                return Err(fail(r, "linux_login_work_overlap"));
            }
            let isolated_login = r.mode == "acp" && self.manifest.as_ref().is_some_and(|m| m.login.linux_dir.is_some());
            let canonical = wefton_contracts::runtime_list::aliases::canonical_runtime_id(&r.runtime_id);
            if !isolated_login && crate::login_holder::check_rights(data, &canonical).is_err() {
                // A concurrent outside renewal replaces the holder file
                // between open and judgement (a default ACL ignores the
                // renewing child's umask). Good at the
                // first look: go on, the seed checks again under the
                // lock. Bad at the first look: judge only under the
                // shared vendor lock, after a fresh open and stat; the
                // guard drops before ensure_fresh/seed take their own
                // (one process never holds two flocks on one file).
                // Past the bounded wait the verdict is busy, never bad
                // rights: without the lock no rights verdict is given.
                // SharedReadOnly has no renewal writer, so its check
                // stays immediate.
                if crate::login_holder::seat_mode(&canonical)
                    == Some(crate::login_holder::SeatMode::SharedReadOnly)
                {
                    return Err(fail(r, crate::login_holder::BAD_RIGHTS));
                }
                match crate::login_holder::lock_holder(
                    data,
                    &canonical,
                    false,
                    crate::login_holder::COPY_WAIT,
                    crate::login_holder::LockCaller::Turn,
                ) {
                    Ok(_recheck) => {
                        crate::login_holder::check_rights(data, &canonical)
                            .map_err(|_| fail(r, crate::login_holder::BAD_RIGHTS))?;
                    }
                    Err(busy) => return Err(login_refusal(r, &busy)),
                }
            }
            if !isolated_login && canonical.as_str() == "meta.muse"
                && !wefton_execution_ports::person_login::wefton_login_primary_file("meta.muse", data)
                    .is_some_and(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
            {
                return Err(fail(
                    r,
                    wefton_contracts::project_autorun::REFUSED_MUSE_LOGIN,
                ));
            }
            let host_binds = if isolated_login {
                login::binds_for_manifest(&r.runtime_id, home, login_uid, self.manifest.as_ref(), Some(data), &self.person_vars)
            } else {
                login::declared_binds_for_data(&r.runtime_id, data, &destination, login_uid)
            }
                .map_err(|reason| fail(r, reason))?;
            if !host_binds.iter().all(|bind| {
                if isolated_login {
                    login::is_bind(bind)
                } else {
                    login::is_declared_for_data(bind, &r.runtime_id, data, &destination)
                }
            }) {
                return Err(fail(r, "linux_login_path_unconfirmed"));
            }
            // Bubblewrap resolves nested mount destinations through the
            // writable state bind. Walk them before giving it any paths.
            if r.runtime_id.starts_with("unverified.") {
                for bind in &host_binds {
                    if let Ok(relative) = bind.destination.strip_prefix(&destination) {
                        agents.prepare_community_login(relative).map_err(|_| {
                            let mut error = fail(r, "community_login_mount_invalid");
                            error.message_args.insert(
                                "directory".into(),
                                JsonValue::String(wefton_foundation::redact::scrub_secrets(
                                    &relative.display().to_string(),
                                    &wefton_foundation::redact::held_value_registry(),
                                )),
                            );
                            error
                        })?;
                    }
                }
            }
            let mut host_login_pins = Vec::new();
            if r.runtime_id == "google.agy" {
                let directory = login::antigravity_dir(data).map_err(|reason| fail(r, reason))?;
                host_login_pins.push(self.filesystem.checked_path(&directory, false)
                    .map_err(|_| fail(r, "linux_login_path_unconfirmed"))?);
            }
            for bind in &host_binds {
                let pinned = self.filesystem.checked_path(&bind.source, false)
                    .map_err(|_| fail(r, "linux_login_path_unconfirmed"))?;
                host_login_pins.push(pinned);
            }
            if r.mode == "acp" {
                self.manifest.as_ref()
                    .ok_or_else(|| fail(r, "linux_profile_unconfirmed"))?;
                if isolated_login && host_binds.iter().any(|bind| bind.source.starts_with(&work) || work.starts_with(&bind.source)) {
                    return Err(fail(r, "linux_login_work_overlap"));
                }
                let child=&profile.values().env_fixes;
                wefton_contracts::child_env::validate_child_env(child)
                    .map_err(|_| fail(r, "linux_profile_unconfirmed"))?;
                if child.values().any(|value|value.contains('{')) {
                    return Err(fail(r,"acp_manifest_placeholder_unresolved"));
                }
                runtime_environment.extend(child.clone());
            }
            if !isolated_login {
                runtime_environment.extend(login::environment_with_xdg(&r.runtime_id, home, &self.person_vars));
            }
            if r.runtime_id == "openai.codex" {
                let state_dir = destination.to_string_lossy().into_owned();
                runtime_environment.insert("HOME".into(), state_dir.clone());
                runtime_environment.insert("CODEX_HOME".into(), state_dir);
            }
            if r.runtime_id == "google.agy" {
                runtime_environment.extend(login::environment(&r.runtime_id, &destination));
                for (key,dir) in [("XDG_CACHE_HOME",".cache"),("XDG_STATE_HOME",".local/state"),("XDG_CONFIG_HOME",".config")] {
                    runtime_environment.insert(key.into(),destination.join(dir).to_string_lossy().into_owned());
                }
            }
            if r.runtime_id == "meta.muse" {
                // The seat's own home and config: its Muse reads the
                // one live holder folder at `.config/muse`,
                // nothing else of the store.
                runtime_environment.insert("HOME".into(), destination.to_string_lossy().into_owned());
                runtime_environment.insert("XDG_CONFIG_HOME".into(), destination.join(".config").to_string_lossy().into_owned());
                runtime_environment.insert("XDG_DATA_HOME".into(), destination.join(".local/share").to_string_lossy().into_owned());
            }
            runtime_environment.extend(wefton_contracts::runtime_start::no_update_env(&r.runtime_id));
            if r.runtime_id == "github.copilot" {
                runtime_environment.insert("HOME".into(), destination.to_string_lossy().into_owned());
                runtime_environment.insert(
                    "COPILOT_HOME".into(),
                    destination.join(".copilot").to_string_lossy().into_owned(),
                );
            }
            if r.runtime_id == "xai.grok" {
                // The session's own home: only auth.json is bound in
                // from the user's folder, by name. Conversations,
                // settings, hooks and the unpacked runtime all live in
                // agent state, never in the user's folder.
                runtime_environment.insert("HOME".into(), destination.to_string_lossy().into_owned());
                runtime_environment.insert(
                    "GROK_HOME".into(),
                    destination.join(".grok").to_string_lossy().into_owned(),
                );
            }
            mounts.extend(host_binds);
            if r.mode == "acp" {
                // The prepared self-unpacked payload, bind-mounted
                // read-only over the program's own path so no agent can
                // change what the next agent runs. What is prepared is
                // the runtime's own program (the first installation
                // mount), run as the session will run it: preparing the
                // bubblewrap wrapper would unpack nothing and wrongly
                // mark the version empty.
                let data_dir = Path::new(&r.scope.data_dir_identity);
                let binary = executable
                    .values()
                    .installation_mounts
                    .first()
                    .map(|bind| bind.source.clone());
                // The binary's identity is its sha256: the executable's
                // own (verified at admission), falling back to the
                // request evidence revalidation just confirmed. Without
                // an identity (fixtures) there is nothing safe to
                // cache, so preparation is skipped.
                let identity = executable.binary_hash().map(str::to_owned).or_else(|| {
                    r.policy
                        .version_evidence
                        .as_ref()
                        .map(|evidence| evidence.binary_hash.clone())
                });
                if let (Some(binary), Some(identity)) = (binary, identity) {
                    match crate::runtime_prepared::ensure_prepared(
                        data_dir,
                        &r.runtime_id,
                        &r.version.selected_version,
                        &identity,
                        &binary,
                        &executable.values().bubblewrap_host_executable,
                    ) {
                        Ok(crate::runtime_prepared::PrepareOutcome::Ready(prepared)) => {
                            // Every payload hangs under the session's
                            // own home, over the program's own path.
                            let bind = LinuxBind {
                                source_identity: prepared.source.to_string_lossy().into_owned(),
                                destination: destination.join(&prepared.guest_suffix),
                                source: prepared.source,
                                access: LinuxMountAccess::ReadOnly,
                            };
                            // The maker and the argv check share the one
                            // read-only-store rule: a made bind that the
                            // check would refuse fails the launch here.
                            if !login::read_only_store_bind(r, data_dir, &bind) {
                                return Err(fail(r, "prepared_store_unconfirmed"));
                            }
                            mounts.push(bind);
                        }
                        Ok(_) => {}
                        Err(error) => return Err(fail(r, error.reason)),
                    }
                }
            }
            let values = LinuxAuthorizedValues { host_cwd: work, runtime_cwd: "/work".into(), state_identity: r.policy.state_identity.clone(), mounts, credential: LinuxCredentialProjection { store_access_ref: String::new(), destination: home.clone(), state_link: PathBuf::new(), link_target: PathBuf::new() }, launcher_environment: Default::default(), runtime_environment: with_identity(runtime_environment) };
            let mut guard = Admission { request: r.clone(), scope, values, agents, work: pin, scratch, auth: None, row: row.clone(), host_home: Some(home.clone()), person_vars: self.person_vars.clone(), host_login_pins, authorization: self.authorization.clone(), manifest: self.manifest.clone(), seeded: None, turn_lock: None, codex_fresh: None };
            guard.clear_state(r)?; guard.revalidate(r)?;
            // Outside renewal before seeding for Codex (`StrippedCopy`).
            if crate::login_holder::is_stripped_copy(&canonical) {
                let _ = crate::codex_renew::ensure_fresh(data);
            }
            // One unified holder seed/loan/lock call for all five built-ins.
            if crate::login_holder::uses_seat_copies(&r.runtime_id) {
                let state = guard.agents.path().strip_prefix(data).map_err(|_| fail(r, "agent_codex_scope_mismatch"))?;
                guard.seeded = seed_login(r, data, state)?;
            } else {
                guard.turn_lock = crate::login_holder::lock_for_turn(data, &r.runtime_id)
                    .map_err(|reason| login_refusal(r, &reason))?;
            }
            // Mid-turn renewal thread for Codex (`StrippedCopy`), pushing
            // renewed stripped copies into the running seat from outside.
            if crate::login_holder::is_stripped_copy(&canonical) {
                let every = std::env::var("WEFTON_LOGINRENEW_FRESH_SECS")
                    .ok()
                    .and_then(|text| text.parse::<u64>().ok())
                    .filter(|secs| (1..=3600).contains(secs))
                    .map(std::time::Duration::from_secs);
                let state = guard.agents.path().strip_prefix(data).map_err(|_| fail(r, "agent_codex_scope_mismatch"))?;
                let seat = crate::codex_renew::SeatIds {
                    root: data.to_path_buf(),
                    home_in_root: state.to_path_buf(),
                    data_dir: data.to_path_buf(),
                    runtime: canonical.to_string(),
                };
                guard.codex_fresh = Some(crate::codex_renew::CodexFresh::start_for_seat(data, every, Some(seat)));
            }
            return Ok(Box::new(guard));
        }
        if r.runtime_id == "pi.pi" {
            // pi reads its turn config (models.json) from PI_CODING_AGENT_DIR
            // (set above) and must never see the person's home: HOME points
            // at the same private state dir, and the three switches keep pi
            // offline (the relay socket is the only way out), un-updated
            // (the binary is pinned) and silent (no telemetry).
            let state_dir = destination.to_string_lossy().into_owned();
            runtime_environment.insert("HOME".into(), state_dir);
            runtime_environment.insert("PI_OFFLINE".into(), "1".into());
            runtime_environment.insert("PI_SKIP_VERSION_CHECK".into(), "1".into());
            runtime_environment.insert("PI_TELEMETRY".into(), "0".into());
        }
        if row.sign_in_none {
            let values = LinuxAuthorizedValues { host_cwd: work, runtime_cwd: "/work".into(), state_identity: r.policy.state_identity.clone(), mounts, credential: LinuxCredentialProjection { store_access_ref: String::new(), destination: destination.clone(), state_link: PathBuf::new(), link_target: PathBuf::new() }, launcher_environment: Default::default(), runtime_environment: with_identity(runtime_environment) };
            let guard = Admission { request: r.clone(), scope, values, agents, work: pin, scratch, auth: None, row: row.clone(), host_home: None, person_vars: login::PersonVars::none(), host_login_pins: Vec::new(), authorization: self.authorization.clone(), manifest: self.manifest.clone(), seeded: None, turn_lock: None, codex_fresh: None };
            guard.clear_state(r)?; guard.revalidate(r)?; return Ok(Box::new(guard));
        }
        if row.whole_home {


            let source = PathBuf::from(&r.policy.sign_in_store_access_ref);
            if !crate::runtime_owner_common::credential_in_logins(&root, &source) { return Err(fail(r, "agent_credential_outside_logins")); }
            if !source.is_absolute() || source.starts_with(&work) { return Err(fail(r, "agent_credential_unconfirmed")); }
            let store = self.filesystem.checked_path(&source, false).map_err(|_| fail(r, "agent_credential_unconfirmed"))?;
            if store.check().is_err() || store.check_parents().is_err() || !matches!(store.identity().map(|i| i.kind), Some(EntryKind::Directory)) { return Err(fail(r, "agent_credential_unconfirmed")); }
            let access = if row.credential_read_only { LinuxMountAccess::ReadOnly } else { LinuxMountAccess::ReadWrite };
            mounts.push(LinuxBind { source_identity: r.policy.sign_in_store_access_ref.clone(), source: source.clone(), destination: row.destination.clone(), access });
            runtime_environment.insert(profile.values().state_home_env.clone(), row.destination.to_string_lossy().into_owned());
            let values = LinuxAuthorizedValues { host_cwd: work, runtime_cwd: "/work".into(), state_identity: r.policy.state_identity.clone(), mounts, credential: LinuxCredentialProjection { store_access_ref: r.policy.sign_in_store_access_ref.clone(), destination: row.destination.clone(), state_link: PathBuf::new(), link_target: PathBuf::new() }, launcher_environment: Default::default(), runtime_environment: with_identity(runtime_environment) };
            let guard = Admission { request: r.clone(), scope, values, agents, work: pin, scratch, auth: Some((store, source)), row: row.clone(), host_home: None, person_vars: login::PersonVars::none(), host_login_pins: Vec::new(), authorization: self.authorization.clone(), manifest: self.manifest.clone(), seeded: None, turn_lock: None, codex_fresh: None };
            guard.clear_state(r)?; guard.revalidate(r)?; return Ok(Box::new(guard));
        }
        let source = PathBuf::from(&r.policy.sign_in_store_access_ref);
        if !crate::runtime_owner_common::credential_in_logins(&root, &source) { return Err(fail(r, "agent_credential_outside_logins")); }
        let state_link = path.join(&row.credential_file);
        if !source.is_absolute() || source.starts_with(&work) || !credential_is_private(&source, uid) {
            return Err(fail(r, "agent_credential_unconfirmed"));
        }
        let auth_file = self.filesystem.checked_path(&source, false).map_err(|_| fail(r, "agent_credential_unconfirmed"))?;
        if auth_file.check().is_err() || auth_file.check_parents().is_err() || !matches!(auth_file.identity().map(|i| i.kind), Some(EntryKind::File)) {
            return Err(fail(r, "agent_credential_unconfirmed"));
        }
        if source != state_link && (source.starts_with(path) || !credential_mountpoint(&state_link, uid)) {
            return Err(fail(r, "agent_credential_mountpoint_unconfirmed"));
        }
        let auth_target = destination.join(&row.credential_file);
        let access = if row.credential_read_only { LinuxMountAccess::ReadOnly } else { LinuxMountAccess::ReadWrite };
        mounts.push(LinuxBind { source_identity: r.policy.sign_in_store_access_ref.clone(), source: source.clone(), destination: auth_target.clone(), access });
        let values = LinuxAuthorizedValues { host_cwd: work, runtime_cwd: "/work".into(), state_identity: r.policy.state_identity.clone(), mounts, credential: LinuxCredentialProjection { store_access_ref: r.policy.sign_in_store_access_ref.clone(), destination: destination.clone(), state_link: auth_target.clone(), link_target: auth_target }, launcher_environment: Default::default(), runtime_environment: with_identity(runtime_environment) };
        let guard = Admission { request: r.clone(), scope, values, agents, work: pin, scratch, auth: Some((auth_file, source)), row: row.clone(), host_home: None, person_vars: login::PersonVars::none(), host_login_pins: Vec::new(), authorization: self.authorization.clone(), manifest: self.manifest.clone(), seeded: None, turn_lock: None, codex_fresh: None };
        guard.clear_state(r)?; guard.revalidate(r)?; Ok(Box::new(guard))
    }
}
#[rustfmt::skip]
impl Admission {
    /// A community state folder keeps nothing across turns but this launch's
    /// own mount points; every other folder was cleared when it was taken.
    fn clear_state(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> {
        if !r.runtime_id.starts_with("unverified.") { return Ok(()); }
        let Some(state) = self.values.mounts.first().map(|bind| bind.destination.clone()) else { return Err(fail(r, "agent_codex_unconfirmed")); };
        let mounts: Vec<PathBuf> = self.values.mounts.iter().skip(1)
            .filter_map(|bind| bind.destination.strip_prefix(&state).ok().map(Path::to_path_buf))
            .collect();
        self.agents.scrub(&mounts).map_err(|_| fail(r, "agent_codex_unconfirmed"))
    }
    fn auth_stable(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        if let Some(home) = &self.host_home {
            let destination = self
                .values
                .mounts
                .first()
                .map(|bind| bind.destination.as_path())
                .unwrap_or_else(|| Path::new("/var/lib/wefton-state"));
            let isolated = self.request.mode == "acp" && self.manifest.as_ref().is_some_and(|m| m.login.linux_dir.is_some());
            let data = Path::new(&self.request.scope.data_dir_identity);
            let current = if isolated {
                login::binds_for_manifest(&self.request.runtime_id, home, login::uid(), self.manifest.as_ref(), Some(data), &self.person_vars)
            } else { login::declared_binds_for_data(&self.request.runtime_id, data, destination, login::uid()) };
            // A prepared payload bind trails the host
            // binds; skip it by its store source before comparing.
            let store = Path::new(&self.request.scope.data_dir_identity).join("prepared-runtimes");
            let held: Vec<_> = self.values.mounts.iter().rev()
                .skip_while(|bind| bind.source.starts_with(&store) && matches!(bind.access, LinuxMountAccess::ReadOnly))
                .collect();
            return current.is_ok_and(|binds| {
                binds.len() + usize::from(self.request.runtime_id == "google.agy") == self.host_login_pins.len()
                    && held.iter().zip(binds.iter().rev())
                        .all(|(held, current)| held.source == current.source && held.destination == current.destination)
            })
                && self.host_login_pins.iter().all(|pin| pin.check().is_ok() && pin.check_parents().is_ok());
        }
        let state_link = self.agents.path().join(&self.row.credential_file);
        let Ok(state) = std::fs::metadata(self.agents.path()) else { return false; };
        let Some((auth_file, auth_source)) = self.auth.as_ref() else { return self.row.sign_in_none; };
        if self.row.whole_home {
            return crate::runtime_owner_common::credential_in_logins(Path::new(&self.request.scope.data_dir_identity), auth_source)
                && auth_file.check_parents().is_ok()
                && auth_file.check().is_ok()
                && matches!(auth_file.identity().map(|identity| identity.kind), Some(EntryKind::Directory))
                && format!("uid:{}", state.uid()) == self.request.scope.user_identity;
        }
        crate::runtime_owner_common::credential_in_logins(Path::new(&self.request.scope.data_dir_identity), auth_source)
            && credential_is_private(auth_source, state.uid())
            && format!("uid:{}", state.uid()) == self.request.scope.user_identity
            && auth_file.check_parents().is_ok()
            && auth_file.check().is_ok()
            && (*auth_source == state_link
                || credential_mountpoint(&state_link, state.uid()))
    }
}
impl LinuxLaunchLease for Admission {
    fn revalidate(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> {
        if !crate::runtime_owner_common::deadline(r) {
            return Err(crate::runtime_owner_common::error(
                r,
                PlatformErrorClass::Deadline,
                "linux_authorization_deadline",
            ));
        }
        // Name the failing sub-check so the refusal tells which invariant
        // broke instead of only the reason code.
        let step = if !crate::runtime_owner_common::matches(&self.request, r) {
            Some("request")
        } else if self.agents.revalidate(&self.scope).is_err() {
            Some("agents")
        } else if self.work.check().is_err() {
            Some("work")
        } else if self
            .scratch
            .as_ref()
            .is_some_and(|pin| pin.check().is_err() || pin.check_parents().is_err())
        {
            Some("scratch")
        } else if !self.auth_stable() {
            Some("auth")
        } else if !self.authorization.decided(r) {
            Some("decision")
        } else {
            None
        };
        if let Some(step) = step {
            let mut error = fail(r, "linux_authorization_unconfirmed");
            error
                .message_args
                .insert("unconfirmed_step".into(), JsonValue::String(step.into()));
            return Err(error);
        }
        Ok(())
    }
}
#[rustfmt::skip]
impl AuthorizedLinuxValues for Admission {
    fn launch_ended(&self) {
        if let Some(seeded) = &self.seeded {
            match seeded.collect() {
                Ok(
                    crate::login_holder::TakeBack::Unchanged
                    | crate::login_holder::TakeBack::Taken
                    | crate::login_holder::TakeBack::KeptBeside { .. }
                    | crate::login_holder::TakeBack::Uncollected,
                ) => {}
                Err(_) => {}
            }
        }
        let _turn_lock = &self.turn_lock;
        if let Some(fresh) = &self.codex_fresh {
            fresh.stop();
        }
    }
    fn values(&self) -> &LinuxAuthorizedValues { &self.values }
}
