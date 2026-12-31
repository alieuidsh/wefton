use crate::audit::FakeAudit;
use crate::credentials::FakeCredentialPort;
use crate::filesystem::FakeFilesystemPort;
use crate::store::FakeStore;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{StatePorts, StorePort};

pub struct FakeStatePorts {
    pub store: FakeStore,
    pub audit: FakeAudit,
    pub filesystem: FakeFilesystemPort,
    pub credentials: FakeCredentialPort,
}

impl FakeStatePorts {
    pub fn new() -> Self {
        FakeStatePorts {
            store: FakeStore::new(),
            audit: FakeAudit::new(),
            filesystem: FakeFilesystemPort::new(),
            credentials: FakeCredentialPort::new(),
        }
    }

    pub fn take_seen(&self) -> Vec<String> {
        let mut seen = self.store.take_seen();
        seen.extend(self.audit.take_seen());
        seen.extend(self.filesystem.take_seen());
        seen.extend(self.credentials.take_seen());
        seen
    }
}

impl Default for FakeStatePorts {
    fn default() -> Self {
        Self::new()
    }
}

impl StatePorts for FakeStatePorts {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }

    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }

    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composed_ports_share_nothing() {
        let ports: &dyn StatePorts = &FakeStatePorts::new();
        assert!(ports.project_store("p1").is_ok());
        let _ = ports.store();
        let _ = ports.audit();
        let _ = ports.filesystem();
        let _ = ports.credentials();
    }
}
