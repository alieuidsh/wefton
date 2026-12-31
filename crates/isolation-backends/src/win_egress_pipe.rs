#[cfg(windows)]
use super::engine::{
    EgressClock, StreamBox, SystemClock, decide_connect, forward_prefix, lock,
    lower_thread_priority, relay_pair,
};
#[cfg(windows)]
use super::owner::{TunnelRecord, WinEgress, complete_tunnel};
#[cfg(windows)]
use super::{
    LOCAL_PIPE_WINDOW, MAX_HEAD_BYTES, MAX_TUNNELS, appcontainer_sid_len, invalid_input,
    is_local_pipe_name,
};
#[cfg(windows)]
use std::io::{Read, Write};
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::time::{Duration, Instant};
#[cfg(windows)]
use wefton_foundation::core_error::WeftonError;

#[cfg(windows)]
pub struct PipeStream {
    raw: u64,
    shutdown: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    deadline: Arc<Mutex<Option<Instant>>>,
    clock: Arc<dyn EgressClock>,
}

#[cfg(windows)]
impl PipeStream {
    pub(super) fn from_raw(raw: u64, shutdown: &Arc<AtomicBool>, cancel: &Arc<AtomicBool>) -> Self {
        PipeStream {
            raw,
            shutdown: Arc::clone(shutdown),
            cancel: Arc::clone(cancel),
            deadline: Arc::new(Mutex::new(None)),
            clock: Arc::new(SystemClock),
        }
    }

    pub(super) fn shared(other: &PipeStream) -> Self {
        PipeStream {
            raw: other.raw,
            shutdown: Arc::clone(&other.shutdown),
            cancel: Arc::clone(&other.cancel),
            deadline: Arc::clone(&other.deadline),
            clock: Arc::clone(&other.clock),
        }
    }

    pub(super) fn set_clock(&mut self, clock: Arc<dyn EgressClock>) {
        self.clock = clock;
    }

    pub(super) fn set_deadline(&self, at: Instant) {
        if let Ok(mut slot) = self.deadline.lock() {
            *slot = Some(at);
        }
    }

    fn clear_deadline(&self) {
        if let Ok(mut slot) = self.deadline.lock() {
            *slot = None;
        }
    }

    fn expired(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
            || self.cancel.load(Ordering::SeqCst)
            || self
                .deadline
                .lock()
                .map(|slot| slot.is_some_and(|at| self.clock.now() >= at))
                .unwrap_or(false)
    }

    fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.raw as *mut std::ffi::c_void)
    }

    #[allow(unsafe_code)]
    fn read_overlapped(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows::Win32::Storage::FileSystem::ReadFile;
        use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        use windows::core::PCWSTR;
        unsafe {
            let event = CreateEventW(None, true, false, PCWSTR::null())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            overlapped.hEvent = event;
            let mut done: u32 = 0;
            let started = ReadFile(
                self.handle(),
                Some(buf),
                Some(&mut done),
                Some(&mut overlapped as *mut OVERLAPPED),
            );
            let result = if started.is_ok() {
                Ok(done as usize)
            } else if started.as_ref().err().map(|e| e.code())
                != Some(windows::core::HRESULT::from_win32(
                    windows::Win32::Foundation::ERROR_IO_PENDING.0,
                ))
            {
                let code = started
                    .err()
                    .map(|e| e.code().0)
                    .unwrap_or(windows::Win32::Foundation::ERROR_BROKEN_PIPE.0 as i32);
                let _ = CloseHandle(event);
                return Err(std::io::Error::from_raw_os_error(code));
            } else {
                loop {
                    if self.expired() {
                        let _ = windows::Win32::System::IO::CancelIoEx(
                            self.handle(),
                            Some(&overlapped as *const OVERLAPPED),
                        );
                        let _ = GetOverlappedResult(self.handle(), &overlapped, &mut done, true);
                        let _ = CloseHandle(event);
                        return Err(std::io::Error::from(std::io::ErrorKind::ConnectionAborted));
                    }
                    let wait = WaitForSingleObject(event, 200);
                    if wait == WAIT_TIMEOUT {
                        continue;
                    }
                    match GetOverlappedResult(self.handle(), &overlapped, &mut done, false) {
                        Ok(()) => break Ok(done as usize),
                        Err(e) => {
                            let _ = CloseHandle(event);
                            return Err(std::io::Error::from_raw_os_error(e.code().0));
                        }
                    }
                }
            };
            let _ = CloseHandle(event);
            result
        }
    }

    #[allow(unsafe_code)]
    fn write_overlapped(&self, buf: &[u8]) -> std::io::Result<usize> {
        use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows::Win32::Storage::FileSystem::WriteFile;
        use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        use windows::core::PCWSTR;
        let mut written_total = 0usize;
        while written_total < buf.len() {
            if self.expired() {
                return Err(std::io::Error::from(std::io::ErrorKind::ConnectionAborted));
            }
            let chunk_result = unsafe {
                let event = CreateEventW(None, true, false, PCWSTR::null())
                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::Other))?;
                let mut overlapped: OVERLAPPED = std::mem::zeroed();
                overlapped.hEvent = event;
                let mut done: u32 = 0;
                let started = WriteFile(
                    self.handle(),
                    Some(&buf[written_total..]),
                    Some(&mut done),
                    Some(&mut overlapped as *mut OVERLAPPED),
                );
                let one = if started.is_ok() {
                    Ok(done as usize)
                } else if started.as_ref().err().map(|e| e.code())
                    != Some(windows::core::HRESULT::from_win32(
                        windows::Win32::Foundation::ERROR_IO_PENDING.0,
                    ))
                {
                    let code = started
                        .err()
                        .map(|e| e.code().0)
                        .unwrap_or(windows::Win32::Foundation::ERROR_BROKEN_PIPE.0 as i32);
                    Err(std::io::Error::from_raw_os_error(code))
                } else {
                    loop {
                        if self.expired() {
                            let _ = windows::Win32::System::IO::CancelIoEx(
                                self.handle(),
                                Some(&overlapped as *const OVERLAPPED),
                            );
                            let _ =
                                GetOverlappedResult(self.handle(), &overlapped, &mut done, true);
                            break Err(std::io::Error::from(std::io::ErrorKind::ConnectionAborted));
                        }
                        let wait = WaitForSingleObject(event, 200);
                        if wait == WAIT_TIMEOUT {
                            continue;
                        }
                        match GetOverlappedResult(self.handle(), &overlapped, &mut done, false) {
                            Ok(()) => break Ok(done as usize),
                            Err(e) => {
                                break Err(std::io::Error::from_raw_os_error(e.code().0));
                            }
                        }
                    }
                };
                let _ = CloseHandle(event);
                one
            };
            match chunk_result {
                Ok(0) => break,
                Ok(n) => written_total += n,
                Err(e) => {
                    if written_total == 0 {
                        return Err(e);
                    }
                    break;
                }
            }
        }
        Ok(written_total)
    }
}

#[cfg(windows)]
impl Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.read_overlapped(buf)
    }
}

#[cfg(windows)]
impl Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.write_overlapped(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) const CLIENT_PIPE_RIGHTS: u32 =
    0x0001 | 0x0002 | 0x0008 | 0x0010 | 0x0080 | 0x0100 | 0x00020000 | 0x00100000;

#[cfg(windows)]
pub(super) fn open_relay_client(name: &str, server_pid: u32) -> std::io::Result<std::fs::File> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE, Storage::FileSystem::FILE_FLAG_OVERLAPPED,
        System::Pipes::GetNamedPipeServerProcessId,
    };
    if !is_local_pipe_name(name) || server_pid == 0 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let file = std::fs::OpenOptions::new()
        .access_mode(CLIENT_PIPE_RIGHTS)
        .custom_flags(FILE_FLAG_OVERLAPPED.0 | 0x0010_0000)
        .open(name)?;
    let mut actual = 0;
    #[allow(unsafe_code)]
    // SAFETY: the owned open pipe outlives the query and the PID output is writable.
    let queried = unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut actual) };
    if queried.is_err() || actual != server_pid {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

#[cfg(windows)]
pub fn create_pipe_instance(name: &str, sid_bytes: &[u8]) -> Result<u64, WeftonError> {
    create_pipe_raw(name, sid_bytes, true)
}

#[cfg(windows)]
pub(crate) fn create_pipe_instance_follow(
    name: &str,
    sid_bytes: &[u8],
) -> Result<u64, WeftonError> {
    create_pipe_raw(name, sid_bytes, false)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn create_pipe_raw(name: &str, sid_bytes: &[u8], first: bool) -> Result<u64, WeftonError> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        ACL, ACL_REVISION, AddAccessAllowedAce, CreateWellKnownSid, GetLengthSid,
        GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, IsValidSid,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser, WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        PIPE_ACCESS_DUPLEX,
    };
    use windows::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PCWSTR;
    if !is_local_pipe_name(name) {
        return Err(invalid_input(
            "egress_pipe_remote",
            "pipe name is not local",
        ));
    }
    let app_len = appcontainer_sid_len(sid_bytes).ok_or_else(|| {
        invalid_input(
            "egress_sid_invalid",
            "intended SID is not a complete AppContainer SID",
        )
    })?;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        {
            let psid = PSID(sid_bytes.as_ptr() as *mut _);
            if !IsValidSid(psid).as_bool() || GetLengthSid(psid) as usize != app_len {
                return Err(invalid_input(
                    "egress_sid_invalid",
                    "intended SID is not valid",
                ));
            }
        }
        let mut system_buf = [0u8; 68];
        let mut system_len = system_buf.len() as u32;
        if CreateWellKnownSid(
            WinLocalSystemSid,
            None,
            Some(PSID(system_buf.as_mut_ptr() as *mut _)),
            &mut system_len,
        )
        .is_err()
        {
            return Err(invalid_input("egress_dacl_system", "SYSTEM SID failed"));
        }
        let system_sid = PSID(system_buf.as_mut_ptr() as *mut _);
        let process = GetCurrentProcess();
        let mut token = HANDLE(std::ptr::null_mut());
        if OpenProcessToken(process, TOKEN_QUERY, &mut token).is_err() {
            return Err(invalid_input("egress_dacl_token", "process token failed"));
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let mut token_buf = vec![0u64; (needed.max(64) as usize).div_ceil(8)];
        let user_ok = GetTokenInformation(
            token,
            TokenUser,
            Some(token_buf.as_mut_ptr() as *mut _),
            needed,
            &mut needed,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(token);
        if !user_ok {
            return Err(invalid_input("egress_dacl_user", "user SID failed"));
        }
        let user_token = &*(token_buf.as_ptr() as *const TOKEN_USER);
        let user_sid = user_token.User.Sid;
        let user_len = GetLengthSid(user_sid) as usize;
        let app_sid = PSID(sid_bytes.as_ptr() as *mut _);
        let acl_room = (std::mem::size_of::<ACL>()
            + (8 + system_len as usize)
            + (8 + user_len)
            + (8 + app_len)
            + 7)
            & !7;
        let total = acl_room + std::mem::size_of::<SECURITY_DESCRIPTOR>() + 64;
        let mut store = vec![0u64; total.div_ceil(8)];
        let base = store.as_mut_ptr() as *mut u8;
        let acl = base as *mut ACL;
        if InitializeAcl(acl, acl_room as u32, ACL_REVISION).is_err() {
            return Err(invalid_input("egress_dacl_init", "ACL init failed"));
        }
        let host_mask = FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0;
        for (sid, mask) in [
            (system_sid, host_mask),
            (user_sid, host_mask),
            (app_sid, CLIENT_PIPE_RIGHTS),
        ] {
            if AddAccessAllowedAce(acl, ACL_REVISION, mask, sid).is_err() {
                return Err(invalid_input("egress_dacl_ace", "ACE add failed"));
            }
        }
        // SAFETY: base is 8-aligned and acl_room was rounded up to 8.
        let descriptor = base.add(acl_room) as *mut SECURITY_DESCRIPTOR;
        *descriptor = std::mem::zeroed();
        let pdesc = PSECURITY_DESCRIPTOR(descriptor as *mut _);
        if InitializeSecurityDescriptor(pdesc, 1).is_err() {
            return Err(invalid_input("egress_dacl_sddl", "descriptor init failed"));
        }
        if SetSecurityDescriptorDacl(pdesc, true, Some(acl as *const ACL), false).is_err() {
            return Err(invalid_input("egress_dacl_apply", "DACL apply failed"));
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: pdesc.0,
            bInheritHandle: false.into(),
        };
        let access = if first {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED
        } else {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED
        };
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            access,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            MAX_TUNNELS as u32,
            LOCAL_PIPE_WINDOW,
            LOCAL_PIPE_WINDOW,
            0,
            Some(&attrs as *const SECURITY_ATTRIBUTES),
        )
    };
    if handle == windows::Win32::Foundation::INVALID_HANDLE_VALUE {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, GetLastError};
        // SAFETY: GetLastError only reads the calling thread's last-error slot.
        let code = unsafe { GetLastError() };
        return Err(match code {
            ERROR_ACCESS_DENIED => invalid_input("egress_pipe_denied", "pipe creation was denied"),
            ERROR_PIPE_BUSY => {
                invalid_input("egress_pipe_occupied", "pipe instance is not available")
            }
            code => invalid_input(
                "egress_pipe_failed",
                &format!("pipe creation failed (win32 {})", code.0),
            ),
        });
    }
    Ok(handle.0 as u64)
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn close_pipe_handle(raw: u64) {
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(windows::Win32::Foundation::HANDLE(
            raw as *mut std::ffi::c_void,
        ));
    }
}

#[cfg(windows)]
enum AcceptBegin {
    Connected(u64),
    Pending(AcceptInstance),
}

#[cfg(windows)]
enum AcceptDone {
    Connected(u64),
    Shutdown,
    Failed,
}

#[cfg(windows)]
struct AcceptInstance {
    raw: u64,
    event: windows::Win32::Foundation::HANDLE,
    overlapped: Box<windows::Win32::System::IO::OVERLAPPED>,
    begun: bool,
}

#[cfg(windows)]
impl AcceptInstance {
    #[allow(unsafe_code)]
    fn begin(raw: u64) -> Result<AcceptBegin, WeftonError> {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::IO::OVERLAPPED;
        use windows::Win32::System::Pipes::ConnectNamedPipe;
        use windows::Win32::System::Threading::CreateEventW;
        use windows::core::PCWSTR;
        let event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
            Ok(event) => event,
            Err(_) => {
                close_pipe_handle(raw);
                return Err(invalid_input("egress_pipe_event", "accept event failed"));
            }
        };
        let mut overlapped = Box::new(unsafe { std::mem::zeroed::<OVERLAPPED>() });
        overlapped.hEvent = event;
        let started = unsafe {
            ConnectNamedPipe(
                HANDLE(raw as *mut std::ffi::c_void),
                Some(&mut *overlapped as *mut OVERLAPPED),
            )
        };
        if started.is_ok() {
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
            return Ok(AcceptBegin::Connected(raw));
        }
        if let Err(e) = started {
            use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED};
            if e.code() == windows::core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) {
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
                return Ok(AcceptBegin::Connected(raw));
            }
            if e.code() != windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) {
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
                close_pipe_handle(raw);
                return Err(invalid_input("egress_pipe_connect", "accept begin failed"));
            }
        }
        Ok(AcceptBegin::Pending(AcceptInstance {
            raw,
            event,
            overlapped,
            begun: true,
        }))
    }

    #[allow(unsafe_code)]
    fn wait_connected(mut self, shutdown: &AtomicBool) -> AcceptDone {
        use windows::Win32::Foundation::WAIT_TIMEOUT;
        use windows::Win32::System::IO::GetOverlappedResult;
        use windows::Win32::System::Threading::WaitForSingleObject;
        loop {
            if shutdown.load(Ordering::SeqCst) {
                return AcceptDone::Shutdown;
            }
            let wait = unsafe { WaitForSingleObject(self.event, 200) };
            if wait == WAIT_TIMEOUT {
                continue;
            }
            let mut bytes = 0u32;
            let ok = unsafe {
                GetOverlappedResult(
                    windows::Win32::Foundation::HANDLE(self.raw as *mut std::ffi::c_void),
                    &*self.overlapped,
                    &mut bytes,
                    false,
                )
            }
            .is_ok();
            if ok {
                let raw = self.raw;
                self.disarm();
                return AcceptDone::Connected(raw);
            }
            return AcceptDone::Failed;
        }
    }

    #[allow(unsafe_code)]
    fn disarm(&mut self) {
        self.begun = false;
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.event);
        }
        self.event = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        self.raw = 0;
    }
}

#[cfg(windows)]
impl Drop for AcceptInstance {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult};
        unsafe {
            if self.begun && self.raw != 0 {
                let handle = windows::Win32::Foundation::HANDLE(self.raw as *mut std::ffi::c_void);
                let _ = CancelIoEx(handle, Some(&*self.overlapped as *const _));
                let mut bytes = 0u32;
                let _ = GetOverlappedResult(handle, &*self.overlapped, &mut bytes, true);
            }
            if !self.event.is_invalid() {
                let _ = windows::Win32::Foundation::CloseHandle(self.event);
            }
            if self.raw != 0 {
                let _ = windows::Win32::Foundation::CloseHandle(
                    windows::Win32::Foundation::HANDLE(self.raw as *mut std::ffi::c_void),
                );
            }
        }
    }
}

#[cfg(windows)]
pub(crate) fn windows_listen(owner: &WinEgress) -> Result<(), WeftonError> {
    let first = create_pipe_instance(&owner.inner.pipe_id, &owner.inner.sid)?;
    let mut first_slot = Some(first);
    let mut handles = Vec::new();
    for _ in 0..MAX_TUNNELS {
        let this = owner.clone();
        let owned = first_slot.take();
        handles.push(std::thread::spawn(move || {
            lower_thread_priority();
            accept_loop(&this, owned);
        }));
    }
    match owner.inner.listener.lock() {
        Ok(mut slot) => {
            *slot = handles;
            Ok(())
        }
        Err(_) => {
            owner.shutdown_now();
            for handle in handles {
                let _ = handle.join();
            }
            Err(invalid_input(
                "egress_internal",
                "listener slot unavailable",
            ))
        }
    }
}

#[cfg(windows)]
fn accept_loop(owner: &WinEgress, mut owned: Option<u64>) {
    loop {
        if owner.inner.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let raw = match owned.take() {
            Some(raw) => raw,
            None => match create_pipe_instance_follow(&owner.inner.pipe_id, &owner.inner.sid) {
                Ok(raw) => raw,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            },
        };
        let begun = match AcceptInstance::begin(raw) {
            Ok(begun) => begun,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        let raw = match begun {
            AcceptBegin::Connected(raw) => raw,
            AcceptBegin::Pending(instance) => {
                match instance.wait_connected(&owner.inner.shutdown) {
                    AcceptDone::Connected(raw) => raw,
                    AcceptDone::Shutdown => break,
                    AcceptDone::Failed => {
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                }
            }
        };
        if owner.inner.shutdown.load(Ordering::SeqCst) {
            close_pipe_handle(raw);
            break;
        }
        owner.serve_pipe_client(raw);
    }
    if let Some(raw) = owned {
        close_pipe_handle(raw);
    }
}

#[cfg(windows)]
impl WinEgress {
    fn serve_pipe_client(&self, raw: u64) {
        let permit = match self.inner.tunnels.acquire("egress_busy") {
            Ok(permit) => permit,
            Err(_) => {
                if let Ok(mut c) = self.inner.counters.lock() {
                    c.tunnels_denied += 1;
                }
                self.push_metadata("connect", "", 0, "busy");
                close_pipe_handle(raw);
                return;
            }
        };
        let id = self.inner.next_tunnel.fetch_add(1, Ordering::SeqCst);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut live = match lock(&self.inner.live, "tunnel registry unavailable") {
                Ok(live) => live,
                Err(_) => {
                    close_pipe_handle(raw);
                    return;
                }
            };
            live.push(TunnelRecord {
                id,
                done_rx,
                cancel_sockets: Vec::new(),
                last_activity: Arc::new(Mutex::new(self.now())),
                idle_marked: false,
                cancel: Arc::clone(&cancel),
            });
        }
        let this = self.clone();
        let shutdown = Arc::clone(&self.inner.shutdown);
        std::thread::spawn(move || {
            lower_thread_priority();
            let mut stream = PipeStream::from_raw(raw, &shutdown, &cancel);
            stream.set_clock(Arc::clone(&this.inner.deps.clock));
            let verdict = this.serve_pipe_inner(id, &mut stream, &cancel);
            this.push_metadata("tunnel", "", 0, verdict);
            close_pipe_handle(raw);
            complete_tunnel(&this.inner.live, id, permit, done_tx);
        });
    }

    fn serve_pipe_inner(
        &self,
        id: u64,
        stream: &mut PipeStream,
        cancel: &Arc<AtomicBool>,
    ) -> &'static str {
        let budget_at_start = self.connect_budget_ms();
        let head_started = self.now();
        stream.set_deadline(
            self.now()
                + Duration::from_millis(self.inner.head_timeout_ms.min(budget_at_start.max(1))),
        );
        let mut head: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        let mut reader = PipeStream::shared(stream);
        let head_len = loop {
            match reader.read(&mut chunk) {
                Ok(0) => break None,
                Ok(n) => head.extend_from_slice(&chunk[..n]),
                Err(_) => break None,
            }
            if let Some(pos) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                if pos + 4 > MAX_HEAD_BYTES {
                    break None;
                }
                break Some(pos + 4);
            }
            if head.len() > MAX_HEAD_BYTES {
                break None;
            }
        };
        stream.clear_deadline();
        let _head_len = match head_len {
            Some(len) => len,
            None => {
                let _ = stream.write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                if let Ok(mut c) = self.inner.counters.lock() {
                    c.tunnels_denied += 1;
                }
                return "denied_head";
            }
        };
        let elapsed_head = self
            .now()
            .saturating_duration_since(head_started)
            .as_millis() as u64;
        let budget = self
            .connect_budget_ms()
            .min(budget_at_start.saturating_sub(elapsed_head));
        match decide_connect(
            &head,
            &self.inner.endpoints,
            &self.inner.resolver_gate,
            &self.inner.deps,
            budget,
            &self.inner.counters,
            &self.inner.shutdown,
        ) {
            Ok(decision) => {
                let mut upstream = decision.upstream;
                let prefix_len = head.len().saturating_sub(decision.head_len);
                if prefix_len > 0
                    && forward_prefix(
                        &mut upstream,
                        &head[decision.head_len..],
                        &self.inner.shutdown,
                    )
                    .is_err()
                {
                    let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return "denied_forward";
                }
                if stream
                    .write_all(b"HTTP/1.1 200 Connection Established\r\nContent-Length: 0\r\n\r\n")
                    .is_err()
                {
                    return "denied_reply";
                }
                if let Ok(mut c) = self.inner.counters.lock() {
                    c.tunnels_opened += 1;
                }
                self.push_metadata("connect", &decision.host, decision.port, "allowed");
                let activity = Arc::new(Mutex::new(self.now()));
                let upstream_cancel = match upstream.try_clone() {
                    Ok(side) => side,
                    Err(_) => return "denied_reply",
                };
                if let Ok(mut live) = self.inner.live.lock()
                    && let Some(record) = live.iter_mut().find(|r| r.id == id)
                {
                    record.last_activity = Arc::clone(&activity);
                    record.cancel_sockets.push(upstream_cancel);
                }
                let upstream_read = match upstream.try_clone() {
                    Ok(side) => side,
                    Err(_) => return "denied_reply",
                };
                let outcome = relay_pair(
                    StreamBox::Pipe(PipeStream::shared(stream)),
                    StreamBox::Pipe(PipeStream::shared(stream)),
                    StreamBox::Tcp(upstream_read),
                    StreamBox::Tcp(upstream),
                    Arc::clone(&self.inner.shutdown),
                    Arc::clone(cancel),
                    &self.inner.counters,
                    Arc::clone(&activity),
                    prefix_len as u64,
                    Arc::clone(&self.inner.deps.clock),
                );
                if outcome.capped {
                    if let Ok(mut c) = self.inner.counters.lock() {
                        c.tunnels_capped += 1;
                    }
                    "capped"
                } else {
                    "closed"
                }
            }
            Err(_) => {
                let _ = stream.write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                "denied"
            }
        }
    }
}

pub fn windows_build_ubr() -> Option<(u32, u32)> {
    #[cfg(windows)]
    {
        windows_build_ubr_inner()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_build_ubr_inner() -> Option<(u32, u32)> {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::PCWSTR;
    let build: Option<u32> = unsafe {
        #[repr(C)]
        struct VersionInfo {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform: u32,
            csd: [u16; 128],
        }
        type RtlGetVersion = unsafe extern "system" fn(*mut VersionInfo) -> windows::core::HRESULT;
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let lib = LoadLibraryExW(PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        let proc = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"RtlGetVersion".as_ptr() as *const u8),
        )?;
        let func: RtlGetVersion = std::mem::transmute_copy(&proc);
        let mut info = VersionInfo {
            size: std::mem::size_of::<VersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        let ok = func(&mut info).is_ok();
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        ok.then_some(info.build)
    };
    let ubr: Option<u32> = unsafe {
        use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_DWORD, RegGetValueW};
        let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\0"
            .encode_utf16()
            .collect();
        let value: Vec<u16> = "UBR\0".encode_utf16().collect();
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_DWORD,
            None,
            Some(std::ptr::addr_of_mut!(data).cast::<std::ffi::c_void>()),
            Some(&mut size),
        );
        (status.0 == 0).then_some(data)
    };
    build.map(|b| (b, ubr.unwrap_or(0)))
}
