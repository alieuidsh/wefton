use wefton_artifacts::native_release::{
    AcquisitionAdapter, NativeStageRequest, ResolvedRelease, StagedArtifact,
};

pub struct PinnedReleaseOrigin {
    digest: String,
    bytes: Vec<u8>,
    extract_calls: std::sync::Mutex<usize>,
}

impl PinnedReleaseOrigin {
    pub fn new(digest: String, bytes: Vec<u8>) -> Self {
        Self {
            digest,
            bytes,
            extract_calls: std::sync::Mutex::new(0),
        }
    }

    pub fn extract_calls(&self) -> usize {
        *self.extract_calls.lock().unwrap()
    }
}

impl AcquisitionAdapter for PinnedReleaseOrigin {
    fn runtime_id(&self) -> String {
        "p11accept".into()
    }

    fn resolve(
        &self,
        _request: &NativeStageRequest,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<ResolvedRelease, wefton_foundation::core_error::WeftonError> {
        Ok(ResolvedRelease {
            release: "1.0.0".into(),
            source: "https://example.test/p11accept".into(),
            sha256: Some(self.digest.clone()),
        })
    }

    fn download(
        &self,
        _release: &ResolvedRelease,
        stage: &std::path::Path,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        let path = stage.join("artifact.bin");
        std::fs::write(&path, &self.bytes).expect("stage bytes land in staging");
        Ok(vec![path])
    }

    fn extract(
        &self,
        stage: &std::path::Path,
        downloads: &[std::path::PathBuf],
    ) -> Result<StagedArtifact, wefton_foundation::core_error::WeftonError> {
        *self.extract_calls.lock().unwrap() += 1;
        assert_eq!(downloads.len(), 1, "one download extracts");
        let executable = stage.join("tool");
        std::fs::rename(&downloads[0], &executable).expect("extract verified executable");
        Ok(StagedArtifact {
            launcher: executable.clone(),
            executable,
            dependencies: Vec::new(),
        })
    }
}
