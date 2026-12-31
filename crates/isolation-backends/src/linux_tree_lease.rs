pub type RunUseLeaseRelease = dyn Fn(
        &wefton_contracts::platform_policy_records::InstallationLease,
        &ProcessTreeIdentity,
        &wefton_contracts::platform_tree_records::TreeCloseResult,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>
    + Send
    + Sync;

struct TreeLeaseLink {
    tree_id: String,
    scope: wefton_contracts::platform_records::PlatformScope,
    owner_epoch: u64,
    lease: wefton_contracts::platform_policy_records::InstallationLease,
}

#[derive(Default)]
pub(crate) struct TreeLeaseLinks {
    entries: std::sync::Mutex<Vec<TreeLeaseLink>>,
    hook: std::sync::Mutex<Option<std::sync::Arc<RunUseLeaseRelease>>>,
}

impl TreeLeaseLinks {
    pub(crate) fn bind(&self, hook: std::sync::Arc<RunUseLeaseRelease>) {
        if let Ok(mut slot) = self.hook.lock() {
            *slot = Some(hook);
        }
    }

    pub(crate) fn insert(
        &self,
        tree: &ProcessTreeIdentity,
        lease: wefton_contracts::platform_policy_records::InstallationLease,
    ) -> Result<(), &'static str> {
        let mut entries = self.entries.lock().map_err(|_| "registry_unavailable")?;
        if entries.iter().any(|entry| entry.matches(tree)) {
            return Err("already_linked");
        }
        entries.push(TreeLeaseLink {
            tree_id: tree.tree_id.clone(),
            scope: tree.scope.clone(),
            owner_epoch: tree.owner_epoch,
            lease,
        });
        Ok(())
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn lookup(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Option<wefton_contracts::platform_policy_records::InstallationLease> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.matches(tree))
            .map(|entry| entry.lease.clone())
    }

    pub(crate) fn release(
        &self,
        tree: &ProcessTreeIdentity,
        close: &wefton_contracts::platform_tree_records::TreeCloseResult,
    ) -> bool {
        let Ok(mut entries) = self.entries.lock() else {
            return false;
        };
        let Some(index) = entries.iter().position(|entry| entry.matches(tree)) else {
            return true;
        };
        let Ok(hook) = self.hook.lock() else {
            return false;
        };
        let Some(hook) = hook.as_ref() else {
            return false;
        };
        let lease = &entries[index].lease;
        let mut attributed = tree.clone();
        if attributed.launch_version_ref.is_empty() {
            attributed.launch_version_ref = lease.version_identity_ref.clone();
        }
        if hook(lease, &attributed, close).is_err() {
            return false;
        }
        entries.remove(index);
        true
    }
}
impl TreeLeaseLink {
    fn matches(&self, tree: &ProcessTreeIdentity) -> bool {
        self.tree_id == tree.tree_id
            && self.scope == tree.scope
            && self.owner_epoch == tree.owner_epoch
    }
}

include!("linux_exec_mask_tests.rs");
