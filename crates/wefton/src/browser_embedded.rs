//! The browser built into the published program. This crate carries only what
//! the commands need to start it; the engine itself is linked by the published
//! program, which says so with [`declare`]. A program built without it says
//! that it has none.

use std::sync::atomic::{AtomicBool, Ordering};

static DECLARED: AtomicBool = AtomicBool::new(false);

/// The argument that makes the published program the browser worker.
pub const ENGINE_FLAG: &str = "--wefton-browser-engine";
/// The file the worker writes why it ended to.
pub const REASON_ENV: &str = "WEFTON_BROWSER_REASON";
/// The engine's name in replies.
pub const ENGINE_NAME: &str = "obscura 0.2.9 (built in)";

/// Called by a program that has the engine linked in.
pub fn declare() {
    DECLARED.store(true, Ordering::Relaxed);
}

/// True when this program can be its own browser.
pub fn embedded() -> bool {
    DECLARED.load(Ordering::Relaxed)
}

/// The engine name for `version` output when this binary has the browser
/// linked in, `None` for a build without it (which then says so).
pub fn version_engine() -> Option<String> {
    embedded().then(|| ENGINE_NAME.to_owned())
}

/// One `wefton browser` command of an agent, run inside its sandbox.
#[cfg(target_os = "linux")]
pub fn in_agent_sandbox(
    argv: &[String],
    out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, String> {
    crate::commands::run_browser_in_sandbox(argv, out).map_err(|error| {
        let reason = match error.details.get("reason") {
            Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.as_str(),
            _ => "engine_unavailable",
        };
        format!("error: {} (reason={reason})", error.message)
    })
}
