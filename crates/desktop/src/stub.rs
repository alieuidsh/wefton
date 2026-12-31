//! Non-Linux stub: every desktop operation refuses with one bilingual line.

use std::path::{Path, PathBuf};
use wefton_foundation::core_error::WeftonError;

pub const RUNTIME_DIR: &str = "/tmp/wefton-desktop";

/// Mode-marker paths, mirrored from the Linux engine so callers compile
/// unchanged (the stub refuses before reading them).
pub const MODE_DIR: &str = "/run/wefton-desktop";
pub const ENABLED_MARKER: &str = "enabled";
pub const REFUSED_MARKER: &str = "refused";

/// Mirrors the Linux roots shape so callers compile unchanged.
#[derive(Debug, Clone)]
pub struct DesktopRoots {
    pub runtime: PathBuf,
    pub x11: PathBuf,
    pub state: Option<PathBuf>,
}

pub fn sandbox_roots() -> Result<DesktopRoots, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn resolve_roots(_runtime: &Path, _x11: &Path) -> Result<DesktopRoots, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn start(
    _roots: &DesktopRoots,
    _app: Option<&str>,
    _display: Option<u32>,
) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn stop(_roots: &DesktopRoots) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn tree(_roots: &DesktopRoots) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn find(_roots: &DesktopRoots, _query: &str) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn act(
    _roots: &DesktopRoots,
    _reference: &str,
    _action: &str,
) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn act_with_value(
    _roots: &DesktopRoots,
    _reference: &str,
    _action: &str,
    _input: Option<&str>,
) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}

pub fn shot(_roots: &DesktopRoots, _out: Option<&Path>) -> Result<serde_json::Value, WeftonError> {
    Err(crate::messages::unsupported())
}
