use std::sync::Arc;
use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode};
use wefton_contracts::platform_records::PlatformScope;
use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_isolation::current_policy::CurrentPolicy;
use wefton_state_ports::filesystem::EntryKind;
use wefton_state_ports::store::StatePorts;

/// The launch-side role refusal: same table and message the start
/// prediction uses, so the two cannot differ. The message names which
/// runtime can take the role.
pub(super) fn role_refusal(runtime: &str, role: &str) -> WeftonError {
    let mut details: std::collections::BTreeMap<String, JsonValue> = [
        (
            "reason".into(),
            JsonValue::String("current_policy_agent_unconfirmed".into()),
        ),
        ("detail".into(), JsonValue::String("role".into())),
    ]
    .into_iter()
    .collect();
    if cfg!(target_os = "linux") {
        details.insert("runtime".into(), JsonValue::String(runtime.into()));
    }
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: wefton_contracts::launch_answer::role_refusal_message(
            runtime,
            role,
            std::env::consts::OS,
        ),
        details,
    }
}

pub(super) fn agent_refusal(detail: &str, runtime: &str) -> WeftonError {
    let message = match detail {
        // Same text the start prediction uses (nothing written twice).
        "identity" => wefton_contracts::launch_answer::identity_refusal().message,
        "role" if cfg!(target_os = "linux") => {
            format!(
                "current launch policy is unconfirmed: runtime role file does not allow this role and write mode on this platform for runtime {runtime} / 目前啟動原則未確認：此執行環境的角色檔在此平台不允許此角色與寫入模式（執行環境 {runtime}）"
            )
        }
        "role" => {
            "current launch policy is unconfirmed: runtime role file does not allow this role and write mode on this platform / 目前啟動原則未確認：此執行環境的角色檔在此平台不允許此角色與寫入模式"
                .to_owned()
        }
        _ => "current launch policy is unconfirmed".to_owned(),
    };
    let mut details: std::collections::BTreeMap<String, JsonValue> = [
        (
            "reason".into(),
            JsonValue::String("current_policy_agent_unconfirmed".into()),
        ),
        ("detail".into(), JsonValue::String(detail.into())),
    ]
    .into_iter()
    .collect();
    if detail == "role" && cfg!(target_os = "linux") {
        details.insert("runtime".into(), JsonValue::String(runtime.into()));
    }
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message,
        details,
    }
}

/// Exactly one admitted signed identity for this platform
/// (version, 64-hex binary hash), like the launch requires. Shared by
/// the launch gate and the spawn preflight prediction.
pub(super) fn admitted_identity_ok(
    admitted: &[wefton_transports::runtime_identity::RuntimeIdentity],
    runtime: &str,
) -> bool {
    let mut matching = admitted.iter().filter(|entry| {
        entry.runtime_id == runtime
            && entry.os == std::env::consts::OS
            && entry.arch == std::env::consts::ARCH
    });
    let Some(entry) = matching.next() else {
        return false;
    };
    if matching.next().is_some() {
        return false;
    }
    !entry.runtime_version.is_empty()
        && entry.binary_hash.len() == 64
        && entry
            .binary_hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn refusal(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::PluginNotReady,
        message: match reason {
            "network_enforcement_unavailable" | "network_allowlist_refused" => {
                NetworkMode::WINDOWS_FULL_ONLY
            }
            "signed_endpoints_missing" => {
                "Windows Full needs signed relay endpoints / Windows Full 需要已簽署的轉送端點"
            }
            "verified_endpoints_missing" => {
                "Windows Full needs verified relay endpoints / Windows Full 需要已驗證的轉送端點"
            }
            "full_network_unverified" => {
                "Full network needs a vendor-verified runtime / 完整網路需要供應商已驗證的執行階段"
            }
            "current_policy_sign_in_outside_logins" => {
                "the recorded sign-in file is outside <data-dir>/logins; run `wefton login codex` to sign in again / 記錄的登入檔不在 <data-dir>/logins 底下；請執行 `wefton login codex` 重新登入"
            }
            "current_policy_sign_in_not_signed_in" => {
                "not signed in for codex; run `wefton login codex` to sign in / 尚未登入 codex；請執行 `wefton login codex` 登入"
            }
            _ => "current launch policy is unconfirmed",
        }
        .into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn string<'a>(
    row: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match row.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn sign_in_path_shape(path: &str) -> Option<std::path::PathBuf> {
    use std::path::{Component, Path};
    let file = Path::new(path);
    if !file.is_absolute()
        || file.parent().is_none_or(|parent| parent == Path::new("/"))
        || file.file_name().is_none()
        || file
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    Some(file.to_path_buf())
}

/// Where a recorded Codex sign-in path stands: inside wefton's own
/// `<data-dir>/logins` (usable), outside it (stale, refused), or inside
/// by name with the holder missing (signed out, deleted, first run:
/// the record stays and the person is told to sign in).
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexRecord {
    Inside,
    Outside,
    NotSignedIn,
}

/// Classify one recorded path without ever reading the credential. A
/// missing holder is not "outside": only a record that resolves
/// outside the store, or names no place inside it, counts as stale.
#[cfg(target_os = "linux")]
fn classify_codex_record(root: &std::path::Path, file: &std::path::Path) -> CodexRecord {
    if wefton_isolation_backends::runtime_owner_common::credential_in_logins(root, file) {
        return CodexRecord::Inside;
    }
    if !file.starts_with(root.join("logins")) {
        return CodexRecord::Outside;
    }
    // Lexically inside but unconfirmed: a holder that resolves is an
    // escape through a link (still outside); one that does not
    // resolve is simply not signed in.
    match (file.canonicalize(), root.join("logins").canonicalize()) {
        (Ok(resolved), Ok(logins)) if resolved != logins && resolved.starts_with(&logins) => {
            CodexRecord::Inside
        }
        (Ok(_), _) => CodexRecord::Outside,
        (Err(_), _) => CodexRecord::NotSignedIn,
    }
}

/// The recorded Codex sign-in file counts only inside wefton's own
/// `<data-dir>/logins`. A pair an old setup recorded outside it
/// (`codexSignInFile` + `codexSignInApprovedFile`) is refused without
/// exception: setup and `wefton login codex` drop that stale pair with one
/// line. A record inside the store whose holder is missing is not
/// stale: the record stays and the refusal says to sign in. The
/// credential content is never read here.
#[cfg(target_os = "linux")]
pub(crate) fn codex_sign_in_file(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<Option<String>, WeftonError> {
    use std::path::Path;
    let root = filesystem.bound_data_root()?;
    let boundary = super::n01_project::pin_directory(filesystem, &root)?;
    let context = Path::new("context.json");
    let selection = if boundary.stat(context)?.is_some() {
        let bytes = boundary.read_bounded(context, 64 * 1024)?;
        let document: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| refusal("current_policy_sign_in_unconfirmed"))?;
        match document.get("codexSignInFile") {
            None => None,
            Some(value) => {
                let path = value
                    .as_str()
                    .ok_or_else(|| refusal("current_policy_sign_in_unconfirmed"))?;
                let file = sign_in_path_shape(path)
                    .ok_or_else(|| refusal("current_policy_sign_in_unconfirmed"))?;
                match classify_codex_record(&root, &file) {
                    CodexRecord::Inside => Some(path.to_owned()),
                    CodexRecord::Outside => {
                        return Err(refusal("current_policy_sign_in_outside_logins"));
                    }
                    CodexRecord::NotSignedIn => {
                        return Err(refusal("current_policy_sign_in_not_signed_in"));
                    }
                }
            }
        }
    } else {
        None
    };
    boundary.close()?;
    Ok(selection)
}

/// True when `document` (a context.json) still carries a Codex sign-in pair
/// pointing outside wefton's own `<data-dir>/logins`. Readers refuse such a
/// pair, so setup and login drop it with one line naming the remedy. A
/// record inside the store whose holder is missing stays: it is
/// unsigned-in, not stale.
#[cfg(target_os = "linux")]
pub(crate) fn stale_outside_codex_pair(
    document: &serde_json::Value,
    root: &std::path::Path,
) -> bool {
    let Some(path) = document
        .get("codexSignInFile")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Some(file) = sign_in_path_shape(path) else {
        return false;
    };
    classify_codex_record(root, &file) == CodexRecord::Outside
}

/// Drop a stale outside Codex pair from `document`; true when dropped.
#[cfg(target_os = "linux")]
pub(crate) fn strip_stale_codex_pair(
    document: &mut serde_json::Value,
    root: &std::path::Path,
) -> bool {
    if !stale_outside_codex_pair(document, root) {
        return false;
    }
    let Some(map) = document.as_object_mut() else {
        return false;
    };
    map.remove("codexSignInFile");
    map.remove("codexSignInApprovedFile");
    true
}

/// Drop a stale outside Codex pair from `<data-dir>/context.json`; true when
/// dropped. A missing, unreadable, or over-large context stays untouched.
/// The read never follows a substituted link, and the write replaces the
/// file beside its place (synced, then renamed), so a crash or a full
/// disk keeps the last whole setup context.
#[cfg(target_os = "linux")]
pub(crate) fn strip_stale_codex_pair_file(data_dir: &std::path::Path) -> bool {
    let path = data_dir.join("context.json");
    let Ok(bytes) = wefton_foundation::fs_probe::read_regular_file_bounded(&path, 256 * 1024)
    else {
        return false;
    };
    let Ok(mut document) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    if !strip_stale_codex_pair(&mut document, data_dir) {
        return false;
    }
    // Refuse a substituted link by name, again, just before the write:
    // a context.json that is not a regular file is not ours to rewrite.
    if !wefton_foundation::fs_probe::probe_path(&path)
        .is_some_and(|probe| probe.is_plain_file && !probe.is_link_or_reparse)
    {
        return false;
    }
    wefton_foundation::durable::replace(&path, (document.to_string() + "\n").as_bytes()).is_ok()
}

/// The one line setup and login print after dropping a stale pair.
#[cfg(target_os = "linux")]
pub(crate) fn stale_codex_pair_line() -> String {
    "Dropped the old Codex sign-in record outside <data-dir>/logins; run `wefton login codex` to sign in again / 已移除 <data-dir>/logins 之外的舊 Codex 登入記錄；請執行 `wefton login codex` 重新登入".to_owned()
}

#[derive(Clone)]
pub struct ScopedCurrentPolicy {
    state: Arc<dyn StatePorts>,
    host: PlatformScope,
    issuer: Option<Arc<super::version_issuer::VersionIssuer>>,
    admitted: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    roles: super::runtime_roles::RuntimeRoleTable,
    #[cfg(target_os = "linux")]
    review_checks: Option<wefton_review::review_isolation::ReviewIsolationChecks>,
}
/// The network a role launches with. The dispatcher is always offline. Every
/// other role, the integrator included, follows the project policy: the
/// integrator resolves conflicts with its model, so it needs the same model
/// access as a worker, while its file access stays read-only.
pub fn role_network(role: &str, project_network: NetworkMode) -> NetworkMode {
    if role == "dispatcher" {
        NetworkMode::None
    } else {
        project_network
    }
}
/// The dispatcher works in its own pack folder only: no project repository, no worktree.
fn dispatcher_pack_root(
    data_dir: &str,
    launch: &LaunchScope,
) -> Result<std::path::PathBuf, WeftonError> {
    wefton_foundation::core_path_key::checked_dispatch_pack_dir(
        std::path::Path::new(data_dir),
        &launch.project_id,
        &launch.agent_id,
    )
    .ok_or_else(|| refusal("current_policy_root_unconfirmed"))
}

impl ScopedCurrentPolicy {
    pub fn new(state: Arc<dyn StatePorts>, host: PlatformScope) -> Self {
        Self {
            state,
            host,
            issuer: None,
            admitted: Vec::new(),
            roles: super::runtime_roles::RuntimeRoleTable::shipped().clone(),
            #[cfg(target_os = "linux")]
            review_checks: None,
        }
    }
    pub fn with_issuer(mut self, issuer: Arc<super::version_issuer::VersionIssuer>) -> Self {
        self.issuer = Some(issuer);
        self
    }
    pub fn with_admitted_identities(
        mut self,
        admitted: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    ) -> Self {
        self.admitted = admitted;
        self
    }
    pub fn with_runtime_roles(mut self, roles: super::runtime_roles::RuntimeRoleTable) -> Self {
        self.roles = roles;
        self
    }

    pub fn preflight_launch(
        &self,
        scope: &PlatformScope,
        launch: &wefton_execution_ports::transport::LaunchScope,
        runtime: &str,
    ) -> Result<(), WeftonError> {
        self.facts(scope, launch, runtime).map(|_| ())
    }

    fn admits_identity(&self, runtime: &str) -> bool {
        admitted_identity_ok(&self.admitted, runtime)
    }

    /// The Windows restricted token has no network boundary: only a full-network policy can be
    /// honoured, so any other one is refused before a lease is taken.
    #[cfg(windows)]
    pub(super) fn check_network_precondition(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        runtime: &str,
    ) -> Result<(), WeftonError> {
        if self.facts(scope, launch, runtime)?.network != NetworkMode::Full {
            return Err(refusal("network_enforcement_unavailable"));
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn check_egress_precondition(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        runtime: &str,
    ) -> Result<(), WeftonError> {
        if self.facts(scope, launch, runtime)?.network == NetworkMode::Full {
            self.issuer
                .as_ref()
                .ok_or_else(|| refusal("signed_endpoints_missing"))?
                .preflight_signed_egress(scope, runtime)?;
        }
        Ok(())
    }

    /// Linux twin of the Windows egress precondition: the same rule, before
    /// any lease, probe, or spawn. A locally verified record whose stored
    /// registry signature does not verify against the pinned keys never
    /// gets the shared host network.
    #[cfg(target_os = "linux")]
    pub(super) fn check_egress_precondition(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        runtime: &str,
    ) -> Result<(), WeftonError> {
        let network = self.facts(scope, launch, runtime)?.network;
        super::seat_network::of_seat(self.state.as_ref(), scope, runtime, network)?;
        Ok(())
    }

    /// The same check as a fact for the start question: `None` when this
    /// machine has no admission to judge (the turn's own start decides).
    #[cfg(target_os = "linux")]
    pub(super) fn linux_full_network_fact(
        state: &dyn StatePorts,
        scope: &PlatformScope,
        runtime: &str,
    ) -> Option<bool> {
        use wefton_contracts::runtime_list::resolve::AdmissionKind;
        let inputs = super::runtime_fetch::RuntimeListInputs::production(std::sync::Arc::new(
            super::runtime_fetch::NoFetch,
        ));
        super::runtime_launch::resolve_admitted(
            state,
            &scope.data_dir_identity,
            &inputs,
            runtime,
            std::time::SystemTime::now(),
        )
        .ok()
        .map(|admitted| {
            admitted.admission != AdmissionKind::LocalVerified || admitted.evidence_verifiable
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_review_checks(
        mut self,
        checks: wefton_review::review_isolation::ReviewIsolationChecks,
    ) -> Self {
        self.review_checks = Some(checks);
        self
    }

    #[cfg(target_os = "linux")]
    fn reviewer_roots(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<Vec<String>, WeftonError> {
        let refuse = || refusal("retained_review_copy_unconfirmed");
        let checks = self.review_checks.as_ref().ok_or_else(refuse)?;
        let (task, revision, request) = review_assignment(self.state.as_ref(), work)?;
        let copy = wefton_review::review_copy::review_launch_copy(
            self.state.as_ref(),
            checks,
            &work.project_id,
            &task,
            &work.agent_id,
            revision,
            &request,
        )?;
        [copy.dir, copy.tmp_dir]
            .iter()
            .map(|path| path.to_str().map(str::to_owned).ok_or_else(refuse))
            .collect()
    }
    #[cfg(windows)]
    fn reviewer_roots(
        &self,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<Vec<String>, WeftonError> {
        let (task, revision, request) = review_assignment(self.state.as_ref(), work)?;
        let copy = wefton_review::review_copy::assigned_windows_review_copy(
            self.state.as_ref(),
            &work.project_id,
            &task,
            &work.agent_id,
            revision,
            &request,
        )?;
        [copy.dir, copy.tmp_dir]
            .iter()
            .map(|path| {
                let pinned = self.work_root(path)?;
                pinned.pin.check()?;
                pinned
                    .canonical
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| refusal("retained_review_copy_unconfirmed"))
            })
            .collect()
    }
}

/// A verdict correction carries a new turn message for the original
/// assignment. The assignment identifies its current copy and scratch.
#[cfg(any(target_os = "linux", windows))]
pub(super) fn review_assignment(
    state: &dyn StatePorts,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
) -> Result<(String, u64, String), WeftonError> {
    let refuse = || refusal("retained_review_copy_unconfirmed");
    let ([task], [message]) = (
        work.task_ids.as_slice(),
        work.request_message_ids.as_slice(),
    ) else {
        return Err(refuse());
    };
    let store = state.project_store(&work.project_id)?;
    let assignment = wefton_sessions::session_command::review_turn::assigned_request_binding(
        store,
        &work.project_id,
        &work.agent_id,
        message,
    )?;
    if &assignment.0 != task {
        return Err(refuse());
    }
    Ok(assignment)
}

struct PolicyFacts {
    agent: wefton_state_ports::store::StoredRecord,
    project: wefton_state_ports::store::StoredRecord,
    root: Option<WorkRoot>,
    network: NetworkMode,
    limits: std::collections::BTreeMap<String, JsonValue>,
}
#[cfg(not(windows))]
type WorkRoot = std::path::PathBuf;

#[cfg(windows)]
struct WorkRoot {
    canonical: std::path::PathBuf,
    pin: Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
}

#[cfg(windows)]
fn work_root_denied() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        ..refusal("policy_denied")
    }
}

impl ScopedCurrentPolicy {
    #[cfg(not(windows))]
    fn agent_workspace(
        &self,
        launch: &LaunchScope,
        agent: &std::collections::BTreeMap<String, JsonValue>,
        project: &std::collections::BTreeMap<String, JsonValue>,
    ) -> Result<std::path::PathBuf, WeftonError> {
        let root = if string(agent, "role") == Some("dispatcher") {
            dispatcher_pack_root(&self.host.data_dir_identity, launch)?
        } else {
            self.repo_or_worktree(launch, agent, project)?
        };
        let pin = self
            .state
            .filesystem()
            .checked_path(&root, false)
            .map_err(|_| refusal("current_policy_root_unconfirmed"))?;
        if !root.is_absolute()
            || !matches!(pin.identity().map(|i| i.kind), Some(EntryKind::Directory))
            || pin.check().is_err()
            || pin.check_parents().is_err()
        {
            return Err(refusal("current_policy_root_unconfirmed"));
        }
        Ok(root)
    }

    #[cfg(not(windows))]
    fn repo_or_worktree(
        &self,
        launch: &LaunchScope,
        agent: &std::collections::BTreeMap<String, JsonValue>,
        project: &std::collections::BTreeMap<String, JsonValue>,
    ) -> Result<std::path::PathBuf, WeftonError> {
        let repo = string(project, "repo").ok_or_else(|| refusal("current_policy_root_missing"))?;
        let repo =
            std::fs::canonicalize(repo).map_err(|_| refusal("current_policy_root_unconfirmed"))?;
        let root = match string(agent, "worktree") {
            Some(worktree) if matches!(string(agent, "role"), Some("worker" | "engineer")) => {
                let path = std::path::Path::new(worktree);
                let data_root = std::path::Path::new(&self.host.data_dir_identity);
                let new_parent = wefton_foundation::core_path_key::writer_worktree_root(
                    data_root,
                    &launch.project_id,
                );
                let legacy_parent = wefton_foundation::core_path_key::legacy_writer_worktree_root(
                    data_root,
                    &launch.project_id,
                );
                let leaf = path.file_name().and_then(|name| name.to_str());
                let allocated_leaf = leaf.is_some_and(|leaf| {
                    wefton_foundation::core_path_key::fresh_worktree_for(leaf, &launch.agent_id)
                        || string(agent, "name")
                            .is_some_and(|name| leaf == name || leaf == format!("{name}-2"))
                });
                let allocated = (path.parent() == Some(new_parent.as_path())
                    || path.parent() == Some(legacy_parent.as_path()))
                    && allocated_leaf;
                if (!allocated && path != repo) || path.canonicalize().ok().as_deref() != Some(path)
                {
                    return Err(refusal("current_policy_worktree_unconfirmed"));
                }
                path.to_path_buf()
            }
            _ => repo,
        };
        Ok(root)
    }

    #[cfg(windows)]
    fn work_root(&self, path: &std::path::Path) -> Result<WorkRoot, WeftonError> {
        use std::path::{Component, Path, Prefix};
        let unavailable = || refusal("spawn_work_root_unavailable");
        if !path.is_absolute() {
            return Err(unavailable());
        }
        let native_prefix = |path: &Path| {
            matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)
                    | Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
        };
        if !native_prefix(path) || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(work_root_denied());
        }
        let pin = self
            .state
            .filesystem()
            .checked_path(path, false)
            .map_err(|e| {
                if e.code == ErrorCode::Forbidden {
                    work_root_denied()
                } else {
                    unavailable()
                }
            })?;
        let identity = pin
            .identity()
            .filter(|i| i.kind == EntryKind::Directory)
            .ok_or_else(unavailable)?;
        let canonical = path.canonicalize().map_err(|_| unavailable())?;
        if !native_prefix(&canonical) {
            return Err(work_root_denied());
        }
        let native = canonical.to_str().ok_or_else(unavailable)?;
        let native = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(native);
        let native_pin = self
            .state
            .filesystem()
            .checked_path(Path::new(&native), false)
            .map_err(|_| unavailable())?;
        if native_pin.identity().as_ref() != Some(&identity) || pin.check().is_err() {
            return Err(work_root_denied());
        }
        Ok(WorkRoot { canonical, pin })
    }

    #[cfg(windows)]
    fn agent_workspace(
        &self,
        launch: &LaunchScope,
        agent: &std::collections::BTreeMap<String, JsonValue>,
        project: &std::collections::BTreeMap<String, JsonValue>,
    ) -> Result<WorkRoot, WeftonError> {
        use std::path::{Component, Path};
        if string(agent, "role") == Some("dispatcher") {
            let root =
                self.work_root(&dispatcher_pack_root(&self.host.data_dir_identity, launch)?)?;
            return Ok(root);
        }
        let repo = string(project, "repo").ok_or_else(|| refusal("spawn_work_root_unavailable"))?;
        let repo = self.work_root(Path::new(repo))?;
        let Some(worktree) = agent
            .get("worktree")
            .filter(|_| matches!(string(agent, "role"), Some("worker" | "engineer")))
        else {
            return Ok(repo);
        };
        if worktree == &JsonValue::Null {
            return Ok(repo);
        }
        let worktree =
            string(agent, "worktree").ok_or_else(|| refusal("spawn_work_root_unavailable"))?;
        let root = self.work_root(Path::new(worktree))?;
        if root.canonical == repo.canonical {
            return Ok(root);
        }
        let name = string(agent, "name").ok_or_else(work_root_denied)?;
        let single_component = |value: &str| {
            let mut parts = Path::new(value).components();
            matches!(parts.next(), Some(Component::Normal(part)) if part == value)
                && parts.next().is_none()
        };
        if !single_component(&launch.project_id) || !single_component(name) {
            return Err(work_root_denied());
        }
        let data_root = Path::new(&self.host.data_dir_identity);
        let expected = wefton_foundation::core_path_key::writer_worktree_path(
            data_root,
            &launch.project_id,
            name,
        );
        let expected_suffixed = wefton_foundation::core_path_key::writer_worktree_path(
            data_root,
            &launch.project_id,
            &format!("{name}-2"),
        );
        let legacy = wefton_foundation::core_path_key::legacy_writer_worktree_root(
            data_root,
            &launch.project_id,
        )
        .join(name);
        let legacy_suffixed = wefton_foundation::core_path_key::legacy_writer_worktree_root(
            data_root,
            &launch.project_id,
        )
        .join(format!("{name}-2"));
        let fresh = (root.canonical.parent() == expected.parent()
            || root.canonical.parent() == legacy.parent())
            && root
                .canonical
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|leaf| {
                    wefton_foundation::core_path_key::fresh_worktree_for(leaf, &launch.agent_id)
                });
        if !fresh
            && root.canonical != expected
            && root.canonical != expected_suffixed
            && root.canonical != legacy
            && root.canonical != legacy_suffixed
        {
            return Err(work_root_denied());
        }
        Ok(root)
    }

    fn facts(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        runtime: &str,
    ) -> Result<PolicyFacts, WeftonError> {
        if launch.project_id.is_empty()
            || launch.agent_id.is_empty()
            || launch.session_id.is_empty()
            || scope.project_id.as_deref() != Some(launch.project_id.as_str())
            || scope.os != self.host.os
            || scope.user_identity != self.host.user_identity
            || scope.data_dir_identity != self.host.data_dir_identity
            || self.host.project_id.is_some()
            || self.state.filesystem().bound_data_root().ok().as_deref()
                != Some(std::path::Path::new(&self.host.data_dir_identity))
        {
            return Err(refusal("current_policy_scope_unconfirmed"));
        }
        let store = self.state.project_store(&launch.project_id)?;
        let agent = store
            .get("agents", &launch.agent_id)?
            .ok_or_else(|| refusal("current_policy_agent_missing"))?;
        if agent.id != launch.agent_id
            || string(&agent.fields, "projectId") != Some(launch.project_id.as_str())
            || string(&agent.fields, "runtimePluginId") != Some(runtime)
        {
            return Err(refusal("current_policy_agent_unconfirmed"));
        }
        let valid_role = |role: &&str| {
            matches!(
                *role,
                "leader"
                    | "worker"
                    | "engineer"
                    | "reviewer"
                    | "researcher"
                    | "dispatcher"
                    | "integrator"
            )
        };
        let write_mode_for = |mode: &RuntimeWriteAccess| {
            if *mode == RuntimeWriteAccess::Write {
                "write"
            } else {
                "read"
            }
        };
        let role = if std::env::consts::OS == "linux" {
            let role = string(&agent.fields, "role")
                .filter(valid_role)
                .ok_or_else(|| refusal("current_policy_role_unconfirmed"))?;
            let write_mode = write_mode_for(&launch.mode);
            if !self
                .roles
                .allows(runtime, std::env::consts::OS, role, write_mode)
            {
                return Err(role_refusal(runtime, role));
            }
            if !self.admits_identity(runtime) {
                return Err(agent_refusal("identity", runtime));
            }
            role
        } else {
            if !self.admits_identity(runtime) {
                return Err(agent_refusal("identity", runtime));
            }
            let role = string(&agent.fields, "role")
                .filter(valid_role)
                .ok_or_else(|| refusal("current_policy_role_unconfirmed"))?;
            let write_mode = write_mode_for(&launch.mode);
            if !self
                .roles
                .allows(runtime, std::env::consts::OS, role, write_mode)
            {
                return Err(role_refusal(runtime, role));
            }
            role
        };
        if launch.mode == RuntimeWriteAccess::Write
            && !matches!(role, "worker" | "engineer" | "reviewer")
        {
            return Err(refusal("current_policy_role_write_unconfirmed"));
        }
        let project = self
            .state
            .store()
            .get("projects", &launch.project_id)?
            .ok_or_else(|| refusal("current_policy_project_missing"))?;
        if project.id != launch.project_id
            || !matches!(project.fields.get("policyRevision"), Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n > 0 && *n == project.version)
        {
            return Err(refusal("current_policy_revision_unconfirmed"));
        }
        let Some(JsonValue::Object(policy)) = project.fields.get("policy") else {
            return Err(refusal("current_policy_document_missing"));
        };
        let Some(JsonValue::Object(sandbox)) = policy.get("sandbox") else {
            return Err(refusal("current_policy_sandbox_missing"));
        };
        let network = match string(sandbox, "network") {
            Some("none") => NetworkMode::None,
            Some("allowlist") => NetworkMode::Allowlist,
            Some("full") => NetworkMode::Full,
            _ => return Err(refusal("current_policy_network_unconfirmed")),
        };
        // The one function that decides the effective network (pi is
        // always offline); the role packs ask the same function.
        let network = wefton_contracts::platform_policy_records::effective_network_for_runtime(
            runtime, network,
        );
        if policy.contains_key("preset") {
            return Err(refusal("current_policy_preset_unconfirmed"));
        }
        let permissions = wefton_policy_rules::perm_preset::resolve_effective_policy(
            None,
            Some(network.clone()),
            false,
        )?;
        wefton_policy_rules::perm_preset::assert_launch_permitted(
            &permissions,
            launch.mode == RuntimeWriteAccess::Write,
        )?;
        let root = if string(&agent.fields, "role") == Some("reviewer") {
            None
        } else {
            Some(self.agent_workspace(launch, &agent.fields, &project.fields)?)
        };
        let limits = match policy.get("limits") {
            Some(value) => match wefton_policy_rules::policy_limits::validate_limits(value)? {
                JsonValue::Object(map) => map,
                _ => return Err(refusal("current_policy_limits_unconfirmed")),
            },
            None => Default::default(),
        };
        Ok(PolicyFacts {
            agent,
            project,
            root,
            network,
            limits,
        })
    }

    fn current_retained_snapshot(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<(EffectivePolicy, super::version_issuer::IssuedVersion), WeftonError> {
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = (scope, launch, owner, deadline);
            Err(refusal("current_policy_platform_unsupported"))
        }
        #[cfg(any(target_os = "linux", windows))]
        {
            use wefton_contracts::platform_policy_records::NetworkPolicy;
            let runtime = &owner.work().runtime_id;
            let facts = self.facts(scope, launch, runtime)?;
            let role = string(&facts.agent.fields, "role")
                .filter(|r| {
                    matches!(
                        *r,
                        "leader"
                            | "worker"
                            | "engineer"
                            | "reviewer"
                            | "researcher"
                            | "dispatcher"
                            | "integrator"
                    )
                })
                .ok_or_else(|| refusal("current_policy_role_unconfirmed"))?;
            let revision = match facts.project.fields.get("policyRevision") {
                Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
                _ => return Err(refusal("current_policy_revision_unconfirmed")),
            };
            #[cfg(windows)]
            if facts.network == NetworkMode::Allowlist {
                return Err(refusal("network_allowlist_refused"));
            }
            let issuer = self
                .issuer
                .as_ref()
                .ok_or_else(|| refusal("current_policy_issuer_missing"))?;
            let issued = issuer.issue_retained(scope, launch, owner, deadline)?;
            #[cfg(target_os = "linux")]
            let (root, review_roots, state_path, auth_path) = {
                let agents = wefton_host_state::agent_codex::AgentCodexOwner::new(
                    self.state.clone(),
                    std::path::PathBuf::from(&scope.data_dir_identity),
                )?;
                let state = agents.acquire(launch)?;
                let state_path = state
                    .path()
                    .to_str()
                    .ok_or_else(|| refusal("current_policy_state_unconfirmed"))?
                    .to_owned();
                let bubblewrap = match facts.project.fields.get("policy") {
                    Some(JsonValue::Object(policy)) => match policy.get("sandbox") {
                        Some(JsonValue::Object(sandbox)) => {
                            string(sandbox, "runtime").or_else(|| string(sandbox, "backend"))
                                == Some("bubblewrap")
                        }
                        _ => false,
                    },
                    _ => false,
                };
                let auth_path = if bubblewrap {
                    String::new()
                } else {
                    match codex_sign_in_file(self.state.filesystem())? {
                        Some(path) => path,
                        None => state
                            .path()
                            .join("auth.json")
                            .to_str()
                            .ok_or_else(|| refusal("current_policy_state_unconfirmed"))?
                            .to_owned(),
                    }
                };
                let review_roots = if role == "reviewer" {
                    self.reviewer_roots(owner.work())?
                } else {
                    Vec::new()
                };
                let root = review_roots
                    .first()
                    .map(String::as_str)
                    .or_else(|| facts.root.as_deref().and_then(std::path::Path::to_str))
                    .ok_or_else(|| refusal("current_policy_root_unconfirmed"))?
                    .to_owned();
                let latest = self.facts(scope, launch, runtime)?;
                state.revalidate(launch)?;
                if latest.project != facts.project
                    || latest.agent != facts.agent
                    || latest.root != facts.root
                {
                    return Err(refusal("current_policy_changed"));
                }
                issuer.revalidate(&issued, scope, launch, owner, deadline)?;
                (root, review_roots, state_path, auth_path)
            };
            #[cfg(windows)]
            let (root, review_roots, state_path, auth_path) = {
                issuer.revalidate(&issued, scope, launch, owner, deadline)?;
                let latest = self.facts(scope, launch, runtime)?;
                if latest.project != facts.project
                    || latest.agent != facts.agent
                    || latest.root.as_ref().map(|r| &r.canonical)
                        != facts.root.as_ref().map(|r| &r.canonical)
                {
                    return Err(refusal("current_policy_changed"));
                }
                let review_roots = if role == "reviewer" {
                    self.reviewer_roots(owner.work())?
                } else {
                    Vec::new()
                };
                let root = if let Some(copy) = review_roots.first() {
                    copy.clone()
                } else {
                    let work_root = facts
                        .root
                        .as_ref()
                        .ok_or_else(|| refusal("spawn_work_root_unavailable"))?;
                    work_root.pin.check().map_err(|_| work_root_denied())?;
                    work_root
                        .canonical
                        .to_str()
                        .ok_or_else(|| refusal("spawn_work_root_unavailable"))?
                        .to_owned()
                };
                (
                    root,
                    review_roots,
                    String::new(),
                    format!(
                        "{}{}",
                        if runtime == "meta.muse" {
                            "windows-muse:"
                        } else {
                            wefton_isolation_backends::win_mxc_plan::STAGED_LOGIN_PREFIX
                        },
                        issued.lease.lease_id,
                    ),
                )
            };
            #[cfg(windows)]
            let domain_policy_ref = if facts.network == NetworkMode::Full {
                // A locally admitted runtime without verified endpoints
                // carries LocalWindowsVerified evidence and no reference; a
                // signed row that names no hosts keeps the signed reason.
                let missing = || {
                    if matches!(
                        issued.version.integrity_evidence,
                        wefton_contracts::platform_policy_records::IntegrityEvidence::LocalWindowsVerified { .. }
                    ) {
                        refusal("verified_endpoints_missing")
                    } else {
                        refusal("signed_endpoints_missing")
                    }
                };
                Some(issued.signed_endpoint_ref.clone().ok_or_else(missing)?)
            } else {
                None
            };
            #[cfg(not(windows))]
            let domain_policy_ref = None;
            // Defense in depth behind the preflight: Full without a
            // vendor-verified runtime refuses here too, on Linux as on
            // Windows.
            #[cfg(target_os = "linux")]
            super::seat_network::of_seat(
                self.state.as_ref(),
                scope,
                runtime,
                facts.network.clone(),
            )?;
            let policy = EffectivePolicy {
                interface_revision: "S15-IF-2".into(),
                schema_version: 1,
                request_id: String::new(),
                scope: scope.clone(),
                reason_code: String::new(),
                actor_ref: format!("agent:{}", launch.agent_id),
                authorization_revision: revision,
                policy_revision: revision,
                role: role.into(),
                work_access: match launch.mode {
                    RuntimeWriteAccess::Read => "ro",
                    RuntimeWriteAccess::Write => "rw",
                }
                .into(),
                approved_root_identities: vec![root],
                reference_roots: vec![],
                review_roots,
                data_mounts: vec![],
                git_metadata_roots: vec![],
                git_metadata_authority: None,
                state_identity: state_path,
                version_evidence: Some(issued.evidence.clone()),
                sign_in_store_access_ref: auth_path,
                install_identity: issued.lease.install_id.clone(),
                env_name_allowlist: Vec::new(),
                secret_ref_names: vec![],
                network: NetworkPolicy {
                    mode: facts.network,
                    domain_policy_ref,
                    native_cidr_policy_ref: None,
                },
                effective_limits: facts.limits,
                stop_intent_revision: owner.work().stop_intent_revision,
            };
            Ok((policy, issued))
        }
    }

    #[cfg(windows)]
    pub(super) fn current_windows_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        launch: &LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
    ) -> Result<EffectivePolicy, WeftonError> {
        let (policy, issued) =
            self.current_retained_snapshot(&request.scope, launch, owner, &request.deadline)?;
        if issued.version != request.version || issued.lease != request.lease {
            return Err(refusal("version_binding_changed"));
        }
        Ok(policy)
    }
}

impl CurrentPolicy for ScopedCurrentPolicy {
    fn current(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
    ) -> Result<EffectivePolicy, WeftonError> {
        let _ = self.facts(scope, launch, "openai.codex")?;
        Err(refusal("current_policy_retained_owner_missing"))
    }

    fn current_retained(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<EffectivePolicy, WeftonError> {
        self.current_retained_snapshot(scope, launch, owner, deadline)
            .map(|(policy, _)| policy)
    }

    fn verify_retained_version(
        &self,
        scope: &PlatformScope,
        launch: &LaunchScope,
        owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
        version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        lease: &wefton_contracts::platform_policy_records::InstallationLease,
    ) -> Result<(), WeftonError> {
        let issuer = self
            .issuer
            .as_ref()
            .ok_or_else(|| refusal("version_issuer_unavailable"))?;
        let issued = issuer.issue_retained(scope, launch, owner, deadline)?;
        if &issued.version != version || &issued.lease != lease {
            return Err(refusal("version_binding_changed"));
        }
        issuer.revalidate(&issued, scope, launch, owner, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::commands::GlobalContext;
    use wefton_feature_ports::compose::{
        ServiceGraphProfile, service_graph_with_profile, service_handles,
    };
    use wefton_state_ports::store::InsertRecord;

    fn codex_admitted() -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
        vec![wefton_transports::runtime_identity::RuntimeIdentity {
            runtime_id: "openai.codex".into(),
            runtime_version: "0.163.0".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: "c776cb703c505ed3a404bb27368379ba5020abf5dc8851791be3eab2ac232ae7".into(),
            schema_hash: None,
            protocol_id: None,
        }]
    }

    fn pi_admitted() -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
        vec![wefton_transports::runtime_identity::RuntimeIdentity {
            runtime_id: "pi.pi".into(),
            runtime_version: "1.10.0".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            binary_hash: "751cbf0ae60a3783a90c9490798cfdd79fa2e49fda1125ea8a87658af6a1b4f2".into(),
            schema_hash: None,
            protocol_id: Some("pi.pi.one-shot.v1".into()),
        }]
    }

    #[test]
    fn windows_network_refusals_share_one_bilingual_line() {
        for reason in [
            "network_enforcement_unavailable",
            "network_allowlist_refused",
        ] {
            let error = refusal(reason);
            assert_eq!(error.message, NetworkMode::WINDOWS_FULL_ONLY, "{reason}");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into()))
            );
        }
    }

    #[test]
    #[rustfmt::skip]
    fn dispatcher_network_follows_the_project_policy() {
        #[cfg(target_os = "linux")]
        {
            super::super::retained_plan::tests::planner_builds_requests_the_launch_accepts();
            let mut reviewer_policies = 0;
            super::super::retained_plan::tests::with_planned_policies(true, |policy, _| {
                if policy.role == "reviewer" { reviewer_policies += 1; }
            });
            assert_eq!(reviewer_policies, 3);
        }
        for (network, role, expected) in [
            ("full", "dispatcher", NetworkMode::Full), ("allowlist", "dispatcher", NetworkMode::Allowlist),
            ("full", "worker", NetworkMode::Full), ("full", "reviewer", NetworkMode::Full),
            ("full", "researcher", NetworkMode::Full), ("none", "dispatcher", NetworkMode::None),
            ("none", "worker", NetworkMode::None), ("none", "engineer", NetworkMode::None), ("none", "reviewer", NetworkMode::None),
            ("none", "researcher", NetworkMode::None),
            ("full", "integrator", NetworkMode::Full), ("none", "integrator", NetworkMode::None),
        ] {
            let root = tempfile::tempdir().unwrap();
            let repo = root.path().join("repo"); std::fs::create_dir(&repo).unwrap();
            let context = GlobalContext { data_dir: root.path().into(), data_source: "test".into(), actor: None, project: None, json_output: false, platform: std::env::consts::OS.into() };
            let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
            let handles = Arc::new(service_handles(&graph));
            let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
            let id = "proj_11111111111111111111111111111111";
            let sandbox = JsonValue::Object([("network".into(), JsonValue::String(network.into()))].into_iter().collect());
            let policy = JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect());
            inputs.state.store().insert("projects", &InsertRecord { id: id.into(), fields: [("repo".into(), JsonValue::String(repo.to_str().unwrap().into())), ("policy".into(), policy), ("policyRevision".into(), JsonValue::Number(JsonNumber::Unsigned(1)))].into_iter().collect() }).unwrap();
            inputs.state.project_store(id).unwrap().insert("agents", &InsertRecord { id: "a".into(), fields: [("projectId".into(), JsonValue::String(id.into())), ("role".into(), JsonValue::String(role.into())), ("runtimePluginId".into(), JsonValue::String("openai.codex".into()))].into_iter().collect() }).unwrap();
            // The session host creates the dispatcher's pack folder before a launch.
            std::fs::create_dir_all(wefton_foundation::core_path_key::dispatch_pack_dir(root.path(), id, "a")).unwrap();
            let host = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap();
            let mut scope = host.clone(); scope.project_id = Some(id.into());
            let owner = ScopedCurrentPolicy::new(inputs.state.clone(), host).with_admitted_identities(codex_admitted());
            let launch = LaunchScope { project_id: id.into(), agent_id: "a".into(), session_id: "s".into(), mode: RuntimeWriteAccess::Read };
            assert_eq!(owner.facts(&scope, &launch, "openai.codex").unwrap().network, expected, "{role} {network}");
        }
    }

    #[test]
    fn pi_network_is_always_none_whatever_the_project_says() {
        for network in ["full", "allowlist", "none"] {
            let root = tempfile::tempdir().unwrap();
            let repo = root.path().join("repo");
            std::fs::create_dir(&repo).unwrap();
            let context = GlobalContext {
                data_dir: root.path().into(),
                data_source: "test".into(),
                actor: None,
                project: None,
                json_output: false,
                platform: std::env::consts::OS.into(),
            };
            let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
            let handles = Arc::new(service_handles(&graph));
            let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
            let id = "proj_11111111111111111111111111111111";
            let sandbox = JsonValue::Object(
                [("network".into(), JsonValue::String(network.into()))]
                    .into_iter()
                    .collect(),
            );
            let policy = JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect());
            inputs
                .state
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: id.into(),
                        fields: [
                            (
                                "repo".into(),
                                JsonValue::String(repo.to_str().unwrap().into()),
                            ),
                            ("policy".into(), policy),
                            (
                                "policyRevision".into(),
                                JsonValue::Number(JsonNumber::Unsigned(1)),
                            ),
                        ]
                        .into_iter()
                        .collect(),
                    },
                )
                .unwrap();
            inputs
                .state
                .project_store(id)
                .unwrap()
                .insert(
                    "agents",
                    &InsertRecord {
                        id: "a".into(),
                        fields: [
                            ("projectId".into(), JsonValue::String(id.into())),
                            ("role".into(), JsonValue::String("worker".into())),
                            ("runtimePluginId".into(), JsonValue::String("pi.pi".into())),
                        ]
                        .into_iter()
                        .collect(),
                    },
                )
                .unwrap();
            let host = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap();
            let mut scope = host.clone();
            scope.project_id = Some(id.into());
            let owner = ScopedCurrentPolicy::new(inputs.state.clone(), host)
                .with_admitted_identities(pi_admitted());
            let launch = LaunchScope {
                project_id: id.into(),
                agent_id: "a".into(),
                session_id: "s".into(),
                mode: RuntimeWriteAccess::Read,
            };
            let facts = owner.facts(&scope, &launch, "pi.pi");
            if cfg!(windows) {
                let error = match facts {
                    Err(error) => error,
                    Ok(_) => panic!("pi worker is not admitted on Windows"),
                };
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String(
                        "current_policy_agent_unconfirmed".into()
                    ))
                );
            } else {
                assert_eq!(facts.unwrap().network, NetworkMode::None, "{network}");
            }
        }
    }

    #[test]
    fn scoped_owner_refuses_missing_host_identities_and_untrusted_actor() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let context = GlobalContext {
            data_dir: root.path().into(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
        let handles = Arc::new(service_handles(&graph));
        let (inputs, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
        let id = "proj_11111111111111111111111111111111";
        let sandbox = JsonValue::Object(
            [("network".into(), JsonValue::String("none".into()))]
                .into_iter()
                .collect(),
        );
        let policy = JsonValue::Object([("sandbox".into(), sandbox)].into_iter().collect());
        inputs
            .state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        (
                            "repo".into(),
                            JsonValue::String(repo.to_str().unwrap().into()),
                        ),
                        ("policy".into(), policy),
                        (
                            "policyRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
        inputs
            .state
            .project_store(id)
            .unwrap()
            .insert(
                "agents",
                &InsertRecord {
                    id: "a".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String(id.into())),
                        ("role".into(), JsonValue::String("worker".into())),
                        (
                            "runtimePluginId".into(),
                            JsonValue::String("openai.codex".into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
        let host = wefton_host_state::platform_scope::platform_scope(root.path()).unwrap();
        let mut scoped = host.clone();
        scoped.project_id = Some(id.into());
        let owner = ScopedCurrentPolicy::new(inputs.state.clone(), host)
            .with_admitted_identities(codex_admitted());
        let launch = LaunchScope {
            project_id: id.into(),
            agent_id: "a".into(),
            session_id: "s".into(),
            mode: RuntimeWriteAccess::Write,
        };
        let missing = owner.current(&scoped, &launch).unwrap_err();
        assert_eq!(missing.code, ErrorCode::PluginNotReady);
        assert_eq!(
            missing.details.get("reason"),
            Some(&JsonValue::String(
                "current_policy_retained_owner_missing".into()
            ))
        );
        let mut wrong_launch = launch.clone();
        wrong_launch.project_id = "other".into();
        let wrong = owner.current(&scoped, &wrong_launch).unwrap_err();
        assert_eq!(
            wrong.details.get("reason"),
            Some(&JsonValue::String(
                "current_policy_scope_unconfirmed".into()
            ))
        );
        inputs
            .state
            .store()
            .update("projects", id, Some(1), &mut |_| Ok(None))
            .unwrap();
        let stale = owner.current(&scoped, &launch).unwrap_err();
        assert_eq!(
            stale.details.get("reason"),
            Some(&JsonValue::String(
                "current_policy_revision_unconfirmed".into()
            ))
        );
        scoped.data_dir_identity.push('x');
        assert!(owner.current(&scoped, &launch).is_err());
    }

    /// A pair an old setup recorded outside wefton's own place is
    /// refused without exception, even with a matching approval, and the
    /// decoy is never opened (the refusal happens at selection, before any
    /// read; Tier-2 proves the same through `binding::resolve`). The decoy
    /// is a fifo: opening it blocks, so a regression that reads before
    /// refusing hangs the attempt and the bounded wait turns red.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn codex_stale_approved_pair_outside_logins_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let fakehome = tmp.path().join("fakehome");
        let decoy = fakehome.join(".codex/auth.json");
        std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
        let raw = std::ffi::CString::new(decoy.to_str().unwrap()).unwrap();
        // SAFETY: the path is a fresh NUL-free CString in our own tempdir.
        assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
        let pair = serde_json::json!({
            "codexSignInFile": decoy.to_str().unwrap(),
            "codexSignInApprovedFile": decoy.to_str().unwrap(),
        });
        std::fs::write(data.join("context.json"), pair.to_string()).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let context = data.clone();
        std::thread::spawn(move || {
            let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&context).unwrap();
            let _ = send.send(super::codex_sign_in_file(&fs).unwrap_err());
        });
        let error = receive
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the refusal must not open the decoy (a fifo blocks)");
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "current_policy_sign_in_outside_logins".into()
            )),
            "{error:?}"
        );
        assert!(
            error.message.contains("`wefton login codex`"),
            "{}",
            error.message
        );
        // The decoy stands untouched: still a fifo, never replaced.
        use std::os::unix::fs::FileTypeExt;
        assert!(
            std::fs::symlink_metadata(&decoy)
                .unwrap()
                .file_type()
                .is_fifo(),
            "the decoy must not be opened"
        );
        assert!(super::stale_outside_codex_pair(&pair, &data));
        let own = data.join("logins/openai.codex/auth.json");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, b"{}").unwrap();
        assert!(!super::stale_outside_codex_pair(
            &serde_json::json!({"codexSignInFile": own.to_str().unwrap()}),
            &data
        ));
        assert!(!super::stale_outside_codex_pair(
            &serde_json::json!({}),
            &data
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn strip_stale_codex_pair_drops_both_keys_and_names_the_remedy() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let outside = tmp.path().join("old/.codex/auth.json");
        let mut document = serde_json::json!({
            "codexSignInFile": outside.to_str().unwrap(),
            "codexSignInApprovedFile": outside.to_str().unwrap(),
            "dataDir": data.to_str().unwrap(),
        });
        assert!(super::strip_stale_codex_pair(&mut document, &data));
        assert!(document.get("codexSignInFile").is_none());
        assert!(document.get("codexSignInApprovedFile").is_none());
        assert_eq!(document.get("dataDir").unwrap(), data.to_str().unwrap());
        assert!(!super::strip_stale_codex_pair(&mut document, &data));
        let line = super::stale_codex_pair_line();
        assert!(line.contains("`wefton login codex`"), "{line}");
        assert!(line.contains("請執行 `wefton login codex`"), "{line}");
        assert_eq!(line.lines().count(), 1, "one line: {line}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn strip_stale_codex_pair_file_leaves_good_context_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        // Missing context: nothing to do.
        assert!(!super::strip_stale_codex_pair_file(&data));
        // Own-store pair: kept.
        let own = data.join("logins/openai.codex/auth.json");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, b"{}").unwrap();
        std::fs::write(
            data.join("context.json"),
            serde_json::json!({"codexSignInFile": own.to_str().unwrap()}).to_string(),
        )
        .unwrap();
        assert!(!super::strip_stale_codex_pair_file(&data));
        // Stale outside pair: dropped, rest kept.
        std::fs::write(
            data.join("context.json"),
            serde_json::json!({
                "codexSignInFile": "/made/up/.codex/auth.json",
                "codexSignInApprovedFile": "/made/up/.codex/auth.json",
                "dataDir": data.to_str().unwrap(),
            })
            .to_string(),
        )
        .unwrap();
        assert!(super::strip_stale_codex_pair_file(&data));
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(data.join("context.json")).unwrap())
                .unwrap();
        assert!(after.get("codexSignInFile").is_none());
        assert_eq!(after.get("dataDir").unwrap(), data.to_str().unwrap());
    }

    /// An own-store path whose holder is missing (signed
    /// out, logins dir removed, first run before any login) still points
    /// INSIDE `<data>/logins` lexically. It must not count as a stale
    /// outside pair, or setup/login will delete a good record with a false
    /// "outside" line.
    #[cfg(target_os = "linux")]
    #[test]
    fn brk_ownjoin_p1_inside_path_missing_file_is_not_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        // Case A: no logins dir at all, inside path recorded.
        let inside = data.join("logins/openai.codex/auth.json");
        let document = serde_json::json!({
            "codexSignInFile": inside.to_str().unwrap(),
            "codexSignInApprovedFile": inside.to_str().unwrap(),
        });
        assert!(
            !super::stale_outside_codex_pair(&document, &data),
            "inside path without a logins dir must not be stale: {document}"
        );
        // Case B: logins dir exists, holder file missing.
        std::fs::create_dir_all(data.join("logins/openai.codex")).unwrap();
        assert!(
            !super::stale_outside_codex_pair(&document, &data),
            "inside path with a missing holder must not be stale: {document}"
        );
        // The file helper must leave such a context alone too.
        std::fs::write(data.join("context.json"), document.to_string()).unwrap();
        assert!(
            !super::strip_stale_codex_pair_file(&data),
            "strip must keep an inside path whose holder is missing"
        );
    }

    /// `codex_sign_in_file` must not report an inside
    /// path with a missing holder as `outside_logins`. The file is inside
    /// wefton's own place; it is unsigned-in, not outside. The refusal
    /// says so and names the one remedy.
    #[cfg(target_os = "linux")]
    #[test]
    fn brk_ownjoin_p1_codex_file_inside_missing_is_not_outside() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let inside = data.join("logins/openai.codex/auth.json");
        std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
        // Holder missing on purpose: signed out.
        std::fs::write(
            data.join("context.json"),
            serde_json::json!({"codexSignInFile": inside.to_str().unwrap()}).to_string(),
        )
        .unwrap();
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap();
        let error = super::codex_sign_in_file(&fs).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                "current_policy_sign_in_not_signed_in".into()
            )),
            "{error:?}"
        );
        assert!(error.message.contains("not signed in"), "{}", error.message);
        assert!(
            error.message.contains("run `wefton login codex`"),
            "{}",
            error.message
        );
    }

    /// `strip_stale_codex_pair_file` must not follow a
    /// symlinked `context.json`. Following it overwrites a file outside the
    /// data dir (design: `O_NOFOLLOW` everywhere).
    #[cfg(target_os = "linux")]
    #[test]
    fn brk_ownjoin_p1_strip_refuses_symlink_context() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let outside = tmp.path().join("outside.json");
        let stale = serde_json::json!({
            "codexSignInFile": "/made/up/.codex/auth.json",
            "codexSignInApprovedFile": "/made/up/.codex/auth.json",
            "dataDir": data.to_str().unwrap(),
        })
        .to_string();
        std::fs::write(&outside, &stale).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("context.json")).unwrap();
        assert!(
            !super::strip_stale_codex_pair_file(&data),
            "strip must refuse a symlinked context.json"
        );
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            stale,
            "a symlinked context target must stand untouched"
        );
    }

    /// Dropping the stale pair must replace `context.json`
    /// atomically (temp + rename), not truncate it in place. A crash or
    /// `ENOSPC` mid-`write` otherwise loses the whole setup context.
    #[cfg(target_os = "linux")]
    #[test]
    fn brk_ownjoin_p1_strip_writes_atomically() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("context.json"),
            serde_json::json!({
                "codexSignInFile": "/made/up/.codex/auth.json",
                "codexSignInApprovedFile": "/made/up/.codex/auth.json",
                "dataDir": data.to_str().unwrap(),
            })
            .to_string(),
        )
        .unwrap();
        let before = std::fs::metadata(data.join("context.json")).unwrap().ino();
        assert!(super::strip_stale_codex_pair_file(&data));
        let after = std::fs::metadata(data.join("context.json")).unwrap().ino();
        assert_ne!(
            before, after,
            "strip must replace context.json by rename (new inode), not truncate"
        );
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
#[path = "current_policy_e2e.rs"]
mod e2e;

#[cfg(all(test, windows))]
#[path = "../../tests/it/win_verified_endpoints/signed.rs"]
mod signed;
#[cfg(all(test, windows))]
#[path = "../../tests/it/current_policy/retained_owner.rs"]
mod windows_e2e;
