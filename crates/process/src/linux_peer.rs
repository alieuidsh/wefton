use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

#[allow(unsafe_code)]
pub fn peer_pidfd(socket: &std::os::unix::net::UnixStream) -> Option<OwnedFd> {
    let mut result: libc::c_int = -1;
    let mut length = std::mem::size_of_val(&result) as libc::socklen_t;
    // The kernel writes one owned close-on-exec pidfd. Unlike pidfd_open on
    // the numeric peer PID alone, this pins the process that connected.
    let status = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&raw mut result).cast(),
            &mut length,
        )
    };
    if status != 0 || result < 0 {
        return None;
    }
    // SAFETY: getsockopt succeeded and returned a new, nonnegative descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(result) };
    (length as usize == std::mem::size_of_val(&result)).then_some(fd)
}
