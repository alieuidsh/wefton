//! The one way a bubblewrap sandbox is started outside the turn and check
//! launchers: the command (or the spawn request) gets the product syscall
//! filter and the base of every sandbox before anything else is added to it. When the filter cannot be
//! made the start fails; it never runs unfiltered.

use std::ffi::OsStr;
use std::ops::{Deref, DerefMut};
use std::process::Command;

use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
#[cfg(target_os = "linux")]
use wefton_process::sealed_filter::LentFilter;

/// A sandbox command together with its filter. Keep the value alive until
/// the spawn returned.
#[derive(Debug)]
pub struct SealedCommand {
    command: Command,
    #[cfg(target_os = "linux")]
    lent: Option<LentFilter>,
}

impl SealedCommand {
    /// Start a bubblewrap command: the filter, then the base of every sandbox
    /// ([`sandbox_base`](wefton_contracts::sandbox_role::sandbox_base)), with
    /// the computer's network or without one. No variable of wefton's own
    /// environment goes in.
    pub fn bwrap(program: impl AsRef<OsStr>, network: bool) -> Self {
        #[cfg(target_os = "linux")]
        {
            let mut command = Command::new(program);
            let lent = LentFilter::create().ok();
            // Without a filter the launcher gets a descriptor it must refuse.
            let words = lent
                .as_ref()
                .map_or_else(|| ["--seccomp", "-1"].map(str::to_owned), LentFilter::words);
            command.env_clear().args(words);
            command.args(wefton_contracts::sandbox_role::sandbox_base(network, None));
            if let Some(lent) = &lent {
                lent.arm(&mut command);
            }
            Self { command, lent }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = network;
            Self {
                command: Command::new(program),
            }
        }
    }

    /// A direct command that starts no sandbox (a platform without one).
    pub fn unsandboxed(command: Command) -> Self {
        Self {
            command,
            #[cfg(target_os = "linux")]
            lent: None,
        }
    }

    /// Whether the filter file was made: without one the command names
    /// `--seccomp -1`, which a launcher must refuse instead of starting.
    pub fn is_sealed(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.lent.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            true
        }
    }

    /// The inner command as a plain value. Only for platforms without a
    /// filter file, where nothing is lost; on Linux the lent file stays
    /// with the seal, so this cannot exist there.
    #[cfg(not(target_os = "linux"))]
    pub fn into_plain(self) -> Command {
        self.command
    }

    /// Inherit the filter in a command rebuilt from this one (a bounded run
    /// takes program and arguments apart, which drops the inheritance).
    pub fn arm(&self, command: &mut Command) {
        #[cfg(target_os = "linux")]
        if let Some(lent) = &self.lent {
            lent.arm(command);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = command;
    }

    /// The same inheritance for a spawn request built from this command.
    pub fn controls(&self) -> SpawnControls {
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut controls = SpawnControls::none();
        #[cfg(target_os = "linux")]
        if let Some(lent) = &self.lent {
            controls.inherited_fds.push(lent.fd());
        }
        controls
    }
}

impl Deref for SealedCommand {
    type Target = Command;
    fn deref(&self) -> &Command {
        &self.command
    }
}

impl DerefMut for SealedCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.command
    }
}

/// A spawn request with its filter. Keep it alive until the spawn returned.
pub struct SealedRequest {
    request: ProcessSpawnRequest,
    #[cfg(target_os = "linux")]
    _lent: LentFilter,
}

impl SealedRequest {
    /// Put the filter and the base on a bubblewrap spawn request. `None` when it cannot
    /// be made; the caller then starts nothing.
    pub fn new(request: ProcessSpawnRequest, network: bool) -> Option<Self> {
        #[cfg(target_os = "linux")]
        {
            let mut request = request;
            let base = wefton_contracts::sandbox_role::sandbox_base(network, None);
            let lent = LentFilter::create().ok()?;
            request
                .argv
                .splice(0..0, lent.words().into_iter().chain(base));
            request.controls.inherited_fds.push(lent.fd());
            Some(Self {
                request,
                _lent: lent,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = network;
            Some(Self { request })
        }
    }

    pub fn request(&self) -> &ProcessSpawnRequest {
        &self.request
    }
}
