use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use wefton_feature_ports::intake::{EffectAuthorization, EffectScope};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, LeaseOptions, ListedEntry,
    ListedFiles, OwnedEntry, PinnedEntry, RenameDestination,
};
const READ: &str = "file.read";
const WRITE: &str = "file.write";

fn refusal(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "filesystem operation refused".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}
fn unavailable() -> WeftonError {
    refusal("authorization_unavailable")
}

fn workspace_identity(id: &EntryIdentity) -> Result<String, WeftonError> {
    let (sign, elapsed, recovered) = match id.birth_time.duration_since(UNIX_EPOCH) {
        Ok(d) => ('+', d, UNIX_EPOCH.checked_add(d)),
        Err(error) => {
            let d = error.duration();
            ('-', d, UNIX_EPOCH.checked_sub(d))
        }
    };
    if recovered != Some(id.birth_time) {
        return Err(unavailable());
    }
    let kind = match id.kind {
        EntryKind::File => 'f',
        EntryKind::Directory => 'd',
    };
    Ok(format!(
        "ei1:{}:{}:{kind}:{sign}{}:{:09}",
        id.device,
        id.inode,
        elapsed.as_secs(),
        elapsed.subsec_nanos()
    ))
}

pub(super) fn acquire(
    request: &AcquisitionRequest,
    principal: &str,
    scope: &EffectScope,
    effects: Arc<dyn EffectAuthorization>,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    if scope.workspace_root.as_ref().map(|path| path.as_os_str())
        != Some(request.registered_source.as_os_str())
        || scope.workspace_identity.as_deref()
            != Some(workspace_identity(&request.authorized_identity)?.as_str())
    {
        return Err(refusal("scope_mismatch"));
    }
    Ok(Box::new(Boundary {
        raw: super::acquire_filesystem_boundary(request)?,
        gate: Gate(Arc::new(Context {
            principal: principal.into(),
            scope: scope.clone(),
            effects,
            destinations: Mutex::new(HashMap::new()),
        })),
    }))
}

#[derive(Clone)]
struct Gate(Arc<Context>);
struct Context {
    principal: String,
    scope: EffectScope,
    effects: Arc<dyn EffectAuthorization>,
    destinations: Mutex<HashMap<usize, Arc<DestinationRecord>>>,
}

impl Gate {
    fn scope(&self, path: &Path) -> Result<EffectScope, WeftonError> {
        super::relative_parts(path)?;
        let resource = path.to_str().ok_or_else(super::unsafe_path)?;
        let resource = (!resource.is_empty()).then_some(resource);
        let mut scope = self.0.scope.clone();
        if scope.resource.is_some() && scope.resource.as_deref() != resource {
            return Err(refusal("scope_mismatch"));
        }
        scope.resource = resource.map(str::to_owned);
        Ok(scope)
    }

    fn handoff<T>(
        &self,
        action: &str,
        scope: &EffectScope,
        effect: impl FnOnce() -> Result<T, WeftonError>,
    ) -> Result<T, WeftonError> {
        let principal = &self.0.principal;
        let effects = &self.0.effects;
        let evidence = effects.authorize_effect(principal, action, scope)?;
        let mut effect = Some(effect);
        let mut result = None;
        effects.with_effect(&evidence, principal, action, scope, &mut || {
            result = Some(effect.take().ok_or_else(unavailable)?());
            Ok(())
        })?;
        result.ok_or_else(unavailable)?
    }

    fn register(
        &self,
        scope: EffectScope,
        raw: Capability,
    ) -> Result<Box<Destination>, WeftonError> {
        let record = Arc::new(DestinationRecord {
            scope,
            raw: Mutex::new(raw),
        });
        let handle = Box::new(Destination {
            gate: self.clone(),
            record: record.clone(),
        });
        let mut targets = self.0.destinations.lock().map_err(|_| unavailable())?;
        targets.insert(key(handle.as_ref()), record);
        Ok(handle)
    }
}
struct Boundary {
    raw: Box<dyn FilesystemBoundary>,
    gate: Gate,
}

macro_rules! forward {
    (owned; $($method:ident($($arg:ident: $ty:ty),*);)*) => {
        $(
            fn $method(&self, path: &Path, $($arg: $ty),*) -> Result<Box<dyn OwnedEntry>, WeftonError> {
                self.owned(path, || self.raw.$method(path, $($arg),*))
            }
        )*
    };
    ($action:expr; $($method:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(
            fn $method(&self, path: &Path, $($arg: $ty),* ) -> Result<$ret, WeftonError> {
                self.gate.handoff($action, &self.gate.scope(path)?, || self.raw.$method(path, $($arg),*))
            }
        )*
    };
}

impl FilesystemBoundary for Boundary {
    fn identity(&self) -> EntryIdentity {
        self.raw.identity()
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        let scope = self.gate.scope(Path::new(""))?;
        self.gate
            .handoff(WRITE, &scope, || self.raw.validate_for_launch())
    }

    fn clear_review_scratch(
        &self,
        deadline: std::time::Instant,
    ) -> Result<Option<wefton_state_ports::filesystem::ScratchLock>, WeftonError> {
        let scope = self.gate.scope(Path::new(""))?;
        self.gate
            .handoff(WRITE, &scope, || self.raw.clear_review_scratch(deadline))
    }

    fn lease(
        &self,
        path: &Path,
        options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let scope = self.gate.scope(path)?;
        let raw = self
            .gate
            .handoff(READ, &scope, || self.raw.lease(path, options))?;
        Ok(Box::new(Lease {
            raw,
            scope,
            gate: self.gate.clone(),
        }))
    }

    fn visit_names(
        &self,
        path: &Path,
        after: u64,
        limit: usize,
        visitor: &mut dyn FnMut(&std::ffi::OsStr) -> Result<bool, WeftonError>,
    ) -> Result<u64, WeftonError> {
        self.gate.handoff(READ, &self.gate.scope(path)?, || {
            self.raw.visit_names(path, after, limit, visitor)
        })
    }

    fn retire_entry(
        &self,
        source: Option<&Path>,
        stage: &Path,
        expected: &EntryIdentity,
        modified: Option<std::time::SystemTime>,
        owner: &str,
    ) -> Result<(), WeftonError> {
        let target = self.gate.scope(stage)?;
        let retire = || {
            self.gate.handoff(WRITE, &target, || {
                self.raw
                    .retire_entry(source, stage, expected, modified, owner)
            })
        };
        if let Some(path) = source {
            self.gate.handoff(WRITE, &self.gate.scope(path)?, retire)
        } else {
            retire()
        }
    }

    forward!(READ;
        stat() -> Option<EntryIdentity>;
        sync_directory() -> ();
        list() -> Vec<PathBuf>;
        list_entries() -> Vec<ListedEntry>;
        list_entries_bounded(max_entries: usize, max_name_bytes: usize) -> Vec<ListedEntry>;
        list_file_metadata_bounded(max_entries: usize, max_name_bytes: usize, time_budget: Duration) -> ListedFiles;
        read() -> Vec<u8>;
        read_bounded(max_bytes: usize) -> Vec<u8>;
        digest_file(max_bytes: u64) -> (u64, String);
        read_link() -> Option<PathBuf>;
        read_logs_bounded(max_bytes: usize, max_runs: usize, timeout: Duration) -> Option<(Vec<u8>, bool)>;
        file_mode(expected: &EntryIdentity) -> u32;
    );

    forward!(WRITE;
        create_symlink(target: &Path, directory: bool) -> ();
        remove_link() -> ();
        remove_tree() -> ();
        remove_tree_expect(expected: &EntryIdentity) -> bool;
        replace_log_bounded(bytes: &[u8], truncated: bool, job_bytes: usize, max_runs: usize, timeout: Duration) -> ();
        set_read_only(readonly: bool) -> ();
    );

    fn create_file_from(
        &self,
        path: &Path,
        source: &mut dyn std::io::Read,
        permissions: u32,
    ) -> Result<(Box<dyn OwnedEntry>, u64), WeftonError> {
        let mut written = 0;
        let entry = self.owned(path, || {
            let (entry, length) = self.raw.create_file_from(path, source, permissions)?;
            written = length;
            Ok(entry)
        })?;
        Ok((entry, written))
    }

    forward!(owned;
        create_file(bytes: &[u8], permissions: u32);
        create_directory();
        acquire_owned(expected: &EntryIdentity, ownership_ref: &str);
    );

    fn new_child_destination(
        &self,
        path: &Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        let scope = self.gate.scope(path)?;
        let raw = self
            .gate
            .handoff(WRITE, &scope, || self.raw.new_child_destination(path))?;
        Ok(self.gate.register(scope, Capability::Absent(raw))?)
    }

    fn new_rename_destination(
        &self,
        path: &Path,
    ) -> Result<Box<dyn RenameDestination>, WeftonError> {
        let scope = self.gate.scope(path)?;
        let raw = self
            .gate
            .handoff(WRITE, &scope, || self.raw.new_rename_destination(path))?;
        Ok(self.gate.register(scope, Capability::Absent(raw))?)
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.raw.close()
    }
}

impl Boundary {
    fn owned(
        &self,
        path: &Path,
        effect: impl FnOnce() -> Result<Box<dyn OwnedEntry>, WeftonError>,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let scope = self.gate.scope(path)?;
        let raw = self.gate.handoff(WRITE, &scope, effect)?;
        Ok(self.gate.register(scope, Capability::Owned(raw))?)
    }
}
struct Lease {
    raw: Box<dyn PinnedEntry>,
    scope: EffectScope,
    gate: Gate,
}

impl PinnedEntry for Lease {
    fn identity(&self) -> Option<EntryIdentity> {
        self.gate
            .handoff(READ, &self.scope, || Ok(self.raw.identity()))
            .ok()
            .flatten()
    }

    fn check(&self) -> Result<(), WeftonError> {
        self.gate.handoff(READ, &self.scope, || self.raw.check())
    }

    fn check_parents(&self) -> Result<(), WeftonError> {
        self.gate
            .handoff(READ, &self.scope, || self.raw.check_parents())
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.raw.close()
    }
}
enum Capability {
    Owned(Box<dyn OwnedEntry>),
    Absent(Box<dyn RenameDestination>),
    Released,
}

impl Capability {
    fn owned(&mut self) -> Result<&mut dyn OwnedEntry, WeftonError> {
        if let Self::Owned(raw) = self {
            return Ok(raw.as_mut());
        }
        Err(unavailable())
    }

    fn destination(&mut self) -> Result<&mut dyn RenameDestination, WeftonError> {
        match self {
            Self::Owned(raw) => Ok(raw.as_mut()),
            Self::Absent(raw) => Ok(raw.as_mut()),
            Self::Released => Err(unavailable()),
        }
    }
}

struct Destination {
    gate: Gate,
    record: Arc<DestinationRecord>,
}
struct DestinationRecord {
    scope: EffectScope,
    raw: Mutex<Capability>,
}

impl DestinationRecord {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Capability>, WeftonError> {
        self.raw.lock().map_err(|_| unavailable())
    }
}
fn key(destination: &dyn RenameDestination) -> usize {
    std::ptr::from_ref(destination).cast::<()>() as usize
}

impl Drop for Destination {
    fn drop(&mut self) {
        if let Ok(mut destinations) = self.gate.0.destinations.lock() {
            destinations.remove(&key(self));
        }
    }
}
impl RenameDestination for Destination {}

impl Destination {
    fn write_effect(
        &self,
        effect: impl FnOnce() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.gate.handoff(WRITE, &self.record.scope, effect)
    }
}
impl OwnedEntry for Destination {
    fn identity(&self) -> EntryIdentity {
        let raw = self.record.raw.lock();
        match &*raw.unwrap_or_else(std::sync::PoisonError::into_inner) {
            Capability::Owned(raw) => raw.identity(),
            _ => unreachable!("only an owned capability implements this port externally"),
        }
    }

    fn file_metadata(&self) -> Result<(std::time::SystemTime, u64), WeftonError> {
        self.gate.handoff(READ, &self.record.scope, || {
            self.record.lock()?.owned()?.file_metadata()
        })
    }

    fn write(&mut self, bytes: &[u8], permissions: u32) -> Result<(), WeftonError> {
        self.write_effect(|| self.record.lock()?.owned()?.write(bytes, permissions))
    }

    fn rename(&mut self, destination: &mut dyn RenameDestination) -> Result<(), WeftonError> {
        let context = &self.gate.0;
        let targets = context.destinations.lock().map_err(|_| unavailable())?;
        let target = targets
            .get(&key(destination))
            .filter(|target| target.scope == self.record.scope)
            .cloned();
        drop(targets);
        let target = target.ok_or_else(|| refusal("cross_scope_rename_unsupported"))?;
        self.write_effect(|| {
            let mut source = self.record.lock()?;
            source.owned()?.rename(target.lock()?.destination()?)
        })
    }

    fn sync(&mut self) -> Result<(), WeftonError> {
        self.write_effect(|| self.record.lock()?.owned()?.sync())
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        self.write_effect(|| {
            let mut raw = self.record.lock()?;
            match std::mem::replace(&mut *raw, Capability::Released) {
                Capability::Owned(raw) => raw.remove(),
                _ => Err(unavailable()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
    use wefton_feature_ports::intake::EffectEvidence;

    #[derive(Default)]
    struct Owner {
        mode: AtomicUsize,
        handoffs: AtomicUsize,
    }

    impl EffectAuthorization for Owner {
        fn authorize_effect(
            &self,
            principal: &str,
            operation: &str,
            scope: &EffectScope,
        ) -> Result<EffectEvidence, WeftonError> {
            if self.mode.load(Relaxed) == 1 {
                return Err(refusal("grant_denied"));
            }
            Ok(EffectEvidence {
                decision_id: "mock".into(),
                principal: principal.into(),
                operation: operation.into(),
                scope: scope.clone(),
                authorization_revision: 1,
            })
        }

        fn with_effect(
            &self,
            evidence: &EffectEvidence,
            principal: &str,
            action: &str,
            scope: &EffectScope,
            effect: &mut dyn FnMut() -> Result<(), WeftonError>,
        ) -> Result<(), WeftonError> {
            assert_eq!(principal, "human:test");
            assert!(matches!(scope.resource.as_deref(), Some("entry" | "other")));
            assert_eq!(&evidence.scope, scope);
            assert_eq!(evidence.operation, action);
            if self.mode.load(Relaxed) == 2 {
                return Err(unavailable());
            }
            self.handoffs.fetch_add(1, Relaxed);
            effect()
        }

        fn with_native_writer(
            &self,
            _: &EffectEvidence,
            _: &str,
            _: &EffectScope,
            _: &[EffectScope],
            _: &mut dyn FnMut() -> Result<ProcessTreeIdentity, WeftonError>,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            panic!("file operations must not admit a native writer")
        }
    }

    fn assert_reason<T>(result: Result<T, WeftonError>, reason: &str) {
        let error = result.err().expect("operation must be refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(error.details["reason"], JsonValue::String(reason.into()));
    }

    #[test]
    fn authorized_boundary_checks_each_handoff_and_refuses_cross_scope_rename() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let request = AcquisitionRequest {
            authorized_identity: crate::fs_identity::checked_path(&root, false)
                .unwrap()
                .identity()
                .unwrap(),
            registered_source: root.clone(),
        };
        let scope = EffectScope {
            project_id: Some("project:test".into()),
            workspace_root: Some(root.clone()),
            workspace_identity: Some(workspace_identity(&request.authorized_identity).unwrap()),
            resource: None,
            task_id: None,
            runtime_id: None,
            plugin_id: None,
            run_id: None,
        };
        let owner = Arc::new(Owner::default());
        let fs = crate::fs_boundary::authorized_filesystem_boundary(
            &request,
            "human:test",
            &scope,
            owner.clone(),
        )
        .unwrap();
        let path = Path::new("entry");
        owner.mode.store(1, Relaxed);
        assert_reason(fs.create_file(path, b"denied", 0o600), "grant_denied");
        assert!(!root.join(path).exists());
        owner.mode.store(0, Relaxed);
        let mut same = fs.new_child_destination(path).unwrap();
        let mut other = fs.new_child_destination(Path::new("other")).unwrap();
        let mut source = fs.create_file(path, b"allowed", 0o600).unwrap();
        assert_eq!(fs.read(path).unwrap(), b"allowed");
        assert_reason(fs.read(Path::new("../outside")), "EUNSAFE");
        owner.mode.store(2, Relaxed);
        assert_reason(source.write(b"denied", 0o600), "authorization_unavailable");
        owner.mode.store(0, Relaxed);

        let prior = owner.handoffs.load(Relaxed);
        assert_reason(
            source.rename(other.as_mut()),
            "cross_scope_rename_unsupported",
        );
        assert_eq!(owner.handoffs.load(Relaxed), prior);
        assert_reason(source.rename(same.as_mut()), "EUNSAFE");
        assert_eq!(owner.handoffs.load(Relaxed), prior + 1);
        assert_eq!(std::fs::read(root.join(path)).unwrap(), b"allowed");
        assert!(!root.join("other").exists());
    }
}
