//! The published `wefton`: the program of `crates/wefton`, and the browser
//! built into it. One executable: it starts itself as the browser worker.

#[path = "../../crates/wefton/src/main.rs"]
mod app;
// The program's own modules name each other from the crate root.
#[cfg(any(target_os = "linux", windows))]
use app::worker_host;
use wefton::task_close;
#[cfg(target_os = "linux")]
mod worker;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    {
        if std::env::args_os().nth(1).as_deref()
            == Some(std::ffi::OsStr::new(wefton::browser_embedded::ENGINE_FLAG))
        {
            return std::process::ExitCode::from(u8::try_from(worker::run()).unwrap_or(1));
        }
        wefton::browser_embedded::declare();
    }
    app::main()
}
