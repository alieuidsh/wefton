use super::product::{
    http_transfer::HttpAdapter,
    native_release::*,
    native_verify::{IntegrityVerifier, Sha256FileVerifier},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use wefton_contracts::platform_policy_records::PublishedVerificationEvidence;
use wefton_execution_ports::http::HttpPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::StatePorts;
pub(super) fn real_state(
    root: &std::path::Path,
) -> Arc<wefton_storage::st_store::StorageStatePorts> {
    let store_dir = root.join("store");
    std::fs::create_dir_all(&store_dir).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: store_dir,
            lock_timeout: std::time::Duration::from_secs(1),
            max_cache_bytes: 0,
        });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: std::time::Duration::from_secs(1),
            max_segment_bytes: 1024,
        },
    );
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ))
}

struct Probe {
    case: &'static str,
    calls: Mutex<Vec<&'static str>>,
}
impl Probe {
    fn call(&self, what: &'static str) {
        self.calls.lock().unwrap().push(what);
    }
    fn failure(&self, code: ErrorCode) -> WeftonError {
        WeftonError {
            code,
            message: self.case.into(),
            details: Default::default(),
        }
    }
}
impl AcquisitionAdapter for Probe {
    fn runtime_id(&self) -> String {
        "test.runtime".into()
    }
    fn resolve(
        &self,
        request: &NativeStageRequest,
        _: &dyn HttpPort,
    ) -> Result<ResolvedRelease, WeftonError> {
        self.call("resolve");
        if self.case == "offline" {
            return Err(self.failure(ErrorCode::IoError));
        }
        if self.case == "channel" {
            assert_eq!(request.channel, "preview");
        }
        let sha256 = match self.case {
            "missing" => None,
            "mismatch" => Some("00".repeat(32)),
            _ => Some(
                Sha256::digest(b"tool")
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
        };
        Ok(ResolvedRelease {
            source: "https://example.test/tool".into(),
            release: request
                .selected_version
                .clone()
                .unwrap_or_else(|| "1.0.0".into()),
            sha256,
        })
    }
    fn download(
        &self,
        _: &ResolvedRelease,
        stage: &Path,
        _: &dyn HttpPort,
    ) -> Result<Vec<PathBuf>, WeftonError> {
        self.call("download");
        match self.case {
            "empty" => return Ok(vec![]),
            "download_escape" => return Ok(vec![stage.join("../outside")]),
            "cancelled" => return Err(self.failure(ErrorCode::InvalidTransition)),
            "denied" | "auth" => return Err(self.failure(ErrorCode::Forbidden)),
            "limit" => return Err(self.failure(ErrorCode::LimitExceeded)),
            "download" => return Err(self.failure(ErrorCode::IoError)),
            _ => {}
        }
        let path = stage.join("download");
        fs::write(&path, b"tool").unwrap();
        if self.case == "swap" {
            fs::rename(stage, stage.with_file_name("displaced")).unwrap();
            fs::create_dir(stage).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(stage.join("../outside"), &path).unwrap();
            #[cfg(windows)]
            fs::hard_link(stage.join("../outside"), &path).unwrap();
        }
        Ok(vec![path])
    }
    fn extract(&self, stage: &Path, downloads: &[PathBuf]) -> Result<StagedArtifact, WeftonError> {
        self.call("extract");
        assert_eq!(fs::read(&downloads[0]).unwrap(), b"tool");
        if self.case == "unsupported" {
            return Err(self.failure(ErrorCode::Unsupported));
        }
        if matches!(self.case, "extract" | "storage_full") {
            return Err(self.failure(ErrorCode::IoError));
        }
        let exe = stage.join("tool");
        let asset = stage.join("helper");
        if self.case == "collision" {
            fs::write(&exe, b"prior").unwrap();
            assert_eq!(
                fs::File::create_new(&exe).unwrap_err().kind(),
                std::io::ErrorKind::AlreadyExists
            );
            return Err(self.failure(ErrorCode::Conflict));
        }
        if self.case == "long_path" {
            assert!(fs::File::create_new(stage.join("x".repeat(512))).is_err());
            return Err(self.failure(ErrorCode::IoError));
        }
        if self.case == "link" {
            #[cfg(unix)]
            std::os::unix::fs::symlink(stage.join("../outside"), &exe).unwrap();
            #[cfg(windows)]
            fs::hard_link(stage.join("../outside"), &exe).unwrap();
        } else {
            fs::write(&exe, b"tool").unwrap();
        }
        fs::write(&asset, b"helper").unwrap();
        let outside = stage.join("../outside");
        Ok(StagedArtifact {
            launcher: if self.case == "launcher" {
                outside.clone()
            } else {
                exe.clone()
            },
            executable: if self.case == "executable" {
                outside.clone()
            } else {
                exe
            },
            dependencies: vec![if self.case == "dependency" {
                outside
            } else {
                asset
            }],
        })
    }
}
impl IntegrityVerifier for Probe {
    fn algorithm(&self) -> String {
        "sha256".into()
    }
    fn verify_bytes(
        &self,
        bytes: &[u8],
        digest: &str,
    ) -> Result<PublishedVerificationEvidence, WeftonError> {
        self.call("verify");
        Sha256FileVerifier::default().verify_bytes(bytes, digest)
    }
}

pub(super) fn exercise(case: &'static str, version: Option<&str>) {
    let root = wefton_testkit::TempDir::new("stage-path");
    let owned = root.join("owned 測試");
    fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let state = real_state(&root);
    register_native_owned_root(state.as_ref(), &owned).unwrap();
    let mut stage = create_staging(state.as_ref(), "test.runtime", "op").unwrap();
    let probe = Arc::new(Probe {
        case,
        calls: Mutex::default(),
    });
    let req = NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: state.filesystem().current_host_scope().unwrap(),
        reason_code: "stage".into(),
        runtime_id: if case == "runtime" {
            "other"
        } else {
            "test.runtime"
        }
        .into(),
        mode: "native".into(),
        channel: if case == "channel" {
            "preview"
        } else {
            "stable"
        }
        .into(),
        selected_version: version.map(str::to_owned),
        actor: "human:test".into(),
        operation_id: if case == "operation" { "other" } else { "op" }.into(),
    };
    let sentinel = owned.join("runtimes/test.runtime/staging/outside");
    fs::write(&sentinel, b"untouched").unwrap();
    let prior = owned.join("runtimes/test.runtime/versions/old/tool");
    if case == "offline" {
        fs::create_dir_all(prior.parent().unwrap()).unwrap();
        fs::write(&prior, b"prior").unwrap();
    }
    let verifiers: [Arc<dyn IntegrityVerifier>; 1] = [probe.clone()];
    let result = stage_candidate(
        probe.as_ref(),
        state.as_ref(),
        &HttpAdapter,
        &verifiers,
        &req,
        &mut stage,
    );
    use ErrorCode::*;
    let (steps, error) = match case {
        "runtime" | "operation" => (0, Some(InvalidInput)),
        "offline" => (1, Some(IoError)),
        "missing" => (1, Some(NotFound)),
        "empty" | "download_escape" => (2, Some(InvalidInput)),
        "download" => (2, Some(IoError)),
        "limit" => (2, Some(LimitExceeded)),
        "denied" | "auth" => (2, Some(Forbidden)),
        "swap" => (2, Some(IntegrityFailure)),
        "cancelled" => (2, Some(InvalidTransition)),
        "link" => (4, Some(Forbidden)),
        "collision" => (4, Some(Conflict)),
        "unsupported" => (4, Some(Unsupported)),
        "mismatch" => (3, Some(IntegrityFailure)),
        "launcher" | "executable" => (4, Some(Unsupported)),
        "dependency" => (4, Some(InvalidInput)),
        "long_path" | "storage_full" | "extract" => (4, Some(IoError)),
        "repeat" | "evidence" | "success" | "channel" => (4, None),
        _ => panic!("unknown stage case {case}"),
    };
    assert_eq!(
        *probe.calls.lock().unwrap(),
        ["resolve", "download", "verify", "extract"][..steps],
        "{case}"
    );
    if let Some(error) = error {
        assert_eq!(result.unwrap_err().code, error, "{case}");
        if case == "collision" {
            assert_eq!(
                fs::read(owned.join("runtimes/test.runtime/staging/op/tool")).unwrap(),
                b"prior"
            );
        }
        if case == "mismatch" {
            assert!(
                !owned
                    .join("runtimes/test.runtime/staging/op/download")
                    .exists()
            );
        }
    } else {
        let staged = result.unwrap();
        assert!(
            matches!(&staged.integrity_evidence, wefton_contracts::platform_policy_records::IntegrityEvidence::PublishedVerified(e) if e.result && e.algorithm=="sha256")
        );
        if case == "repeat" {
            let repeated = stage_candidate(
                probe.as_ref(),
                state.as_ref(),
                &HttpAdapter,
                &verifiers,
                &req,
                &mut stage,
            )
            .unwrap();
            assert_eq!(repeated.artifact_identity, staged.artifact_identity);
            assert_eq!(repeated.selected_version, staged.selected_version);
            assert_eq!(probe.calls.lock().unwrap().len(), 8);
        }
        assert_eq!(staged.selected_version, version.unwrap_or("1.0.0"));
        assert!(
            Path::new(&staged.artifact_identity)
                .starts_with(owned.join("runtimes/test.runtime/staging/op"))
        );
        assert_eq!(fs::read(&staged.asset_identities[0]).unwrap(), b"helper");
    }
    assert_eq!(fs::read(sentinel).unwrap(), b"untouched");
    if case == "offline" {
        assert_eq!(fs::read(prior).unwrap(), b"prior");
    } else {
        assert!(!owned.join("runtimes/test.runtime/versions").exists());
    }
    drop((stage, state));
}
