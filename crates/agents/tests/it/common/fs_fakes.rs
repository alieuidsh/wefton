use std::collections::BTreeMap;
use std::path::Path;

use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::DurableCommit;

pub(crate) struct FakeFs;
impl wefton_state_ports::filesystem::FilesystemPort for FakeFs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no".to_string(),
            details: BTreeMap::new(),
        })
    }
}
pub(crate) struct FakeCreds;
impl wefton_state_ports::credentials::CredentialPort for FakeCreds {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no".to_string(),
            details: BTreeMap::new(),
        })
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no".to_string(),
            details: BTreeMap::new(),
        })
    }
}

pub(crate) struct MemFs;

impl FilesystemPort for MemFs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(
        &self,
        _path: &Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no fs".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn real_path(&self, _path: &Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no fs".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        _path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no fs".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no fs".to_string(),
            details: BTreeMap::new(),
        })
    }
}

pub(crate) struct MemCreds;

impl CredentialPort for MemCreds {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no creds".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "no creds".to_string(),
            details: BTreeMap::new(),
        })
    }
}
