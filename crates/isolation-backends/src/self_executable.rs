//! The path a running process hands to a sandbox to run this program again.
use std::io;
use std::path::PathBuf;

/// Test-only override for [`self_executable`]: the real-sandbox
/// acceptance tests spawn from the test binary, which cannot serve as the
/// Landlock re-entry helper (it owns no dispatch), so the suite points the
/// helper at the freshly built `wefton` binary instead. Compiled in only
/// for unit tests and the `test-runtime` feature (which release builds
/// refuse); production builds never consult the environment here, so no
/// variable can redirect the helper they start.
#[cfg(any(test, feature = "test-runtime"))]
pub const TEST_SELF_EXECUTABLE_ENV: &str = "WEFTON_TEST_SELF_EXECUTABLE";

/// This program's file, or a refusal when it is no longer there. An upgrade
/// replaces the installed file while long-running processes stay alive, and
/// the old file cannot be bound into a sandbox. An existence check that
/// errors (not just a file known absent) refuses too: the path cannot be
/// bound, so launching on would fail further in.
pub fn self_executable() -> io::Result<PathBuf> {
    #[cfg(any(test, feature = "test-runtime"))]
    if let Some(path) = std::env::var_os(TEST_SELF_EXECUTABLE_ENV) {
        let path = PathBuf::from(path);
        if !matches!(path.try_exists(), Ok(true)) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the test helper binary is missing / 測試輔助二進位檔遺失",
            ));
        }
        return Ok(path);
    }
    let path = std::env::current_exe()?;
    if !matches!(path.try_exists(), Ok(true)) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "wefton was upgraded or removed while this process was running; restart this process / wefton 在此程序執行期間已升級或移除；請重新啟動此程序",
        ));
    }
    Ok(path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Environment variables belong to the whole process, and plain
    /// `cargo test` runs every test of this crate in one. A test that
    /// changes them runs in a process of its own: true there, false in
    /// the caller once that one passed. The one shared helper for every
    /// writer in this crate: pass `module_path!()` and the test name.
    /// The marker carries the full path so same-named tests never
    /// collide, and every writer runs through here, so the calling
    /// process never has a test variable set and children inherit a
    /// clean environment. This home compiles on every platform, unlike
    /// the Linux-only launch modules.
    pub(crate) fn alone(module: &str, test: &str) -> bool {
        const CHILD: &str = "WEFTON_TEST_ALONE";
        let module = module
            .split_once("::")
            .map(|(_, rest)| rest)
            .unwrap_or(module);
        let full = format!("{module}::{test}");
        if std::env::var_os(CHILD).is_some_and(|name| name == full.as_str()) {
            return true;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([&full, "--exact", "--nocapture", "--include-ignored"])
            .env(CHILD, &full)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        eprintln!("{said}{}", String::from_utf8_lossy(&out.stderr));
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{full}: {}\n{said}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        false
    }

    /// The override answers (unit tests compile it in): with the variable
    /// set, the helper is the named file, not this test binary.
    #[test]
    #[allow(unsafe_code)]
    fn override_names_the_helper() {
        if !alone(module_path!(), "override_names_the_helper") {
            return;
        }
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        // SAFETY: this test runs in a process of its own (see above).
        unsafe {
            std::env::set_var(TEST_SELF_EXECUTABLE_ENV, &fixture);
        }
        let helper = self_executable().unwrap();
        unsafe {
            std::env::remove_var(TEST_SELF_EXECUTABLE_ENV);
        }
        assert_eq!(helper, fixture);
    }

    /// A missing override file refuses (fail closed, never the test
    /// binary and never an unchecked path).
    #[test]
    #[allow(unsafe_code)]
    fn missing_override_refuses() {
        if !alone(module_path!(), "missing_override_refuses") {
            return;
        }
        // SAFETY: this test runs in a process of its own (see above).
        unsafe {
            std::env::set_var(
                TEST_SELF_EXECUTABLE_ENV,
                "/nonexistent-wefton-test-helper-7f3a",
            );
        }
        let error = self_executable().unwrap_err();
        unsafe {
            std::env::remove_var(TEST_SELF_EXECUTABLE_ENV);
        }
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
