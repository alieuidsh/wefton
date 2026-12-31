use super::{StorePort, default_lock_options};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub struct ProjectLock {
    project: String,
    after_release: std::cell::RefCell<Vec<Box<dyn FnOnce()>>>,
    lock: Box<dyn super::AdvisoryLock>,
    _order: super::authority_reentry::ProjectLockGuard,
}

impl std::fmt::Debug for ProjectLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectLock")
            .field("project", &self.project)
            .finish()
    }
}

impl ProjectLock {
    pub fn acquire(store: &dyn StorePort, project: &str) -> Result<Self, WeftonError> {
        Self::acquire_within(store, project, default_lock_options().timeout)
    }

    /// Like [`Self::acquire`], but waits up to `timeout` for the current
    /// holder. The lock is an operating-system file lock that its holder
    /// releases when it exits, so a longer wait never takes a held lock.
    pub fn acquire_within(
        store: &dyn StorePort,
        project: &str,
        timeout: std::time::Duration,
    ) -> Result<Self, WeftonError> {
        if project.trim().is_empty()
            || project.contains(['/', '\\', '\0'])
            || project.contains("..")
        {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "Invalid project scope".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("continuity_project_scope_invalid".into()),
                )]),
            });
        }
        let path = std::path::PathBuf::from(format!("locks/project-{project}.lock"));
        let options = super::LockOptions {
            timeout,
            ..default_lock_options()
        };
        let lock = store.acquire_file_lock(&path, &options)?;
        let order = super::authority_reentry::enter_project();
        Ok(Self {
            project: project.into(),
            after_release: Default::default(),
            lock,
            _order: order,
        })
    }

    pub fn touch(&self) -> Result<(), WeftonError> {
        self.lock.touch()
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    /// Best-effort work which needs another project lock. Only run after
    /// explicit successful release, never during unwinding or implicit drop.
    pub fn on_release(&self, action: impl FnOnce() + 'static) {
        self.after_release.borrow_mut().push(Box::new(action));
    }

    pub fn release(self) -> Result<(), WeftonError> {
        let Self {
            lock,
            _order,
            after_release,
            ..
        } = self;
        lock.release()?;
        drop(_order);
        for action in after_release.into_inner() {
            action();
        }
        Ok(())
    }
}
