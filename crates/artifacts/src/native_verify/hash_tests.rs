use super::{IntegrityVerifier, Sha256FileVerifier, verify_boundary};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn digest_of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

struct MemBoundary {
    bytes: Vec<u8>,
}

impl MemBoundary {
    fn with(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
        }
    }
}

fn boundary_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused".into(),
        details: BTreeMap::new(),
    }
}

fn fake_identity() -> wefton_state_ports::filesystem::EntryIdentity {
    wefton_state_ports::filesystem::EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: std::time::SystemTime::UNIX_EPOCH,
        kind: wefton_state_ports::filesystem::EntryKind::File,
    }
}

impl wefton_state_ports::filesystem::FilesystemBoundary for MemBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        fake_identity()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(boundary_error())
    }
    fn stat(
        &self,
        _relative: &Path,
    ) -> Result<Option<wefton_state_ports::filesystem::EntryIdentity>, WeftonError> {
        Ok(Some(fake_identity()))
    }
    fn list(&self, _relative: &Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        Ok(Vec::new())
    }
    fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
        Ok(self.bytes.clone())
    }
    fn read_bounded(&self, _relative: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        let take = self.bytes.len().min(max_bytes);
        Ok(self.bytes[..take].to_vec())
    }
    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(boundary_error())
    }
    fn create_directory(
        &self,
        _relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(boundary_error())
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<std::path::PathBuf>, WeftonError> {
        Err(boundary_error())
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(boundary_error())
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(boundary_error())
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(boundary_error())
    }
    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &wefton_state_ports::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(boundary_error())
    }
    fn new_child_destination(
        &self,
        _relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        Err(boundary_error())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[test]
fn sha256_known_vectors() {
    for (input, expected) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ] {
        let bytes = input.as_bytes();
        assert_eq!(digest_of(bytes), expected);
        let verifier = Sha256FileVerifier::default();
        assert_eq!(verifier.algorithm(), "sha256");
        let evidence = verifier.verify_bytes(bytes, expected).unwrap();
        assert!(evidence.result);
        assert_eq!(evidence.algorithm, "sha256");
        assert_eq!(evidence.evidence_ref, expected);
        let boundary = MemBoundary::with(bytes);
        let via_boundary =
            verify_boundary(&verifier, &boundary, Path::new("artifact"), expected).unwrap();
        assert_eq!(via_boundary.evidence_ref, expected);
    }
    let big = vec![b'a'; 10_000];
    let digest = digest_of(&big);
    let verifier = Sha256FileVerifier::default();
    let evidence = verifier.verify_bytes(&big, &digest).unwrap();
    assert_eq!(evidence.evidence_ref, digest);
}

#[test]
fn sha256_block_boundaries() {
    for (len, expected) in [
        (
            55,
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
        ),
        (
            56,
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
        ),
        (
            63,
            "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34",
        ),
        (
            64,
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
        ),
        (
            65,
            "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0",
        ),
    ] {
        let bytes = vec![b'a'; len];
        let digest = digest_of(&bytes);
        assert_eq!(digest, expected, "length {len}");
        Sha256FileVerifier::default()
            .verify_bytes(&bytes, expected)
            .unwrap();
        let boundary = MemBoundary::with(&bytes);
        verify_boundary(
            &Sha256FileVerifier::default(),
            &boundary,
            Path::new("artifact"),
            expected,
        )
        .unwrap();
    }
}

#[test]
fn sha256_case_insensitive_mismatch_and_bounds() {
    let bytes = b"edge";
    let digest = digest_of(bytes);
    Sha256FileVerifier::default()
        .verify_bytes(bytes, &digest.to_uppercase())
        .unwrap();
    let boundary = MemBoundary::with(bytes);
    verify_boundary(
        &Sha256FileVerifier::default(),
        &boundary,
        Path::new("artifact"),
        &digest.to_uppercase(),
    )
    .unwrap();
    let err = Sha256FileVerifier::default()
        .verify_bytes(bytes, &"0".repeat(64))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    let small = Sha256FileVerifier::with_max_bytes(2);
    let err = small.verify_bytes(bytes, &digest).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = verify_boundary(&small, &boundary, Path::new("artifact"), &digest).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}
