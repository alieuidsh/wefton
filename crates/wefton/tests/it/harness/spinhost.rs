use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

pub const SAMPLE_TIME: Duration = Duration::from_secs(60);

/// Keep 2,000 unrelated processes present for the entire measurement.
/// Every child exits as soon as its pipe closes.
pub struct ForeignProcesses {
    release: UnixStream,
    children: Vec<libc::pid_t>,
}

impl ForeignProcesses {
    #[allow(unsafe_code)]
    pub fn start() -> Self {
        let (release, wait) = UnixStream::pair().unwrap();
        let mut load = Self {
            release,
            children: Vec::new(),
        };
        let release = load.release.as_raw_fd();
        let wait = wait.as_raw_fd();
        for _ in 0..2000 {
            // SAFETY: the child closes its copy of release, then uses only
            // async-signal-safe operations. The deadline covers a lost parent.
            let pid = unsafe {
                let pid = libc::fork();
                if pid == 0 {
                    libc::close(release);
                    let mut fd = libc::pollfd {
                        fd: wait,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    libc::poll(&mut fd, 1, 230_000);
                    libc::_exit(0);
                }
                pid
            };
            assert!(
                pid > 1,
                "starting foreign fixture process: {}",
                std::io::Error::last_os_error()
            );
            load.children.push(pid);
        }
        eprintln!(
            "spinhost pressure: {} fixture processes",
            load.children.len()
        );
        load
    }
}

impl Drop for ForeignProcesses {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let _ = self.release.shutdown(std::net::Shutdown::Write);
        for &pid in &self.children {
            assert!(pid > 1);
            // SAFETY: this is a positive PID returned by this fixture's fork.
            while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
            }
        }
    }
}

#[derive(Debug)]
struct Stat {
    name: String,
    start: u64,
    ticks: u64,
    child_ticks: u64,
}

fn proc_text(file: fs::File) -> Option<String> {
    const MAX: u64 = 64 * 1024;
    let mut text = String::new();
    file.take(MAX + 1).read_to_string(&mut text).ok()?;
    (text.len() <= MAX as usize).then_some(text)
}

fn stat_text(raw: &str) -> Option<Stat> {
    let (comm, fields) = raw.rsplit_once(')')?;
    let fields: Vec<_> = fields.split_whitespace().collect();
    let get = |i: usize| fields.get(i)?.parse::<u64>().ok();
    Some(Stat {
        name: comm.split_once('(')?.1.into(),
        start: get(19)?,
        ticks: get(11)? + get(12)?,
        child_ticks: get(13)? + get(14)?,
    })
}

fn stat(dir: &Path) -> Option<Stat> {
    stat_text(&proc_text(fs::File::open(dir.join("stat")).ok()?)?)
}

fn proc_child(dir: &fs::File, name: &str) -> Option<String> {
    use rustix::fs::{Mode, OFlags, openat};
    let fd = openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .ok()?;
    proc_text(fs::File::from(fd))
}

#[derive(Debug)]
struct Thread {
    stat: Stat,
    reads: u64,
    bytes: u64,
    voluntary_switches: u64,
    involuntary_switches: u64,
}

fn threads(proc: &Path) -> BTreeMap<u32, Thread> {
    fs::read_dir(proc.join("task"))
        .unwrap()
        .flatten()
        .take(4096)
        .filter_map(|entry| {
            let tid = entry.file_name().to_str()?.parse().ok()?;
            let directory = fs::File::open(entry.path()).ok()?;
            let stat = stat_text(&proc_child(&directory, "stat")?)?;
            let io = proc_child(&directory, "io")?;
            let status = proc_child(&directory, "status")?;
            let get = |name: &str| {
                io.lines()
                    .find_map(|line| line.strip_prefix(name)?.trim().parse().ok())
            };
            let switches = |name: &str| {
                status
                    .lines()
                    .find_map(|line| line.strip_prefix(name)?.trim().parse().ok())
            };
            Some((
                tid,
                Thread {
                    stat,
                    reads: get("syscr:")?,
                    bytes: get("rchar:")?,
                    voluntary_switches: switches("voluntary_ctxt_switches:")?,
                    involuntary_switches: switches("nonvoluntary_ctxt_switches:")?,
                },
            ))
        })
        .collect()
}

pub struct CpuSample {
    pid: u32,
    proc: std::path::PathBuf,
    start: Instant,
    stat: Stat,
    threads: BTreeMap<u32, Thread>,
}

impl CpuSample {
    pub fn start(pid: u32) -> Self {
        let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
        let threads = threads(&proc);
        assert!(
            threads.contains_key(&pid),
            "measurement root thread is unreadable"
        );
        Self {
            pid,
            start: Instant::now(),
            stat: stat(&proc).expect("live measurement root"),
            threads,
            proc,
        }
    }

    /// The share of one CPU, and the reads of all threads: the reads are
    /// the same on every host, the time is not.
    pub fn finish(self, name: &str) -> (f64, u64) {
        let elapsed = self.start.elapsed().as_secs_f64();
        let current = stat(&self.proc).expect("measurement root must still be live");
        assert_eq!(self.stat.start, current.start, "measurement root identity");
        let hz = rustix::param::clock_ticks_per_second() as f64;
        let cpu = (current.ticks - self.stat.ticks) as f64 / hz;
        let children = (current.child_ticks - self.stat.child_ticks) as f64 / hz;
        let mut reads = 0;
        let current_threads = threads(&self.proc);
        assert!(
            current_threads.contains_key(&self.pid),
            "measurement root thread is unreadable"
        );
        for (tid, now) in current_threads {
            if let Some(before) = self
                .threads
                .get(&tid)
                .filter(|before| before.stat.start == now.stat.start)
            {
                reads += now.reads - before.reads;
                let ticks = now.stat.ticks - before.stat.ticks;
                let voluntary = now.voluntary_switches - before.voluntary_switches;
                let involuntary = now.involuntary_switches - before.involuntary_switches;
                let tick_budget = (hz as u64 / 10)
                    .max(1)
                    .saturating_mul(voluntary.saturating_add(1));
                assert!(
                    ticks < tick_budget
                        && (voluntary > 0 || involuntary < 20)
                        && voluntary.saturating_add(involuntary) < 2_000,
                    "spinhost {name} {}: {ticks} CPU ticks (budget {tick_budget}), {voluntary} waits and {involuntary} preemptions",
                    now.stat.name
                );
                let cpu = ticks as f64 / hz;
                eprintln!(
                    "spinhost {name} {}: {cpu:.3} CPU s, {} reads, {} bytes, {voluntary} waits, {involuntary} preemptions in {elapsed:.3} s",
                    now.stat.name,
                    now.reads - before.reads,
                    now.bytes - before.bytes,
                );
            }
        }
        let percent = (cpu + children) * 100.0 / elapsed;
        eprintln!(
            "spinhost {name}: {percent:.3}% across {elapsed:.3} s ({cpu:.3} self + {children:.3} reaped child CPU s)"
        );
        (percent, reads)
    }
}

#[test]
fn spinhost_detects_an_unblocked_cpu_thread() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let stop = AtomicBool::new(false);
    let (ready, started) = std::sync::mpsc::channel();
    let detected = std::thread::scope(|scope| {
        let busy = std::thread::Builder::new()
            .name("tc2-spin".into())
            .spawn_scoped(scope, || {
                let deadline = Instant::now() + Duration::from_secs(15);
                ready.send(()).unwrap();
                while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                    std::hint::spin_loop();
                }
            })
            .unwrap();
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let sample = CpuSample::start(std::process::id());
        std::thread::sleep(Duration::from_secs(2));
        let result = std::panic::catch_unwind(|| sample.finish("planted spin"));
        stop.store(true, Ordering::Relaxed);
        busy.join().unwrap();
        result.err().is_some_and(|panic| {
            panic
                .downcast_ref::<String>()
                .is_some_and(|message| message.contains("tc2-spin"))
        })
    });
    assert!(detected, "the planted CPU spin was not detected");
}
