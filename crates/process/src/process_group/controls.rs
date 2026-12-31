use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use wefton_execution_ports::process::{ControlFdRef, SpawnControls};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn registry() -> &'static Mutex<BTreeMap<u64, Arc<OwnedFd>>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<u64, Arc<OwnedFd>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}
fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid native spawn controls".into(),
        details: Default::default(),
    }
}
#[allow(unsafe_code)]
pub fn register(fd: OwnedFd) -> std::io::Result<ControlFdRef> {
    // SAFETY: fcntl operates on the valid descriptor owned by fd.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
    // SAFETY: fcntl changes only descriptor flags on the valid owned descriptor.
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0
    {
        return Err(std::io::Error::last_os_error());
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| std::io::Error::other("control fd ids exhausted"))?;
    registry()
        .lock()
        .map_err(|_| std::io::Error::other("control fd registry poisoned"))?
        .insert(id, Arc::new(fd));
    Ok(ControlFdRef(id))
}
pub fn fd_number(id: &ControlFdRef) -> Option<u32> {
    registry()
        .lock()
        .ok()?
        .get(&id.0)
        .and_then(|fd| u32::try_from(fd.as_raw_fd()).ok())
}
pub fn unregister(id: &ControlFdRef) {
    if let Ok(mut registry) = registry().lock() {
        registry.remove(&id.0);
    }
}

/// Only a mount option uses the number, and nothing else keeps it open.
fn mounted_by_number(argv: &[String], target: u32) -> bool {
    let number = target.to_string();
    let mut uses = argv.windows(2).filter(|pair| pair[1] == number).peekable();
    uses.peek().is_some()
        && uses.all(|pair| matches!(pair[0].as_str(), "--bind-fd" | "--ro-bind-fd"))
}

pub(super) struct Prepared {
    fds: Vec<Arc<OwnedFd>>,
    cgroup: Option<std::fs::File>,
}
impl Prepared {
    pub(super) fn new(controls: &SpawnControls, argv: &[String]) -> Result<Self, WeftonError> {
        let registry = registry().lock().map_err(|_| invalid())?;
        let mut targets = BTreeSet::new();
        let mut fds = Vec::new();
        for item in &controls.inherited_fds {
            let fd = registry.get(&item.source.0).ok_or_else(invalid)?;
            if item.target < 3
                || !targets.insert(item.target)
                || u32::try_from(fd.as_raw_fd()).ok() != Some(item.target)
            {
                return Err(invalid());
            }
            // A handle that stays open in a sandbox is reachable from inside
            // through /proc, and a folder leads through `..` to the host.
            // Bubblewrap closes only what it mounts by number.
            let folder = rustix::fs::fstat(fd.as_ref())
                .map_err(|_| invalid())?
                .st_mode;
            if rustix::fs::FileType::from_raw_mode(folder) == rustix::fs::FileType::Directory
                && !mounted_by_number(argv, item.target)
            {
                return Err(invalid());
            }
            fds.push(Arc::clone(fd));
        }
        let cgroup = controls
            .cgroup
            .as_ref()
            .map(|placement| {
                if !placement.path.is_absolute() {
                    return Err(invalid());
                }
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(placement.path.join("cgroup.procs"))
                    .map_err(|_| invalid())
            })
            .transpose()?;
        Ok(Self { fds, cgroup })
    }
    #[allow(unsafe_code)]
    pub(super) fn attach(self, command: &mut std::process::Command, detached: bool) {
        use std::os::unix::process::CommandExt;
        let parent = crate::die_with_parent::parent_pid();
        // SAFETY: the callback uses only async-signal-safe calls (death
        // signal, parent check, write, fcntl),
        unsafe {
            command.pre_exec(move || {
                // The death signal is set before exec and the parent
                // checked afterwards: no gap stays. A detached child must
                // outlive its starter, so it is never armed.
                if !detached {
                    crate::die_with_parent::arm_in_child(parent)?;
                }
                if let Some(file) = &self.cgroup {
                    let written = libc::write(file.as_raw_fd(), b"0".as_ptr().cast(), 1);
                    if written < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if written != 1 {
                        return Err(std::io::Error::from_raw_os_error(libc::EIO));
                    }
                }
                for fd in &self.fds {
                    let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFD);
                    if flags < 0
                        || libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_execution_ports::process::{ControlFdPurpose, InheritedFd};

    #[test]
    fn rejects_unknown_and_invalid_targets() {
        let unknown = ControlFdRef(u64::MAX);
        let mut controls = SpawnControls::none();
        controls.inherited_fds.push(InheritedFd {
            target: 3,
            source: unknown,
            purpose: ControlFdPurpose::BwrapInfo,
        });
        assert!(Prepared::new(&controls, &[]).is_err());
        let fd: OwnedFd = std::fs::File::open("/dev/null").unwrap().into();
        let id = register(fd).unwrap();
        let number = fd_number(&id).unwrap();
        controls.inherited_fds[0].source = id.clone();
        controls.inherited_fds[0].target = 2;
        assert!(Prepared::new(&controls, &[]).is_err());
        controls.inherited_fds[0].target = number + 1;
        assert!(Prepared::new(&controls, &[]).is_err());
        controls.inherited_fds[0].target = number;
        controls
            .inherited_fds
            .push(controls.inherited_fds[0].clone());
        assert!(Prepared::new(&controls, &[]).is_err());
        unregister(&id);
    }
    #[test]
    fn a_folder_reaches_a_child_only_as_a_mount_by_number() {
        let folder = tempfile::tempdir().unwrap();
        let id = register(std::fs::File::open(folder.path()).unwrap().into()).unwrap();
        let target = fd_number(&id).unwrap();
        let mut controls = SpawnControls::none();
        controls.inherited_fds.push(InheritedFd {
            target,
            source: id.clone(),
            purpose: ControlFdPurpose::MountSource,
        });
        let words = |words: &[&str]| -> Vec<String> {
            words
                .iter()
                .map(|word| word.replace("FD", &target.to_string()))
                .collect()
        };
        for refused in [
            &[][..],
            &["--sync-fd", "FD"],
            &["--ro-bind", "/proc/self/fd/FD", "/x"],
            &["--ro-bind-fd", "FD", "/x", "--sync-fd", "FD"],
        ] {
            assert!(
                Prepared::new(&controls, &words(refused)).is_err(),
                "{refused:?}"
            );
        }
        for allowed in [["--ro-bind-fd", "FD", "/x"], ["--bind-fd", "FD", "/x"]] {
            assert!(
                Prepared::new(&controls, &words(&allowed)).is_ok(),
                "{allowed:?}"
            );
        }
        unregister(&id);
    }
    #[test]
    fn nonexistent_cgroup_refused() {
        let controls = SpawnControls {
            stdio_null: false,
            cgroup: Some(wefton_execution_ports::process::CgroupPlacement {
                path: "/nonexistent-cgroup-n01".into(),
            }),
            inherited_fds: vec![],
            systemd_scope_oom: false,
        };
        assert!(Prepared::new(&controls, &[]).is_err());
    }
}
