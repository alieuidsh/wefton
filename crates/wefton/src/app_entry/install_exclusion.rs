//! The production install exclusion: the data folder's run-lock file. One
//! exclusive hold per install while an uninstall, prune, fetch or remove
//! runs; the runner's round holds one for a moment per install to tidy
//! dead turns' rows.

use std::path::PathBuf;
use std::sync::Arc;
use wefton_artifacts::native_lease::{ExclusiveHold, HoldError, InstallExclusion};
use wefton_host_state::run_locks::{TakeError, run_key, take_exclusive, take_exclusive_waiting};

struct DataDirHold {
    _held: wefton_host_state::run_locks::RunLock,
}

impl ExclusiveHold for DataDirHold {}

/// The data folder's lock file as an [`InstallExclusion`].
pub struct DataDirExclusion {
    data_dir: PathBuf,
}

impl InstallExclusion for DataDirExclusion {
    fn hold_exclusive(
        &self,
        runtime: &str,
        install: &str,
    ) -> Result<Box<dyn ExclusiveHold>, HoldError> {
        match take_exclusive(&self.data_dir, &run_key(runtime, install)) {
            Ok(held) => Ok(Box::new(DataDirHold { _held: held })),
            Err(TakeError::Busy) => Err(HoldError::Busy),
            Err(TakeError::Unsupported) => Err(HoldError::Unsupported),
            Err(TakeError::Io(_)) => Err(HoldError::Unavailable),
        }
    }

    fn hold_exclusive_waiting(
        &self,
        runtime: &str,
        install: &str,
        wait: std::time::Duration,
    ) -> Result<Box<dyn ExclusiveHold>, HoldError> {
        match take_exclusive_waiting(&self.data_dir, &run_key(runtime, install), wait) {
            Ok(held) => Ok(Box::new(DataDirHold { _held: held })),
            Err(TakeError::Busy) => Err(HoldError::Busy),
            Err(TakeError::Unsupported) => Err(HoldError::Unsupported),
            Err(TakeError::Io(_)) => Err(HoldError::Unavailable),
        }
    }
}

pub fn data_dir_exclusion(data_dir: PathBuf) -> Arc<dyn InstallExclusion> {
    Arc::new(DataDirExclusion { data_dir })
}

/// The runner round's lease tidy over `data_dir`'s lock file.
pub fn lease_tidy_hook(data_dir: PathBuf) -> Arc<wefton_agents::runner_svc::RunnerLeaseTidy> {
    Arc::new(move |state, project| {
        let exclusion = data_dir_exclusion(data_dir.clone());
        wefton_artifacts::native_lease::tidy_idle_install_leases(state, project, exclusion.as_ref())
    })
}
