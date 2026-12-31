//! Host-side controls of the process-container canary: loopback listeners that count every
//! connection, the outbound reachability check and where Git is installed. Without these a
//! "denied" seen inside the container could just mean there was nothing to reach.

use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Finds `git.exe` on PATH.
pub fn find_git(path_var: Option<std::ffi::OsString>) -> Option<PathBuf> {
    std::env::split_paths(&path_var?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git.exe"))
        .find(|candidate| candidate.is_file())
}

/// The install root of a Git for Windows `git.exe` (`...\Git` for `...\Git\cmd\git.exe`).
pub(crate) fn git_root(git: &Path) -> PathBuf {
    let dir = git.parent().unwrap_or(git).to_path_buf();
    let named = |name: &str| {
        dir.file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
    };
    if named("cmd") || named("bin") {
        let up = dir.parent().map(Path::to_path_buf).unwrap_or(dir.clone());
        if named("bin")
            && up
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("mingw64"))
        {
            return up.parent().map(Path::to_path_buf).unwrap_or(up);
        }
        return up;
    }
    dir
}

/// Loopback listeners on 127.0.0.1 and [::1] (same port) that count every accepted connection.
pub(crate) struct Listeners {
    pub(crate) port: u16,
    pub(crate) accepted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Listeners {
    pub(crate) fn start() -> Result<Self, String> {
        let mut last = String::from("no attempt");
        for _ in 0..16 {
            let v4 =
                TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind 127.0.0.1: {e}"))?;
            let port = v4.local_addr().map_err(|e| e.to_string())?.port();
            let v6 = match TcpListener::bind(("::1", port)) {
                Ok(v6) => v6,
                Err(error) => {
                    last = format!("bind [::1]:{port}: {error}");
                    continue;
                }
            };
            let accepted = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let mut threads = Vec::new();
            for listener in [v4, v6] {
                listener
                    .set_nonblocking(true)
                    .map_err(|e| format!("listener: {e}"))?;
                let (accepted, stop) = (accepted.clone(), stop.clone());
                threads.push(std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok(_) => {
                                accepted.fetch_add(1, Ordering::SeqCst);
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(10)),
                        }
                    }
                }));
            }
            return Ok(Self {
                port,
                accepted,
                stop,
                threads,
            });
        }
        Err(last)
    }

    pub(crate) fn count(&self) -> usize {
        // Let the accept loops pick up anything already queued.
        std::thread::sleep(Duration::from_millis(100));
        self.accepted.load(Ordering::SeqCst)
    }
}

impl Drop for Listeners {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

pub(crate) fn connect_any(target: &str) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = target
        .to_socket_addrs()
        .map_err(|e| format!("resolve {target}: {e}"))?
        .collect();
    let mut seen = Vec::new();
    for addr in addrs.iter().take(8) {
        match TcpStream::connect_timeout(addr, Duration::from_secs(5)) {
            Ok(_) => return Ok(*addr),
            Err(error) => seen.push(format!("{addr}: {error}")),
        }
    }
    Err(if seen.is_empty() {
        format!("resolve {target}: no address")
    } else {
        seen.join("; ")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_root_walks_up_from_cmd_and_bin() {
        assert_eq!(
            git_root(Path::new(r"C:\Program Files\Git\cmd\git.exe")),
            PathBuf::from(r"C:\Program Files\Git")
        );
        assert_eq!(
            git_root(Path::new(r"C:\Program Files\Git\mingw64\bin\git.exe")),
            PathBuf::from(r"C:\Program Files\Git")
        );
        assert_eq!(
            git_root(Path::new(r"C:\tools\git.exe")),
            PathBuf::from(r"C:\tools")
        );
    }

    #[test]
    fn listeners_count_connections_on_both_loopbacks() {
        let listeners = Listeners::start().expect("listeners");
        TcpStream::connect(("127.0.0.1", listeners.port)).unwrap();
        TcpStream::connect(("::1", listeners.port)).unwrap();
        assert_eq!(listeners.count(), 2);
    }
}
