use super::{
    IDLE_TIMEOUT, INTERNAL_FLAG, MAX_FORWARDERS, READINESS_TIMEOUT, RelayAuthority,
    RelayStartRequest, WindowsRelay, encode_readiness, read_readiness, relay_fail,
};
use crate::win_egress::engine::{StreamBox, SystemClock, lower_thread_priority, relay_pair};
use crate::win_egress::pipe::{PipeStream, open_relay_client};
use crate::win_egress::{EgressCounters, PIPE_NAMESPACE_PREFIX, WinEgress};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::windows::io::AsRawHandle;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::WeftonError;
use wefton_process::win_process;

const POLL: Duration = Duration::from_millis(20);
const PROBE: &[u8] = b"CONNECT 127.0.0.1:443 HTTP/1.1\r\n\r\n";
const DENIED: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

pub(super) struct HelperOptions {
    path: String,
    owner: u32,
    expires: Instant,
}

impl HelperOptions {
    pub(super) fn parse(pipe: &str, tail: &[String]) -> Option<Self> {
        let [pid_flag, pid, deadline_flag, deadline] = tail else {
            return None;
        };
        if pid_flag != "--owner-pid"
            || deadline_flag != "--not-after-utc-ms"
            || pipe.len() != 32
            || !pipe.bytes().all(|b| b.is_ascii_hexdigit())
            || !pid.bytes().all(|b| b.is_ascii_digit())
            || !deadline.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let owner = pid.parse().ok().filter(|pid| *pid > 0)?;
        let deadline = UNIX_EPOCH.checked_add(Duration::from_millis(deadline.parse().ok()?))?;
        let duration = deadline.duration_since(SystemTime::now()).ok()?;
        if duration.is_zero() || duration > Duration::from_secs(30 * 60) {
            return None;
        }
        Some(Self {
            path: format!("{PIPE_NAMESPACE_PREFIX}{pipe}"),
            owner,
            expires: Instant::now().checked_add(duration)?,
        })
    }
}

#[allow(unsafe_code)]
fn restricted_child() -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer},
        System::{
            JobObjects::IsProcessInJob,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };
    let mut token = HANDLE::default();
    let mut restricted = 0_u32;
    let mut len = 0;
    let mut in_job = windows::core::BOOL(0);
    // SAFETY: pseudo-handle targets this process and both outputs have their stated layout.
    unsafe {
        let process = GetCurrentProcess();
        if IsProcessInJob(process, None, &mut in_job).is_err()
            || !in_job.as_bool()
            || OpenProcessToken(process, TOKEN_QUERY, &mut token).is_err()
        {
            return false;
        }
        let checked = GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some((&mut restricted as *mut u32).cast()),
            4,
            &mut len,
        );
        let _ = CloseHandle(token);
        checked.is_ok() && len == 4 && restricted == 1
    }
}

#[allow(unsafe_code)]
fn send_ready(port: u16) -> io::Result<()> {
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::Console::{GetStdHandle, STD_OUTPUT_HANDLE, SetStdHandle},
    };
    let mut out = io::stdout();
    out.write_all(&encode_readiness(port))?;
    out.flush()?;
    // SAFETY: this helper exclusively owns inherited readiness stdout and never uses it again.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE).map_err(io::Error::other)?;
        SetStdHandle(STD_OUTPUT_HANDLE, HANDLE::default()).map_err(io::Error::other)?;
        CloseHandle(handle).map_err(io::Error::other)?;
    }
    Ok(())
}

fn pipe_stream(
    options: &HelperOptions,
    stop: &Arc<AtomicBool>,
    cancel: &Arc<AtomicBool>,
    deadline: Instant,
) -> io::Result<(std::fs::File, PipeStream)> {
    loop {
        if Instant::now() >= deadline || stop.load(Ordering::Acquire) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match open_relay_client(&options.path, options.owner) {
            Ok(file) => {
                let stream = PipeStream::from_raw(file.as_raw_handle() as u64, stop, cancel);
                stream.set_deadline(deadline);
                return Ok((file, stream));
            }
            Err(error) if error.raw_os_error() == Some(231) => {
                std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
            }
            Err(error) => return Err(error),
        }
    }
}

fn forward(
    options: &HelperOptions,
    client: TcpStream,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    activity: Arc<Mutex<Instant>>,
) -> io::Result<()> {
    let (_file, pipe) = pipe_stream(options, &stop, &cancel, options.expires)?;
    relay_pair(
        StreamBox::Tcp(client.try_clone()?),
        StreamBox::Tcp(client),
        StreamBox::Pipe(PipeStream::shared(&pipe)),
        StreamBox::Pipe(pipe),
        stop,
        cancel,
        &Mutex::new(EgressCounters::default()),
        activity,
        0,
        Arc::new(SystemClock),
    );
    Ok(())
}

struct Forwarder {
    task: std::thread::JoinHandle<()>,
    cancel: Arc<AtomicBool>,
    activity: Arc<Mutex<Instant>>,
}

pub(super) fn serve(options: HelperOptions) -> io::Result<()> {
    if !restricted_child() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let launch_end = options.expires.min(Instant::now() + READINESS_TIMEOUT);
    {
        let (_file, mut pipe) = pipe_stream(&options, &stop, &cancel, launch_end)?;
        pipe.write_all(PROBE)?;
        let mut reply = [0; DENIED.len()];
        pipe.read_exact(&mut reply)?;
        if reply != DENIED {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let control =
        TcpStream::connect_timeout(&addr, launch_end.saturating_duration_since(Instant::now()))?;
    let (_accepted, _) = listener.accept()?;
    drop(control);
    let owner_stop = Arc::clone(&stop);
    std::thread::Builder::new().spawn(move || {
        let _ = io::stdin().lock().read(&mut [0]);
        owner_stop.store(true, Ordering::Release);
    })?;
    if Instant::now() >= launch_end || stop.load(Ordering::Acquire) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    send_ready(addr.port())?;
    let options = Arc::new(options);
    let mut live = Vec::<Forwarder>::new();
    let result = loop {
        let now = Instant::now();
        live.retain(|forwarder| {
            if forwarder.task.is_finished() {
                return false;
            }
            if forwarder.activity.lock().map_or(true, |at| {
                now.saturating_duration_since(*at) >= IDLE_TIMEOUT
            }) {
                forwarder.cancel.store(true, Ordering::Release);
            }
            true
        });
        if now >= options.expires || stop.load(Ordering::Acquire) {
            break Ok(());
        }
        match listener.accept() {
            Ok((client, peer)) if peer.ip().is_loopback() && live.len() < MAX_FORWARDERS => {
                let opt = Arc::clone(&options);
                let stop = Arc::clone(&stop);
                let cancel = Arc::new(AtomicBool::new(false));
                let activity = Arc::new(Mutex::new(now));
                let child_cancel = Arc::clone(&cancel);
                let child_activity = Arc::clone(&activity);
                let task = std::thread::Builder::new().spawn(move || {
                    lower_thread_priority();
                    let _ = forward(&opt, client, stop, child_cancel, child_activity);
                });
                match task {
                    Ok(task) => live.push(Forwarder {
                        task,
                        cancel,
                        activity,
                    }),
                    Err(error) => break Err(error),
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(POLL.min(options.expires.saturating_duration_since(now)));
            }
            Err(error) => break Err(error),
        }
    };
    stop.store(true, Ordering::Release);
    result
}

pub(super) struct RelayLife {
    child: win_process::OwnedProcessHandle,
    control: Option<std::fs::File>,
    endpoint: Option<WinEgress>,
    stop_unconfirmed: bool,
}

impl RelayLife {
    pub(super) fn ready(&self) -> bool {
        self.control.is_some() && win_process::owned_process_running(&self.child)
    }

    pub(super) fn close(&mut self, deadline: Instant) -> Result<(), WeftonError> {
        self.control = None;
        if win_process::wait_process_bounded(&self.child, deadline).is_err() {
            return Err(failed("relay_child_unconfirmed"));
        }
        if let Some(endpoint) = self.endpoint.take() {
            self.stop_unconfirmed = endpoint.stop_before(deadline).is_err();
        }
        if self.stop_unconfirmed {
            Err(failed("relay_endpoint_unconfirmed"))
        } else {
            Ok(())
        }
    }
}

impl Drop for RelayLife {
    fn drop(&mut self) {
        self.control = None;
        if let Some(endpoint) = &self.endpoint {
            endpoint.shutdown_now();
        }
    }
}

fn failed(stage: &str) -> WeftonError {
    relay_fail(
        stage,
        "Checked Windows relay unavailable / 已檢查的 Windows 轉送無法使用",
    )
}

pub(super) fn start(
    request: &RelayStartRequest<'_>,
    authority: &RelayAuthority<'_>,
) -> Result<WindowsRelay, WeftonError> {
    let launch_end = request.deadline.min(Instant::now() + READINESS_TIMEOUT);
    let sampled = Instant::now();
    if sampled >= launch_end
        || authority.endpoint.appcontainer_sid != request.sid
        || !authority.cwd.is_absolute()
    {
        return Err(failed("relay_binding_invalid"));
    }
    let duration = authority.turn_end.saturating_duration_since(sampled);
    let turn_utc = SystemTime::now()
        .checked_add(duration)
        .ok_or_else(|| failed("relay_deadline"))?;
    let turn_ms = turn_utc
        .duration_since(UNIX_EPOCH)
        .map_err(|_| failed("relay_deadline"))?
        .as_millis()
        .to_string();
    let mut spec = authority.endpoint.clone();
    spec.deadline.remaining_ms = duration.as_millis() as u64;
    spec.deadline.absolute_not_after_utc = Some(turn_utc);
    let (endpoint, path) = WinEgress::start_before(spec, launch_end, authority.turn_end)
        .map_err(|_| failed("relay_host_endpoint"))?;
    let attempt = (|| {
        let id = path
            .strip_prefix(PIPE_NAMESPACE_PREFIX)
            .ok_or_else(|| failed("relay_binding_invalid"))?;
        let remaining = launch_end.saturating_duration_since(Instant::now());
        if remaining.as_millis() == 0 {
            return Err(failed("readiness_timeout"));
        }
        let spawn = ProcessSpawnRequest {
            command: request
                .helper_exe
                .to_str()
                .ok_or_else(|| failed("relay_binding_invalid"))?
                .to_owned(),
            argv: vec![
                INTERNAL_FLAG.into(),
                "--pipe-id".into(),
                id.into(),
                "--space".into(),
                request.space.into(),
                "--owner-pid".into(),
                std::process::id().to_string(),
                "--not-after-utc-ms".into(),
                turn_ms,
            ],
            cwd: authority.cwd.to_owned(),
            environment: request.env.clone(),
            controls: SpawnControls::none(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                remaining_ms: remaining.as_millis() as u64,
                absolute_not_after_utc: SystemTime::now().checked_add(remaining),
                ..authority.endpoint.deadline.clone()
            },
        };
        let suspended = win_process::spawn_in_job_suspended_checked_appcontainer(
            request.job,
            &spawn,
            request.sid,
            Some(authority.helper_image),
        )
        .map_err(|_| failed("relay_child_spawn"))?;
        if Instant::now() >= launch_end {
            return Err(failed("readiness_timeout"));
        }
        let child = suspended
            .resume()
            .map_err(|_| failed("relay_child_spawn"))?;
        let control = child.take_stdin().ok_or_else(|| failed("relay_stdio"))?;
        let output = child.take_stdout().ok_or_else(|| failed("relay_stdio"))?;
        let port = read_readiness(output, launch_end)?;
        if Instant::now() >= launch_end || !win_process::owned_process_running(&child) {
            return Err(failed("relay_child_unconfirmed"));
        }
        Ok((id.to_owned(), port, child, control))
    })();
    match attempt {
        Ok((pipe_id, port, child, control)) => Ok(WindowsRelay {
            port,
            pipe_id,
            space: request.space.into(),
            life: Some(RelayLife {
                child,
                control: Some(control),
                endpoint: Some(endpoint),
                stop_unconfirmed: false,
            }),
        }),
        Err(error) => {
            if endpoint.stop_before(launch_end).is_err() {
                return Err(failed("relay_endpoint_unconfirmed"));
            }
            Err(error)
        }
    }
}
