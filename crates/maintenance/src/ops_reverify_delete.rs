use std::path::{Component, Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind};
use wefton_state_ports::store::StatePorts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    ChangedIdentity,
    Owned,
    OwnerChanged,
    Escape,
    Ineligible,
}

impl SkipReason {
    pub fn code(&self) -> &'static str {
        match self {
            SkipReason::ChangedIdentity => "changed_identity",
            SkipReason::Owned => "owned",
            SkipReason::OwnerChanged => "owner_changed",
            SkipReason::Escape => "escape",
            SkipReason::Ineligible => "ineligible",
        }
    }
}

#[derive(Debug)]
pub enum DeleteOutcome {
    Deleted,
    Skipped(SkipReason),
    Failed(WeftonError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerExpectation {
    Absent {
        collection: String,
        id: String,
    },
    Present {
        collection: String,
        id: String,
        version: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Eligibility {
    Any,
    Orphan {
        collection: String,
        id: String,
    },
    RecordVersion {
        collection: String,
        id: String,
        version: u64,
    },
    TaskTerminal {
        collection: String,
        id: String,
        status_field: String,
        terminal: Vec<String>,
    },
    AgePastCutoff {
        cutoff: std::time::SystemTime,
    },
}

/// Files at or below this size carry a content hash in the plan, so a
/// replacement that reuses the inode with the same size and a forged mtime
/// is still detected on filesystems without birth time (e.g. overlayfs,
/// where `birth_time` falls back to `UNIX_EPOCH`).
const CONTENT_HASH_MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedDelete {
    pub target_id: String,
    pub actor: String,
    pub root: PathBuf,
    pub relative: PathBuf,
    pub identity: Option<EntryIdentity>,
    pub size: Option<u64>,
    pub modified: Option<std::time::SystemTime>,
    pub content_sha256: Option<[u8; 32]>,
    pub owner: OwnerExpectation,
    pub eligibility: Eligibility,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSpec {
    pub target_id: String,
    pub actor: String,
    pub root: PathBuf,
    pub relative: PathBuf,
    pub owner: OwnerExpectation,
    pub eligibility: Eligibility,
}

fn invalid(message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

fn same_identity(a: &EntryIdentity, b: &EntryIdentity) -> bool {
    a.device == b.device && a.inode == b.inode && a.birth_time == b.birth_time && a.kind == b.kind
}

fn sha256_of(bytes: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Hash the current bytes when the recorded size fits the evidence cap.
/// Returns `None` when the content cannot be read or no longer fits, in
/// which case callers fall back to the identity/size/mtime checks.
fn current_content_hash(
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &Path,
    size: u64,
) -> Option<[u8; 32]> {
    if size > CONTENT_HASH_MAX_BYTES {
        return None;
    }
    // Old boundary implementations predate bounded reads and answer
    // `Unsupported`: only then is the plain read a compatibility fallback.
    // Any other failure, including `LimitExceeded` for a file that grew
    // past the cap, refuses the hash instead of reading without a bound.
    let bytes = match boundary.read_bounded(relative, CONTENT_HASH_MAX_BYTES as usize + 1) {
        Ok(bytes) => bytes,
        Err(error) if error.code == ErrorCode::Unsupported => boundary.read(relative).ok()?,
        Err(_) => return None,
    };
    if bytes.len() as u64 != size {
        return None;
    }
    Some(sha256_of(&bytes))
}

fn open_boundary(
    state: &dyn StatePorts,
    root: &Path,
) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
    let pin = state.filesystem().checked_path(root, false)?;
    let identity = pin
        .identity()
        .ok_or_else(|| invalid("delete root identity is unavailable", "root_identity"))?;
    pin.check_parents()?;
    pin.check()?;
    state
        .filesystem()
        .acquire(&wefton_state_ports::filesystem::AcquisitionRequest {
            registered_source: root.to_path_buf(),
            authorized_identity: identity,
        })
}

pub fn capture_plan(state: &dyn StatePorts, spec: PlanSpec) -> Result<PlannedDelete, WeftonError> {
    if spec.target_id.is_empty() || spec.actor.is_empty() {
        return Err(invalid(
            "planned delete needs a target id and actor",
            "plan_invalid",
        ));
    }
    validate_relative(&spec.relative)
        .map_err(|_| invalid("planned delete path escapes its root", "plan_escape"))?;
    let boundary = open_boundary(state, &spec.root)?;
    let identity = boundary
        .stat(&spec.relative)?
        .ok_or_else(|| invalid("planned delete target is missing", "target_missing"))?;
    let absolute = spec.root.join(&spec.relative);
    let evidence = if identity.kind == EntryKind::File {
        state
            .filesystem()
            .entry_stat_with_len(&absolute)
            .map(|(stat, len)| (Some(stat.modified), Some(len)))
    } else {
        Ok((
            state
                .filesystem()
                .entry_stat(&absolute)
                .ok()
                .map(|stat| stat.modified),
            None,
        ))
    };
    let content_sha256 = if identity.kind == EntryKind::File {
        evidence
            .as_ref()
            .ok()
            .and_then(|(_, size)| *size)
            .and_then(|len| current_content_hash(boundary.as_ref(), &spec.relative, len))
    } else {
        None
    };
    boundary.close()?;
    let (modified, size) = evidence?;
    Ok(PlannedDelete {
        target_id: spec.target_id,
        actor: spec.actor,
        root: spec.root,
        relative: spec.relative,
        identity: Some(identity),
        size,
        modified,
        content_sha256,
        owner: spec.owner,
        eligibility: spec.eligibility,
    })
}

fn validate_relative(relative: &Path) -> Result<(), ()> {
    if relative.as_os_str().is_empty() || relative.is_absolute() {
        return Err(());
    }
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(());
    }
    Ok(())
}

fn audit_line(
    state: &dyn StatePorts,
    plan: &PlannedDelete,
    outcome: &str,
    reason: &str,
) -> Result<(), WeftonError> {
    let data = JsonValue::Object(std::collections::BTreeMap::from([
        (
            "target".to_string(),
            JsonValue::String(plan.target_id.clone()),
        ),
        (
            "path".to_string(),
            JsonValue::String(plan.relative.display().to_string()),
        ),
        (
            "outcome".to_string(),
            JsonValue::String(outcome.to_string()),
        ),
        ("reason".to_string(), JsonValue::String(reason.to_string())),
        (
            "bucket".to_string(),
            JsonValue::String(if outcome == "skipped" {
                "skipped (changed)".to_string()
            } else {
                "deleted".to_string()
            }),
        ),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &plan.actor,
        &format!("reverify_delete.{outcome}"),
        &JsonValue::String(plan.target_id.clone()),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

fn skip(
    state: &dyn StatePorts,
    plan: &PlannedDelete,
    reason: SkipReason,
) -> Result<DeleteOutcome, WeftonError> {
    audit_line(state, plan, "skipped", reason.code())?;
    Ok(DeleteOutcome::Skipped(reason))
}

pub fn verify_then_delete(state: &dyn StatePorts, plan: &PlannedDelete) -> DeleteOutcome {
    verify_then_delete_recording(state, plan, || {
        audit_line(state, plan, "deleted", "deleted")
    })
}

/// Record a successful removal before closing the boundary. Callers that also
/// own a durable row can journal that transition and audit it with the row.
pub fn verify_then_delete_recording(
    state: &dyn StatePorts,
    plan: &PlannedDelete,
    record: impl FnOnce() -> Result<(), WeftonError>,
) -> DeleteOutcome {
    match verify_and_delete(state, plan, record) {
        Ok(outcome) => outcome,
        Err(error) => DeleteOutcome::Failed(error),
    }
}

fn verify_and_delete(
    state: &dyn StatePorts,
    plan: &PlannedDelete,
    record: impl FnOnce() -> Result<(), WeftonError>,
) -> Result<DeleteOutcome, WeftonError> {
    if validate_relative(&plan.relative).is_err() {
        return skip(state, plan, SkipReason::Escape);
    }
    let boundary = open_boundary(state, &plan.root)?;
    let outcome = verify_with_boundary(state, plan, boundary.as_ref()).and_then(|outcome| {
        if matches!(outcome, DeleteOutcome::Deleted) {
            record()?;
        }
        Ok(outcome)
    });
    if let Err(error) = boundary.close()
        && matches!(outcome, Ok(DeleteOutcome::Deleted))
    {
        return Err(error);
    }
    outcome
}

fn verify_with_boundary(
    state: &dyn StatePorts,
    plan: &PlannedDelete,
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
) -> Result<DeleteOutcome, WeftonError> {
    let real_root = state.filesystem().real_path(&plan.root)?;
    let absolute = plan.root.join(&plan.relative);
    let real_target = match state.filesystem().real_path(&absolute) {
        Ok(path) => path,
        Err(error) if error.code == ErrorCode::NotFound => {
            return skip(state, plan, SkipReason::ChangedIdentity);
        }
        Err(error) => return Err(error),
    };
    if !real_target.starts_with(&real_root) {
        return skip(state, plan, SkipReason::Escape);
    }
    let current = match boundary.stat(&plan.relative) {
        Ok(Some(identity)) => identity,
        Ok(None) => return skip(state, plan, SkipReason::ChangedIdentity),
        Err(error) if error.code == ErrorCode::Forbidden => {
            return skip(state, plan, SkipReason::Escape);
        }
        Err(error) => return Err(error),
    };
    if let Some(expected) = &plan.identity
        && !same_identity(expected, &current)
    {
        return skip(state, plan, SkipReason::ChangedIdentity);
    }
    match &plan.owner {
        OwnerExpectation::Absent { collection, id } => {
            if state.store().get(collection, id)?.is_some() {
                return skip(state, plan, SkipReason::Owned);
            }
        }
        OwnerExpectation::Present {
            collection,
            id,
            version,
        } => {
            let still = state
                .store()
                .get(collection, id)?
                .is_some_and(|row| row.version == *version);
            if !still {
                return skip(state, plan, SkipReason::OwnerChanged);
            }
        }
    }
    match &plan.eligibility {
        Eligibility::Any => {}
        Eligibility::Orphan { collection, id } => {
            if state.store().get(collection, id)?.is_some() {
                return skip(state, plan, SkipReason::Owned);
            }
        }
        Eligibility::RecordVersion {
            collection,
            id,
            version,
        } => {
            if state
                .store()
                .get(collection, id)?
                .is_none_or(|row| row.version != *version)
            {
                return skip(state, plan, SkipReason::Ineligible);
            }
        }
        Eligibility::TaskTerminal {
            collection,
            id,
            status_field,
            terminal,
        } => {
            let row = state.store().get(collection, id)?;
            let terminal_now = row.as_ref().is_some_and(|row| {
                matches!(row.fields.get(status_field), Some(JsonValue::String(status)) if terminal.iter().any(|want| want == status))
            });
            if !terminal_now {
                return skip(state, plan, SkipReason::Ineligible);
            }
        }
        Eligibility::AgePastCutoff { cutoff } => {
            let stat = state.filesystem().entry_stat(&absolute)?;
            if stat.modified > *cutoff {
                return skip(state, plan, SkipReason::Ineligible);
            }
        }
    }
    if current.kind == EntryKind::File {
        let (stat, len) = state.filesystem().entry_stat_with_len(&absolute)?;
        if plan.size != Some(len) || plan.modified != Some(stat.modified) {
            return skip(state, plan, SkipReason::ChangedIdentity);
        }
        if let Some(expected) = plan.content_sha256 {
            let unchanged = current_content_hash(boundary, &plan.relative, len)
                .is_some_and(|actual| actual == expected);
            if !unchanged {
                return skip(state, plan, SkipReason::ChangedIdentity);
            }
        }
    }
    match current.kind {
        EntryKind::Directory => {
            if !boundary.remove_tree_expect(&plan.relative, &current)? {
                return skip(state, plan, SkipReason::ChangedIdentity);
            }
        }
        EntryKind::File => {
            let owned = boundary.acquire_owned(&plan.relative, &current, &plan.target_id)?;
            owned.remove()?;
        }
    }
    Ok(DeleteOutcome::Deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wefton_state_ports::filesystem::FilesystemBoundary;

    fn boundary_error(code: ErrorCode) -> WeftonError {
        WeftonError {
            code,
            message: "fake boundary failure".to_string(),
            details: Default::default(),
        }
    }

    /// A boundary whose bounded read fails with a fixed error while the
    /// plain read counts its calls, so the test sees the fallback happen.
    struct FallbackProbe {
        bounded_error: ErrorCode,
        plain_reads: AtomicUsize,
    }

    impl FilesystemBoundary for FallbackProbe {
        fn identity(&self) -> EntryIdentity {
            EntryIdentity {
                device: 0,
                inode: 0,
                birth_time: std::time::UNIX_EPOCH,
                kind: EntryKind::Directory,
            }
        }

        fn validate_for_launch(&self) -> Result<(), WeftonError> {
            Ok(())
        }

        fn lease(
            &self,
            _relative: &Path,
            _options: &wefton_state_ports::filesystem::LeaseOptions,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn stat(&self, _relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
            Ok(None)
        }

        fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
            Ok(Vec::new())
        }

        fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
            self.plain_reads.fetch_add(1, Ordering::SeqCst);
            Ok(vec![7u8; 4])
        }

        fn read_bounded(
            &self,
            _relative: &Path,
            _max_bytes: usize,
        ) -> Result<Vec<u8>, WeftonError> {
            Err(boundary_error(self.bounded_error))
        }

        fn create_file(
            &self,
            _relative: &Path,
            _bytes: &[u8],
            _permissions: u32,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn create_directory(
            &self,
            _relative: &Path,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
            Ok(None)
        }

        fn create_symlink(
            &self,
            _relative: &Path,
            _target: &Path,
            _directory: bool,
        ) -> Result<(), WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn acquire_owned(
            &self,
            _relative: &Path,
            _expected: &EntryIdentity,
            _ownership_ref: &str,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn new_child_destination(
            &self,
            _relative: &Path,
        ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError>
        {
            Err(boundary_error(ErrorCode::Unsupported))
        }

        fn close(self: Box<Self>) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    #[test]
    fn content_hash_falls_back_to_plain_read_only_when_bounded_is_unsupported() {
        let legacy = FallbackProbe {
            bounded_error: ErrorCode::Unsupported,
            plain_reads: AtomicUsize::new(0),
        };
        assert!(
            current_content_hash(&legacy, Path::new("small.txt"), 4).is_some(),
            "an old boundary without bounded reads must still hash through the plain read"
        );
        assert_eq!(legacy.plain_reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn content_hash_refuses_the_hash_when_bounded_read_hits_its_limit() {
        for code in [ErrorCode::LimitExceeded, ErrorCode::NotFound] {
            let probe = FallbackProbe {
                bounded_error: code,
                plain_reads: AtomicUsize::new(0),
            };
            assert!(
                current_content_hash(&probe, Path::new("grown.txt"), 4).is_none(),
                "{code:?} from the bounded read must refuse the hash"
            );
            assert_eq!(
                probe.plain_reads.load(Ordering::SeqCst),
                0,
                "{code:?} must never fall back to the unbounded read"
            );
        }
    }
}
