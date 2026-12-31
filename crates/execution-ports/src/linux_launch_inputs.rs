#![allow(clippy::result_large_err)]
use crate::process::{ChildHandle, ControlFdPurpose, ControlFdRef};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformError, PlatformScope};
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;

pub enum LinuxMountAccess {
    ReadOnly,
    ReadWrite,
}
pub struct LinuxBind {
    pub source_identity: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub access: LinuxMountAccess,
}
pub struct LinuxSignInSpec {
    pub destination: PathBuf,
    pub state_link: PathBuf,
    pub link_target: PathBuf,
    pub refresh_access: LinuxMountAccess,
}
/// Guest paths the launch may bind the agent's state dir at, one per
/// runtime profile shape (`/var/lib/wefton-state` for Codex/Pi,
/// `/home/agent` for the others). The single list both the launch
/// verification and the in-sandbox desktop engine read: no other crate
/// carries its own copy of these destinations.
pub const GUEST_STATE_DESTINATIONS: [&str; 2] = ["/var/lib/wefton-state", "/home/agent"];

pub struct LinuxProfileValues {
    pub profile_revision_ref: String,
    pub executable_ref: String,
    pub argv_template: Vec<String>,
    pub cwd_alias: PathBuf,
    pub state_ref: String,
    pub state_destination: PathBuf,
    pub state_home_env: String,
    pub sign_in: LinuxSignInSpec,
    pub extra_read_refs: Vec<String>,
    pub extra_write_refs: Vec<String>,
    pub extra_enumeration_refs: Vec<String>,
    pub env_fixes: BTreeMap<String, String>,
    pub additional_env_fixes: BTreeMap<String, String>,

    pub guest_path: String,
    pub transport_settings_ref: String,
}
pub trait LinuxLaunchLease: Send + Sync {
    fn revalidate(&self, request: &BackendSpawnRequest) -> Result<(), PlatformError>;
}
pub trait AdmittedLinuxProfile: LinuxLaunchLease {
    fn values(&self) -> &LinuxProfileValues;
}
pub trait LinuxProfilePort: Send + Sync {
    fn acquire_profile(
        &self,
        request: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError>;
}
pub struct LinuxExecutableValues {
    pub bubblewrap_host_executable: PathBuf,
    pub runtime_guest_executable: PathBuf,
    pub runtime_executable_identity: String,
    pub installation_mounts: Vec<LinuxBind>,
}
pub trait VerifiedLinuxExecutable: LinuxLaunchLease {
    fn values(&self) -> &LinuxExecutableValues;
    /// The binary's identity: its sha256, everywhere a decision needs
    /// one (marker, discovery, authorization). The path is never an
    /// identity. `None` for fixtures that carry no verified binary.
    fn binary_hash(&self) -> Option<&str> {
        None
    }
    fn nested_sandbox_off_allowed(&self) -> bool {
        false
    }
    fn inherited_fds(&self) -> Vec<crate::process::InheritedFd> {
        Vec::new()
    }
    fn host_file_exists(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "host file probe unavailable".into(),
            details: Default::default(),
        })
    }
}
pub trait LinuxExecutablePort: Send + Sync {
    fn acquire_executable(
        &self,
        request: &BackendSpawnRequest,
        profile: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError>;
}
pub struct LinuxCredentialProjection {
    pub store_access_ref: String,
    pub destination: PathBuf,
    pub state_link: PathBuf,
    pub link_target: PathBuf,
}
pub struct LinuxAuthorizedValues {
    pub host_cwd: PathBuf,
    pub runtime_cwd: PathBuf,
    pub state_identity: String,
    pub mounts: Vec<LinuxBind>,
    pub credential: LinuxCredentialProjection,
    pub launcher_environment: ChildEnvironment,
    pub runtime_environment: ChildEnvironment,
}
pub trait AuthorizedLinuxValues: LinuxLaunchLease {
    fn values(&self) -> &LinuxAuthorizedValues;
    /// The launch these values were made for has ended: no process of its
    /// sandbox is left (or none was ever started). Safe to call twice.
    fn launch_ended(&self) {}
}
pub trait LinuxAuthorizationPort: Send + Sync {
    fn acquire_authorized_values(
        &self,
        request: &BackendSpawnRequest,
        profile: &dyn AdmittedLinuxProfile,
        executable: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError>;
}
pub struct LinuxAdmissionBinding {
    pub scope: PlatformScope,
    pub request_id: String,
    pub attempt_id: String,
    pub policy_revision: u64,
    pub runtime_id: String,
    pub mode: String,
    pub install_id: String,
}
pub struct LinuxAdmission<T> {
    pub binding: LinuxAdmissionBinding,
    pub admitted: bool,
    pub control: T,
}
pub enum LinuxNetworkControl {
    Isolated,
    Full,
}
pub struct LinuxResourceControl {
    pub cgroup: PathBuf,
}
pub struct LinuxControlFd {
    pub source: ControlFdRef,
    pub purpose: ControlFdPurpose,
}
pub struct LinuxNativeControl {
    pub inherited_fds: Vec<LinuxControlFd>,
}
#[derive(Default)]
pub struct LinuxControlAdmissions {
    pub mount: Option<LinuxAdmission<Vec<LinuxBind>>>,
    pub network: Option<LinuxAdmission<LinuxNetworkControl>>,
    pub resource: Option<LinuxAdmission<LinuxResourceControl>>,
    pub native_control: Option<LinuxAdmission<LinuxNativeControl>>,
}
pub struct LinuxLaunchInputs {
    pub admissions: LinuxControlAdmissions,
    pub profiles: Arc<dyn LinuxProfilePort>,
    pub executables: Arc<dyn LinuxExecutablePort>,
    pub authorization: Arc<dyn LinuxAuthorizationPort>,
    pub stdio: Arc<dyn StdioRetentionPort>,
}
pub struct RetainedStdio {
    pub tree: ProcessTreeIdentity,
    pub stdio_refs: Vec<String>,
}

/// Maximum bytes kept from a failed launch's stderr (`stderr_snippet` keeps
/// the last chunk so the sandbox tool's own error line survives prefixes).
pub const STDIO_SNIPPET_BYTES: usize = 2048;

/// Keep the last [`STDIO_SNIPPET_BYTES`] bytes of `text`, starting on a UTF-8
/// boundary so the tail (where the sandbox tool reports its own error) stays
/// readable. Idempotent: already-short text is returned unchanged.
pub fn truncate_snippet_tail(text: &str) -> &str {
    if text.len() <= STDIO_SNIPPET_BYTES {
        return text;
    }
    let mut start = text.len() - STDIO_SNIPPET_BYTES;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}
pub struct StdioRetentionFailure {
    pub error: PlatformError,
    pub child: ChildHandle,
}
pub trait StdioRetentionPort: Send + Sync {
    fn preflight(&self, request: &BackendSpawnRequest) -> Result<(), PlatformError>;
    /// Best-effort read of the retained child's stderr, bounded to the last
    /// [`STDIO_SNIPPET_BYTES`] bytes. Used to surface sandbox setup errors;
    /// returns `None` when no text is available. Must leave the entry usable.
    fn stderr_snippet(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
    ) -> Option<String> {
        None
    }
    fn retain(
        &self,
        request: &BackendSpawnRequest,
        child: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure>;
    fn take(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        stdio_refs: &[String],
    ) -> Result<ChildHandle, PlatformError>;
    fn release(
        &self,
        request: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError>;
}

pub struct LinuxResourceMount {
    pub binding: crate::resource_grant::ResourceLaunchBinding,
    pub cli: PathBuf,
    pub cli_identity: String,
}

#[cfg(test)]
mod snippet_tests {
    use super::{STDIO_SNIPPET_BYTES, truncate_snippet_tail};

    #[test]
    fn short_text_is_unchanged() {
        assert_eq!(truncate_snippet_tail("bwrap: boom"), "bwrap: boom");
        assert_eq!(truncate_snippet_tail(""), "");
        let exact = "x".repeat(STDIO_SNIPPET_BYTES);
        assert_eq!(truncate_snippet_tail(&exact), exact);
    }

    #[test]
    fn long_text_keeps_the_tail() {
        let tail = "bwrap: Creating new namespace failed: Resource temporarily unavailable";
        let text = format!("{}{}", "filler ".repeat(1024), tail);
        let kept = truncate_snippet_tail(&text);
        assert!(kept.ends_with(tail), "{kept:?}");
        assert!(kept.len() <= STDIO_SNIPPET_BYTES, "{kept:?}");
    }

    #[test]
    fn tail_starts_on_a_char_boundary() {
        let tail = "échec du bac à sable";
        let text = format!("{}{}", "µ".repeat(2048), tail);
        let kept = truncate_snippet_tail(&text);
        assert!(kept.ends_with(tail), "{kept:?}");
        assert!(kept.len() <= STDIO_SNIPPET_BYTES, "{kept:?}");
        assert!(kept.is_char_boundary(0));
    }
}
