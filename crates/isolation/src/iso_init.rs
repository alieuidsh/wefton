#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxVariant {
    Plain,
    Browser,
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxInitRequest {
    pub out: Option<std::path::PathBuf>,
    pub image: Option<String>,
    pub logins_dir: Option<std::path::PathBuf>,
    pub plugins: Vec<String>,
    pub variant: crate::iso_init::SandboxVariant,
    pub strict_variant: bool,
    pub data_dir: std::path::PathBuf,
    pub write_roots: Vec<std::path::PathBuf>,
    pub read_only_roots: Vec<std::path::PathBuf>,
    pub home: Option<std::path::PathBuf>,
    pub platform: String,
    pub manifest_image: Option<String>,
    pub login_folders: Vec<(String, String, bool)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SandboxDetection {
    pub sandbox: Option<wefton_isolation_rules::iso_policy::SandboxPolicy>,
    pub detected: Vec<String>,
    pub missing: Vec<String>,
}

pub trait SandboxInitPort {
    fn probe(&self) -> Option<(String, std::path::PathBuf)>;
    fn exists(&self, path: &std::path::Path) -> bool;
    fn write(
        &self,
        data_dir: &std::path::Path,
        path: &std::path::Path,
        bytes: &[u8],
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub fn detect_sandbox(
    port: &dyn SandboxInitPort,
    request: &SandboxInitRequest,
) -> Result<SandboxDetection, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let runtime = port.probe();
    let Some((runtime, executable)) = runtime else {
        return Ok(SandboxDetection {
            sandbox: None,
            detected: vec![],
            missing: vec!["container runtime".into()],
        });
    };
    let image = request
        .image
        .clone()
        .or_else(|| request.manifest_image.clone())
        .unwrap_or_else(|| "localhost/wefton-agent:1.0.0".into());
    let raw = JsonValue::Object(std::collections::BTreeMap::from([
        ("image".into(), JsonValue::String(image)),
        (
            "executable".into(),
            JsonValue::String(executable.to_string_lossy().into_owned()),
        ),
        ("network".into(), JsonValue::String("none".into())),
    ]));
    let mut sandbox = wefton_isolation_rules::iso_policy::normalize_sandbox(&raw)?;
    if let Some(policy) = &mut sandbox {
        policy.runtime = runtime.clone();
    }
    Ok(SandboxDetection {
        sandbox,
        detected: vec![runtime],
        missing: vec![],
    })
}

pub fn sandbox_init(
    port: &dyn SandboxInitPort,
    request: &SandboxInitRequest,
    on_line: &mut dyn FnMut(&str),
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let error = |message: String| WeftonError {
        code: ErrorCode::IoError,
        message,
        details: Default::default(),
    };
    let path = request
        .out
        .clone()
        .unwrap_or_else(|| request.data_dir.join("sandbox.json"));
    if port.exists(&path) {
        return Ok(path);
    }
    let detection = detect_sandbox(port, request)?;
    let policy = detection
        .sandbox
        .ok_or_else(|| error("no container runtime found".into()))?;
    let network = if policy.runtime == "bubblewrap" {
        "full"
    } else {
        "none"
    };
    let mut config = serde_json::json!({
        "kind": "container", "runtime": policy.runtime, "executable": policy.executable,
        "image": policy.image, "network": network,
        "write": request.write_roots, "read_only": request.read_only_roots
    });
    if policy.runtime == "bubblewrap" {
        config["backend"] = serde_json::json!("bubblewrap");
    }
    let bytes = serde_json::to_vec_pretty(&config).map_err(|e| error(e.to_string()))?;
    port.write(&request.data_dir, &path, &bytes)?;
    on_line(&format!("created {}", path.display()));
    Ok(path)
}

pub fn git_identity(toplevel: &str, common_dir: &str, head: &str, branch: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for field in [toplevel, common_dir, head, branch] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
