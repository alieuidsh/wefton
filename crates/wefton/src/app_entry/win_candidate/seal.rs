use super::{CandidateRequest, ErrorCode, WeftonError, refuse};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind};

const ABSENT_OID: &str = "0000000000000000000000000000000000000000";

pub struct VerifiedImport {
    pub reference: String,
    pub tip: String,
    pub parents: Vec<String>,
}

pub struct CandidateSeal {
    integration_repo: EntryIdentity,
    reference: String,
    tip: String,
}

impl CandidateSeal {
    pub fn prepare(
        request: &CandidateRequest<'_>,
        expected_repository: &EntryIdentity,
        checked_repository: &EntryIdentity,
        imported: &VerifiedImport,
    ) -> Result<Self, WeftonError> {
        let reference = request.candidate_ref()?;
        if expected_repository != checked_repository
            || checked_repository.kind != EntryKind::Directory
            || imported.reference != format!("refs/heads/{}", request.assigned_branch)
            || imported.tip != request.nominated_tip
            || imported.parents != [request.expected_base]
        {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "win_candidate_import_binding_mismatch",
            ));
        }
        Ok(Self {
            integration_repo: checked_repository.clone(),
            reference,
            tip: request.nominated_tip.into(),
        })
    }

    pub fn existence_probe(&self) -> [&str; 3] {
        ["show-ref", "--exists", &self.reference]
    }

    pub fn argv(
        &self,
        checked_repository: &EntryIdentity,
        existence_exit: i32,
    ) -> Result<[&str; 5], WeftonError> {
        if checked_repository != &self.integration_repo || existence_exit != 2 {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "win_candidate_ref_absence_unconfirmed",
            ));
        }
        Ok([
            "update-ref",
            "--no-deref",
            &self.reference,
            &self.tip,
            ABSENT_OID,
        ])
    }

    pub(super) fn confirmed_argv(
        &self,
        checked_repository: &EntryIdentity,
        existence_exit: i32,
        direct_ref: &[u8],
    ) -> Result<[&str; 5], WeftonError> {
        if checked_repository == &self.integration_repo
            && existence_exit == 0
            && matches_direct_ref(direct_ref, &self.reference, &self.tip)
        {
            return Ok([
                "update-ref",
                "--no-deref",
                &self.reference,
                &self.tip,
                &self.tip,
            ]);
        }
        self.argv(checked_repository, existence_exit)
    }

    pub fn reference(&self) -> &str {
        &self.reference
    }
}

#[cfg(windows)]
pub(crate) fn direct_ref_probe(reference: &str) -> [&str; 4] {
    [
        "for-each-ref",
        "--count=2",
        "--format=%(refname) %(objectname) %(symref)",
        reference,
    ]
}

pub(crate) fn matches_direct_ref(output: &[u8], reference: &str, tip: &str) -> bool {
    let expected = format!("{reference} {tip} ");
    output
        .strip_suffix(b"\r\n")
        .or_else(|| output.strip_suffix(b"\n"))
        == Some(expected.as_bytes())
}
