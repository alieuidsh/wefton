//! A sandbox install for one test data folder on Windows.
//!
//! Agents of every install stamp the one window station of this logon session, and a launch
//! refuses a station another install's environment SID can use. Each test data folder is its
//! own install, so installs in this binary run one at a time and revoke their entries before
//! the next one starts.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Mutex, MutexGuard, PoisonError};

static SESSION: Mutex<()> = Mutex::new(());

/// A registry key that does not exist, so the sandbox setup of a test install writes no
/// registry entry.
pub const ABSENT_KEY: &str = r"Software\wefton-test-absent-key";

/// Runs `wefton sandbox <args>` for the install at `root`.
pub fn sandbox(root: &Path, args: &[&str]) -> Output {
    wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["sandbox"])
        .args(args)
        .args(["--registry-key", ABSENT_KEY, "--data-dir"])
        .arg(root)
        .output()
        .unwrap()
}

/// Holds this logon session's window station for one test install from before its setup
/// until its entries are revoked.
pub struct SessionTurn {
    _session: MutexGuard<'static, ()>,
}

impl SessionTurn {
    pub fn take() -> Self {
        Self {
            _session: SESSION.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }
}

/// A set-up install that revokes every entry it wrote when dropped.
pub struct SandboxInstall {
    root: PathBuf,
    // Released last, after `Drop` revoked this install's entries.
    _turn: SessionTurn,
}

impl SandboxInstall {
    /// Sets up the install at `root` once the session turn is held.
    pub fn set_up(root: &Path, turn: SessionTurn) -> Self {
        let install = Self {
            root: root.to_path_buf(),
            _turn: turn,
        };
        let setup = sandbox(root, &["setup"]);
        assert!(setup.status.success(), "sandbox setup: {setup:?}");
        install
    }

    pub fn new(root: &Path) -> Self {
        Self::set_up(root, SessionTurn::take())
    }
}

impl Drop for SandboxInstall {
    fn drop(&mut self) {
        // Red-list entries of a host that was killed mid-run go before the data folder does
        // (its ledger records are the only list of them), then every access entry the test
        // install wrote.
        let _ = wefton_isolation_backends::win_red_list::reconcile(&self.root);
        let revoked = sandbox(&self.root, &["revoke", "--all"]);
        if !std::thread::panicking() {
            assert!(revoked.status.success(), "sandbox revoke: {revoked:?}");
        }
    }
}
