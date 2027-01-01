//! Private desktop display for one agent sandbox.
//!
//! The display server runs inside the agent's own sandbox as ordinary
//! processes; the host starts nothing. The engine below works on explicit
//! [`linux::DesktopRoots`] (sandbox-private runtime and X11 dirs plus the
//! host-visible state bind); host `status` reads only the host's own
//! session record, never the agent's state.

// X11 uses 16-bit screen dimensions. Input, capture and change
// reporting all use full-screen coordinates, including for cropped PNGs.
const WIDTH: u16 = 1280;
const HEIGHT: u16 = 800;

#[cfg(target_os = "linux")]
pub mod apps;
pub mod messages;
pub mod packages;
pub mod state;
pub mod steps;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(not(target_os = "linux"))]
pub mod stub;
#[cfg(not(target_os = "linux"))]
pub use stub as linux;

pub use linux::{
    DesktopRoots, RUNTIME_DIR, act, act_with_value, find, resolve_roots, sandbox_roots, shot,
    start, stop, tree,
};
pub use messages::{
    already_running, engine_unavailable, needs_isolation, not_enabled, not_running,
    packages_missing, run_missing, unsupported,
};
pub use state::pid_alive;
