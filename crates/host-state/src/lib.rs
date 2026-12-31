#[cfg(target_os = "linux")]
pub mod agent_codex;
pub mod agent_tokens;
#[cfg(target_os = "linux")]
pub mod cargo_targets;
#[cfg(any(windows, target_os = "linux"))]
pub mod community_store;
mod copy_hold;
pub mod core_locations;
pub mod core_synced_folders;
pub mod data_dir_state_read;
pub mod data_root;
mod file_credential_store;
pub mod folder_access;
pub mod new_folder;
#[cfg(windows)]
pub use file_credential_store::windows_login_files::WindowsLoginFiles;
pub mod fs_boundary;
#[cfg(target_os = "linux")]
mod fs_boundary_copy;
mod fs_boundary_len;
#[cfg(any(windows, target_os = "linux"))]
mod fs_boundary_owned;
#[cfg(target_os = "linux")]
mod fs_boundary_perms;
#[cfg(any(windows, target_os = "linux"))]
mod fs_boundary_tree;
mod fs_disk_space;
pub mod fs_identity;
#[cfg(windows)]
mod fs_login_windows;
mod fs_readable;
mod fs_real_path;
pub mod host_resources;
pub mod l1_instruction_file;
#[cfg(target_os = "linux")]
mod linux_credential;
pub mod local_clock;
pub mod mod_store;
pub mod platform_scope;
pub mod registration;
pub mod release_tree;
#[cfg(any(windows, target_os = "linux"))]
mod review_scratch;
pub mod run_locks;
#[cfg(unix)]
pub mod safe_remove;
#[cfg(target_os = "linux")]
pub mod scratch;
pub mod setup_store;
pub mod signin_store;
pub mod skill_folder;
pub mod storage_report;
#[cfg(windows)]
mod windows_credential;

/// Bytes protected for the signed-in Windows user on this machine: only that user can read
/// them back.
#[cfg(windows)]
pub mod user_secret {
    use wefton_foundation::core_error::WeftonError;

    pub fn protect(value: &[u8]) -> Result<Vec<u8>, WeftonError> {
        crate::windows_credential::protect(value)
    }

    pub fn unprotect(value: &[u8]) -> Result<Vec<u8>, WeftonError> {
        crate::windows_credential::unprotect(value)
    }
}

#[cfg(test)]
extern crate self as wefton_host_state;
#[cfg(test)]
#[path = "../tests/it/link_fixture/mod.rs"]
mod link_fixture;
