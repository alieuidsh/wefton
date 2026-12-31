//! Feeding a bounded child's stdin on Windows: bytes are pumped from a
//! writer thread, files are streamed from their current offset, and Null
//! closes the pipe at once so the child observes EOF.

use super::{BoundedChild, BoundedStdin};

/// Hand `stdin` to the child's stdin pipe. The pump runs on a writer thread
/// so the wait below never blocks on a full pipe.
#[cfg(windows)]
pub(super) fn feed(guard: &BoundedChild, stdin: BoundedStdin) {
    use std::io::Write as _;
    let pipe = guard
        .win
        .as_ref()
        .expect("bounded job present")
        .1
        .take_stdin();
    match stdin {
        BoundedStdin::Bytes(bytes) | BoundedStdin::Held { bytes, .. } => {
            if let Some(mut stdin) = pipe {
                std::thread::spawn(move || {
                    let _ = stdin.write_all(&bytes);
                });
            }
        }
        BoundedStdin::File(mut file) => {
            if let Some(mut stdin) = pipe {
                // Stream from the current offset without buffering the whole
                // file: the child sees every remaining byte and then EOF.
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut file, &mut stdin);
                });
            }
        }
        BoundedStdin::Null => drop(pipe),
    }
}
