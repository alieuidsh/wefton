//! Opt-in setup phase timing, enabled with `WEFTON_SETUP_TIMING=1`.
//!
//! When enabled, each phase writes `setup-phase-start <name>` to stderr as
//! soon as it begins and `setup-phase <name> <elapsed ms since start>
//! <phase ms>` (plus an optional numeric detail such as `masks=23`) when
//! it ends. A stall shows up as a start line with no matching end line.
//! Names carry no paths, user names or file contents. Off by default, with
//! no effect on output or exit code otherwise.
//!
//! The lines go to stderr synchronously, like every other line this
//! program prints there. Only enable timing when the reader drains stderr
//! continuously; a reader that captures without draining can block the
//! child on a full pipe, exactly as with any other stderr output.

use std::sync::OnceLock;
use std::time::Instant;

fn start() -> &'static Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now)
}

/// Whether phase lines are currently enabled. Read once per process: setup
/// is short-lived and the harness sets the variable before spawning it.
fn enabled_cached() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("WEFTON_SETUP_TIMING").is_some_and(|value| value == "1"))
}

/// Whether phase lines are currently enabled.
pub fn enabled() -> bool {
    enabled_cached()
}

/// A phase whose end line prints on drop. Does nothing when disabled: the
/// constructor checks the cached flag first and reads no clock.
pub struct Phase {
    name: &'static str,
    phase_start: Option<Instant>,
    detail: Option<String>,
    active: bool,
}

/// Begin the named phase (prints the start line when enabled).
pub fn phase(name: &'static str) -> Phase {
    if !enabled_cached() {
        return Phase {
            name,
            phase_start: None,
            detail: None,
            active: false,
        };
    }
    let _ = start();
    crate::eprintln_clean!("setup-phase-start {name}");
    Phase {
        name,
        phase_start: Some(Instant::now()),
        detail: None,
        active: true,
    }
}

impl Phase {
    /// Whether this phase prints anything.
    pub fn active(&self) -> bool {
        self.active
    }

    /// Attach a numeric-only detail (for example `masks=23`) to the end
    /// line. The value is built only when the phase is active, so disabled
    /// phases cost nothing beyond the cached check.
    pub fn detail_with(&mut self, detail: impl FnOnce() -> String) {
        if self.active {
            self.detail = Some(detail());
        }
    }
}

impl Drop for Phase {
    fn drop(&mut self) {
        let (true, Some(began)) = (self.active, self.phase_start) else {
            return;
        };
        let mut line = format!(
            "setup-phase {} {} {}",
            self.name,
            start().elapsed().as_millis(),
            began.elapsed().as_millis()
        );
        if let Some(detail) = &self.detail {
            line.push(' ');
            line.push_str(detail);
        }
        crate::eprintln_clean!("{line}");
    }
}
