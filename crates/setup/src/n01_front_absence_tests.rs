use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::filesystem::*;

use super::n01_front::{
    SetupCommitWriter, boundary_setup_writer,
    boundary_tests::{Entry, ExistingSandbox, id},
    commit_tests::ready,
    host_path,
};

type E = WeftonError;

#[test]
fn observed_absence_never_replaces_a_late_winner() {
    #[derive(Clone)]
    struct AbsentBoundary {
        winner: EntryIdentity,
    }
    impl FilesystemBoundary for AbsentBoundary {
        fn identity(&self) -> EntryIdentity {
            id()
        }
        fn validate_for_launch(&self) -> Result<(), E> {
            Ok(())
        }
        fn lease(&self, _: &Path, _: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, E> {
            unreachable!()
        }
        fn stat(&self, _: &Path) -> Result<Option<EntryIdentity>, E> {
            Ok(Some(self.winner.clone()))
        }
        fn list(&self, _: &Path) -> Result<Vec<PathBuf>, E> {
            unreachable!()
        }
        fn read(&self, _: &Path) -> Result<Vec<u8>, E> {
            unreachable!()
        }
        fn create_file(&self, _: &Path, _: &[u8], mode: u32) -> Result<Box<dyn OwnedEntry>, E> {
            assert_eq!(mode, 0o600);
            Ok(Box::new(Entry(Arc::default(), false)))
        }
        fn create_directory(&self, _: &Path) -> Result<Box<dyn OwnedEntry>, E> {
            unreachable!()
        }
        fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, E> {
            unreachable!()
        }
        fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), E> {
            unreachable!()
        }
        fn remove_link(&self, _: &Path) -> Result<(), E> {
            unreachable!()
        }
        fn remove_tree(&self, _: &Path) -> Result<(), E> {
            unreachable!()
        }
        fn acquire_owned(
            &self,
            _: &Path,
            _: &EntryIdentity,
            _: &str,
        ) -> Result<Box<dyn OwnedEntry>, E> {
            panic!("an observed absence must never acquire the winner for replace");
        }
        fn new_child_destination(&self, _: &Path) -> Result<Box<dyn RenameDestination>, E> {
            Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "entry already exists".into(),
                details: Default::default(),
            })
        }
        fn close(self: Box<Self>) -> Result<(), E> {
            Ok(())
        }
    }
    let winner = EntryIdentity {
        device: 7,
        inode: 7,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::File,
    };
    let writer = boundary_setup_writer(
        host_path("/data"),
        Arc::new(AbsentBoundary { winner }),
        Some(Arc::new(ExistingSandbox)),
    )
    .unwrap();
    let conflict = writer
        .commit_with_expected(
            &host_path("/data/context.json"),
            "{}",
            Some(host_path("/data/sandbox.json").as_path()),
            &ready(true),
            None,
        )
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);
}
