use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_host_state::fs_boundary::host_filesystem_adapter;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let name = format!("wefton-adapter-ctor-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).expect("create fixture root");
        Self(path.canonicalize().expect("absolute fixture root"))
    }

    fn names(&self) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(&self.0)
            .expect("read fixture root")
            .map(|entry| entry.expect("read fixture entry").file_name())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("sentinel"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[test]
fn validates_root_without_filesystem_effects() {
    let root = Scratch::new();
    std::fs::write(root.0.join("sentinel"), b"unchanged").expect("write sentinel");
    let before = root.names();
    let expected = WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid data root".to_string(),
        details: std::collections::BTreeMap::new(),
    };

    for path in [Path::new(""), Path::new("relative-root")] {
        let error = host_filesystem_adapter(path).expect_err("reject non-absolute root");
        assert_eq!(error, expected);
        assert_eq!(root.names(), before);
    }

    let missing = root.0.join("missing");
    let _adapter = host_filesystem_adapter(&missing).expect("bind missing absolute root");
    assert!(!missing.exists());
    assert_eq!(root.names(), before);
    assert_eq!(
        std::fs::read(root.0.join("sentinel")).expect("read sentinel"),
        b"unchanged".to_vec()
    );
}
