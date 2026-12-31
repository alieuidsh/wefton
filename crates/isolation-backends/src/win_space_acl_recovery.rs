use super::*;

impl WinSpaceGrants {
    #[cfg(windows)]
    pub(crate) fn record_recovery(
        &self,
        job: &wefton_process::win_process::JobObject,
        child: &wefton_process::win_process::SuspendedProcessHandle,
        end: std::time::Instant,
    ) -> Result<(), WeftonError> {
        if std::time::Instant::now() >= end || current_owner_identity() != Some(self.spec.owner) {
            return Err(job_binding_refused());
        }
        let (id, data) = self.owned_job.ok_or_else(job_binding_refused)?;
        if job.teardown_id() != Some(id) {
            return Err(job_binding_refused());
        }
        let (pid, creation) = child.recovery_identity(job)?;
        let dir =
            pinned_ledger_dir(&self.spec.data_root, false)?.ok_or_else(job_binding_refused)?;
        let _lock = take_ledger_lock(&dir)?;
        let name = self
            .ledger_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(job_binding_refused)?;
        let record = parse_ledger(&dir.read(name)?).map_err(|_| job_binding_refused())?;
        if std::time::Instant::now() >= end
            || dir.store.data.leaf.identity() != data
            || validate_record(&dir, name, &record).is_err()
            || record.owner != self.spec.owner
            || record.profile_name != self.spec.profile_name
            || record.sid != self.spec.sid
            || record.job_id != Some(id)
            || record.recovery.is_some()
            || record.space_id != self.spec.space_id
            || record.run_id != self.spec.run_id
            || record.attempt_id != self.spec.attempt_id
            || record.grants.len() != self.applied.len()
            || !record
                .grants
                .iter()
                .zip(&self.applied)
                .all(|(stored, applied)| {
                    stored.path == applied.path
                        && stored.identity() == applied.identity
                        && stored.access == applied.access
                        && stored.mask == applied.mask
                        && stored.inherit_flags == applied.inherit_flags
                })
            || current_owner_identity() != Some(self.spec.owner)
            || child.recovery_identity(job).ok() != Some((pid, creation))
        {
            return Err(job_binding_refused());
        }
        store::write_recovery(&dir, name, pid, creation)?;
        if std::time::Instant::now() >= end {
            return Err(job_binding_refused());
        }
        Ok(())
    }
}

#[cfg(windows)]
pub(super) fn recovery_authorized(
    dir: &LedgerDir,
    record: &LedgerRecord,
    evidence: Option<&OwnedJobTeardownV1>,
) -> bool {
    if evidence.is_some_and(|proof| proof.authorizes(dir, record)) {
        return true;
    }
    if owner_hold(&record.owner, OwnerRule::Exited).is_some() {
        return false;
    }
    let Some((pid, creation)) = record.recovery else {
        return false;
    };
    match wefton_process::win_process::process_creation_time(pid) {
        Ok(None) => true,
        Ok(Some(observed)) => observed != creation,
        Err(_) => false,
    }
}
