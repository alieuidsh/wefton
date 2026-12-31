//! The worker channel on Windows. A worker or engineer launch gets one named pipe for its turn
//! that only the owner, SYSTEM and the agent's own identity can open (the agent may read and
//! write it, never create another instance of it), and a turn token bound to the agent, role
//! and run. A request carries the token and worker command words only (task show or report,
//! project memory, context show); anything else is refused with `worker_token_scope`. The host
//! runs an admitted request for the token's agent. When the launch closes, the token is dead
//! and the pipe is gone.

use crate::turn_token::{PIPE_ENV, TOKEN_ENV, TurnBinding, TurnGrant};
use crate::worker_cli_wire as wire;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_mxc_retained::WorkerChannelLease;
use wefton_process::win_process::JobObject;

/// The environment entry that names the wefton executable the agent reaches the channel with.
pub const CLI_ENV: &str = "WEFTON_CLI";

/// Every worker channel name starts with this.
pub const PIPE_PREFIX: &str = r"\\.\pipe\wefton-worker-";

/// What the agent may do on its pipe: read and write data, attributes and extended attributes,
/// read the descriptor and wait on it. Not "create instance" (0x4), so it cannot serve the name.
const CLIENT_RIGHTS: u32 = 0x0012_019b;

const OK: u8 = 0;
const REFUSED: u8 = 1;

/// One request: the turn token and the command words.
#[derive(serde::Serialize, serde::Deserialize)]
struct WorkerRequest {
    token: String,
    args: Vec<String>,
}

/// The answer to one request.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// The command's output.
    Output(Vec<u8>),
    /// One refusal line (reason first, then English and Traditional Chinese).
    Refused(String),
}

/// Runs one admitted request for a binding; `Err` carries the refusal line.
pub type Handler = dyn Fn(&TurnBinding, &[String]) -> Result<Vec<u8>, String> + Send + Sync;

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: wire::UNAVAILABLE.into(),
        details: [("reason".to_owned(), JsonValue::String(reason.to_owned()))].into(),
    }
}

/// The worker channel for a worker or engineer launch, or `None` for other roles. Only
/// processes of `job` (the launch's own job) may use it.
pub fn open(
    request: &BackendSpawnRequest,
    agent_sid: &str,
    job: &JobObject,
) -> Result<Option<WorkerChannelLease>, WeftonError> {
    if !wefton_isolation_backends::launch_table::endpoint_for(
        wefton_isolation_backends::launch_table::LaunchPath::WinAgent,
        &request.policy.role,
    ) {
        return Ok(None);
    }
    let unavailable = || refused("worker_task_unavailable");
    let project = request
        .scope
        .project_id
        .clone()
        .filter(|project| *project == request.work.project_id && wire::valid_id(project))
        .ok_or_else(unavailable)?;
    let root = request.scope.data_dir_identity.clone();
    if !wire::valid_id(&request.work.agent_id)
        || root.chars().any(char::is_control)
        || !Path::new(&root).is_absolute()
    {
        return Err(unavailable());
    }
    let executable = std::env::current_exe().map_err(|_| unavailable())?;
    let shown = wefton_isolation_backends::win_mxc_plan::strip_verbatim_prefix(
        executable.to_str().ok_or_else(unavailable)?,
    );
    let folder = Path::new(&shown)
        .parent()
        .and_then(Path::to_str)
        .ok_or_else(unavailable)?
        .to_owned();
    let members = wefton_process::win_process::duplicate_job(job).map_err(|_| unavailable())?;
    let binding = TurnBinding {
        agent: request.work.agent_id.clone(),
        role: request.policy.role.clone(),
        run: request.work.run_id.clone(),
    };
    // The helper's way back: it proves it was started by this server by
    // presenting its nonce from the process id the server spawned. Only the
    // owner and SYSTEM may open it; the agent never sees its name.
    let suffix: [u8; 16] = rand::random();
    let callback_name: String = std::iter::once(PIPE_PREFIX.to_owned())
        .chain(suffix.iter().map(|byte| format!("{byte:02x}")))
        .collect();
    let callback = CallbackSetup {
        name: callback_name,
        table: CallbackTable::default(),
    };
    let spawned = callback.clone();
    let handler: Arc<Handler> = Arc::new(move |binding: &TurnBinding, args: &[String]| {
        host_dispatch(&executable, &root, &project, binding, args, &spawned)
    });
    let mut lease = start(agent_sid, binding, handler, Some(members), Some(callback))?;
    lease.env.push((CLI_ENV.to_owned(), shown));
    lease.path_dirs.push(folder);
    Ok(Some(lease))
}

/// One helper the server started: the nonce it must present on the callback pipe, the
/// process id it must connect from, and the admitted request the server runs for it.
/// Single-use: the first verified callback consumes it.
pub struct CallbackRecord {
    pid: Option<u32>,
    binding: TurnBinding,
    args: Vec<String>,
    root: String,
    project: String,
}

/// The live helper nonces of one channel, shared by the guest server that spawns helpers
/// and the callback server that verifies them.
pub type CallbackTable = Arc<std::sync::Mutex<std::collections::HashMap<String, CallbackRecord>>>;

/// The callback pipe of one channel: its name plus its live nonces. Built by `open`;
/// `None` serves guest requests with a test handler and no helper callbacks.
#[derive(Clone)]
pub struct CallbackSetup {
    name: String,
    table: CallbackTable,
}

/// Mints the token, creates the pipe as its first and only instance (a name someone already
/// serves is refused with `worker_channel_squatted`) and serves it until the lease drops. With
/// `members`, a client that is not a process of that job gets a refusal and nothing runs.
/// With `callback`, a second pipe serves the spawned helpers' callbacks until the lease drops.
pub fn start(
    agent_sid: &str,
    binding: TurnBinding,
    handler: Arc<Handler>,
    members: Option<JobObject>,
    callback: Option<CallbackSetup>,
) -> Result<WorkerChannelLease, WeftonError> {
    let suffix: [u8; 16] = rand::random();
    let name: String = std::iter::once(PIPE_PREFIX.to_owned())
        .chain(suffix.iter().map(|byte| format!("{byte:02x}")))
        .collect();
    let pipe = create_pipe(&name, agent_sid)?;
    let (token, grant) = TurnGrant::mint(binding);
    let grant = Arc::new(grant);
    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let grant = grant.clone();
        let shutdown = shutdown.clone();
        std::thread::Builder::new()
            .name("worker-channel".into())
            .spawn(move || serve(&pipe, &grant, &shutdown, handler.as_ref(), members.as_ref()))
            .map_err(|_| refused("worker_task_unavailable"))?;
    }
    let callback_name = if let Some(setup) = callback {
        let callback_pipe = create_owner_pipe(&setup.name)?;
        let table = setup.table.clone();
        let shutdown = shutdown.clone();
        std::thread::Builder::new()
            .name("worker-channel-callback".into())
            .spawn(move || serve_callback(&callback_pipe, &table, &shutdown))
            .map_err(|_| refused("worker_task_unavailable"))?;
        Some(setup.name)
    } else {
        None
    };
    Ok(WorkerChannelLease {
        env: vec![
            (PIPE_ENV.to_owned(), name.clone()),
            (TOKEN_ENV.to_owned(), token),
        ],
        path_dirs: Vec::new(),
        guard: Box::new(Channel {
            name,
            callback_name,
            grant,
            shutdown,
        }),
    })
}

/// Held by the launch; dropping it ends the turn's token and stops the pipes.
struct Channel {
    name: String,
    callback_name: Option<String>,
    grant: Arc<TurnGrant>,
    shutdown: Arc<AtomicBool>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.grant.end();
        self.shutdown.store(true, Ordering::SeqCst);
        // Wake a server that waits for a client. A server busy with a client stops when that
        // client goes, and every client of the space goes when the space closes.
        for name in std::iter::once(&self.name).chain(self.callback_name.iter()) {
            for _ in 0..25 {
                if std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(name)
                    .is_ok()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// The SID of the user this process runs as, as text.
#[allow(unsafe_code)]
fn owner_sid() -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PWSTR;
    let mut token = HANDLE::default();
    // SAFETY: the pseudo handle needs no close; `token` is closed below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
    let mut bytes = vec![0u8; 512];
    let mut needed = 0u32;
    // SAFETY: the buffer and its length match; it is read only after the call succeeds.
    let queried = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(bytes.as_mut_ptr().cast::<std::ffi::c_void>()),
            bytes.len() as u32,
            &mut needed,
        )
    };
    let text = queried.ok().and_then(|()| {
        // SAFETY: the call filled a TOKEN_USER whose SID points into `bytes`, alive here.
        let user = unsafe { &*bytes.as_ptr().cast::<TOKEN_USER>() };
        let mut out = PWSTR::null();
        // SAFETY: the SID is valid; the string is freed with LocalFree after it is copied.
        unsafe { ConvertSidToStringSidW(user.User.Sid, &mut out) }.ok()?;
        // SAFETY: `out` is a NUL-terminated string from the call above.
        let text = unsafe { out.to_string() }.ok();
        // SAFETY: allocated by ConvertSidToStringSidW.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out.0.cast::<std::ffi::c_void>())));
        }
        text
    });
    // SAFETY: opened above.
    unsafe {
        let _ = CloseHandle(token);
    }
    text
}

fn valid_sid(text: &str) -> bool {
    text.len() <= 184
        && text.strip_prefix("S-1-").is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        })
}

/// The callback pipe of one channel: the owner and SYSTEM only. The agent is not
/// named, so even holding the name it cannot open it.
fn create_owner_pipe(name: &str) -> Result<File, WeftonError> {
    create_pipe_inner(name, None)
}

#[allow(unsafe_code)]
fn create_pipe(name: &str, agent_sid: &str) -> Result<File, WeftonError> {
    if !valid_sid(agent_sid) {
        return Err(refused("worker_task_unavailable"));
    }
    create_pipe_inner(name, Some(agent_sid))
}

#[allow(unsafe_code)]
fn create_pipe_inner(name: &str, agent_sid: Option<&str>) -> Result<File, WeftonError> {
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::core::PCWSTR;
    if !name.starts_with(PIPE_PREFIX) {
        return Err(refused("worker_task_unavailable"));
    }
    let owner = owner_sid()
        .filter(|owner| valid_sid(owner))
        .ok_or_else(|| refused("worker_task_unavailable"))?;
    // Owner and SYSTEM full; the agent read and write only; labelled low so the agent's
    // low-integrity token may write to it. The owner is named, not OWNER RIGHTS: an agent's
    // restricted token does not list the owner, so it is not the owner in either access pass
    // and an OWNER RIGHTS entry would leave its first pass with nothing (measured: every
    // agent was refused). With the owner named, the agent's access is the agent entry only.
    let agent = agent_sid
        .map(|sid| format!("(A;;0x{CLIENT_RIGHTS:x};;;{sid})"))
        .unwrap_or_default();
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;SY)(A;;GA;;;{owner}){agent}S:(ML;;NW;;;LW)")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the text is terminated; the descriptor is freed below.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(|_| refused("worker_task_unavailable"))?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: the name is terminated and the attributes outlive the call.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            Some(&attributes as *const SECURITY_ATTRIBUTES),
        )
    };
    // SAFETY: the descriptor came from the conversion above and is no longer used.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
    }
    if handle.is_invalid() {
        return Err(refused("worker_channel_squatted"));
    }
    // SAFETY: the handle is a fresh pipe instance this function owns from here on.
    Ok(unsafe { File::from_raw_handle(handle.0) })
}

#[allow(unsafe_code)]
fn serve(
    pipe: &File,
    grant: &TurnGrant,
    shutdown: &AtomicBool,
    handler: &Handler,
    members: Option<&JobObject>,
) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE};
    use windows::Win32::Storage::FileSystem::FlushFileBuffers;
    use windows::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};
    let handle = HANDLE(pipe.as_raw_handle());
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: the pipe handle stays open for the whole loop.
        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let connected = match connected {
            Ok(()) => true,
            Err(error) => {
                error.code() == windows::core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0)
            }
        };
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        if connected {
            answer(pipe, grant, handler, members);
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: as above; the client's end is closed after its reply.
        unsafe {
            let _ = FlushFileBuffers(handle);
            let _ = DisconnectNamedPipe(handle);
        }
    }
}

/// The process id of the pipe's connected client.
#[allow(unsafe_code)]
fn client_pid(pipe: &File) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;
    let mut pid = 0u32;
    // SAFETY: the pipe handle is open and `pid` is a valid out-pointer.
    unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut pid) }.ok()?;
    (pid != 0).then_some(pid)
}

fn answer(pipe: &File, grant: &TurnGrant, handler: &Handler, members: Option<&JobObject>) {
    let mut stream = pipe;
    // Only a process of the turn's own job may use its token: anything else learns nothing.
    if let Some(job) = members
        && !client_pid(pipe)
            .is_some_and(|pid| job.member_pids().is_ok_and(|pids| pids.contains(&pid)))
    {
        let refusal: Vec<u8> = std::iter::once(REFUSED)
            .chain(wire::REFUSED.bytes())
            .collect();
        let _ = wire::write_frame(&mut stream, &refusal);
        return;
    }
    let Ok(frame) = wire::read_frame(&mut stream, wire::MAX_REQUEST + 256) else {
        return;
    };
    let Ok(request) = serde_json::from_slice::<WorkerRequest>(&frame) else {
        return;
    };
    let reply = match grant.check(&request.token) {
        Err(reason) => Err(wire::token_refusal(reason).to_owned()),
        // This pipe carries the session commands only.
        Ok(_)
            if !wire::valid_request(&request.args)
                || !matches!(
                    request.args.first().map(String::as_str),
                    Some("task" | "project" | "context")
                ) =>
        {
            Err(format!(
                "{} {}",
                wire::token_refusal("worker_token_scope"),
                wire::request_refusal(&request.args).trim_end()
            ))
        }
        Ok(binding) => handler(binding, &request.args),
    };
    let bytes = match reply {
        Ok(mut output) => {
            output.insert(0, OK);
            output
        }
        Err(line) => std::iter::once(REFUSED).chain(line.into_bytes()).collect(),
    };
    let _ = wire::write_frame(&mut stream, &bytes);
}

#[allow(unsafe_code)]
fn serve_callback(pipe: &File, table: &CallbackTable, shutdown: &AtomicBool) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, HANDLE};
    use windows::Win32::Storage::FileSystem::FlushFileBuffers;
    use windows::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};
    let handle = HANDLE(pipe.as_raw_handle());
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: the pipe handle stays open for the whole loop.
        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let connected = match connected {
            Ok(()) => true,
            Err(error) => {
                error.code() == windows::core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0)
            }
        };
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        if connected {
            answer_callback(pipe, table);
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
        // SAFETY: as above; the client's end is closed after its reply.
        unsafe {
            let _ = FlushFileBuffers(handle);
            let _ = DisconnectNamedPipe(handle);
        }
    }
}

/// Runs the recorded request for a helper that proves its spawn: the nonce
/// the server minted for it, presented from the process id the server
/// spawned. Anything else learns nothing and runs nothing. A wrong process
/// id does not consume the nonce, so a probe cannot deny the helper.
fn answer_callback(pipe: &File, table: &CallbackTable) {
    let mut stream = pipe;
    let pid = client_pid(pipe);
    let nonce = wire::read_frame(&mut stream, 256)
        .ok()
        .and_then(|frame| String::from_utf8(frame).ok())
        .filter(|nonce| nonce.len() == wire::NONCE_BYTES * 2);
    let (Some(pid), Some(nonce)) = (pid, nonce) else {
        let _ = wire::write_frame(&mut stream, &[wire::CALLBACK_REFUSED]);
        return;
    };
    // The helper may connect before the spawner records its process id;
    // that window is one lock past the spawn.
    let pid_deadline = std::time::Instant::now() + Duration::from_secs(5);
    let admitted = loop {
        let found = table.lock().ok().and_then(|held| {
            held.get(&nonce)
                .map(|pending| (pending.pid, pending.pid == Some(pid)))
        });
        match found {
            Some((None, _)) if std::time::Instant::now() < pid_deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Some((Some(_), true)) => {
                break table.lock().ok().and_then(|mut held| held.remove(&nonce));
            }
            _ => break None,
        }
    };
    let reply = match admitted {
        Some(admitted) => {
            let scope = crate::worker_serve::WorkerScope {
                root: admitted.root,
                turn: wefton_sessions::turn_decision::turn_key(
                    &admitted.project,
                    &admitted.binding.run,
                ),
                project: admitted.project,
                agent: admitted.binding.agent,
                role: admitted.binding.role,
                task: String::new(),
            };
            let (ran, bytes) = crate::worker_serve::serve_admitted_request(&scope, &admitted.args);
            let mut reply = Vec::with_capacity(bytes.len() + 1);
            reply.push(if ran {
                wire::CALLBACK_OK
            } else {
                wire::CALLBACK_REFUSED
            });
            reply.extend(bytes);
            reply
        }
        None => vec![wire::CALLBACK_REFUSED],
    };
    let _ = wire::write_frame(&mut stream, &reply);
}

/// Runs one admitted request on the host for the binding's agent, as the Linux channel does.
fn host_dispatch(
    executable: &Path,
    root: &str,
    project: &str,
    binding: &TurnBinding,
    args: &[String],
    callback: &CallbackSetup,
) -> Result<Vec<u8>, String> {
    use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, spawn_bounded};
    let refused = || wire::request_refusal(args);
    // The helper proves it was started here: a fresh nonce on its stdin
    // (no process listing shows it) plus the callback pipe in its
    // environment. The server runs the admitted request itself for the
    // recorded binding; the helper's own words attribute nothing.
    let nonce = wire::mint_nonce();
    let mut stdin = Vec::new();
    wire::write_frame(&mut stdin, nonce.as_bytes()).map_err(|_| refused())?;
    callback.table.lock().map_err(|_| refused())?.insert(
        nonce.clone(),
        CallbackRecord {
            pid: None,
            binding: binding.clone(),
            args: args.to_vec(),
            root: root.to_owned(),
            project: project.to_owned(),
        },
    );
    // The host process runs as the owner: the owner's own profile variables, nothing else.
    let mut env: std::collections::BTreeMap<String, String> = [
        "SystemRoot",
        "SystemDrive",
        "windir",
        "PATH",
        "PATHEXT",
        "USERPROFILE",
        "USERNAME",
        "USERDOMAIN",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramData",
        "TEMP",
        "TMP",
    ]
    .into_iter()
    .filter_map(|name| {
        std::env::var(name)
            .ok()
            .map(|value| (name.to_owned(), value))
    })
    .collect();
    env.insert(wire::CALLBACK_ENV.to_owned(), callback.name.clone());
    let output_cap = wire::response_limit(args);
    let child = spawn_bounded(BoundedSpec {
        program: executable.to_string_lossy().into_owned(),
        args: vec![
            wire::HOST_FLAG.into(),
            root.into(),
            project.into(),
            binding.agent.clone(),
            // The role the host recorded for this turn.
            binding.role.clone(),
        ],
        env,
        cwd: PathBuf::from(root),
        stdin: BoundedStdin::Bytes(stdin),
        timeout: Duration::from_secs(300),
        cleanup: Duration::from_secs(2),
        max_output: output_cap,
        stdout_cap: output_cap,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    let child = match child {
        Ok(child) => child,
        Err(_) => {
            let _ = callback.table.lock().map(|mut table| table.remove(&nonce));
            return Err(refused());
        }
    };
    if let Ok(mut table) = callback.table.lock()
        && let Some(pending) = table.get_mut(&nonce)
    {
        pending.pid = child.id();
    }
    let result = child.wait();
    let _ = callback.table.lock().map(|mut table| table.remove(&nonce));
    if result.stdout.starts_with(wire::REFUSED_PREFIX) {
        return Err(String::from_utf8_lossy(&result.stdout)
            .trim_end()
            .to_owned());
    }
    if result.exit_code() == Some(0)
        && !result.timed_out
        && !result.output_overflow
        && result.cleanup == BoundedCleanup::VerifiedDead
    {
        Ok(result.stdout)
    } else {
        Err(refused())
    }
}

const BUSY_WAIT: Duration = Duration::from_secs(30);

/// Opens one end of a worker channel pipe, waiting while it is busy. The host
/// helper uses it for the callback pipe the server named in its environment.
pub fn open_channel(pipe: &str) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_PIPE_BUSY: i32 = 231;
    let deadline = std::time::Instant::now() + BUSY_WAIT;
    loop {
        match std::fs::OpenOptions::new()
            .access_mode(CLIENT_RIGHTS)
            .open(pipe)
        {
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

/// Sends one request over a worker channel and returns the reply.
pub fn request(pipe: &str, token: &str, args: &[String]) -> std::io::Result<Reply> {
    if !pipe.starts_with(PIPE_PREFIX) || pipe.len() > PIPE_PREFIX.len() + 64 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let bytes = serde_json::to_vec(&WorkerRequest {
        token: token.to_owned(),
        args: args.to_vec(),
    })?;
    if bytes.len() > wire::MAX_REQUEST + 256 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut file = open_channel(pipe)?;
    wire::write_frame(&mut file, &bytes)?;
    let reply = wire::read_frame(&mut file, wire::response_limit(args) + 1)?;
    match reply.split_first() {
        Some((&OK, output)) => Ok(Reply::Output(output.to_vec())),
        Some((&REFUSED, line)) => Ok(Reply::Refused(String::from_utf8_lossy(line).into_owned())),
        _ => Err(std::io::ErrorKind::InvalidData.into()),
    }
}

/// Inside a space: send this command over the worker channel the environment names. `None`
/// when the environment names no channel.
pub fn forward_from_env(args: &[String]) -> Option<std::process::ExitCode> {
    let pipe = std::env::var(PIPE_ENV).ok()?;
    let token = std::env::var(TOKEN_ENV).ok()?;
    if args.first().is_some_and(|word| word == "outline") {
        let json = args.iter().any(|word| word == "--json");
        let mut out = crate::agent_output::stdout(crate::agent_output::text_reply(args));
        let result =
            crate::agent_facade::send_retrieval("outline", args, json, &mut out, |words| {
                match request(&pipe, &token, words)? {
                    Reply::Output(bytes) => Ok(bytes),
                    Reply::Refused(_) => Err(std::io::ErrorKind::PermissionDenied.into()),
                }
            });
        return Some(match result {
            Ok(exit) => std::process::ExitCode::from(wefton_cli::cli_output::exit_code(exit) as u8),
            Err(error) => {
                wefton_foundation::eprintln_clean!("{}", error.message);
                std::process::ExitCode::FAILURE
            }
        });
    }
    Some(match request(&pipe, &token, args) {
        Ok(Reply::Output(output)) if crate::agent_output::write_reply(args, &output).is_ok() => {
            std::process::ExitCode::SUCCESS
        }
        Ok(Reply::Output(_)) => std::process::ExitCode::FAILURE,
        Ok(Reply::Refused(line)) => {
            wefton_foundation::eprintln_clean!("{line}");
            std::process::ExitCode::FAILURE
        }
        Err(_) => {
            wefton_foundation::eprintln_clean!("{}", wire::UNAVAILABLE);
            std::process::ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own_sid() -> String {
        let dir = std::env::temp_dir();
        let user = wefton_host_state::platform_scope::platform_scope(&dir)
            .expect("own identity")
            .user_identity;
        user.strip_prefix("sid:").expect("sid").to_owned()
    }

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn env_of<'a>(lease: &'a WorkerChannelLease, name: &str) -> &'a str {
        lease
            .env
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .expect("channel environment")
    }

    /// The channel answers worker commands for its own token only: another token is
    /// `worker_token_invalid`, a leader command is `worker_token_scope` and never reaches the
    /// host, and once the lease drops the pipe is gone.
    #[test]
    fn the_channel_admits_worker_commands_for_its_own_token_only() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Vec<String>>::new()));
        let handler: Arc<Handler> = {
            let seen = seen.clone();
            Arc::new(move |binding: &TurnBinding, args: &[String]| {
                seen.lock().unwrap().push(args.to_vec());
                Ok(format!("ran for {}", binding.agent).into_bytes())
            })
        };
        let binding = TurnBinding {
            agent: "agent-a".into(),
            role: "worker".into(),
            run: "run-1".into(),
        };
        let lease =
            start(&own_sid(), binding.clone(), handler.clone(), None, None).expect("channel");
        let pipe = env_of(&lease, PIPE_ENV).to_owned();
        let token = env_of(&lease, TOKEN_ENV).to_owned();
        assert!(pipe.starts_with(PIPE_PREFIX), "{pipe}");

        let worker = words(&["task", "show", "task-1"]);
        assert_eq!(
            request(&pipe, &token, &worker).unwrap(),
            Reply::Output(b"ran for agent-a".to_vec())
        );
        let (other, _) = TurnGrant::mint(TurnBinding {
            agent: "agent-b".into(),
            role: "worker".into(),
            run: "run-1".into(),
        });
        let Reply::Refused(line) = request(&pipe, &other, &worker).unwrap() else {
            panic!("another token must be refused");
        };
        assert!(line.starts_with("worker_token_invalid"), "{line}");
        for leader in [
            &["leader", "acquire"][..],
            &["agent", "spawn", "x"][..],
            &["task", "close", "task-1"][..],
        ] {
            let Reply::Refused(line) = request(&pipe, &token, &words(leader)).unwrap() else {
                panic!("a leader command must be refused: {leader:?}");
            };
            assert!(line.starts_with("worker_token_scope"), "{line}");
            assert!(line.lines().count() == 1 && line.contains(" / "), "{line}");
        }
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            std::slice::from_ref(&worker)
        );

        // A second server for the same name is refused: the first instance owns it.
        assert!(create_pipe(&pipe, &own_sid()).is_err());

        drop(lease);
        assert!(
            request(&pipe, &token, &worker).is_err(),
            "the pipe outlived its turn"
        );
        assert_eq!(seen.lock().unwrap().len(), 1);

        // Bound to a job, the channel refuses a client outside it, even with the right token.
        let job = wefton_process::win_process::create_job().expect("job");
        let members = wefton_process::win_process::duplicate_job(&job).expect("duplicate");
        let lease = start(&own_sid(), binding, handler, Some(members), None).expect("channel");
        let pipe = env_of(&lease, PIPE_ENV).to_owned();
        let token = env_of(&lease, TOKEN_ENV).to_owned();
        let Reply::Refused(line) = request(&pipe, &token, &worker).unwrap() else {
            panic!("a client outside the job must be refused");
        };
        assert!(line.starts_with("worker_task_refused"), "{line}");
        assert_eq!(seen.lock().unwrap().len(), 1, "nothing ran");
        drop(lease);
        drop(job);
    }

    /// Runs `f` on this thread under a restricted token of this user whose restricting SIDs
    /// are `agent` and the well-known three of every agent token.
    #[allow(unsafe_code)]
    fn as_agent<R>(agent: &str, f: impl FnOnce() -> R) -> R {
        use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
        use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
        use windows::Win32::Security::{
            CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, ImpersonateLoggedOnUser, PSID,
            RevertToSelf, SID_AND_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_QUERY,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        use windows::core::PCWSTR;
        let texts = [agent, "S-1-5-12", "S-1-5-32-545", "S-1-1-0"];
        let mut sids = Vec::new();
        for text in texts {
            let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            let mut sid = PSID::default();
            // SAFETY: `wide` is NUL-terminated; the SID is freed below.
            unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut sid) }.expect("sid");
            sids.push(sid);
        }
        let list: Vec<SID_AND_ATTRIBUTES> = sids
            .iter()
            .map(|sid| SID_AND_ATTRIBUTES {
                Sid: *sid,
                Attributes: 0,
            })
            .collect();
        let mut base = HANDLE::default();
        let mut restricted = HANDLE::default();
        // SAFETY: handles and SIDs are live for the calls and closed or freed afterwards.
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY,
                &mut base,
            )
            .expect("own token");
            CreateRestrictedToken(
                base,
                DISABLE_MAX_PRIVILEGE,
                None,
                None,
                Some(&list),
                &mut restricted,
            )
            .expect("restricted token");
            ImpersonateLoggedOnUser(restricted).expect("impersonate");
        }
        let result = f();
        // SAFETY: as above; the thread returns to its own token before anything else runs.
        unsafe {
            RevertToSelf().expect("revert");
            let _ = CloseHandle(restricted);
            let _ = CloseHandle(base);
            for sid in sids {
                let _ = LocalFree(Some(HLOCAL(sid.0)));
            }
        }
        result
    }

    /// Agent B cannot open agent A's channel at all (the pipe's access list names the owner,
    /// SYSTEM and agent A only), even holding A's token; agent A's token opens it and runs a
    /// worker command for A.
    #[test]
    fn another_agent_cannot_open_the_channel() {
        let agent_a = "S-1-5-21-424243-424243-7100-100001";
        let agent_b = "S-1-5-21-424243-424243-7100-100002";
        let handler: Arc<Handler> = Arc::new(|binding: &TurnBinding, _args: &[String]| {
            Ok(format!("ran for {}", binding.agent).into_bytes())
        });
        let binding = TurnBinding {
            agent: "agent-a".into(),
            role: "worker".into(),
            run: "run-1".into(),
        };
        let lease = start(agent_a, binding, handler, None, None).expect("channel");
        let pipe = env_of(&lease, PIPE_ENV).to_owned();
        let token = env_of(&lease, TOKEN_ENV).to_owned();
        let worker = words(&["task", "show", "task-1"]);
        let Err(error) = as_agent(agent_b, || request(&pipe, &token, &worker)) else {
            panic!("another agent must not open the channel");
        };
        assert_eq!(error.raw_os_error(), Some(5), "{error}");
        assert_eq!(
            as_agent(agent_a, || request(&pipe, &token, &worker)).expect("own channel"),
            Reply::Output(b"ran for agent-a".to_vec())
        );
        drop(lease);
    }
}
