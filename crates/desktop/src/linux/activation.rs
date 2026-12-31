//! Socket activation for the first plain X client. Only the turn supervisor
//! calls this, after namespace setup and before starting the agent. Until
//! something connects there is no X server, bus, relay or polling thread.
use super::{
    fixed_socket, preset_display, require_binary, sandbox_roots, session::*, xauthority_path,
};
use std::io::{self, IoSlice, IoSliceMut, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

pub struct Activation {
    listener: UnixListener,
    number: u32,
}

impl Activation {
    pub fn prepare() -> Option<Self> {
        let number = preset_display()?;
        let roots = sandbox_roots().ok()?;
        ensure_shared_dir(&roots.x11, 0o1777).ok()?;
        ensure_dir_mode(&roots.runtime, 0o700).ok()?;
        let _lock = acquire_desktop_lock(&roots.runtime).ok()?;
        if read_session(&roots.runtime).is_some() {
            return None;
        }
        let auth = xauthority_path(&roots.runtime);
        write_xauthority(
            &require_binary("xauth").ok()?,
            &auth,
            number,
            &fresh_cookie().ok()?,
        )
        .ok()?;
        let listener = UnixListener::bind(fixed_socket(number)).ok()?;
        listener.set_nonblocking(true).ok()?;
        Some(Self { listener, number })
    }

    /// Called on the supervisor's existing reap tick. Xvfb takes the
    /// pathname itself. Only connections queued before that handover need
    /// forwarding. All later clients talk directly to the private server.
    pub fn poll(pending: &mut Option<Self>, start: fn() -> io::Result<()>) {
        let Some(state) = pending.as_ref() else {
            return;
        };
        let Ok((first, _)) = state.listener.accept() else {
            return;
        };
        let Some(state) = pending.take() else { return };
        let _ = std::thread::Builder::new()
            .name("desktop-first-client".into())
            .spawn(move || {
                if start().is_err() {
                    return;
                }
                let Ok(roots) = sandbox_roots() else { return };
                let Ok(session) = live_session(&roots) else {
                    return;
                };
                if session.display_number != state.number {
                    return;
                }
                let mut clients = std::iter::once(first).chain(std::iter::from_fn(|| {
                    state.listener.accept().ok().map(|(c, _)| c)
                }));
                for client in clients.by_ref().take(16) {
                    if let Ok(server) = super::display::private_socket(state.number) {
                        relay(client, server);
                    }
                }
            });
    }
}

// X clients can pass shared-memory descriptors. A byte-only stream copy
// drops them. Preserve SCM_RIGHTS on the corresponding first byte.
fn relay(client: UnixStream, server: UnixStream) {
    let (Ok(a), Ok(b)) = (client.try_clone(), server.try_clone()) else {
        return;
    };
    for (from, to) in [(client, server), (b, a)] {
        let _ = std::thread::Builder::new()
            .name("desktop-client".into())
            .spawn(move || {
                let _ = forward(&from, &to);
                let _ = from.shutdown(std::net::Shutdown::Both);
                let _ = to.shutdown(std::net::Shutdown::Both);
            });
    }
}

fn forward(from: &UnixStream, mut to: &UnixStream) -> io::Result<()> {
    use rustix::net::{
        RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
    };
    use std::{mem::MaybeUninit, os::fd::AsFd};
    from.set_read_timeout(Some(Duration::from_secs(3600)))?;
    to.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut data = [0; 16384];
    let mut incoming = [MaybeUninit::uninit(); 256];
    let mut outgoing = [MaybeUninit::uninit(); 256];
    loop {
        let mut control = RecvAncillaryBuffer::new(&mut incoming);
        let n = recvmsg(
            from,
            &mut [IoSliceMut::new(&mut data)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        )?
        .bytes;
        if n == 0 {
            return Ok(());
        }
        let mut rights = Vec::new();
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                rights.extend(fds);
            }
        }
        let mut sent = 0;
        if !rights.is_empty() {
            let fds: Vec<_> = rights.iter().map(AsFd::as_fd).collect();
            let mut out = SendAncillaryBuffer::new(&mut outgoing);
            if !out.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            sent = sendmsg(
                to,
                &[IoSlice::new(&data[..n])],
                &mut out,
                SendFlags::NOSIGNAL,
            )?;
        }
        to.write_all(&data[sent..n])?;
    }
}
