//! The host side of one worker-channel request: the channel's process runs this with a
//! callback nonce on stdin, for the channel's data folder, project and agent only.
//!
//! The helper proves it was started by the channel server by presenting that nonce on the
//! callback endpoint from its own process id; the server runs the admitted request itself
//! for the scope it recorded and answers with the output bytes. The helper never
//! executes: it only relays the server's answer. The scope words on this process's own
//! command line attribute nothing: a host-side caller that starts the helper directly
//! has no live nonce and runs nothing, and any callback answer but the server's own
//! admission runs nothing either.

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use wefton::worker_cli_wire as wire;

pub(crate) fn dispatch_host(scope: &[String]) -> Result<ExitCode, ()> {
    // The host channel flag runs on the host only: inside a sandbox
    // the caller names the role, so nothing here is trusted.
    if wefton_cli::sandbox_role::in_sandbox() {
        return Err(());
    }
    let (root, project, agent, _, _) = match scope {
        [root, project, agent] => (root, project, agent, None, None),
        [root, project, agent, role] => (root, project, agent, Some(role.as_str()), None),
        [root, project, agent, role, task] => (
            root,
            project,
            agent,
            Some(role.as_str()),
            Some(task.as_str()),
        ),
        _ => return Err(()),
    };
    if !Path::new(root).is_absolute() || !wire::valid_id(project) || !wire::valid_id(agent) {
        return Err(());
    }
    let callback = std::env::var(wire::CALLBACK_ENV).map_err(|_| ())?;
    if callback.is_empty() {
        return Err(());
    }
    let nonce = wire::read_frame(&mut io::stdin().lock(), 256).map_err(|_| ())?;
    let reply = callback_call(&callback, &nonce).map_err(|_| ())?;
    let (status, output) = reply.split_first().ok_or(())?;
    // The helper only relays the server's answer: any status but the
    // admission refuses, so an unknown callback answer runs nothing.
    wefton_foundation::redact::RedactingWriter::new(io::stdout())
        .write_all(output)
        .map_err(|_| ())?;
    if *status == wire::CALLBACK_OK {
        Ok(ExitCode::SUCCESS)
    } else {
        Err(())
    }
}

/// Presents the nonce on the callback endpoint and reads the reply: one
/// status byte plus the output the server ran for the recorded scope.
#[cfg(unix)]
fn callback_call(endpoint: &str, nonce: &[u8]) -> io::Result<Vec<u8>> {
    let mut stream = std::os::unix::net::UnixStream::connect(endpoint)?;
    wire::write_frame(&mut stream, nonce)?;
    wire::read_frame(&mut stream, wire::MAX_RESPONSE + 1)
}

/// Presents the nonce on the callback endpoint and reads the reply: one
/// status byte plus the output the server ran for the recorded scope.
#[cfg(windows)]
fn callback_call(endpoint: &str, nonce: &[u8]) -> io::Result<Vec<u8>> {
    let mut stream = wefton::app_entry::win_worker_cli::open_channel(endpoint)?;
    wire::write_frame(&mut stream, nonce)?;
    wire::read_frame(&mut stream, wire::MAX_REPLY_RESPONSE + 1)
}
