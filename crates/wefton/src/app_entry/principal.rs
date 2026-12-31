#[cfg(target_os = "linux")]
use std::path::Path;
use std::sync::Weak;
use wefton_feature_ports::signin::SigninService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "service dependency unavailable".into(),
        details: Default::default(),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn principal_bytes(runtime: &str, folder: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = b"capprobe-principal-v1\0".to_vec();
    bytes.extend_from_slice(&(runtime.len() as u64).to_be_bytes());
    bytes.extend_from_slice(runtime.as_bytes());
    bytes.push(0);
    bytes.extend_from_slice(folder.as_os_str().as_bytes());
    bytes
}

#[cfg(target_os = "linux")]
fn principal_marker(runtime: &str, folder: &Path) -> String {
    format!(
        "capprobe-v1:{}",
        wefton_plugin_rules::manifest::digest_of(&principal_bytes(runtime, folder))
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn read_principal(
    signin: &Weak<dyn SigninService>,
    runtime: &str,
) -> Result<String, WeftonError> {
    let signin = signin.upgrade().ok_or_else(unavailable)?;
    let folder = signin
        .plan_login(runtime)
        .map_err(|_| unavailable())?
        .login_dir
        .ok_or_else(unavailable)?;
    if !signin
        .login_status(runtime)
        .map_err(|_| unavailable())?
        .signed_in
    {
        return Err(unavailable());
    }
    Ok(principal_marker(runtime, &folder))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn read_principal(
    _signin: &Weak<dyn SigninService>,
    _runtime: &str,
) -> Result<String, WeftonError> {
    Err(unavailable())
}
