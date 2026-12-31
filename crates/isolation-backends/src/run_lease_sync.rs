//! Every start of an installed program takes the install's shared run lock
//! here, so an uninstall, fetch, remove or clean-up (which takes the same
//! byte exclusive) never pulls the install away mid-run.
//!
//! THE one door: [`start_installed`] is the only function that makes a
//! [`StartGuard`], and everything that builds the command line of an
//! installed program takes a `&StartGuard`. The host process holds the
//! guard from before the first look at the program's files until its wait
//! for the child has ended; no descriptor of the lock file goes to the
//! sandbox, none is inheritable. An empty runtime or install name, or a
//! missing data folder, is refused, never "no lock".
//!
//! Without the lock nobody gets the path: whatever finds an installed or
//! admitted program for a start hands back a [`HeldProgram`], whose path
//! reads only by borrow and whose guard lives until the started child has
//! been waited for. Showing a path (never starting from it) is a text.
//!
//! Every start of an installed program, and where its guard comes from
//! and ends (each row pinned by the named test):
//!
//! | start | guard comes from | guard ends |
//! |---|---|---|
//! | turn (worker, reviewer, pi) | `start_installed` in `linux_exec_lifecycle` launch guards | when the tree has ended (`real_iso_session_run_holds_the_install_lock`, `u_n01_r7_retained` twin table) |
//! | Tier-2 library pass | `HeldProgram` from `resolve_admitted_executable` in `send_admitted` | after `send_turn` returns (`tier2_*` table arm) |
//! | `wefton login` sign-in | `sign_in_start_guard` held across the tool run | when the tool has ended (`InstalledEntry::Login` arm) |
//! | version / help / schema / agy probes | `LockedIsolatedLaunch` wrapper per call | when the probe has ended (table arms) |
//! | ACP reviewed probe | `acp_discovery` guard held across the probe | when the probe has ended (`InstalledEntry::Acp` arm) |
//! | usage query | `run_bubblewrap_usage_query` guard held across the source run | when the source has ended (`InstalledEntry::Usage` arm) |
//! | community add / login probes | `start_installed` held across the probes | when the probes have ended (table arms) |
//! | prepare trigger (`ensure_prepared`) | `start_installed` in `prepare` | after the trigger child is reaped (`runtime_prepared` tests) |
//! | snapshot take / recheck | `HeldProgram` from `open_copy`, held in the `Snapshot` | when the snapshot's launch guard takes over at spawn (take + probe arms) |

use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_host_state::run_locks::TakeError;
#[cfg(target_os = "linux")]
use wefton_host_state::run_locks::{run_key, take_shared};

/// How long a start waits for a busy install, then busy itself.
pub const INSTALL_LOCK_WAIT: Duration = Duration::from_secs(2);

/// An installed program about to be started: the data folder whose
/// lock file guards it, and the runtime and install it runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledStart {
    /// Which lock file guards this start.
    pub data_dir: PathBuf,
    /// The runtime being started, e.g. `openai.codex`.
    pub runtime: String,
    /// The install being started, e.g. `host-<64 hex>`.
    pub install: String,
}

/// The shared lock one start of an installed program holds. Only
/// [`start_installed`] makes one. The lock frees when this guard drops,
/// which must be after the wait for the started child has ended.
#[derive(Debug)]
pub struct StartGuard {
    // Held for its close: dropping frees the start's shared lock.
    #[cfg(target_os = "linux")]
    #[allow(dead_code)]
    held: Option<wefton_host_state::run_locks::RunLock>,
    #[cfg(not(target_os = "linux"))]
    _hidden: (),
}

/// THE one function that starts installed programs: take the install's
/// shared lock (waiting at most [`INSTALL_LOCK_WAIT`], then busy) and
/// hold it until the returned guard drops.
///
/// Refused, never "no lock": an empty runtime or install name, or a data
/// folder that is not a folder. Without OFD locks on Linux the guard is
/// unheld and the start runs unprotected, like a turn on main; every
/// other system runs unprotected too.
pub fn start_installed(start: &InstalledStart) -> Result<StartGuard, TakeError> {
    if start.runtime.is_empty() || start.install.is_empty() {
        return Err(TakeError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "install identity is missing",
        )));
    }
    if !start.data_dir.is_dir() {
        return Err(TakeError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "data folder is missing",
        )));
    }
    #[cfg(target_os = "linux")]
    {
        match take_shared(
            &start.data_dir,
            &run_key(&start.runtime, &start.install),
            INSTALL_LOCK_WAIT,
        ) {
            Ok(held) => Ok(StartGuard { held: Some(held) }),
            Err(TakeError::Unsupported) => Ok(StartGuard { held: None }),
            Err(error) => Err(error),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(StartGuard { _hidden: () })
    }
}

/// An installed or admitted program found for a start, with the lock
/// that proves it stays. The path reads only by borrow ([`Self::path`]):
/// this type hands out no owned path, so every path in use traces back
/// to a live hold. Hold this until the started child has been waited
/// for; dropping it frees the start's shared lock.
#[derive(Debug)]
pub struct HeldProgram {
    path: PathBuf,
    guard: StartGuard,
}

impl HeldProgram {
    /// Take the install's shared lock through the one door and bind it
    /// to `path`. Refused exactly like [`start_installed`].
    pub fn hold(start: &InstalledStart, path: PathBuf) -> Result<Self, TakeError> {
        Ok(Self {
            path,
            guard: start_installed(start)?,
        })
    }

    /// The program's path, borrowed: it stays valid only while this
    /// held program (and its lock) lives.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The start's guard, for builders that take a `&StartGuard`.
    pub fn guard(&self) -> &StartGuard {
        &self.guard
    }
}
