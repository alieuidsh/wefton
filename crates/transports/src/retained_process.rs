use crate::session_rpc::{NativeRpcEvidenceContext, invalid_request};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_contracts::{platform_records::PlatformDeadline, platform_tree_records::*};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_execution_ports::transport::{
    RetainedRuntimeBinding, RuntimeOpenRequest, RuntimeWriteAccess,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn mismatch() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "retained launch binding mismatch".into(),
        details: Default::default(),
    }
}

fn local_dos_path(path: &Path) -> Option<&str> {
    let path = path.to_str()?;
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    match path.as_bytes() {
        [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic() => Some(path),
        _ => None,
    }
}

pub(crate) fn verified_mxc_cwd(
    request: &RuntimeOpenRequest,
    admission: &NativeRpcEvidenceContext,
    method: &str,
) -> Result<Option<PathBuf>, WeftonError> {
    let Some(bound) = request
        .retained_backend
        .as_ref()
        .filter(|bound| bound.request().scope.os == "windows")
    else {
        return Ok(None);
    };
    let proof = bound
        .backend()
        .verified_mxc_launch(bound.request(), bound.started())?;
    let version = &proof.version_evidence;
    if let NativeRpcEvidenceContext::Scoped(context) = admission
        && context.scope == request.scope
        && context.os == bound.request().scope.os
        && context.binary_path
            == std::path::Path::new(&bound.request().version.canonical_executable_identity)
        && context.runtime_id == version.runtime_id
        && context.version == version.runtime_version
        && context.binary_hash == version.binary_hash
        && context.schema_hash == version.schema_hash
        && context.evidence_ref == version.evidence_ref
        && context.expires_at == version.expires_at
        && (request.cwd == proof.cwd
            || local_dos_path(&request.cwd)
                .zip(local_dos_path(&proof.cwd))
                .is_some_and(|(requested, verified)| requested == verified))
    {
        return Ok(Some(proof.cwd));
    }
    Err(invalid_request(
        "Invalid retained runtime binding",
        method,
        "retained_binding_mismatch",
        "isolation",
    ))
}

pub(crate) struct RetainedProcess {
    binding: RetainedRuntimeBinding,
    process: Arc<dyn ProcessPort>,
    taken: Mutex<bool>,
    /// Expected selected-account login overlay, resolved once from the open
    /// request through the shared helper. `None` on the
    /// legacy single-login path. `spawn` refuses any environment that does
    /// not carry it, so the retained container can never be handed over for
    /// a different login than the one it was launched with.
    expected_login: Option<wefton_contracts::child_env::ChildEnvironment>,
}

impl RetainedProcess {
    pub(crate) fn new(
        binding: RetainedRuntimeBinding,
        process: Arc<dyn ProcessPort>,
        open: &RuntimeOpenRequest,
        reviewed_version: &str,
    ) -> Result<Self, WeftonError> {
        let request = binding.request();
        let started = binding.started();
        let write = match open.write_access {
            RuntimeWriteAccess::Write => "rw",
            RuntimeWriteAccess::Read => "ro",
        };
        if request.version.selected_version != open.plugin_version
            || open.plugin_version != reviewed_version
            || request.runtime_id != open.runtime_id
            || request.mode != open.mode
            || request.cancel_ref != open.cancellation_ref
            || request.policy.work_access != write
            || request.work.project_id != open.scope.project_id
            || request.work.agent_id != open.scope.agent_id
            || request.work.session_id != open.scope.session_id
            || request.work.scope != request.scope
            || open.scope.mode != open.write_access
            || started.scope != request.scope
            || started.tree.scope != request.scope
            || started.work != request.work
            || started.request_id != request.request_id
            || started.selected_version != request.version
            || started.effective_policy_revision != request.policy.policy_revision
            || started.stdio_refs.len() != 3
            || started.tree.owner_epoch != request.work.owner_epoch
            // The retained container was launched for one login; the open
            // must ask for that same login, never a different one.
            || request.account_login_ref != open.account_login_ref
        {
            return Err(mismatch());
        }
        // Fail closed on an unknown selected login before handing over the
        // retained stdio, the same way the one-shot path refuses the open.
        let expected_login = crate::account_login::resolve_account_login_env(
            &open.runtime_id,
            &open.account_login_ref,
        )?;
        Ok(Self {
            binding,
            process,
            taken: Mutex::new(false),
            expected_login,
        })
    }
    fn close_request(
        &self,
        request: &TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_records::BackendSpawnRequest, WeftonError> {
        if request.tree != self.binding.started().tree || request.scope != request.tree.scope {
            return Err(mismatch());
        }
        let mut actual = self.binding.request().clone();
        actual.deadline = request.deadline.clone();
        Ok(actual)
    }

    pub(crate) fn take_started_stdio(&self) -> Result<ChildHandle, WeftonError> {
        let mut taken = self.taken.lock().map_err(|_| mismatch())?;
        if *taken {
            return Err(mismatch());
        }
        let started = self.binding.started();
        let child = self.binding.backend().take_stdio(
            self.binding.request(),
            &started.tree,
            &started.stdio_refs,
        )?;
        *taken = true;
        if child.tree != started.tree {
            let _ = self
                .binding
                .backend()
                .stop(self.binding.request(), &started.tree);
            drop(child);
            let _ = self
                .binding
                .backend()
                .close(self.binding.request(), &started.tree);
            return Err(mismatch());
        }
        Ok(child)
    }
}

/// A launch the retained Muse sandbox cannot serve: says which choice does not
/// match the pair the sandbox was launched with, and the command that
/// repairs it. The bound pair comes from the binding itself, through
/// the same one function the outer spawn reads, so an old sandbox is
/// never used with other values.
#[cfg(target_os = "linux")]
fn launch_choice_mismatch(
    agent: &str,
    bound: &(Option<String>, Option<String>),
    model: Option<&wefton_contracts::wire_model::WireModelId>,
    effort: Option<&str>,
) -> Option<WeftonError> {
    let asked = crate::meta_muse::bound_pair(model, effort);
    if asked == *bound {
        return None;
    }
    let mut wrong = Vec::new();
    if asked.0 != bound.0 {
        wrong.push((
            "model",
            asked.0.as_deref().unwrap_or("unset"),
            bound.0.as_deref().unwrap_or("unset"),
        ));
    }
    if asked.1 != bound.1 {
        wrong.push((
            "effort",
            asked.1.as_deref().unwrap_or("unset"),
            bound.1.as_deref().unwrap_or("unset"),
        ));
    }
    let (en, zh): (Vec<_>, Vec<_>) = wrong
        .iter()
        .map(|(field, asked, takes)| {
            (
                format!("{field} is {asked}, this retained launch serves {takes}"),
                format!("{field} 是 {asked}，此保留的啟動只提供 {takes}"),
            )
        })
        .unzip();
    let flag = |field| {
        wrong
            .iter()
            .find(|(found, _, _)| *found == field)
            .map(|(_, _, takes)| *takes)
    };
    let repair =
        wefton_contracts::launch_answer::set_model_repair(agent, flag("model"), flag("effort"));
    let mut error = mismatch();
    error.message = format!(
        "retained launch binding mismatch: {}. Repair: {repair} / 保留的啟動綁定不符：{}。修正：{repair}",
        en.join("; "),
        zh.join("；")
    );
    Some(error)
}

#[cfg(target_os = "linux")]
pub fn retained_muse_process(
    open: &RuntimeOpenRequest,
) -> Result<Arc<dyn ProcessPort>, WeftonError> {
    let binding = open.retained_backend.clone().ok_or_else(mismatch)?;
    if open
        .model
        .as_deref()
        .is_some_and(|model| model.contains('\0'))
        || open
            .effort
            .as_deref()
            .is_some_and(|effort| effort.contains('\0'))
    {
        return Err(mismatch());
    }
    let bound = crate::meta_muse::bound_pair(
        binding.request().model.as_ref(),
        binding.request().effort.as_deref(),
    );
    if let Some(error) = launch_choice_mismatch(
        &open.scope.agent_id,
        &bound,
        open.model.as_ref(),
        open.effort.as_deref(),
    ) {
        return Err(error);
    }
    if open.runtime_id != "meta.muse"
        || open.mode != "one-shot"
        || binding.request().scope.os != "linux"
        || binding.request().session_id != open.session_id
        || binding.request().compact != open.compact
        || !binding
            .backend()
            .outer_bubblewrap_verified(binding.started())
    {
        return Err(mismatch());
    }
    let process = binding.process().cloned().ok_or_else(mismatch)?;
    Ok(Arc::new(RetainedProcess::new(
        binding,
        process,
        open,
        &open.plugin_version,
    )?))
}

#[cfg(target_os = "linux")]
pub fn retained_pi_process(open: &RuntimeOpenRequest) -> Result<Arc<dyn ProcessPort>, WeftonError> {
    let binding = open.retained_backend.clone().ok_or_else(mismatch)?;
    // Unlike Muse, pi takes no pinned model or effort: the turn's route
    // (the model) selects the relay mapping on the host, and the fixed
    // sandbox argument list carries no model or thinking flag.
    if open.runtime_id != "pi.pi"
        || open.mode != "one-shot"
        || binding.request().scope.os != "linux"
        || !binding
            .backend()
            .outer_bubblewrap_verified(binding.started())
    {
        return Err(mismatch());
    }
    let process = binding.process().cloned().ok_or_else(mismatch)?;
    Ok(Arc::new(RetainedProcess::new(
        binding,
        process,
        open,
        &open.plugin_version,
    )?))
}

#[cfg(windows)]
pub fn take_prepared_stdio(
    binding: RetainedRuntimeBinding,
    open: &RuntimeOpenRequest,
) -> Result<(Arc<dyn ProcessPort>, ChildHandle), WeftonError> {
    if !binding.backend().outer_mxc_verified(binding.started()) {
        return Err(mismatch());
    }
    let process = binding.process().cloned().ok_or_else(mismatch)?;
    let retained = RetainedProcess::new(binding, process, open, &open.plugin_version)?;
    let child = retained.take_started_stdio()?;
    Ok((Arc::new(retained), child))
}

impl ProcessPort for RetainedProcess {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        self.process.git_runner()
    }

    fn spawn(&self, spawn: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        // The retained container was launched with one login; the spawn
        // environment must carry that same login (resolved through the shared
        // helper, exactly as the one-shot path applies it). Anything else is
        // refused before the started stdio is handed over.
        if let Some(expected) = self.expected_login.as_ref()
            && expected
                .iter()
                .any(|(name, value)| spawn.environment.get(name) != Some(value))
        {
            return Err(mismatch());
        }
        // Test seam: the handover below swallows argv in
        // favour of the already-started stdio; expose the received argv to the
        // bound launcher so tests can assert on it. Default is a no-op.
        self.process.observe_retained_spawn(spawn);
        self.take_started_stdio()
    }

    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(mismatch())
    }
    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        if tree != &self.binding.started().tree {
            return Err(mismatch());
        }
        self.process.wait_exit(tree, deadline)
    }
    fn end_reason_unreadable(&self, tree: &ProcessTreeIdentity) -> bool {
        tree == &self.binding.started().tree && self.process.end_reason_unreadable(tree)
    }
    fn oom_killed(&self, tree: &ProcessTreeIdentity) -> bool {
        if tree != &self.binding.started().tree {
            return false;
        }
        self.process.oom_killed(tree)
    }
    fn process_limit(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
        if tree != &self.binding.started().tree {
            return None;
        }
        self.process.process_limit(tree)
    }

    fn limit_stop_reason(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Option<wefton_execution_ports::process::LimitStop> {
        if tree != &self.binding.started().tree {
            return None;
        }
        self.process.limit_stop_reason(tree)
    }
    fn check_fresh_identity(
        &self,
        request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        self.process.check_fresh_identity(request)
    }
    fn sample_activity(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.process.sample_activity(tree)
    }
    fn sample_process_members(&self, tree: &ProcessTreeIdentity) -> Option<Vec<(u32, String)>> {
        if tree != &self.binding.started().tree {
            return None;
        }
        self.process.sample_process_members(tree)
    }
    fn cancellation_requested(&self, cancel: &str) -> Result<bool, WeftonError> {
        self.process.cancellation_requested(cancel)
    }
    fn stop_for_stream_drain(&self, request: &TreeCloseRequest) -> Result<bool, WeftonError> {
        let actual = self.close_request(request)?;
        self.binding.backend().stop(&actual, &request.tree)?;
        Ok(true)
    }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        let actual = self.close_request(request)?;
        self.binding.backend().close(&actual, &request.tree)?;
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec![request.tree.tree_id.clone()],
            unconfirmed_scopes: vec![],
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod choice_mismatch_tests {
    #[test]
    fn the_refusal_names_the_choice_and_the_repair_command() {
        use wefton_contracts::wire_model::WireModelId;
        let id = |model: &str| WireModelId::resolve("meta.muse", &[], Some(model));
        let bound = (Some("muse-spark-1.3".to_owned()), Some("high".to_owned()));
        // The same pair the sandbox was launched with is accepted,
        // whatever it is: the binding decides, not a fixed table.
        let spark = id("muse-spark-1.3");
        assert!(
            super::launch_choice_mismatch("agent_1", &bound, spark.as_ref(), Some("high"))
                .is_none()
        );
        // An effortless turn restarts a launch bound to a level.
        assert!(
            super::launch_choice_mismatch("agent_1", &bound, None, None).is_some(),
            "unset effort differs from the bound high"
        );
        let effortless = (None, None);
        assert!(
            super::launch_choice_mismatch("agent_1", &effortless, None, None).is_none(),
            "an effortless binding resumes"
        );
        let other = (Some("muse-ember-1.1".to_owned()), Some("low".to_owned()));
        let ember = id("muse-ember-1.1");
        assert!(
            super::launch_choice_mismatch("agent_1", &other, ember.as_ref(), Some("low")).is_none()
        );
        // Another pair is refused with the bound values and the repair.
        let error =
            super::launch_choice_mismatch("agent_1", &bound, spark.as_ref(), Some("medium"))
                .expect("medium differs from the bound high");
        assert!(
            error
                .message
                .contains("effort is medium, this retained launch serves high")
                && error.message.contains(
                    "wefton agent set-model agent_1 --effort high --actor 'agent:<leader>|human:<name>'"
                ),
            "{}",
            error.message
        );
        let error = super::launch_choice_mismatch("agent_1", &bound, ember.as_ref(), Some("high"))
            .expect("another model differs from the bound one");
        assert!(
            error
                .message
                .contains("model is muse-ember-1.1, this retained launch serves muse-spark-1.3"),
            "{}",
            error.message
        );
    }
}
