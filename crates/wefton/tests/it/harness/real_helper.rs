//! The test helper override for really launched guests: every agent
//! starts below the turn supervisor, and a test binary owns no helper
//! dispatch, so a test that really launches points the helper at the
//! freshly built `wefton` binary. The guard restores the previous value
//! when the LAST guard drops, so parallel tests share one override (no
//! test in this suite asserts the helper path; the value is the same for
//! every test in this binary).

use std::sync::Mutex;

const OVERRIDE: &str = "WEFTON_TEST_SELF_EXECUTABLE";

static HELD: Mutex<(usize, Option<std::ffi::OsString>)> = Mutex::new((0, None));

/// The override, set, to be held while the test launches.
pub struct RealHelper {
    active: bool,
}

impl RealHelper {
    /// Point the helper override at the freshly built `wefton` binary
    /// next to this test binary. `None` when the premise is absent (no
    /// `test-runtime`, for which the override is compiled out, or no
    /// built binary): the caller skips with the reason.
    pub fn set() -> Option<Self> {
        if !cfg!(feature = "test-runtime") {
            return None;
        }
        let mut dir = std::env::current_exe().ok()?;
        dir.pop();
        if dir.file_name().is_some_and(|name| name == "deps") {
            dir.pop();
        }
        let binary = dir.join("wefton");
        if !binary.is_file() {
            return None;
        }
        let mut held = HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if held.0 == 0 {
            held.1 = std::env::var_os(OVERRIDE);
            #[allow(unsafe_code)]
            unsafe {
                std::env::set_var(OVERRIDE, &binary);
            }
        }
        held.0 += 1;
        Some(Self { active: true })
    }
}

impl Drop for RealHelper {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut held = HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        held.0 = held.0.saturating_sub(1);
        if held.0 == 0 {
            #[allow(unsafe_code)]
            unsafe {
                match held.1.take() {
                    Some(value) => std::env::set_var(OVERRIDE, value),
                    None => std::env::remove_var(OVERRIDE),
                }
            }
        }
    }
}
