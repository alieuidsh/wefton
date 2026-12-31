use std::io::Read;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub(crate) mod descendants;

#[cfg(windows)]
mod stdin;

#[cfg(test)]
mod capture_tests;

#[cfg(not(windows))]
pub mod stream;

#[cfg(not(windows))]
pub mod watched;

use wefton_contracts::child_env::ChildEnvironment;
#[cfg(windows)]
use wefton_contracts::platform_records::PlatformDeadline;
#[cfg(not(windows))]
use wefton_contracts::platform_tree_records::TreeCloseMode;
#[cfg(windows)]
use wefton_execution_ports::process::ProcessSpawnRequest;
#[cfg(any(windows, test))]
use wefton_foundation::core_error::WeftonError;

pub enum BoundedStdin {
    Null,
    Bytes(Vec<u8>),
    File(std::fs::File),
    /// Bytes for a child that answers only while its input stays open: the
    /// pipe is closed once a whole stdout line carries `until` as a whole
    /// id (see `until_line_matches`), or when the child is done. On
    /// Windows the pipe is closed after the bytes.
    Held {
        bytes: Vec<u8>,
        until: Vec<u8>,
    },
}

pub struct BoundedSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: ChildEnvironment,
    pub cwd: std::path::PathBuf,
    pub stdin: BoundedStdin,
    pub timeout: Duration,
    pub cleanup: Duration,
    pub max_output: usize,
    pub stdout_cap: usize,
    pub stderr_cap: usize,
    pub appcontainer_sid: Option<Vec<u8>>,
}

pub use wefton_execution_ports::bounded_run::BoundedCleanup;

#[derive(Debug)]
pub struct BoundedOutcome {
    pub exit: Option<std::process::ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub output_overflow: bool,
    pub cleanup: BoundedCleanup,
    pub spawn_error: Option<String>,
    pub spawn_detail: Option<String>,
    pub spawn_errno: Option<i32>,
}

impl BoundedOutcome {
    pub fn exit_code(&self) -> Option<i32> {
        self.exit.and_then(|status| status.code())
    }
    /// The deadline expired before or while the child was being started and no
    /// child is left: this is the deadline outcome, not a spawn failure.
    fn deadline_before_child() -> Self {
        Self {
            exit: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            timed_out: true,
            output_overflow: false,
            cleanup: BoundedCleanup::VerifiedDead,
            spawn_error: None,
            spawn_detail: None,
            spawn_errno: None,
        }
    }
    fn spawn(error: &std::io::Error) -> Self {
        let reason = match error.kind() {
            std::io::ErrorKind::NotFound => "ENOENT",
            std::io::ErrorKind::PermissionDenied => "EACCES",
            std::io::ErrorKind::InvalidInput => "EINVAL",
            _ => "SPAWN_ERROR",
        };
        Self {
            exit: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            timed_out: false,
            output_overflow: false,
            cleanup: BoundedCleanup::VerifiedDead,
            spawn_error: Some(reason.into()),
            spawn_detail: Some(error.to_string()),
            spawn_errno: error.raw_os_error(),
        }
    }
}

/// Whether one complete output line carries the held-stdin end mark: the
/// usage probe's `"id":N` mark matches only as a whole id (id 20 never
/// matches `"id":2`) on a whole line. A mark that starts or ends in
/// digits never matches inside a longer number. Both the Linux stream
/// watcher below and the Windows `line_holds` sibling decide through
/// this, so the two never disagree.
pub fn until_line_matches(line: &[u8], marker: &[u8]) -> bool {
    if marker.is_empty() || line.len() < marker.len() {
        return false;
    }
    let head_digit = marker.first().is_some_and(u8::is_ascii_digit);
    let tail_digit = marker.last().is_some_and(u8::is_ascii_digit);
    line.windows(marker.len()).enumerate().any(|(at, window)| {
        window == marker
            && (!head_digit || at == 0 || !line[at - 1].is_ascii_digit())
            && (!tail_digit
                || line
                    .get(at + marker.len())
                    .is_none_or(|next| !next.is_ascii_digit()))
    })
}

/// The longest unfinished line the held-stdin watcher keeps: the probe's
/// answer is one short JSON line, so a longer fragment without a newline
/// is not it, and the tail stays bounded however long the child runs.
#[cfg(not(windows))]
const MAX_HELD_LINE: usize = 64 * 1024;

/// The id digits a held-stdin marker waits for: `"id":2` waits for 2.
/// A marker of another shape waits for nothing framed.
#[cfg(not(windows))]
fn marker_id(marker: &[u8]) -> Option<&[u8]> {
    let at = marker.iter().rposition(|byte| *byte == b':')?;
    let (head, digits) = marker.split_at(at);
    let digits = digits.get(1..)?;
    if !head.ends_with(b"\"id\"") || digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(digits)
}

/// Whether a complete framed body answers the awaited id: `"id"` followed
/// by the same digits, with any white space around the colon, as whole
/// numbers on both sides.
#[cfg(not(windows))]
fn framed_id_matches(body: &[u8], digits: &[u8]) -> bool {
    let mut at = 0;
    while let Some(found) = body
        .get(at..)
        .and_then(|rest| rest.windows(4).position(|window| window == b"\"id\""))
    {
        let mut pos = at + found + 4;
        while body.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        if body.get(pos) != Some(&b':') {
            at = at + found + 1;
            continue;
        }
        pos += 1;
        while body.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        let start = pos;
        while body.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        // The char before `"id"` and after the digits is never a digit or
        // part of a longer key: id 2 never matches `"idx":2` or `"id":20`.
        let head_ok = at + found == 0 || !body[at + found - 1].is_ascii_alphanumeric();
        if head_ok && body.get(start..pos) == Some(digits) {
            return true;
        }
        at = at + found + 1;
    }
    false
}

/// Scan `tail` for a complete `Content-Length` frame answering the
/// marker: headers, then exactly the named number of body bytes (the
/// length counts bytes), with or without a line break after the body.
/// Only a complete frame with the awaited id counts; a partial frame or
/// another id keeps the input open. Also reports where the first
/// unfinished frame starts, so its bytes are never drained as lines.
#[cfg(not(windows))]
fn scan_frames(tail: &[u8], marker: &[u8]) -> (bool, Option<usize>) {
    let Some(digits) = marker_id(marker) else {
        return (false, None);
    };
    let mut at = 0;
    let mut unfinished = None;
    while let Some(found) = tail.get(at..).and_then(|rest| {
        rest.windows(15)
            .position(|window| window.eq_ignore_ascii_case(b"content-length:"))
    }) {
        let header_at = at + found;
        let head = header_at + 15;
        let rest = &tail[head..];
        // The header block ends at the first empty line.
        let mut end = None;
        let mut scan = 0;
        while scan < rest.len() {
            if rest[scan..].starts_with(b"\r\n\r\n") {
                end = Some((scan, 4));
                break;
            }
            if rest[scan] == b'\n' && rest.get(scan + 1) == Some(&b'\n') {
                end = Some((scan, 2));
                break;
            }
            scan += 1;
        }
        let Some((len_end, sep)) = end else {
            unfinished = unfinished.or(Some(header_at));
            at = head;
            continue;
        };
        let line = rest[..len_end]
            .split(|byte| *byte == b'\r' || *byte == b'\n')
            .next()
            .unwrap_or_default();
        let mut length = 0usize;
        let mut digit_count = 0u32;
        let mut bad = false;
        for byte in line.iter().filter(|byte| !byte.is_ascii_whitespace()) {
            let Some(digit) = byte.checked_sub(b'0').filter(|_| byte.is_ascii_digit()) else {
                bad = true;
                break;
            };
            digit_count += 1;
            match length
                .checked_mul(10)
                .and_then(|length| length.checked_add(usize::from(digit)))
            {
                Some(next) => length = next,
                None => {
                    bad = true;
                    break;
                }
            }
        }
        if bad || digit_count == 0 {
            at = head;
            continue;
        }
        let body_at = head + len_end + sep;
        let body_end = body_at.saturating_add(length);
        if body_end > tail.len() {
            // A frame cut across reads: wait for its rest.
            unfinished = unfinished.or(Some(header_at));
            at = head;
            continue;
        }
        if framed_id_matches(&tail[body_at..body_end], digits) {
            return (true, None);
        }
        at = body_end;
    }
    (false, unfinished)
}

/// Where the newest possibly unfinished frame starts, so an overlong tail
/// keeps it and drops only older bytes.
#[cfg(not(windows))]
fn last_frame_start(tail: &[u8]) -> Option<usize> {
    tail.windows(15)
        .rposition(|window| window.eq_ignore_ascii_case(b"content-length:"))
}

/// Says once when the marker has passed through on a whole line.
#[cfg(not(windows))]
struct Watched<R> {
    inner: R,
    answered: Option<(std::sync::mpsc::Sender<()>, Vec<u8>)>,
    tail: Vec<u8>,
}

#[cfg(not(windows))]
impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if let Some((sender, marker)) = &self.answered {
            self.tail.extend_from_slice(&buffer[..read]);
            let complete = self
                .tail
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1);
            let (framed, unfinished) = scan_frames(&self.tail, marker);
            let seen = framed
                || self.tail[..complete]
                    .split(|byte| *byte == b'\n')
                    .any(|line| until_line_matches(line, marker));
            if seen {
                let _ = sender.send(());
                self.answered = None;
                self.tail = Vec::new();
            } else {
                // Complete lines drain, but never the bytes of a frame
                // still on its way.
                let keep = unfinished.unwrap_or(complete).min(complete);
                self.tail.drain(..keep);
                if self.tail.len() > MAX_HELD_LINE {
                    // A frame without any line break may still be on
                    // its way: keep it from its newest header.
                    match last_frame_start(&self.tail) {
                        Some(at) if at > 0 => {
                            self.tail.drain(..at);
                        }
                        _ => self.tail.clear(),
                    }
                }
            }
        }
        Ok(read)
    }
}

fn read_capped_cancelled<R: Read>(
    mut reader: R,
    _raw_fd: i32,
    cap: usize,
    _cancelled: &AtomicBool,
) -> (Vec<u8>, bool, bool) {
    let mut kept = Vec::new();
    let mut total: usize = 0;
    let mut chunk = [0u8; 8192];
    #[cfg(not(windows))]
    let mut fd = libc::pollfd {
        fd: _raw_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // A failed capture is reported, never mistaken for EOF: callers must be
    // able to tell a short prefix from complete output.
    let mut failed = false;
    loop {
        #[cfg(not(windows))]
        {
            if _cancelled.load(Ordering::Relaxed) {
                break;
            }
            #[allow(unsafe_code)]
            let ready = unsafe { libc::poll(&mut fd, 1, 10) };
            if ready == 0 {
                continue;
            }
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                failed = true;
                break;
            }
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                failed = true;
                break;
            }
        }
    }
    (kept, total > cap, failed)
}

/// Join a capture worker: a panicked worker is an incomplete capture, never
/// an empty successful one.
fn join_stream(reader: std::thread::JoinHandle<(Vec<u8>, bool, bool)>) -> (Vec<u8>, bool, bool) {
    reader.join().unwrap_or_else(|_| (Vec::new(), false, true))
}

fn readers_done(readers: &[std::thread::JoinHandle<(Vec<u8>, bool, bool)>]) -> bool {
    readers.iter().all(|reader| reader.is_finished())
}

#[cfg(windows)]
fn ms_until(end: Instant) -> u64 {
    u64::try_from(end.saturating_duration_since(Instant::now()).as_millis()).unwrap_or(u64::MAX)
}

fn poll_until(mut check: impl FnMut() -> bool, end: Instant) -> bool {
    loop {
        if check() {
            return true;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return check();
        }
        std::thread::sleep(left.min(Duration::from_millis(2)));
    }
}

pub struct BoundedChild {
    #[cfg(not(windows))]
    child: Option<crate::reap::Waited>,
    #[cfg(windows)]
    win: Option<(
        crate::win_process::JobObject,
        crate::win_process::OwnedProcessHandle,
    )>,
    readers: Vec<std::thread::JoinHandle<(Vec<u8>, bool, bool)>>,
    cancelled: Arc<AtomicBool>,
    overflow: Arc<AtomicBool>,
    work_end: Instant,
    cleanup_end: Instant,
    done: bool,
    /// The root pinned at spawn, while live: the descendants sweep is
    /// authorised by this pin, including when the root is already a
    /// zombie at close time (its number is still ours then).
    #[cfg(not(windows))]
    root_pin: Option<crate::proc_ref::ProcRef>,
}

impl BoundedChild {
    /// Pin the root while it is live, or from its unreaped row: the close signals only
    /// what the pin proves.
    #[cfg(not(windows))]
    fn pin_root(&mut self) {
        self.root_pin = self.child.as_ref().and_then(|child| {
            crate::proc_ref::ProcRef::from_child(child)
                .or_else(|| crate::proc_ref::ProcRef::from_unreaped_child(child))
        });
    }

    /// The id of the spawned process, while this guard still joins it.
    pub fn id(&self) -> Option<u32> {
        #[cfg(not(windows))]
        {
            self.child.as_ref().map(|child| child.id_for_words())
        }
        #[cfg(windows)]
        {
            self.win
                .as_ref()
                .map(|(_, handle)| crate::win_process::owned_process_id(handle))
        }
    }

    pub fn wait(mut self) -> BoundedOutcome {
        let outcome = self.wait_inner();
        self.done = true;
        outcome
    }

    fn finish(
        &mut self,
        exit: Option<std::process::ExitStatus>,
        timed_out: bool,
        cleanup: BoundedCleanup,
    ) -> BoundedOutcome {
        let mut failed = false;
        let mut streams = self.readers.drain(..).map(|reader| {
            if reader.is_finished() {
                let (bytes, over, reader_failed) = join_stream(reader);
                failed |= reader_failed;
                (bytes, over)
            } else {
                (Vec::new(), false)
            }
        });
        let (stdout, out_over) = streams.next().unwrap_or_default();
        let (stderr, err_over) = streams.next().unwrap_or_default();
        // A failed capture must not look complete, even when the group or
        // Job was cleaned up: the prefix stays, but cleanup is unconfirmed.
        let cleanup = if failed && cleanup == BoundedCleanup::VerifiedDead {
            BoundedCleanup::Unconfirmed("output_unconfirmed".into())
        } else {
            cleanup
        };
        BoundedOutcome {
            exit,
            stdout,
            stderr,
            timed_out,
            output_overflow: out_over || err_over || self.overflow.load(Ordering::Relaxed),
            cleanup,
            spawn_error: None,
            spawn_detail: None,
            spawn_errno: None,
        }
    }

    #[cfg(not(windows))]
    fn wait_inner(&mut self) -> BoundedOutcome {
        let child = self.child.as_mut().expect("bounded child present");
        let mut timed_out = false;
        let overflow = Arc::clone(&self.overflow);
        let exited = poll_until(
            || {
                overflow.load(Ordering::Relaxed)
                    || matches!(crate::process_group::grouped_root_exited(child), Ok(true))
            },
            self.work_end,
        );
        if !exited {
            timed_out = true;
        }
        if exited && !poll_until(|| readers_done(&self.readers), self.work_end) {
            timed_out = true;
        }
        self.cancelled.store(true, Ordering::Relaxed);
        let mut cleanup = close_verified(child, self.root_pin.as_ref(), self.cleanup_end);
        let exit = if cleanup == BoundedCleanup::VerifiedDead {
            child.try_wait().ok().flatten()
        } else {
            None
        };
        let finished = poll_until(|| readers_done(&self.readers), self.cleanup_end);
        if !finished && cleanup == BoundedCleanup::VerifiedDead {
            cleanup = BoundedCleanup::Unconfirmed("output_unconfirmed".into());
        }
        self.finish(exit, timed_out, cleanup)
    }

    #[cfg(windows)]
    fn wait_inner(&mut self) -> BoundedOutcome {
        self.wait_sampled_inner(&mut || true)
    }

    #[cfg(windows)]
    pub(crate) fn wait_sampled(mut self, sample: &mut dyn FnMut() -> bool) -> BoundedOutcome {
        let outcome = self.wait_sampled_inner(sample);
        self.done = true;
        outcome
    }

    #[cfg(windows)]
    fn wait_sampled_inner(&mut self, sample: &mut dyn FnMut() -> bool) -> BoundedOutcome {
        use std::os::windows::process::ExitStatusExt;
        let (job, handle) = self.win.as_ref().expect("bounded job present");
        let mut status = None;
        let mut stopped = false;
        let overflow_wait = Arc::clone(&self.overflow);
        let waited = poll_until(
            || {
                if !sample() {
                    stopped = true;
                    return true;
                }
                if overflow_wait.load(Ordering::Relaxed) {
                    return true;
                }
                match crate::win_process::wait_process_bounded(
                    handle,
                    self.work_end
                        .min(Instant::now() + Duration::from_millis(10)),
                ) {
                    Ok(code) => {
                        status = Some(std::process::ExitStatus::from_raw(code));
                        true
                    }
                    Err(_) => false,
                }
            },
            self.work_end,
        );
        let mut timed_out = !waited || stopped;
        if status.is_some()
            && !poll_until(
                || {
                    if !sample() {
                        stopped = true;
                        return true;
                    }
                    readers_done(&self.readers)
                },
                self.work_end,
            )
        {
            timed_out = true;
        }
        timed_out |= stopped;
        let cleanup_end = if stopped {
            (Instant::now() + self.cleanup_end.saturating_duration_since(self.work_end))
                .min(self.cleanup_end)
        } else {
            self.cleanup_end
        };
        self.cancelled.store(true, Ordering::Relaxed);
        let verified = matches!(
            crate::win_process::terminate_job(job, cleanup_end),
            Ok(crate::win_process::JobVerification::ActiveProcesses(0))
        );
        if status.is_none() && verified {
            status = crate::win_process::wait_process_bounded(handle, cleanup_end)
                .ok()
                .map(std::process::ExitStatus::from_raw);
        }
        let finished = poll_until(|| readers_done(&self.readers), cleanup_end);
        let cleanup = if verified && finished {
            BoundedCleanup::VerifiedDead
        } else if !verified {
            BoundedCleanup::Unconfirmed("job_unconfirmed".into())
        } else {
            BoundedCleanup::Unconfirmed("output_unconfirmed".into())
        };
        self.finish(status, timed_out, cleanup)
    }
}

impl Drop for BoundedChild {
    fn drop(&mut self) {
        if self.done {
            // Whoever finished the run may not have seen the tree end.
            #[cfg(target_os = "linux")]
            if let Some(child) = self.child.take() {
                leave(child, self.root_pin);
            }
            return;
        }
        self.cancelled.store(true, Ordering::Relaxed);
        #[cfg(not(windows))]
        if let Some(mut child) = self.child.take() {
            let now = Instant::now();
            let end = if now >= self.work_end {
                self.cleanup_end
            } else {
                now + self.cleanup_end.saturating_duration_since(self.work_end)
            };
            let pin = self.root_pin;
            let _ = close_verified(&mut child, pin.as_ref(), end);
            #[cfg(target_os = "linux")]
            leave(child, pin);
        }
        #[cfg(windows)]
        if let Some((job, _)) = self.win.as_ref() {
            let now = Instant::now();
            let end = if now >= self.work_end {
                self.cleanup_end
            } else {
                now + self.cleanup_end.saturating_duration_since(self.work_end)
            };
            let _ = crate::win_process::terminate_job(job, end);
        }
    }
}

/// A child that was not reaped goes to the owner of such children, with its
/// pin, so that the strays of its tree are ended too.
#[cfg(target_os = "linux")]
pub(crate) fn leave(mut child: crate::reap::Waited, pin: Option<crate::proc_ref::ProcRef>) {
    // Without the kernel's handle the child's own drop says that it is left.
    if child.unreaped().is_none() || !child.has_handle() {
        return;
    }
    let id = child.id_for_words();
    let start = pin.map(|pin| pin.start());
    crate::left_over::keep(format!("bounded:{id}:{start:?}"), id, true, move || {
        if child.unreaped().is_some() {
            let _ = close_verified(&mut child, pin.as_ref(), Instant::now());
        }
        child.unreaped().is_none()
    });
}

#[cfg(not(windows))]
fn close_verified(
    child: &mut crate::reap::Waited,
    root: Option<&crate::proc_ref::ProcRef>,
    cleanup_end: Instant,
) -> BoundedCleanup {
    #[cfg(target_os = "linux")]
    {
        // A stale (already expired) cleanup deadline must not skip the group
        // signal: late drops and exhausted waits retry with a fresh grace so
        // the group is still cancelled and the root reaped.
        let end = cleanup_end.max(Instant::now() + crate::process_group::drain_grace());
        // Snapshot the process tree before closing: the group kill only
        // reaches the original PGID, so escapees are swept explicitly. The
        // snapshot is anchored by group membership (which survives the
        // reparenting that follows the root's death) and must precede the
        // kill. The root pin was taken at spawn, live or already exited
        // but unreaped; a zombie root (same start, number still ours)
        // still anchors the walk through its true group. Without a pin,
        // or with an unreadable table,
        // the strays are unknown and the close stays unconfirmed, naming
        // what it knows: never VerifiedDead on a blind view.
        let snapshot: Result<Vec<crate::bounded::descendants::Stray>, String> = match root {
            Some(pinned) => descendants::live_tree(pinned),
            None => Err(format!(
                "root {} was never pinned; strays unconfirmed",
                child.id_for_words()
            )),
        };
        match crate::process_group::close_group(child, TreeCloseMode::Cancel, end) {
            Ok(_) => match (root, snapshot.as_ref()) {
                (Some(pinned), Ok(strays)) => {
                    match descendants::cleanup_tree(pinned, strays, end) {
                        Ok(()) => BoundedCleanup::VerifiedDead,
                        Err(names) => BoundedCleanup::Unconfirmed(names),
                    }
                }
                (_, Err(names)) => BoundedCleanup::Unconfirmed(names.clone()),
                // Unreachable (no pin always errors above); fails closed.
                (None, Ok(_)) => {
                    BoundedCleanup::Unconfirmed("root was never pinned; strays unconfirmed".into())
                }
            },
            Err(error) => {
                let _ = child.kill();
                let _ = poll_until(
                    || {
                        let left = end.saturating_duration_since(Instant::now());
                        matches!(
                            crate::reap::try_wait_group(child, left),
                            Ok(Some(_)) | Err(_)
                        )
                    },
                    end,
                );
                if let (Some(pinned), Ok(strays)) = (root, snapshot.as_ref()) {
                    let _ = descendants::cleanup_tree(pinned, strays, end);
                }
                BoundedCleanup::Unconfirmed(error.message)
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        crate::kill_tree::kill_tree(Some(child), true);
        let _ = child.kill();
        let _ = poll_until(
            || matches!(child.try_wait(), Ok(Some(_)) | Err(_)),
            cleanup_end,
        );
        BoundedCleanup::Unconfirmed("group_unverified".into())
    }
}

/// How a bounded child is scheduled on Windows (other platforms ignore it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildPriority {
    /// Below normal, as checked for every child: agent and other external work yields to the
    /// user's own work.
    Background,
    /// Normal priority inside the same checked, CPU-capped job: wefton's own short host-side
    /// helper runs (Git) that a command waits on.
    #[cfg_attr(not(windows), allow(dead_code))]
    HostHelper,
}

#[allow(clippy::result_large_err)]
pub fn spawn_bounded(spec: BoundedSpec) -> Result<BoundedChild, BoundedOutcome> {
    spawn_bounded_as(spec, ChildPriority::Background, None)
}

/// Prepare the child command after the spec built it: arming inherited
/// file descriptors (such as a sandbox syscall filter) through `pre_exec`.
/// The hook runs right before the spawn, on Unix only; it must not change
/// the program, arguments, stdio, or working directory.
pub type SpawnHook<'a> = Box<dyn FnOnce(&mut std::process::Command) + 'a>;

#[allow(unreachable_code, clippy::result_large_err, clippy::needless_return)]
pub(crate) fn spawn_bounded_as(
    spec: BoundedSpec,
    priority: ChildPriority,
    hook: Option<SpawnHook<'_>>,
) -> Result<BoundedChild, BoundedOutcome> {
    let start = Instant::now();
    let work_end = start.checked_add(spec.timeout).unwrap_or(start);
    let cleanup_end = work_end.checked_add(spec.cleanup).unwrap_or(work_end);
    #[cfg(windows)]
    {
        let _ = hook;
        return spawn_windows(spec, work_end, cleanup_end, priority);
    }
    let _ = priority;
    #[cfg(not(windows))]
    {
        let BoundedSpec {
            program,
            args,
            env,
            cwd,
            stdin,
            stdout_cap,
            stderr_cap,
            ..
        } = spec;
        let mut cmd = std::process::Command::new(&program);
        cmd.args(&args)
            .env_clear()
            .envs(&env)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if !cwd.as_os_str().is_empty() {
            cmd.current_dir(&cwd);
        }
        let mut marker: Option<Vec<u8>> = None;
        let stdin_bytes = match stdin {
            BoundedStdin::Null => {
                cmd.stdin(std::process::Stdio::null());
                None
            }
            BoundedStdin::Bytes(bytes) => {
                cmd.stdin(std::process::Stdio::piped());
                Some(bytes)
            }
            BoundedStdin::Held { bytes, until } => {
                cmd.stdin(std::process::Stdio::piped());
                marker = Some(until);
                Some(bytes)
            }
            BoundedStdin::File(file) => match file.try_clone() {
                Ok(clone) => {
                    cmd.stdin(std::process::Stdio::from(clone));
                    None
                }
                Err(error) => return Err(BoundedOutcome::spawn(&error)),
            },
        };
        #[cfg(not(windows))]
        if let Some(hook) = hook {
            hook(&mut cmd);
        }
        #[cfg(target_os = "linux")]
        let child = crate::process_group::spawn_grouped_bounded(&mut cmd, work_end, cleanup_end);
        #[cfg(not(target_os = "linux"))]
        let child = cmd.spawn().map_err(|error| (error, false));
        let child = match child {
            Ok(child) => child,
            Err((error, unconfirmed)) => {
                #[cfg(target_os = "linux")]
                if !unconfirmed && crate::process_group::is_spawn_deadline_io(&error) {
                    return Err(BoundedOutcome::deadline_before_child());
                }
                let mut outcome = BoundedOutcome::spawn(&error);
                if unconfirmed {
                    outcome.cleanup = BoundedCleanup::Unconfirmed(error.to_string());
                }
                outcome.timed_out = Instant::now() >= work_end;
                return Err(outcome);
            }
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut guard = BoundedChild {
            child: Some(child),
            readers: Vec::new(),
            cancelled: Arc::clone(&cancelled),
            overflow: Arc::new(AtomicBool::new(false)),
            work_end,
            cleanup_end,
            done: false,
            root_pin: None,
        };
        // Pin the root at spawn, while it is live: the close-time
        // descendants sweep is authorised by this pin. A root that
        // already exited is pinned from its unreaped row instead, so
        // the pin never depends on winning a race.
        guard.pin_root();
        // Set only for a held pipe: the stdout reader says when to close it,
        // and its end, which drops the sender, closes it too.
        let mut answered = None;
        if let Some(bytes) = stdin_bytes
            && let Some(mut stdin) = guard
                .child
                .as_mut()
                .expect("bounded child present")
                .take_stdin()
        {
            use std::io::Write;
            let held = marker.map(|marker| {
                let (sender, receiver) = std::sync::mpsc::channel::<()>();
                answered = Some((sender, marker));
                receiver
            });
            std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
                if let Some(held) = held {
                    let _ = held.recv();
                }
            });
        }
        let taken = {
            let child = guard.child.as_mut().expect("bounded child present");
            (child.take_stdout(), child.take_stderr())
        };
        let (Some(stdout), Some(stderr)) = taken else {
            let cleanup = {
                let child = guard.child.as_mut().expect("bounded child present");
                let pin = guard.root_pin;
                close_verified(child, pin.as_ref(), cleanup_end)
            };
            guard.done = true;
            let mut outcome =
                BoundedOutcome::spawn(&std::io::Error::from(std::io::ErrorKind::BrokenPipe));
            outcome.cleanup = cleanup;
            return Err(outcome);
        };
        let out_cancelled = Arc::clone(&cancelled);
        let err_cancelled = Arc::clone(&cancelled);
        use std::os::fd::AsRawFd;
        let (out_fd, err_fd) = (stdout.as_raw_fd(), stderr.as_raw_fd());
        let out_overflow = Arc::clone(&guard.overflow);
        let err_overflow = Arc::clone(&guard.overflow);
        guard.readers = vec![
            std::thread::spawn(move || {
                let stdout = Watched {
                    inner: stdout,
                    answered,
                    tail: Vec::new(),
                };
                let (bytes, over, failed) =
                    read_capped_cancelled(stdout, out_fd, stdout_cap, &out_cancelled);
                if over {
                    out_overflow.store(true, Ordering::Relaxed);
                }
                (bytes, over, failed)
            }),
            std::thread::spawn(move || {
                let (bytes, over, failed) =
                    read_capped_cancelled(stderr, err_fd, stderr_cap, &err_cancelled);
                if over {
                    err_overflow.store(true, Ordering::Relaxed);
                }
                (bytes, over, failed)
            }),
        ];
        Ok(guard)
    }
}

#[cfg(windows)]
#[allow(clippy::result_large_err)]
fn spawn_windows(
    spec: BoundedSpec,
    work_end: Instant,
    cleanup_end: Instant,
    priority: ChildPriority,
) -> Result<BoundedChild, BoundedOutcome> {
    // Expired work must not start a child (launch deadline uses the cleanup budget).
    if Instant::now() >= work_end {
        return Err(BoundedOutcome::deadline_before_child());
    }
    let job = match crate::win_process::create_job() {
        Ok(job) => job,
        Err(error) => {
            let mut outcome = BoundedOutcome::spawn(&std::io::Error::other(error.message.clone()));
            if spec.appcontainer_sid.is_some() {
                outcome.spawn_error = Some("job_create_failed".into());
            } else {
                outcome.cleanup = BoundedCleanup::Unconfirmed(error.message);
            }
            return Err(outcome);
        }
    };
    let request = ProcessSpawnRequest {
        command: spec.program.clone(),
        argv: spec.args.clone(),
        cwd: if spec.cwd.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            spec.cwd.clone()
        },
        environment: spec.env.clone(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "bounded".into(),
            phase: "run".into(),
            remaining_ms: ms_until(cleanup_end),
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let spawned = match &spec.appcontainer_sid {
        Some(sid) => {
            crate::win_process::spawn_in_job_checked_appcontainer(&job, &request, sid, None)
        }
        None if priority == ChildPriority::HostHelper => {
            crate::win_process::spawn_in_job_suspended_checked(&job, &request, None).and_then(
                |child| {
                    // Below normal if the class cannot be changed: slower, not wrong.
                    let _ = child.run_as_host_helper();
                    child.resume()
                },
            )
        }
        None => crate::win_process::spawn_in_job_checked(&job, &request, None),
    };
    let handle = match spawned {
        Ok(handle) => handle,
        Err(error) => {
            let cleanup = spawn_cleanup_for_error(&error);
            if cleanup == BoundedCleanup::VerifiedDead
                && matches!(
                    error.details.get("reason"),
                    Some(wefton_foundation::core_error::JsonValue::String(reason))
                        if reason == "spawn_deadline_expired"
                )
            {
                return Err(BoundedOutcome::deadline_before_child());
            }
            let io = std::io::Error::other(error.message.clone());
            let mut outcome = BoundedOutcome::spawn(&io);
            outcome.spawn_errno = None;
            outcome.cleanup = cleanup;
            return Err(outcome);
        }
    };
    let (out_cap, err_cap) = (spec.stdout_cap, spec.stderr_cap);
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut guard = BoundedChild {
        win: Some((job, handle)),
        readers: Vec::new(),
        cancelled: Arc::clone(&cancelled),
        overflow: Arc::new(AtomicBool::new(false)),
        work_end,
        cleanup_end,
        done: false,
    };
    stdin::feed(&guard, spec.stdin);
    let taken = {
        let handle = &guard.win.as_ref().expect("bounded job present").1;
        (handle.take_stdout(), handle.take_stderr())
    };
    let (Some(stdout), Some(stderr)) = taken else {
        let job = &guard.win.as_ref().expect("bounded job present").0;
        let _ = crate::win_process::terminate_job(job, cleanup_end);
        guard.done = true;
        let mut outcome =
            BoundedOutcome::spawn(&std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        outcome.cleanup = BoundedCleanup::Unconfirmed("process pipes unavailable".into());
        return Err(outcome);
    };
    let out_cancelled = Arc::clone(&cancelled);
    let err_cancelled = Arc::clone(&cancelled);
    let win_out_overflow = Arc::clone(&guard.overflow);
    let win_err_overflow = Arc::clone(&guard.overflow);
    guard.readers = vec![
        std::thread::spawn(move || {
            let (bytes, over, failed) = read_capped_cancelled(stdout, -1, out_cap, &out_cancelled);
            if over {
                win_out_overflow.store(true, Ordering::Relaxed);
            }
            (bytes, over, failed)
        }),
        std::thread::spawn(move || {
            let (bytes, over, failed) = read_capped_cancelled(stderr, -1, err_cap, &err_cancelled);
            if over {
                win_err_overflow.store(true, Ordering::Relaxed);
            }
            (bytes, over, failed)
        }),
    ];
    Ok(guard)
}

#[cfg(any(windows, test))]
pub(crate) fn spawn_cleanup_for_error(error: &WeftonError) -> BoundedCleanup {
    match error.details.get("child_terminated") {
        Some(wefton_foundation::core_error::JsonValue::String(value)) if value == "false" => {
            BoundedCleanup::Unconfirmed(error.message.clone())
        }
        _ => BoundedCleanup::VerifiedDead,
    }
}

pub fn run_bounded(spec: BoundedSpec) -> BoundedOutcome {
    run_bounded_as(spec, ChildPriority::Background, None)
}

/// Run a spec like [`run_bounded`], preparing the child command first.
/// `hook` runs after the command is fully built and right before the
/// spawn (on Unix only), so a sealed sandbox command can arm its syscall
/// filter there. The caller keeps whatever the hook borrows alive until
/// the run returns.
pub fn run_bounded_with_hook(
    spec: BoundedSpec,
    hook: impl FnOnce(&mut std::process::Command),
) -> BoundedOutcome {
    run_bounded_as(spec, ChildPriority::Background, Some(Box::new(hook)))
}

pub(crate) fn run_bounded_as(
    spec: BoundedSpec,
    priority: ChildPriority,
    hook: Option<SpawnHook<'_>>,
) -> BoundedOutcome {
    match spawn_bounded_as(spec, priority, hook) {
        Ok(child) => child.wait(),
        Err(outcome) => outcome,
    }
}

pub use wefton_execution_ports::bounded_run::{
    PortOutcome, PortResult, port_uncertain_error, run_port_bounded, run_port_bounded_input,
    run_port_completed, run_port_or_none, run_port_streamed,
};

pub fn command_args(command: &std::process::Command) -> Vec<String> {
    command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

pub fn command_env(command: &std::process::Command) -> ChildEnvironment {
    let mut env = ChildEnvironment::new();
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            env.insert(
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            );
        }
    }
    env
}

#[cfg(test)]
mod spawn_cleanup_tests {
    use super::{BoundedCleanup, spawn_cleanup_for_error};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    fn error_with(detail: Option<(&str, &str)>) -> WeftonError {
        let mut error = WeftonError {
            code: ErrorCode::IoError,
            message: "windows child job assignment failed".into(),
            details: Default::default(),
        };
        if let Some((key, value)) = detail {
            error
                .details
                .insert(key.into(), JsonValue::String(value.into()));
        }
        error
    }

    #[test]
    fn unproven_termination_is_unconfirmed() {
        let error = error_with(Some(("child_terminated", "false")));
        assert_eq!(
            spawn_cleanup_for_error(&error),
            BoundedCleanup::Unconfirmed("windows child job assignment failed".into())
        );
    }

    #[test]
    fn proven_or_pre_create_failure_is_verified_dead() {
        assert_eq!(
            spawn_cleanup_for_error(&error_with(Some(("child_terminated", "true")))),
            BoundedCleanup::VerifiedDead
        );
        assert_eq!(
            spawn_cleanup_for_error(&error_with(None)),
            BoundedCleanup::VerifiedDead
        );
        assert_eq!(
            spawn_cleanup_for_error(&error_with(Some(("reason", "spawn_failed")))),
            BoundedCleanup::VerifiedDead
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn close_without_spawn_pin_is_unconfirmed() {
        use super::close_verified;
        use std::time::{Duration, Instant};
        // A close with no spawn pin may still end the group, but it
        // never reports VerifiedDead: the strays are unknown.
        let mut cmd = std::process::Command::new("/bin/sleep");
        cmd.arg("30");
        let now = Instant::now();
        let mut child = crate::process_group::spawn_grouped_bounded(
            &mut cmd,
            now + Duration::from_secs(10),
            now + Duration::from_secs(20),
        )
        .expect("spawn a grouped child");
        let end = Instant::now() + Duration::from_secs(10);
        let cleanup = close_verified(&mut child, None, end);
        assert!(
            matches!(cleanup, BoundedCleanup::Unconfirmed(_)),
            "an unpinned close must stay unconfirmed"
        );
        let _ = child.kill();
        let _ = child.wait();
        // Control: the same close with a pin proves death.
        let mut cmd = std::process::Command::new("/bin/sleep");
        cmd.arg("30");
        let now = Instant::now();
        let mut child = crate::process_group::spawn_grouped_bounded(
            &mut cmd,
            now + Duration::from_secs(10),
            now + Duration::from_secs(20),
        )
        .expect("spawn a grouped child");
        let pin = crate::proc_ref::ProcRef::from_child(&child).expect("pin the live root");
        let end = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            close_verified(&mut child, Some(&pin), end),
            BoundedCleanup::VerifiedDead
        );
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod held_stdin_tests {
    use super::*;

    fn run(stdin: BoundedStdin) -> BoundedOutcome {
        // Answers only while its input is still open a moment after the
        // request, then leaves at end of input.
        let script = "read request; timeout 0.3 cat >/dev/null; \
                      if [ $? = 124 ]; then echo answer-to-2; cat >/dev/null; fi";
        run_bounded(BoundedSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: ChildEnvironment::new(),
            cwd: "/".into(),
            stdin,
            timeout: Duration::from_secs(20),
            cleanup: Duration::from_secs(2),
            max_output: 4096,
            stdout_cap: 2048,
            stderr_cap: 2048,
            appcontainer_sid: None,
        })
    }

    #[test]
    fn input_stays_open_until_the_answer_has_come() {
        let closed = run(BoundedStdin::Bytes(b"ask\n".to_vec()));
        assert_eq!(closed.stdout, b"");
        let held = run(BoundedStdin::Held {
            bytes: b"ask\n".to_vec(),
            until: b"to-2".to_vec(),
        });
        assert!(!held.timed_out);
        assert_eq!(held.exit_code(), Some(0));
        assert_eq!(held.stdout, b"answer-to-2\n");
    }

    #[test]
    fn held_marker_does_not_match_a_longer_id() {
        // The usage probe stops at `"id":2`; a response for id 20 (or any
        // longer id, or the bytes inside a string) must not close stdin
        // early, or the usage read ends before the real answer arrives.
        let outcome = run_bounded(BoundedSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "echo '{\"id\":20,\"result\":{}}'; read first; read second || echo EOF-SEEN".into(),
            ],
            env: ChildEnvironment::new(),
            cwd: "/".into(),
            stdin: BoundedStdin::Held {
                bytes: b"Q\n".to_vec(),
                until: b"\"id\":2".to_vec(),
            },
            timeout: Duration::from_secs(5),
            cleanup: Duration::from_secs(2),
            max_output: 4096,
            stdout_cap: 2048,
            stderr_cap: 2048,
            appcontainer_sid: None,
        });
        let stdout = String::from_utf8_lossy(&outcome.stdout);
        assert!(
            !stdout.contains("EOF-SEEN"),
            "stdin closed on id 20: {stdout:?}"
        );
    }

    fn frame_of(body: &str) -> Vec<u8> {
        format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    #[test]
    fn framed_reply_without_trailing_newline_matches() {
        let mut tail = frame_of(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        assert!(!tail.ends_with(b"\n"));
        let (seen, _) = scan_frames(&tail, b"\"id\":2");
        assert!(seen);
        tail.push(b'\n');
        let (seen, _) = scan_frames(&tail, b"\"id\":2");
        assert!(seen, "a line break after the body changes nothing");
    }

    #[test]
    fn framed_id_matches_with_any_whitespace() {
        for body in [
            r#"{"id":2}"#,
            r#"{"id" :2}"#,
            r#"{"id": 2}"#,
            "{\"id\"\t:\n 2}",
            r#"{"jsonrpc": "2.0", "id" : 2, "result": {}}"#,
        ] {
            let (seen, _) = scan_frames(&frame_of(body), b"\"id\":2");
            assert!(seen, "{body}");
        }
    }

    #[test]
    fn framed_reply_for_another_id_keeps_waiting() {
        let (seen, unfinished) = scan_frames(&frame_of(r#"{"id":1,"result":{}}"#), b"\"id\":2");
        assert!(!seen);
        assert_eq!(unfinished, None);
        for body in [r#"{"id":20,"result":{}}"#, r#"{"idx":2}"#] {
            let (seen, _) = scan_frames(&frame_of(body), b"\"id\":2");
            assert!(!seen, "{body}");
        }
    }

    #[test]
    fn partial_frame_keeps_waiting_and_keeps_its_bytes() {
        let frame = frame_of(r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        let cut = frame.len() - 3;
        let (seen, unfinished) = scan_frames(&frame[..cut], b"\"id\":2");
        assert!(!seen);
        assert_eq!(unfinished, Some(0));
        // Only the named number of body bytes counts: a shorter body that
        // already carries the id is not the answer yet.
        let short = b"Content-Length: 100\r\n\r\n{\"id\":2}".to_vec();
        let (seen, unfinished) = scan_frames(&short, b"\"id\":2");
        assert!(!seen);
        assert_eq!(unfinished, Some(0));
    }

    #[test]
    fn framed_length_counts_bytes() {
        let body = r#"{"id":2,"note":"ü"}"#;
        assert!(body.len() > body.chars().count());
        let (seen, _) = scan_frames(&frame_of(body), b"\"id\":2");
        assert!(seen);
    }

    #[test]
    fn watched_reader_unblocks_across_split_reads() {
        use std::io::Read;
        let frame = frame_of(r#"{"jsonrpc":"2.0","id" : 2,"result":{}}"#);
        let (sender, receiver) = std::sync::mpsc::channel::<()>();
        let mut watched = Watched {
            inner: std::io::Cursor::new(frame),
            answered: Some((sender, b"\"id\":2".to_vec())),
            tail: Vec::new(),
        };
        let mut buf = [0u8; 7];
        let mut fired = false;
        loop {
            let read = watched.read(&mut buf).unwrap();
            if read == 0 {
                break;
            }
            if receiver.try_recv().is_ok() {
                fired = true;
            }
        }
        assert!(fired, "a complete framed reply must unblock stdin");
        assert!(watched.answered.is_none());
    }

    #[test]
    fn framed_server_is_closed_and_ends_without_the_time_limit() {
        // A Content-Length server that answers without a trailing newline
        // and then waits for EOF: stdin closes on the complete frame, the
        // server ends, and the run never waits for the time limit.
        let body = r#"{"jsonrpc":"2.0","id": 2,"result":{"quotaSnapshots":{}}}"#;
        let script = format!(
            "body='{body}'; printf 'Content-Length: %s\\r\\n\\r\\n%s' \"${{#body}}\" \"$body\"; cat >/dev/null"
        );
        let start = Instant::now();
        let outcome = run_bounded(BoundedSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script],
            env: ChildEnvironment::new(),
            cwd: "/".into(),
            stdin: BoundedStdin::Held {
                bytes: b"ask\n".to_vec(),
                until: b"\"id\":2".to_vec(),
            },
            timeout: Duration::from_secs(15),
            cleanup: Duration::from_secs(2),
            max_output: 4096,
            stdout_cap: 2048,
            stderr_cap: 2048,
            appcontainer_sid: None,
        });
        assert!(!outcome.timed_out, "complete framed reply timed out");
        assert_eq!(outcome.exit_code(), Some(0));
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "waited for the time limit after a complete answer"
        );
        assert_eq!(outcome.stdout, frame_of(body));
    }
}
