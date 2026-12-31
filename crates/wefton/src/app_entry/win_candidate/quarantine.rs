use super::{CandidateRequest, ErrorCode, WeftonError, refuse, verify_export_envelope};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Instant};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary, OwnedEntry};

const BUNDLE_NAME: &str = "candidate.bundle";

pub struct QuarantinedBundle {
    directory: Arc<dyn FilesystemBoundary>,
    directory_identity: EntryIdentity,
    file: Box<dyn OwnedEntry>,
    len: usize,
    sha256: [u8; 32],
}

fn failed(reason: &str) -> WeftonError {
    refuse(ErrorCode::IntegrityFailure, reason)
}

impl QuarantinedBundle {
    pub fn stage(
        directory: Arc<dyn FilesystemBoundary>,
        expected_directory: &EntryIdentity,
        request: &CandidateRequest<'_>,
        capture: &[u8],
        deadline: Instant,
    ) -> Result<Self, WeftonError> {
        verify_export_envelope(request, capture)?;
        directory.validate_for_launch()?;
        if &directory.identity() != expected_directory
            || expected_directory.kind != EntryKind::Directory
            || Instant::now() >= deadline
        {
            return Err(failed("win_candidate_quarantine_directory_invalid"));
        }
        let mut file = directory.create_file(Path::new(BUNDLE_NAME), capture, 0o600)?;
        let verified = (|| {
            file.sync()?;
            directory.validate_for_launch()?;
            if directory.stat(Path::new(BUNDLE_NAME))?.as_ref() != Some(&file.identity())
                || &directory.identity() != expected_directory
                || Instant::now() >= deadline
            {
                return Err(failed("win_candidate_quarantine_identity_changed"));
            }
            Ok(())
        })();
        if let Err(err) = verified {
            return match file.remove() {
                Ok(()) => Err(err),
                Err(_) => Err(failed("win_candidate_quarantine_cleanup_unconfirmed")),
            };
        }
        Ok(Self {
            directory,
            directory_identity: expected_directory.clone(),
            file,
            len: capture.len(),
            sha256: Sha256::digest(capture).into(),
        })
    }

    pub fn read_verified(&self, deadline: Instant) -> Result<Vec<u8>, WeftonError> {
        self.check_binding(deadline)?;
        let bytes = self
            .directory
            .read_bounded(Path::new(BUNDLE_NAME), self.len + 1)?;
        self.check_binding(deadline)?;
        if bytes.len() != self.len || <[u8; 32]>::from(Sha256::digest(&bytes)) != self.sha256 {
            return Err(failed("win_candidate_quarantine_content_changed"));
        }
        Ok(bytes)
    }

    fn check_binding(&self, deadline: Instant) -> Result<(), WeftonError> {
        self.directory.validate_for_launch()?;
        if Instant::now() >= deadline
            || self.directory.identity() != self.directory_identity
            || self.directory.stat(Path::new(BUNDLE_NAME))?.as_ref() != Some(&self.file.identity())
        {
            return Err(failed("win_candidate_quarantine_identity_changed"));
        }
        Ok(())
    }

    pub fn discard(self) -> Result<(), WeftonError> {
        self.file.remove()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use wefton_state_ports::filesystem::{AcquisitionRequest, PinnedEntry};

    #[test]
    fn candidate_quarantine_is_exclusive_and_checks_binary_content() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let identity = wefton_host_state::fs_identity::checked_path(&root_path, false)
            .unwrap()
            .identity()
            .unwrap();
        let boundary: Arc<dyn FilesystemBoundary> = Arc::from(
            wefton_host_state::fs_boundary::acquire_filesystem_boundary(&AcquisitionRequest {
                registered_source: root_path.clone(),
                authorized_identity: identity.clone(),
            })
            .unwrap(),
        );
        let request = CandidateRequest {
            project_id: "p1",
            task_id: "task_1",
            agent_id: "agent_1",
            report_revision: 1,
            assigned_branch: "wefton/p1/worker",
            expected_base: "1111111111111111111111111111111111111111",
            nominated_tip: "2222222222222222222222222222222222222222",
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut capture = format!(
            "# v2 git bundle\n-{} base\n{} refs/heads/{}\n\nPACK",
            request.expected_base, request.nominated_tip, request.assigned_branch,
        )
        .into_bytes();
        capture.extend_from_slice(&[0, 0xff, 0x80]);
        let staged =
            QuarantinedBundle::stage(boundary.clone(), &identity, &request, &capture, deadline)
                .unwrap();
        assert_eq!(staged.read_verified(deadline).unwrap(), capture);

        *capture.last_mut().unwrap() = 7;
        assert!(
            QuarantinedBundle::stage(boundary.clone(), &identity, &request, &capture, deadline)
                .is_err()
        );
        assert_ne!(staged.read_verified(deadline).unwrap(), capture);

        std::fs::write(root_path.join(BUNDLE_NAME), &capture).unwrap();
        assert_eq!(
            staged.read_verified(deadline).unwrap_err().details["reason"],
            super::super::JsonValue::String("win_candidate_quarantine_content_changed".into()),
        );
        std::fs::write(root_path.join("peer"), b"untouched").unwrap();
        staged.discard().unwrap();
        assert!(!root_path.join(BUNDLE_NAME).exists());
        assert_eq!(std::fs::read(root_path.join("peer")).unwrap(), b"untouched");
        assert!(
            QuarantinedBundle::stage(boundary, &identity, &request, b"not a bundle", deadline)
                .is_err()
        );
        assert!(!root_path.join(BUNDLE_NAME).exists());
    }
}
