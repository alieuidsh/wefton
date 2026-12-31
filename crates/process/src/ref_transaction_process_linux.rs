use super::*;
use crate::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict, end_contained_tree};
use crate::proc_ref::{AdoptResult, ProcRef};
use crate::reap::Waited;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::process::Stdio;

pub(super) struct Child {
    wrapper: Waited,
    namespace_init: Option<ProcRef>,
}

fn boot_id() -> io::Result<String> {
    let mut id = String::new();
    std::fs::File::open("/proc/sys/kernel/random/boot_id")?
        .take(64)
        .read_to_string(&mut id)?;
    Ok(id.trim().to_owned())
}

pub(super) fn spawn(
    mut prepared: crate::host_git::HostGit,
    cwd: &Path,
    deadline: Instant,
) -> io::Result<(Child, String)> {
    // The ref writer runs in a real bubblewrap sandbox; without one it
    // runs directly only below the test's own temporary folders in test
    // builds (the git test door's scope), never in production and never
    // by a variable.
    if !prepared.confined && !crate::host_git::ref_writer_may_run_direct(cwd) {
        return Err(io::Error::other(
            "a real bubblewrap Git sandbox is required",
        ));
    }
    let boot = boot_id()?;
    let info = if prepared.confined {
        let (reader, writer) = UnixStream::pair()?;
        let at = prepared
            .args
            .iter()
            .position(|arg| arg == "--die-with-parent")
            .ok_or_else(|| io::Error::other("missing Git sandbox process options"))?;
        // EOF must reach Git when the owner dies before sending commit.
        // Before writing to it, record the PID namespace init reported by bwrap.
        prepared.args.splice(
            at..=at,
            ["--info-fd".into(), writer.as_raw_fd().to_string().into()],
        );
        Some((reader, writer))
    } else {
        None
    };
    let confined = prepared.confined;
    let mut command = prepared.command(cwd);
    let info = info.map(|(reader, writer)| {
        give_info_fd(&mut command, writer);
        reader
    });
    command
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let wrapper = wefton_foundation::spawn_gate::exclusive(|| Waited::spawn(&mut command))?;
    drop(command);
    let mut child = Child {
        wrapper,
        namespace_init: None,
    };
    let identity = if let Some(reader) = info {
        namespace_init(reader, &child.wrapper, deadline)
    } else {
        ProcRef::from_child(&child.wrapper)
    };
    let Some(identity) = identity else {
        // No Git input has been sent. Even a sandbox whose status was lost
        // can only see EOF, so it cannot have acquired a ref lock.
        drop(child.wrapper.take_stdin());
        child.end(true, deadline.max(Instant::now() + Duration::from_secs(1)));
        return Err(io::Error::other("cannot identify the Git ref writer"));
    };
    let kind = if confined {
        child.namespace_init = Some(identity);
        "namespace"
    } else {
        "group"
    };
    Ok((
        child,
        format!("{boot}:{kind}:{}:{}", identity.pid(), identity.start()),
    ))
}

#[allow(unsafe_code)]
fn give_info_fd(command: &mut std::process::Command, fd: UnixStream) {
    // SAFETY: only fcntl on the socket owned by the child hook.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn namespace_init(mut reader: UnixStream, wrapper: &Waited, deadline: Instant) -> Option<ProcRef> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 512];
    loop {
        reader
            .set_read_timeout(Some(deadline.checked_duration_since(Instant::now())?))
            .ok()?;
        let count = reader.read(&mut chunk).ok()?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() > 4096 {
            return None;
        }
    }
    // bwrap writes one JSON object with numeric child-pid and namespace IDs.
    let body = std::str::from_utf8(&bytes).ok()?;
    let pid: u32 = body
        .split_once("\"child-pid\"")?
        .1
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .split([',', '\n', '}'])
        .next()?
        .trim()
        .parse()
        .ok()?;
    let AdoptResult::Live(process) = ProcRef::adopt_current(pid) else {
        return None;
    };
    let proc = Path::new("/proc").join(pid.to_string());
    let mut status = String::new();
    std::fs::File::open(proc.join("status"))
        .ok()?
        .take(8192)
        .read_to_string(&mut status)
        .ok()?;
    let parent: u32 = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))?
        .trim()
        .parse()
        .ok()?;
    let nested_pid = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))?
        .split_whitespace()
        .last()?;
    (wrapper.id_for_words() == parent
        && nested_pid == "1"
        && ProcRef::from_live_entry(pid, process.start()) == Some(process))
    .then_some(process)
}

fn end_identity(process: ProcRef, kill: bool, deadline: Instant) -> bool {
    crate::kill_tree::end_recorded_tree(
        &process,
        if kill {
            TreeEndMode::Kill
        } else {
            TreeEndMode::Drain
        },
        deadline,
    ) == TreeEndVerdict::ProvenEmpty
}

impl Child {
    pub(super) fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.wrapper.take_stdin().map(|pipe| Box::new(pipe) as _)
    }

    pub(super) fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.wrapper.take_stdout().map(|pipe| Box::new(pipe) as _)
    }

    pub(super) fn exited(&self) -> Option<bool> {
        self.wrapper
            .ended()
            .ok()
            .flatten()
            .map(|status| status.success())
    }

    pub(super) fn end(&mut self, kill: bool, deadline: Instant) -> bool {
        if let Some(init) = self.namespace_init
            && init.liveness() != crate::proc_ref::ProcLiveness::Gone
            && !end_identity(init, kill, deadline)
        {
            return false;
        }
        end_contained_tree(
            &mut self.wrapper,
            &TreeEndOptions {
                prior: &Default::default(),
                cgroup: None,
                mode: if kill {
                    TreeEndMode::Kill
                } else {
                    TreeEndMode::Drain
                },
                reap_root: true,
                deadline,
                proc_root: None,
            },
        ) == TreeEndVerdict::ProvenEmpty
    }
}

pub(super) fn recover(identity: &str, deadline: Instant) -> bool {
    let mut parts = identity.split(':');
    let (Some(boot), Some(kind @ ("namespace" | "group")), Some(pid), Some(start), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    let (Ok(pid), Ok(start), Ok(current_boot)) = (pid.parse::<u32>(), start.parse(), boot_id())
    else {
        return false;
    };
    if pid <= 1 || boot.is_empty() {
        return false;
    }
    if boot != current_boot {
        return true;
    }
    // The owner is gone and has closed stdin. Let Git handle EOF before
    // intervening; a frozen writer gets the rest of the bounded interval.
    let grace = deadline.min(Instant::now() + Duration::from_millis(250));
    loop {
        match ProcRef::adopt_current(pid) {
            AdoptResult::Live(process) if process.start() == start => {
                if Instant::now() >= grace {
                    return end_identity(process, true, deadline);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            AdoptResult::Refused => return false,
            _ => {
                return kind == "namespace"
                    || crate::group_look::recorded_group_drained(pid, start, deadline);
            }
        }
    }
}
