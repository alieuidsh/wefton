use super::{
    CandidateRequest, CandidateSeal, CollectorPlan, ErrorCode, MAX_BUNDLE_BYTES, QuarantinedBundle,
    VerifiedImport, WeftonError, WinCandidateCollector, WinCandidateEvidence,
    check_candidate_pack_budget, refuse, require_clean_candidate_status,
};
use std::{
    ffi::OsString,
    sync::Arc,
    time::{Duration, Instant},
};
use wefton_state_ports::filesystem::{EntryIdentity, FilesystemBoundary};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionBinding {
    pub worker_root: EntryIdentity,
    pub integration_repo: EntryIdentity,
    pub issue_epoch: u64,
}

mod sealed {
    pub trait Sealed {}
}

#[cfg(windows)]
#[path = "native_transaction.rs"]
mod native;
#[cfg(windows)]
pub use native::{NativeCandidateCleanup, NativeCandidateScope, NativeGitClosure, NativeGitImage};

pub trait CandidateTransaction: sealed::Sealed {
    fn recheck(&mut self, request: &CandidateRequest<'_>)
    -> Result<CollectionBinding, WeftonError>;

    fn prepare(
        &mut self,
        request: &CandidateRequest<'_>,
        deadline: Instant,
    ) -> Result<CollectorPlan, WeftonError>;

    fn capture(
        &mut self,
        plan: &CollectorPlan,
        args: &[OsString],
        limit: usize,
        deadline: Instant,
    ) -> Result<Vec<u8>, WeftonError>;

    fn quarantine_directory(
        &mut self,
    ) -> Result<(Arc<dyn FilesystemBoundary>, EntryIdentity), WeftonError>;

    fn strict_import(
        &mut self,
        bundle: &QuarantinedBundle,
        deadline: Instant,
    ) -> Result<VerifiedImport, WeftonError>;

    fn probe_candidate_ref(
        &mut self,
        argv: &[&str; 3],
        binding: &CollectionBinding,
        deadline: Instant,
    ) -> Result<(i32, Vec<u8>), WeftonError>;

    fn prepare_seal(
        &mut self,
        binding: &CollectionBinding,
        deadline: Instant,
    ) -> Result<(), WeftonError>;

    fn seal_candidate_ref(
        &mut self,
        argv: &[&str; 5],
        binding: &CollectionBinding,
        deadline: Instant,
    ) -> Result<(), WeftonError>;

    fn close_attempt(&mut self) -> Result<(), WeftonError>;
}

fn refused(reason: &str) -> WeftonError {
    refuse(ErrorCode::IntegrityFailure, reason)
}

fn exact(output: &[u8], expected: &str) -> bool {
    output
        .strip_suffix(b"\r\n")
        .or_else(|| output.strip_suffix(b"\n"))
        == Some(expected.as_bytes())
}

impl WinCandidateCollector {
    #[cfg(windows)]
    pub fn collect<'a>(
        request: &CandidateRequest<'a>,
        scope: NativeCandidateScope<'a>,
    ) -> Result<WinCandidateEvidence, WeftonError> {
        Self::collect_until(
            request,
            scope,
            Instant::now() + Duration::from_secs(60),
            &mut false,
            &mut None,
        )
    }

    #[cfg(windows)]
    pub(crate) fn collect_until<'a>(
        request: &CandidateRequest<'a>,
        scope: NativeCandidateScope<'a>,
        deadline: Instant,
        cleanup_transferred: &mut bool,
        dirty_status: &mut Option<Vec<u8>>,
    ) -> Result<WinCandidateEvidence, WeftonError> {
        let mut transaction = native::NativeTransaction::begin(*request, scope, deadline)?;
        *cleanup_transferred = true;
        Self::collect_with_deadline(request, &mut transaction, deadline, dirty_status)
    }

    pub fn collect_with(
        request: &CandidateRequest<'_>,
        transaction: &mut dyn CandidateTransaction,
    ) -> Result<WinCandidateEvidence, WeftonError> {
        Self::collect_with_deadline(
            request,
            transaction,
            Instant::now() + Duration::from_secs(60),
            &mut None,
        )
    }

    fn collect_with_deadline(
        request: &CandidateRequest<'_>,
        transaction: &mut dyn CandidateTransaction,
        deadline: Instant,
        dirty_status: &mut Option<Vec<u8>>,
    ) -> Result<WinCandidateEvidence, WeftonError> {
        let reference = request.candidate_ref()?;
        let mut close_started = false;
        let result = (|| {
            let binding = transaction.recheck(request)?;
            if binding.issue_epoch == 0
                || binding.worker_root == binding.integration_repo
                || binding.worker_root.kind != wefton_state_ports::filesystem::EntryKind::Directory
                || binding.integration_repo.kind
                    != wefton_state_ports::filesystem::EntryKind::Directory
            {
                return Err(refused("win_candidate_binding_invalid"));
            }
            let plan = transaction.prepare(request, deadline)?;
            let mut capture = |step: usize, cap: usize| {
                if Instant::now() >= deadline {
                    return Err(refused("win_candidate_deadline_elapsed"));
                }
                let output = transaction.capture(&plan, &plan.commands[step], cap, deadline)?;
                if output.len() > cap || Instant::now() >= deadline {
                    return Err(refused("win_candidate_capture_invalid"));
                }
                Ok(output)
            };
            if !exact(
                &capture(0, 256)?,
                &format!("refs/heads/{}", request.assigned_branch),
            ) {
                return Err(refused("win_candidate_branch_mismatch"));
            }
            if !exact(&capture(1, 64)?, request.nominated_tip) {
                return Err(refused("win_candidate_tip_mismatch"));
            }
            let status = capture(2, 4096)?;
            if let Err(error) = require_clean_candidate_status(&status) {
                *dirty_status = Some(status);
                return Err(error);
            }
            if !exact(
                &capture(3, 128)?,
                &format!("{} {}", request.nominated_tip, request.expected_base),
            ) {
                return Err(refused("win_candidate_parent_mismatch"));
            }
            let bundle = capture(4, MAX_BUNDLE_BYTES)?;
            check_candidate_pack_budget(request, &bundle, deadline)?;
            if transaction.recheck(request)? != binding || Instant::now() >= deadline {
                return Err(refused("win_candidate_binding_changed"));
            }
            let (directory, identity) = transaction.quarantine_directory()?;
            if identity == binding.worker_root || identity == binding.integration_repo {
                return Err(refused("win_candidate_quarantine_not_disjoint"));
            }
            let staged =
                QuarantinedBundle::stage(directory, &identity, request, &bundle, deadline)?;
            drop(bundle);
            let verified = transaction.strict_import(&staged, deadline);
            staged.discard()?;
            let imported = verified?;
            let checked = transaction.recheck(request)?;
            if checked != binding || Instant::now() >= deadline {
                return Err(refused("win_candidate_binding_changed"));
            }
            let seal = CandidateSeal::prepare(
                request,
                &binding.integration_repo,
                &checked.integration_repo,
                &imported,
            )?;
            let (exit, direct_ref) =
                transaction.probe_candidate_ref(&seal.existence_probe(), &binding, deadline)?;
            let argv = seal.confirmed_argv(&binding.integration_repo, exit, &direct_ref)?;
            transaction.prepare_seal(&binding, deadline)?;
            close_started = true;
            transaction.close_attempt()?;
            if Instant::now() >= deadline {
                return Err(refused("win_candidate_deadline_elapsed"));
            }
            transaction.seal_candidate_ref(&argv, &binding, deadline)?;
            Ok(WinCandidateEvidence {
                project_id: request.project_id.into(),
                agent_id: request.agent_id.into(),
                task_id: request.task_id.into(),
                report_revision: request.report_revision,
                base: request.expected_base.into(),
                tip: request.nominated_tip.into(),
                reference,
                binding,
            })
        })();
        if !close_started {
            transaction.close_attempt()?;
        }
        result
    }
}

pub struct ClosedWriterClone<'a> {
    parent: &'a dyn FilesystemBoundary,
    integration_pin: &'a dyn wefton_state_ports::filesystem::PinnedEntry,
    leaf: &'a str,
    root: EntryIdentity,
    integration_repo: EntryIdentity,
    #[cfg(windows)]
    authorized: Option<writer_close::AuthorizedCandidate>,
}

#[cfg(windows)]
#[path = "writer_close.rs"]
mod writer_close;
#[cfg(windows)]
pub use writer_close::WriterCleanupScope;

impl ClosedWriterClone<'_> {
    pub fn worker_identity(&self) -> &EntryIdentity {
        &self.root
    }

    pub fn integration_identity(&self) -> &EntryIdentity {
        &self.integration_repo
    }

    pub fn cleanup(&self) -> Result<(), WeftonError> {
        if !super::valid_component(self.leaf)
            || self.root == self.integration_repo
            || self.root == self.parent.identity()
            || self.root.kind != wefton_state_ports::filesystem::EntryKind::Directory
        {
            return Err(refused("win_writer_cleanup_identity_invalid"));
        }
        self.integration_pin.check()?;
        if self.integration_pin.identity().as_ref() != Some(&self.integration_repo) {
            return Err(refused("win_writer_cleanup_identity_invalid"));
        }
        self.parent.validate_for_launch()?;
        let path = std::path::Path::new(self.leaf);
        if self.parent.stat(path)?.as_ref() != Some(&self.root)
            || !self.parent.remove_tree_expect(path, &self.root)?
        {
            return Err(refused("win_writer_cleanup_ownership_unconfirmed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_entry::win_candidate::CollectorPaths;
    use std::{collections::VecDeque, io::Write, time::UNIX_EPOCH};
    use wefton_state_ports::filesystem::{EntryKind, PinnedEntry};

    const REQUEST: CandidateRequest<'static> = CandidateRequest {
        project_id: "p1",
        agent_id: "agent_1",
        task_id: "task_1",
        report_revision: 9,
        assigned_branch: "wefton/p1/worker",
        expected_base: "1111111111111111111111111111111111111111",
        nominated_tip: "2222222222222222222222222222222222222222",
    };

    struct Fixture {
        outputs: VecDeque<Vec<u8>>,
        quarantine: tempfile::TempDir,
        wrong_parent: bool,
        existing_ref: Option<String>,
        binding: CollectionBinding,
        rechecks: u8,
        lose_exclusion: bool,
        close_fails: bool,
        published: Option<String>,
        closed: Option<bool>,
    }

    fn entry(inode: u64) -> EntryIdentity {
        EntryIdentity {
            device: 1,
            inode,
            birth_time: UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }

    #[test]
    fn cleanup_refuses_a_replacement_and_retries_only_the_issued_root() {
        use std::{fs, path::Path};
        use wefton_state_ports::filesystem::AcquisitionRequest;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent_path = root.join("spaces");
        let integration_path = root.join("integration");
        fs::create_dir(&parent_path).unwrap();
        fs::create_dir(&integration_path).unwrap();
        fs::write(integration_path.join("keep"), b"trusted").unwrap();
        let pin = |path: &Path| wefton_host_state::fs_identity::checked_path(path, false).unwrap();
        let parent =
            wefton_host_state::fs_boundary::acquire_filesystem_boundary(&AcquisitionRequest {
                registered_source: parent_path.clone(),
                authorized_identity: pin(&parent_path).identity().unwrap(),
            })
            .unwrap();
        let leaf = "issued-writer";
        let owned = parent.create_directory(Path::new(leaf)).unwrap();
        let identity = owned.identity();
        drop(owned);
        let issued = parent_path.join(leaf);
        fs::write(issued.join("candidate"), b"owned").unwrap();
        let integration_pin = pin(&integration_path);
        let closed = ClosedWriterClone {
            parent: parent.as_ref(),
            integration_pin: &integration_pin,
            leaf,
            root: identity,
            integration_repo: integration_pin.identity().unwrap(),
            #[cfg(windows)]
            authorized: None,
        };
        let moved = parent_path.join("moved");
        fs::rename(&issued, &moved).unwrap();
        fs::create_dir(&issued).unwrap();
        fs::write(issued.join("replacement"), b"foreign").unwrap();
        assert!(closed.cleanup().is_err());
        assert_eq!(fs::read(issued.join("replacement")).unwrap(), b"foreign");
        fs::rename(&issued, parent_path.join("preserved")).unwrap();
        fs::rename(&moved, &issued).unwrap();
        closed.cleanup().unwrap();
        assert!(!issued.exists());
        assert_eq!(fs::read(integration_path.join("keep")).unwrap(), b"trusted");
    }

    impl Fixture {
        fn new() -> Self {
            let r = REQUEST;
            let branch = format!("refs/heads/{}", r.assigned_branch);
            let mut bundle = format!(
                "# v2 git bundle\n-{} base\n{} {branch}\n\n",
                r.expected_base, r.nominated_tip
            )
            .into_bytes();
            bundle.extend(b"PACK\0\0\0\x02\0\0\0\x01\x31");
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(b"x").unwrap();
            bundle.extend(encoder.finish().unwrap());
            bundle.extend([1; 20]); // fixture strict_import is deliberately a stub
            Self {
                outputs: [
                    format!("{branch}\n").into_bytes(),
                    format!("{}\n", r.nominated_tip).into_bytes(),
                    vec![],
                    format!("{} {}\n", r.nominated_tip, r.expected_base).into_bytes(),
                    bundle,
                ]
                .into(),
                quarantine: tempfile::tempdir().unwrap(),
                wrong_parent: false,
                existing_ref: None,
                binding: CollectionBinding {
                    worker_root: entry(1),
                    integration_repo: entry(2),
                    issue_epoch: 7,
                },
                rechecks: 0,
                lose_exclusion: false,
                close_fails: false,
                published: None,
                closed: None,
            }
        }
    }

    impl sealed::Sealed for Fixture {}

    impl CandidateTransaction for Fixture {
        fn recheck(&mut self, _: &CandidateRequest<'_>) -> Result<CollectionBinding, WeftonError> {
            self.rechecks += 1;
            if self.lose_exclusion && self.rechecks > 1 {
                return Err(refused("fixture_active_job"));
            }
            Ok(self.binding.clone())
        }

        fn prepare(
            &mut self,
            request: &CandidateRequest<'_>,
            _: Instant,
        ) -> Result<CollectorPlan, WeftonError> {
            let root = std::env::temp_dir().join("winlift-git-fixture");
            let git_root = root.join("approved");
            let scratch = root.join("scratch");
            CollectorPlan::build(
                request,
                &CollectorPaths {
                    git: &git_root.join("git.exe"),
                    git_dir: &scratch.join("d"),
                    work_tree: &root.join("worker"),
                    empty_hooks: &scratch.join("hooks"),
                    empty_config: &scratch.join("empty"),
                    scratch: &scratch,
                    temp: &scratch.join("temp"),
                    system_root: &root.join("system"),
                    com_spec: &root.join("system/cmd.exe"),
                    closure_path: std::slice::from_ref(&git_root),
                },
            )
        }

        fn capture(
            &mut self,
            _: &CollectorPlan,
            _: &[OsString],
            _: usize,
            _: Instant,
        ) -> Result<Vec<u8>, WeftonError> {
            Ok(self.outputs.pop_front().unwrap())
        }

        fn quarantine_directory(
            &mut self,
        ) -> Result<(Arc<dyn FilesystemBoundary>, EntryIdentity), WeftonError> {
            let path = self.quarantine.path().canonicalize().unwrap();
            let identity = wefton_host_state::fs_identity::checked_path(&path, false)?
                .identity()
                .unwrap();
            let boundary = wefton_host_state::fs_boundary::acquire_filesystem_boundary(
                &wefton_state_ports::filesystem::AcquisitionRequest {
                    registered_source: path,
                    authorized_identity: identity.clone(),
                },
            )?;
            Ok((Arc::from(boundary), identity))
        }

        fn strict_import(
            &mut self,
            bundle: &QuarantinedBundle,
            deadline: Instant,
        ) -> Result<VerifiedImport, WeftonError> {
            assert!(bundle.read_verified(deadline)?.ends_with(&[1; 20]));
            Ok(VerifiedImport {
                reference: format!("refs/heads/{}", REQUEST.assigned_branch),
                tip: REQUEST.nominated_tip.into(),
                parents: vec![
                    if self.wrong_parent {
                        REQUEST.nominated_tip
                    } else {
                        REQUEST.expected_base
                    }
                    .into(),
                ],
            })
        }

        fn probe_candidate_ref(
            &mut self,
            argv: &[&str; 3],
            binding: &CollectionBinding,
            _: Instant,
        ) -> Result<(i32, Vec<u8>), WeftonError> {
            assert_eq!(*binding, self.binding);
            assert_eq!(&argv[..2], &["show-ref", "--exists"]);
            Ok(self
                .existing_ref
                .as_ref()
                .map_or((2, Vec::new()), |value| (0, value.as_bytes().to_vec())))
        }

        fn prepare_seal(&mut self, _: &CollectionBinding, _: Instant) -> Result<(), WeftonError> {
            Ok(())
        }

        fn seal_candidate_ref(
            &mut self,
            argv: &[&str; 5],
            binding: &CollectionBinding,
            _: Instant,
        ) -> Result<(), WeftonError> {
            assert_eq!(*binding, self.binding);
            assert_eq!(
                argv[4],
                if self.existing_ref.is_some() {
                    REQUEST.nominated_tip
                } else {
                    "0000000000000000000000000000000000000000"
                },
            );
            self.published = Some(argv[2].into());
            Ok(())
        }

        fn close_attempt(&mut self) -> Result<(), WeftonError> {
            self.closed = Some(self.published.is_some());
            if self.close_fails {
                return Err(refused("fixture_close_unconfirmed"));
            }
            Ok(())
        }
    }

    #[test]
    fn orchestration_rejects_dirty_wrong_parent_bad_bundle_and_lost_exclusion_before_seal() {
        for (step, replacement) in [
            (0, b"refs/heads/foreign\n".as_slice()),
            (1, b"wrong\n".as_slice()),
            (2, b"?? untracked\x00".as_slice()),
            (3, b"wrong parent\n".as_slice()),
            (4, b"not a bundle".as_slice()),
        ] {
            let mut fixture = Fixture::new();
            fixture.outputs[step] = replacement.into();
            assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_err());
            assert_eq!(fixture.published, None);
            assert_eq!(fixture.closed, Some(false));
        }
        let mut fixture = Fixture::new();
        fixture.lose_exclusion = true;
        assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_err());
        assert_eq!(fixture.published, None);
        assert_eq!(fixture.closed, Some(false));
        assert!(!fixture.quarantine.path().join("candidate.bundle").exists());
        let mut fixture = Fixture::new();
        fixture.wrong_parent = true;
        assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_err());
        assert_eq!(fixture.published, None);
        assert!(!fixture.quarantine.path().join("candidate.bundle").exists());
        let mut fixture = Fixture::new();
        fixture.existing_ref = Some(format!(
            "{} {} \n",
            REQUEST.candidate_ref().unwrap(),
            REQUEST.expected_base
        ));
        assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_err());
        assert_eq!(fixture.published, None);
    }

    #[test]
    fn candidate_report_recovers_a_ref_for_the_same_commit_only() {
        let reference = REQUEST.candidate_ref().unwrap();
        let mut fixture = Fixture::new();
        fixture.existing_ref = Some(format!("{reference} {} \r\n", REQUEST.nominated_tip));
        let witness = WinCandidateCollector::collect_with(&REQUEST, &mut fixture).unwrap();
        assert_eq!(witness.reference(), reference);
        assert_eq!(fixture.published.as_deref(), Some(reference.as_str()));

        let mut fixture = Fixture::new();
        fixture.existing_ref = Some(format!(
            "{reference} {} refs/heads/worker\n",
            REQUEST.nominated_tip
        ));
        assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_err());
        assert_eq!(fixture.published, None);
    }

    #[test]
    fn orchestration_binds_scope_and_does_not_issue_after_unconfirmed_close() {
        let mut fixture = Fixture::new();
        let witness = WinCandidateCollector::collect_with(&REQUEST, &mut fixture).unwrap();
        assert_eq!(witness.reference(), "refs/wefton/candidates/p1/task_1/r9");
        assert_eq!(witness.tip(), REQUEST.nominated_tip);
        assert_eq!(witness.binding(), &fixture.binding);
        assert_eq!(fixture.published.as_deref(), Some(witness.reference()));
        assert_eq!(fixture.closed, Some(false));

        let mut fixture = Fixture::new();
        fixture.close_fails = true;
        assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_err());
        assert_eq!(fixture.closed, Some(false));
        assert_eq!(fixture.published, None);
        fixture.close_fails = false;
        fixture.outputs = Fixture::new().outputs;
        assert!(WinCandidateCollector::collect_with(&REQUEST, &mut fixture).is_ok());
    }
}
