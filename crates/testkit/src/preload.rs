//! Stage `LD_PRELOAD` libraries on paths the loader can read.
//!
//! The dynamic loader splits `LD_PRELOAD` on spaces and colons with no
//! quoting, so a test shim compiled below a `TMPDIR` with a space is
//! silently never loaded and the test fails far from the cause (an
//! unswapped file, a lock that looks uncontended). [`stage_preload_library`]
//! copies the library to a separator-free path when its own path carries
//! a separator, and hands back a guard keeping the copy alive for the
//! child's lifetime.

use std::io;
use std::path::{Path, PathBuf};

/// A preloaded library on a loader-safe path: either the original path
/// (it carried no separator) or a copy below a fresh staging directory.
/// Dropping the guard removes the copy, if any.
pub struct StagedPreload {
    path: PathBuf,
    _staging: Option<tempfile::TempDir>,
}

impl StagedPreload {
    /// The path to hand to `LD_PRELOAD`: separator-free either way.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Whether the loader would split this value: a space or a colon
/// anywhere in the path.
fn needs_staging(library: &Path) -> bool {
    library
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .any(|byte| *byte == b' ' || *byte == b':')
}

/// Copy `library` to a separator-free staging path when its own path
/// would be split by the loader, else use it in place. The staging
/// directory deliberately ignores `TMPDIR`: a spaced `TMPDIR` is exactly
/// what is being escaped. Fails loudly when the copy cannot be made: a
/// clear staging error beats a silently ignored preload.
pub fn stage_preload_library(library: &Path) -> io::Result<StagedPreload> {
    if !needs_staging(library) {
        return Ok(StagedPreload {
            path: library.to_path_buf(),
            _staging: None,
        });
    }
    let staging = tempfile::Builder::new()
        .prefix("wefton-preload-")
        .tempdir_in("/tmp")?;
    let raw_name = library
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "library has no file name"))?;
    // The separators may sit in the file name itself; the staging
    // directory is already unique per call, so flattening them is safe.
    use std::os::unix::ffi::OsStringExt as _;
    let clean_name: Vec<u8> = raw_name
        .as_encoded_bytes()
        .iter()
        .map(|byte| match byte {
            b' ' | b':' => b'_',
            other => *other,
        })
        .collect();
    let staged = staging
        .path()
        .join(std::ffi::OsString::from_vec(clean_name));
    debug_assert!(
        !needs_staging(&staged),
        "staging must escape the separators"
    );
    std::fs::copy(library, &staged)?;
    Ok(StagedPreload {
        path: staged,
        _staging: Some(staging),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spaced_library() -> (tempfile::TempDir, PathBuf) {
        let outer = tempfile::tempdir().unwrap();
        let spaced = outer.path().join("w 家");
        std::fs::create_dir(&spaced).unwrap();
        let library = spaced.join("shim.so");
        std::fs::write(&library, b"fake-shim-bytes").unwrap();
        (outer, library)
    }

    #[test]
    fn a_spaced_path_is_staged_beside_a_clean_copy() {
        let (_outer, library) = spaced_library();
        let staged = stage_preload_library(&library).unwrap();
        assert_ne!(staged.path(), library);
        assert!(
            !staged
                .path()
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(|byte| matches!(byte, b' ' | b':'))
        );
        assert_eq!(std::fs::read(staged.path()).unwrap(), b"fake-shim-bytes");
    }

    #[test]
    fn a_colon_path_is_staged() {
        let outer = tempfile::tempdir().unwrap();
        let library = outer.path().join("sh:im.so");
        std::fs::write(&library, b"fake-shim-bytes").unwrap();
        let staged = stage_preload_library(&library).unwrap();
        assert_ne!(staged.path(), library);
        assert!(
            !staged
                .path()
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(|byte| matches!(byte, b' ' | b':'))
        );
    }

    #[test]
    fn a_clean_path_is_used_in_place() {
        // Clean by construction; staging a clean path must not copy.
        let library = PathBuf::from("/tmp/wefton-preload-clean-probe.so");
        assert!(!needs_staging(&library));
        let staged = stage_preload_library(&library).unwrap();
        assert_eq!(staged.path(), library);
    }
}
