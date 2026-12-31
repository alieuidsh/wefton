use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::store::DurableCommit;

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

pub struct FakeCredentialLease {
    secret: Vec<u8>,
    context: wefton_contracts::usage_records::UsageLaunchContext,
    seen: Mutex<Vec<String>>,
}

impl FakeCredentialLease {
    pub fn new(
        context: wefton_contracts::usage_records::UsageLaunchContext,
        secret: Vec<u8>,
    ) -> Self {
        FakeCredentialLease {
            secret,
            context,
            seen: Mutex::new(Vec::new()),
        }
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake lease"))
    }
}

impl CredentialLease for FakeCredentialLease {
    fn launch_context(&self) -> &wefton_contracts::usage_records::UsageLaunchContext {
        &self.context
    }

    fn with_secret(
        &self,
        use_secret: &mut dyn FnMut(&[u8]) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake lease")
            .push("CredentialLease::with_secret".to_string());
        use_secret(&self.secret)
    }

    fn persist_refresh_token(
        &mut self,
        _refreshed_token: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        self.seen
            .lock()
            .expect("fake lease")
            .push("CredentialLease::persist_refresh_token".to_string());
        Err(unsupported("persist refresh token"))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.seen
            .lock()
            .expect("fake lease")
            .push("CredentialLease::close".to_string());
        Ok(())
    }
}

pub struct FakeCredentialPort {
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
}

impl FakeCredentialPort {
    pub fn new() -> Self {
        FakeCredentialPort {
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
        }
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake creds") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake creds") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake creds"))
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake creds").clone()
    }
}

impl Default for FakeCredentialPort {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialPort for FakeCredentialPort {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        self.seen
            .lock()
            .expect("fake creds")
            .push("CredentialPort::save".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("save"))
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        self.seen
            .lock()
            .expect("fake creds")
            .push("CredentialPort::acquire".to_string());
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Err(unsupported("acquire"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> wefton_contracts::usage_records::UsageLaunchContext {
        wefton_contracts::usage_records::UsageLaunchContext {
            effective_os_identity: "test".to_string(),
            launch_context_ref: "test".to_string(),
            credential_reference: None,
            access_requirements: Vec::new(),
        }
    }

    #[test]
    fn defaults_reject_with_seen_calls() {
        let port = FakeCredentialPort::new();
        let context = context();
        let reference = wefton_state_ports::credentials::credential_reference(
            "WEFTON_SAVED_API_0123456789ABCDEF0123456789ABCDEF",
        )
        .unwrap();
        assert!(port.save(&context, b"secret").is_err());
        assert!(port.acquire(&reference, &context).is_err());
        assert_eq!(
            port.take_seen(),
            vec!["CredentialPort::save", "CredentialPort::acquire"]
        );
    }

    #[test]
    fn lease_exposes_secret() {
        let context = context();
        let lease = FakeCredentialLease::new(context, b"bytes".to_vec());
        let mut observed = Vec::new();
        lease
            .with_secret(&mut |secret| {
                observed.extend_from_slice(secret);
                Ok(())
            })
            .unwrap();
        assert_eq!(observed, b"bytes");
    }
}
