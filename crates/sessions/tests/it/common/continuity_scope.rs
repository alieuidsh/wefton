use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{AdvisoryLock, StatePorts, StorePort};

pub struct ScopedState<'a>(pub &'a dyn StorePort);
impl StatePorts for ScopedState<'_> {
    fn store(&self) -> &dyn StorePort {
        self.0
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self.0)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials")
    }
}
pub struct TestLock;
impl AdvisoryLock for TestLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
