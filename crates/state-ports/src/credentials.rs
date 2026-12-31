use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, wefton_error};
use wefton_foundation::redact::held_value_registry;

const REFERENCE_PREFIX: &str = "WEFTON_SAVED_API_";
const REFERENCE_HEX_LEN: usize = 32;

#[derive(Clone, PartialEq, Eq)]
pub struct CredentialReference {
    reference: String,
}

impl std::fmt::Debug for CredentialReference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialReference")
            .field("_reference", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn credential_reference(
    reference: &str,
) -> Result<crate::credentials::CredentialReference, wefton_foundation::core_error::WeftonError> {
    let well_formed = reference.strip_prefix(REFERENCE_PREFIX).is_some_and(|hex| {
        hex.len() == REFERENCE_HEX_LEN
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    });
    if !well_formed {
        return Err(wefton_error(
            ErrorCode::InvalidInput,
            "credential reference is not an opaque stored-key reference",
            &BTreeMap::new(),
            &held_value_registry(),
        ));
    }
    Ok(CredentialReference {
        reference: reference.to_string(),
    })
}

pub fn credential_reference_text(reference: &crate::credentials::CredentialReference) -> &str {
    &reference.reference
}

pub trait CredentialLease: Send + Sync {
    fn launch_context(&self) -> &wefton_contracts::usage_records::UsageLaunchContext;
    fn with_secret(
        &self,
        _use_secret: &mut dyn FnMut(
            &[u8],
        )
            -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn persist_refresh_token(
        &mut self,
        _refreshed_token: &[u8],
    ) -> Result<
        crate::store::DurableCommit<crate::credentials::CredentialReference>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub trait CredentialPort: Send + Sync {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        crate::store::DurableCommit<crate::credentials::CredentialReference>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn acquire(
        &self,
        _reference: &crate::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn crate::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    >;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTokenClaims {
    pub agent_id: String,
    pub project_id: String,
}

pub trait AgentTokenIssuer: Send + Sync {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
}

pub trait AgentTokenVerifier: Send + Sync {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<crate::credentials::AgentTokenClaims, wefton_foundation::core_error::WeftonError>;
}
