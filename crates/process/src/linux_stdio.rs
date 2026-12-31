use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError, PlatformErrorClass};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_execution_ports::linux_launch_inputs::{
    RetainedStdio, StdioRetentionFailure, StdioRetentionPort,
};
use wefton_execution_ports::process::ChildHandle;

const CAPACITY: usize = 1024;

struct Entry {
    request: BackendSpawnRequest,
    tree: ProcessTreeIdentity,
    refs: Vec<String>,
    state: State,
}
enum State {
    Held(Box<ChildHandle>),
    Released,
}
#[derive(Default)]
struct Entries {
    next: u64,
    slots: BTreeMap<String, Entry>,
}

#[derive(Default)]
pub struct NativeStdioRetention {
    entries: Mutex<Entries>,
}

fn refusal(
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
) -> PlatformError {
    PlatformError {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        deadline_exceeded: class == PlatformErrorClass::Deadline,
        class,
        reason_code: reason.into(),
        retryable: false,
        phase: "linux_stdio".into(),
        owned_identity: None,
        message_key: String::new(),
        message_args: Default::default(),
        remedy_key: String::new(),
    }
}
fn mismatch(request: &BackendSpawnRequest) -> PlatformError {
    refusal(
        request,
        PlatformErrorClass::Conflict,
        "stdio_binding_mismatch",
    )
}
fn matches(entry: &Entry, request: &BackendSpawnRequest, tree: &ProcessTreeIdentity) -> bool {
    let mut request = request.clone();

    request.deadline = entry.request.deadline.clone();
    entry.request == request && entry.tree == *tree
}
fn valid(request: &BackendSpawnRequest) -> bool {
    !request.request_id.is_empty()
        && !request.work.attempt_id.is_empty()
        && request.scope == request.work.scope
        && request.scope.project_id.as_deref() == Some(request.work.project_id.as_str())
        && request.runtime_id == request.work.runtime_id
        && !request.work.mode.is_empty()
        && !request.mode.is_empty()
        && request.mode == request.version.mode
}
impl StdioRetentionPort for NativeStdioRetention {
    fn stderr_snippet(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Option<String> {
        use std::io::Read;
        use wefton_execution_ports::linux_launch_inputs::{
            STDIO_SNIPPET_BYTES, truncate_snippet_tail,
        };
        let mut entries = self.entries.lock().ok()?;
        let entry = entries.slots.get_mut(&tree.tree_id)?;
        if !matches(entry, request, tree) {
            return None;
        }
        let State::Held(child) = &mut entry.state else {
            return None;
        };
        // Swap in an empty reader first so the entry stays usable (a later
        // `take`/`release` still works) even if the read below times out.
        let mut stderr = std::mem::replace(&mut child.stderr, Box::new(std::io::empty()));
        drop(entries);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Keep only the tail while draining: the sandbox tool reports
            // its own error last, and the pipe is bounded in memory.
            let mut raw = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                match stderr.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        raw.extend_from_slice(&chunk[..count]);
                        if raw.len() > STDIO_SNIPPET_BYTES * 4 {
                            raw.drain(..raw.len() - STDIO_SNIPPET_BYTES * 4);
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = sender.send(raw);
        });
        // The writer end belongs to a failed launch, so EOF normally arrives
        // at once; the timeout only guards against an inherited pipe held
        // open elsewhere.
        let raw = receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or_default();
        if raw.is_empty() {
            return None;
        }
        let text = truncate_snippet_tail(&String::from_utf8_lossy(&raw)).to_owned();
        if text.is_empty() { None } else { Some(text) }
    }
    fn preflight(&self, request: &BackendSpawnRequest) -> Result<(), PlatformError> {
        if request.deadline.remaining_ms == 0 {
            return Err(refusal(
                request,
                PlatformErrorClass::Deadline,
                "stdio_deadline",
            ));
        }
        if !valid(request) {
            return Err(mismatch(request));
        }
        let mut entries = self.entries.lock().map_err(|_| mismatch(request))?;
        if entries.slots.len() >= CAPACITY {
            entries
                .slots
                .retain(|_, entry| !matches!(entry.state, State::Released));
        }
        if entries.slots.len() >= CAPACITY {
            return Err(refusal(
                request,
                PlatformErrorClass::Conflict,
                "stdio_capacity",
            ));
        }
        Ok(())
    }
    fn retain(
        &self,
        request: &BackendSpawnRequest,
        child: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure> {
        let fail = |error, child| StdioRetentionFailure { error, child };
        if request.deadline.remaining_ms == 0 {
            return Err(fail(
                refusal(request, PlatformErrorClass::Deadline, "stdio_deadline"),
                child,
            ));
        }
        if !valid(request)
            || child.tree.scope != request.scope
            || child.tree.tree_id.is_empty()
            || !(child.tree.assignment_status == AssignmentStatus::Verified
                || (child.tree.supervision_mechanism == SupervisionMechanism::ProcessGroup
                    && child.tree.assignment_status == AssignmentStatus::NotApplicable))
            || child.tree.owner_epoch != request.work.owner_epoch
        {
            return Err(fail(mismatch(request), child));
        }
        let mut entries = match self.entries.lock() {
            Ok(entries) => entries,
            Err(_) => return Err(fail(mismatch(request), child)),
        };
        if entries.slots.len() >= CAPACITY {
            entries
                .slots
                .retain(|_, entry| !matches!(entry.state, State::Released));
        }
        if entries.slots.len() >= CAPACITY {
            return Err(fail(
                refusal(request, PlatformErrorClass::Conflict, "stdio_capacity"),
                child,
            ));
        }
        if entries.slots.contains_key(&child.tree.tree_id) {
            return Err(fail(mismatch(request), child));
        }
        let Some(next) = entries.next.checked_add(1) else {
            return Err(fail(
                refusal(request, PlatformErrorClass::Conflict, "stdio_capacity"),
                child,
            ));
        };
        entries.next = next;
        let refs = ["stdin", "stdout", "stderr"]
            .into_iter()
            .map(|stream| format!("stdio:{next}:{stream}"))
            .collect::<Vec<_>>();
        let tree = child.tree.clone();
        entries.slots.insert(
            tree.tree_id.clone(),
            Entry {
                request: request.clone(),
                tree: tree.clone(),
                refs: refs.clone(),
                state: State::Held(Box::new(child)),
            },
        );
        Ok(RetainedStdio {
            tree,
            stdio_refs: refs,
        })
    }
    fn take(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        refs: &[String],
    ) -> Result<ChildHandle, PlatformError> {
        let mut entries = self.entries.lock().map_err(|_| mismatch(request))?;
        let entry = entries
            .slots
            .get(&tree.tree_id)
            .ok_or_else(|| mismatch(request))?;
        if !matches(entry, request, tree)
            || entry.refs != refs
            || !matches!(entry.state, State::Held(_))
        {
            return Err(mismatch(request));
        }
        let entry = entries
            .slots
            .remove(&tree.tree_id)
            .expect("validated entry");
        match entry.state {
            State::Held(child) => Ok(*child),
            State::Released => unreachable!("validated held state"),
        }
    }
    fn release(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError> {
        let mut entries = self.entries.lock().map_err(|_| mismatch(request))?;
        let entry = entries
            .slots
            .get_mut(&tree.tree_id)
            .ok_or_else(|| mismatch(request))?;
        if !matches(entry, request, tree) {
            return Err(mismatch(request));
        }
        match std::mem::replace(&mut entry.state, State::Released) {
            State::Held(child) => {
                drop(child);
                Ok(())
            }
            State::Released => Ok(()),
        }
    }
}

#[cfg(test)]
mod snippet_tests {
    use super::*;
    use wefton_contracts::platform_policy_records as policy;
    use wefton_contracts::platform_records as records;
    use wefton_contracts::platform_tree_records as trees;

    fn scope() -> records::PlatformScope {
        records::PlatformScope {
            os: "linux".into(),
            user_identity: "uid:1".into(),
            data_dir_identity: "/data".into(),
            project_id: Some("p".into()),
        }
    }

    fn request() -> BackendSpawnRequest {
        BackendSpawnRequest {
            interface_revision: "test".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: scope(),
            reason_code: "test".into(),
            work: trees::WorkIdentity {
                interface_revision: "test".into(),
                schema_version: 1,
                request_id: "req-1".into(),
                scope: scope(),
                reason_code: "test".into(),
                project_id: "p".into(),
                agent_id: "a".into(),
                run_id: "run".into(),
                session_id: "s".into(),
                turn_id: None,
                attempt_id: "att".into(),
                request_message_ids: Vec::new(),
                task_ids: Vec::new(),
                runtime_id: "rt".into(),
                mode: "m".into(),
                context_identity_ref: "c".into(),
                owner_epoch: 7,
                checkpoint_ref: None,
                stop_intent_revision: 0,
                predecessor_attempt_id: None,
            },
            parent_tree: None,
            version: policy::LaunchVersionIdentity {
                interface_revision: "test".into(),
                schema_version: 1,
                request_id: "req-1".into(),
                scope: scope(),
                reason_code: "test".into(),
                runtime_id: "rt".into(),
                mode: "m".into(),
                install_id: "i".into(),
                selected_version: "v".into(),
                artifact_identity: "a".into(),
                canonical_executable_identity: "e".into(),
                asset_identities: Vec::new(),
                verification_record_ref: "v".into(),
                capability_record_ref: "c".into(),
                active_generation: 1,
                known_good_ref: None,
                provenance_ref: "p".into(),
                integrity_evidence: policy::IntegrityEvidence::NotPublished,
            },
            lease: policy::InstallationLease {
                interface_revision: "test".into(),
                schema_version: 1,
                request_id: "req-1".into(),
                scope: scope(),
                reason_code: "test".into(),
                lease_id: "l".into(),
                runtime_id: "rt".into(),
                install_id: "i".into(),
                version_identity_ref: "v".into(),
                purpose: policy::LeasePurpose::RunUse,
                owner_identity: "o".into(),
                owner_epoch: 7,
                fencing_revision: 1,
                expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
                operation_id: "op".into(),
            },
            policy: policy::EffectivePolicy {
                interface_revision: "test".into(),
                schema_version: 1,
                request_id: "req-1".into(),
                scope: scope(),
                reason_code: "test".into(),
                actor_ref: "actor".into(),
                authorization_revision: 1,
                policy_revision: 1,
                role: "role".into(),
                work_access: "rw".into(),
                approved_root_identities: Vec::new(),
                reference_roots: Vec::new(),
                review_roots: Vec::new(),
                data_mounts: Vec::new(),
                git_metadata_roots: Vec::new(),
                git_metadata_authority: None,
                state_identity: "s".into(),
                version_evidence: None,
                sign_in_store_access_ref: String::new(),
                install_identity: "i".into(),
                env_name_allowlist: Vec::new(),
                secret_ref_names: Vec::new(),
                network: policy::NetworkPolicy {
                    mode: policy::NetworkMode::None,
                    domain_policy_ref: None,
                    native_cidr_policy_ref: None,
                },
                effective_limits: Default::default(),
                stop_intent_revision: 0,
            },
            profile_ref: "profile".into(),
            runtime_id: "rt".into(),
            mode: "m".into(),
            argv_template_ref: "argv".into(),
            transient_input_ref: "input".into(),
            deadline: records::PlatformDeadline {
                operation_id: "op".into(),
                phase: "spawn".into(),
                remaining_ms: 60_000,
                absolute_not_after_utc: None,
                clock_evidence: records::ClockEvidence::Unconfirmed,
            },
            cancel_ref: "cancel".into(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        }
    }

    fn tree() -> ProcessTreeIdentity {
        trees::ProcessTreeIdentity {
            interface_revision: "test".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: scope(),
            reason_code: "test".into(),
            tree_id: "tree-1".into(),
            work_identity_ref: "w".into(),
            owner_epoch: 7,
            boot_identity: "b".into(),
            root_pid: 1,
            root_start_identity: "s".into(),
            supervision_ref: "s".into(),
            supervision_mechanism: trees::SupervisionMechanism::ProcessGroup,
            assignment_status: trees::AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: "m".into(),
            lifecycle_claim_ref: "l".into(),
            backend_invocation_id: "b".into(),
            launch_version_ref: "v".into(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        }
    }

    fn child(stderr: &[u8]) -> ChildHandle {
        ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::Cursor::new(Vec::new())),
            stdout: Box::new(std::io::Cursor::new(Vec::new())),
            stderr: Box::new(std::io::Cursor::new(stderr.to_vec())),
        }
    }

    #[test]
    fn snippet_returns_canned_stderr_and_keeps_entry_usable() {
        use wefton_execution_ports::linux_launch_inputs::StdioRetentionPort;
        let retention = NativeStdioRetention::default();
        let request = request();
        let retained = retention
            .retain(&request, child(b"bwrap: setup failed: boom"))
            .unwrap_or_else(|_| panic!("retain"));
        let snippet = retention.stderr_snippet(&request, &retained.tree);
        assert_eq!(snippet.as_deref(), Some("bwrap: setup failed: boom"));
        // The entry still works afterwards: take returns the child, and the
        // replacement stderr is readable (empty).
        let mut taken = retention
            .take(&request, &retained.tree, &retained.stdio_refs)
            .unwrap_or_else(|_| panic!("take"));
        let mut rest = String::new();
        use std::io::Read;
        taken.stderr.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "");
    }

    #[test]
    fn snippet_bounds_long_output_to_the_tail() {
        use wefton_execution_ports::linux_launch_inputs::{
            STDIO_SNIPPET_BYTES, StdioRetentionPort,
        };
        let retention = NativeStdioRetention::default();
        let request = request();
        let text = format!("{}{}", "noise ".repeat(4096), "bwrap: tail-error");
        let retained = retention
            .retain(&request, child(text.as_bytes()))
            .unwrap_or_else(|_| panic!("retain"));
        let snippet = retention.stderr_snippet(&request, &retained.tree).unwrap();
        assert!(snippet.ends_with("bwrap: tail-error"), "{snippet:?}");
        assert!(snippet.len() <= STDIO_SNIPPET_BYTES, "{snippet:?}");
        assert!(retention.release(&request, &retained.tree).is_ok());
    }

    #[test]
    fn snippet_is_none_without_output_or_entry() {
        use wefton_execution_ports::linux_launch_inputs::StdioRetentionPort;
        let retention = NativeStdioRetention::default();
        let request = request();
        assert_eq!(retention.stderr_snippet(&request, &tree()), None);
        let retained = retention
            .retain(&request, child(b""))
            .unwrap_or_else(|_| panic!("retain"));
        assert_eq!(retention.stderr_snippet(&request, &retained.tree), None);
    }
}
