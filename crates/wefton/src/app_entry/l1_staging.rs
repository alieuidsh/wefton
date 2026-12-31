use std::path::Path;

use wefton_foundation::core_error::WeftonError;
use wefton_host_state::l1_instruction_file::{StagedL1File, stage_for_agent};
use wefton_sessions::session_command::l1_staging::{
    HostL1InstructionStaging, L1StageRequest, L1StagingGuard,
};

struct HostStagedL1Guard(StagedL1File);

impl L1StagingGuard for HostStagedL1Guard {
    fn path(&self) -> &Path {
        self.0.path()
    }

    fn finish(self: Box<Self>) -> Result<(), WeftonError> {
        self.0.finish()
    }
}

/// Production L1 native instruction-file stager wired in `app_entry::n01_sessions::construct`.
/// Writes the bounded L1 file into `<data_dir>/agent-state/<agent_id>/<leaf>/<file_name>`
/// before transport/container launch and removes/restores it after the turn ends.
pub struct HostL1Staging;

impl HostL1InstructionStaging for HostL1Staging {
    fn stage(&self, request: &L1StageRequest<'_>) -> Result<Box<dyn L1StagingGuard>, WeftonError> {
        let staged = stage_for_agent(
            request.state.clone(),
            request.data_dir,
            request.scope,
            request.runtime_id,
            request.file_name,
            request.l1_text,
        )?;
        Ok(Box::new(HostStagedL1Guard(staged)))
    }
}
