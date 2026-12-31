#[cfg(windows)]
use super::pipe::PipeStream;
use super::{
    APPROVED_PORT, DIAL_TIMEOUT_MS, EgressCounters, MAX_ANSWERS, MAX_BYTES_PER_DIRECTION,
    RESOLVE_BUDGET_MS, canonical_ip, egress_error, invalid_input, is_dns_hostname, is_global_ip,
    parse_connect_head,
};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::WeftonError;

pub(crate) fn lock<'a, T>(
    slot: &'a Mutex<T>,
    what: &str,
) -> Result<MutexGuard<'a, T>, WeftonError> {
    slot.lock()
        .map_err(|_| invalid_input("egress_registry_poisoned", what))
}

#[cfg(windows)]
pub(crate) fn lower_thread_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    #[allow(unsafe_code)]
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
pub(crate) fn lower_thread_priority() {}

pub struct CancelToken {
    flagged: AtomicBool,
    fired: AtomicBool,
    hooks: Mutex<Vec<Box<dyn FnOnce() + Send + Sync>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        CancelToken {
            flagged: AtomicBool::new(false),
            fired: AtomicBool::new(false),
            hooks: Mutex::new(Vec::new()),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.flagged.load(Ordering::SeqCst)
    }

    pub fn request(&self) {
        self.flagged.store(true, Ordering::SeqCst);
    }

    pub fn cancel(&self) {
        self.flagged.store(true, Ordering::SeqCst);
        self.fired.store(true, Ordering::SeqCst);
        let hooks = match self.hooks.lock() {
            Ok(mut held) => std::mem::take(&mut *held),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        for hook in hooks {
            hook();
        }
    }

    pub fn on_cancel(&self, hook: impl FnOnce() + Send + Sync + 'static) {
        if self.fired.load(Ordering::SeqCst) {
            hook();
            return;
        }
        let mut held = match self.hooks.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.fired.load(Ordering::SeqCst) {
            drop(held);
            hook();
        } else {
            held.push(Box::new(hook));
        }
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

pub trait DnsResolver: Send + Sync {
    fn resolve(
        &self,
        host: &str,
        budget_ms: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError>;
}

pub trait InterfaceList: Send + Sync {
    fn local_addresses(
        &self,
        budget_ms: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError>;
}

pub trait TcpDialer: Send + Sync {
    fn dial(&self, addr: SocketAddr, timeout_ms: u64) -> Result<TcpStream, WeftonError>;
}

pub trait EgressClock: Send + Sync {
    fn now(&self) -> Instant;
}

pub struct SystemClock;

impl EgressClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

pub struct EgressDeps {
    pub resolver: Arc<dyn DnsResolver>,
    pub ifaces: Arc<dyn InterfaceList>,
    pub dialer: Arc<dyn TcpDialer>,
    pub clock: Arc<dyn EgressClock>,
}

pub struct SystemResolver;

#[cfg(not(windows))]
impl DnsResolver for SystemResolver {
    fn resolve(
        &self,
        host: &str,
        budget_ms: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError> {
        use std::net::ToSocketAddrs;
        if cancel.is_cancelled() {
            return Err(egress_error("egress_cancelled", "egress is stopping"));
        }
        let _ = budget_ms;
        let mut addrs: Vec<IpAddr> = (host, APPROVED_PORT)
            .to_socket_addrs()
            .map(|iter| iter.map(|s| s.ip()).collect())
            .unwrap_or_default();
        addrs.sort();
        addrs.dedup();
        Ok(addrs)
    }
}

#[cfg(windows)]
impl DnsResolver for SystemResolver {
    fn resolve(
        &self,
        host: &str,
        budget_ms: u64,
        cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError> {
        if cancel.is_cancelled() {
            return Err(egress_error("egress_cancelled", "egress is stopping"));
        }
        system_resolver_windows(host, budget_ms, cancel)
    }
}

#[cfg(windows)]
struct AsyncResolve {
    overlapped: windows::Win32::System::IO::OVERLAPPED,
    result: *mut windows::Win32::Networking::WinSock::ADDRINFOEXW,
    handle_slot: windows::Win32::Foundation::HANDLE,
    handle: std::sync::atomic::AtomicPtr<std::ffi::c_void>,
    live: AtomicBool,
    name_wide: Vec<u16>,
    service_wide: Vec<u16>,
}

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Send for AsyncResolve {}

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe impl Sync for AsyncResolve {}

#[cfg(windows)]
#[allow(unsafe_code)]
fn cancel_async_resolve(ctx: &AsyncResolve) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Networking::WinSock::GetAddrInfoExCancel;
    if ctx.live.swap(false, Ordering::SeqCst) {
        let raw = ctx.handle.load(Ordering::SeqCst);
        if !raw.is_null() {
            let handle = HANDLE(raw);
            let _ = unsafe { GetAddrInfoExCancel(&handle) };
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn addrinfoex_addrs(first: *mut windows::Win32::Networking::WinSock::ADDRINFOEXW) -> Vec<IpAddr> {
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};
    let mut addrs: Vec<IpAddr> = Vec::new();
    let mut node = first;
    while !node.is_null() {
        let sockaddr = unsafe { (*node).ai_addr };
        if !sockaddr.is_null() {
            let family = unsafe { (*sockaddr).sa_family };
            if family == AF_INET {
                let raw = sockaddr as *const SOCKADDR_IN;
                let octets = std::net::Ipv4Addr::from(unsafe { (*raw).sin_addr });
                addrs.push(IpAddr::from(octets));
            } else if family == AF_INET6 {
                let raw = sockaddr as *const SOCKADDR_IN6;
                let bytes = unsafe { (*raw).sin6_addr.u.Byte };
                addrs.push(IpAddr::from(bytes));
            }
        }
        node = unsafe { (*node).ai_next };
    }
    addrs.sort();
    addrs.dedup();
    addrs
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn system_resolver_windows(
    host: &str,
    budget_ms: u64,
    cancel: &CancelToken,
) -> Result<Vec<IpAddr>, WeftonError> {
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Networking::WinSock::{
        ADDRINFOEXW, AF_UNSPEC, FreeAddrInfoExW, GetAddrInfoExOverlappedResult, GetAddrInfoExW,
        IPPROTO_TCP, SOCK_STREAM, WSADATA, WSAStartup,
    };
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::core::PCWSTR;
    static STARTED: std::sync::Once = std::sync::Once::new();
    static START_STATUS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    STARTED.call_once(|| {
        let mut data: WSADATA = unsafe { std::mem::zeroed() };
        let status = unsafe { WSAStartup(0x0202, &mut data) };
        START_STATUS.store(status, Ordering::SeqCst);
    });
    if START_STATUS.load(Ordering::SeqCst) != 0 {
        return Err(egress_error(
            "egress_resolve_failed",
            "name resolution init failed",
        ));
    }
    let deadline = Instant::now() + Duration::from_millis(budget_ms.max(1));
    let event = match unsafe { CreateEventW(None, true, false, None) } {
        Ok(handle) if !handle.0.is_null() => handle,
        _ => {
            return Err(egress_error(
                "egress_resolve_failed",
                "name resolution event failed",
            ));
        }
    };
    let mut boxed = Box::new(AsyncResolve {
        overlapped: unsafe { std::mem::zeroed() },
        result: std::ptr::null_mut(),
        handle_slot: HANDLE(std::ptr::null_mut()),
        handle: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
        live: AtomicBool::new(true),
        name_wide: host.encode_utf16().chain(std::iter::once(0)).collect(),
        service_wide: APPROVED_PORT
            .to_string()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect(),
    });
    boxed.overlapped.hEvent = event;
    let ctx = Arc::from(boxed);
    let ctx_addr = Arc::as_ptr(&ctx) as usize;
    {
        let shared = Arc::clone(&ctx);
        cancel.on_cancel(move || cancel_async_resolve(&shared));
    }
    let mut hints: ADDRINFOEXW = unsafe { std::mem::zeroed() };
    hints.ai_family = AF_UNSPEC.0 as i32;
    hints.ai_socktype = SOCK_STREAM.0;
    hints.ai_protocol = IPPROTO_TCP.0;
    let status = unsafe {
        let raw = ctx_addr as *mut AsyncResolve;
        GetAddrInfoExW(
            PCWSTR((*raw).name_wide.as_ptr()),
            PCWSTR((*raw).service_wide.as_ptr()),
            0,
            None,
            Some(&hints),
            &mut (*raw).result,
            None,
            Some(&(*raw).overlapped),
            None,
            Some(&mut (*raw).handle_slot),
        )
    };
    ctx.handle.store(ctx.handle_slot.0, Ordering::SeqCst);
    ctx.live.store(true, Ordering::SeqCst);
    let io_pending = ERROR_IO_PENDING.0 as i32;
    let mut completed = status != io_pending;
    let mut final_status = status;
    let mut timed_out = false;
    if status == io_pending {
        let mut cancelling = false;
        let mut cancel_at = Instant::now();
        loop {
            let waited = unsafe { WaitForSingleObject(event, 20) };
            if waited == WAIT_OBJECT_0 {
                completed = true;
                break;
            }
            if waited != WAIT_TIMEOUT {
                break;
            }
            let now = Instant::now();
            if !cancelling && (cancel.is_cancelled() || now >= deadline) {
                cancelling = true;
                cancel_at = now;
                timed_out = now >= deadline && !cancel.is_cancelled();
                cancel_async_resolve(&ctx);
            } else if cancelling && now.duration_since(cancel_at) >= Duration::from_secs(10) {
                break;
            }
        }
        if completed {
            final_status = unsafe { GetAddrInfoExOverlappedResult(&ctx.overlapped) };
        }
    }
    ctx.live.store(false, Ordering::SeqCst);
    if !completed {
        std::mem::forget(Arc::clone(&ctx));
        if cancel.is_cancelled() {
            return Err(egress_error("egress_cancelled", "egress is stopping"));
        }
        return Err(egress_error(
            "egress_op_over_budget",
            "bounded egress operation exceeded its bound",
        ));
    }
    let result_ptr = ctx.result;
    let outcome = if final_status == 0 && !result_ptr.is_null() {
        Ok(addrinfoex_addrs(result_ptr))
    } else if cancel.is_cancelled() {
        Err(egress_error("egress_cancelled", "egress is stopping"))
    } else if timed_out {
        Err(egress_error(
            "egress_op_over_budget",
            "bounded egress operation exceeded its bound",
        ))
    } else {
        Err(egress_error(
            "egress_resolve_failed",
            "name resolution failed",
        ))
    };
    if !result_ptr.is_null() {
        unsafe {
            FreeAddrInfoExW(Some(
                result_ptr as *const windows::Win32::Networking::WinSock::ADDRINFOEXW,
            ));
        }
    }
    let _ = unsafe { CloseHandle(event) };
    outcome
}

pub struct SystemDialer;

impl TcpDialer for SystemDialer {
    fn dial(&self, addr: SocketAddr, timeout_ms: u64) -> Result<TcpStream, WeftonError> {
        TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms.max(1))).map_err(|e| {
            egress_error(
                "egress_dial_failed",
                &format!("checked dial failed: {kind}", kind = e.kind()),
            )
        })
    }
}

#[cfg(windows)]
pub struct SystemInterfaces;

#[cfg(windows)]
impl InterfaceList for SystemInterfaces {
    fn local_addresses(
        &self,
        budget_ms: u64,
        _cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError> {
        let started = Instant::now();
        let addrs = system_interface_addrs()?;
        if started.elapsed() > Duration::from_millis(budget_ms.max(1)) {
            return Err(egress_error(
                "egress_snapshot_over_budget",
                "interface snapshot exceeded its bound",
            ));
        }
        Ok(addrs)
    }
}

#[cfg(not(windows))]
pub struct SystemInterfaces;

#[cfg(not(windows))]
impl InterfaceList for SystemInterfaces {
    fn local_addresses(
        &self,
        _budget_ms: u64,
        _cancel: &CancelToken,
    ) -> Result<Vec<IpAddr>, WeftonError> {
        Err(egress_error(
            "egress_interfaces_unknown",
            "host interface list is unavailable on this platform",
        ))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn system_interface_addrs() -> Result<Vec<IpAddr>, WeftonError> {
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};
    let fail = |reason: &str, message: &str| -> WeftonError { invalid_input(reason, message) };
    let mut size: u32 = 0;
    // SAFETY: size-only probe; null output with a zero length is the documented pattern.
    let probe = unsafe {
        GetAdaptersAddresses(
            0,
            GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
            None,
            None,
            &mut size,
        )
    };
    if probe != ERROR_BUFFER_OVERFLOW.0 || size == 0 {
        return Err(fail(
            "egress_snapshot_failed",
            "adapter address probe returned no sizing",
        ));
    }
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: `buf` is a live caller-owned buffer of at least the probed size.
    let status = unsafe {
        GetAdaptersAddresses(
            0,
            GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        )
    };
    if status != NO_ERROR.0 {
        return Err(fail(
            "egress_snapshot_failed",
            "adapter address enumeration failed",
        ));
    }
    let mut addrs: Vec<IpAddr> = Vec::new();
    // SAFETY: buffer holds the adapter list the API just wrote; walk the linked adapter/unicast lists and project AF_INET/AF_INET6 only.
    unsafe {
        let mut adapter = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !adapter.is_null() {
            let mut unicast = (*adapter).FirstUnicastAddress;
            while !unicast.is_null() {
                let sockaddr = (*unicast).Address.lpSockaddr;
                if !sockaddr.is_null() {
                    let family = (*sockaddr).sa_family;
                    if family == AF_INET {
                        let raw = sockaddr as *const SOCKADDR_IN;
                        let octets = std::net::Ipv4Addr::from((*raw).sin_addr);
                        addrs.push(IpAddr::from(octets));
                    } else if family == AF_INET6 {
                        let raw = sockaddr as *const SOCKADDR_IN6;
                        let bytes = (*raw).sin6_addr.u.Byte;
                        addrs.push(IpAddr::from(bytes));
                    }
                }
                unicast = (*unicast).Next;
            }
            adapter = (*adapter).Next;
        }
    }
    addrs.sort();
    addrs.dedup();
    Ok(addrs)
}

pub fn system_deps() -> EgressDeps {
    EgressDeps {
        resolver: Arc::new(SystemResolver),
        ifaces: Arc::new(SystemInterfaces),
        dialer: Arc::new(SystemDialer),
        clock: Arc::new(SystemClock),
    }
}

pub struct SlotGate {
    used: Arc<AtomicUsize>,
    cap: usize,
    pending: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl SlotGate {
    pub(crate) fn new(cap: usize) -> Self {
        SlotGate {
            used: Arc::new(AtomicUsize::new(0)),
            cap,
            pending: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn pending_registry(&self) -> &Mutex<Vec<std::thread::JoinHandle<()>>> {
        &self.pending
    }

    pub(crate) fn join_pending(&self, deadline: Instant) -> usize {
        loop {
            let drained: Vec<std::thread::JoinHandle<()>> = match self.pending.lock() {
                Ok(mut live) => live.drain(..).collect(),
                Err(_) => return 0,
            };
            let mut rest = Vec::new();
            for handle in drained {
                if handle.is_finished() {
                    let _ = handle.join();
                } else {
                    rest.push(handle);
                }
            }
            let waiting = rest.len();
            if let Ok(mut live) = self.pending.lock() {
                live.extend(rest);
            }
            if waiting == 0 {
                return 0;
            }
            if Instant::now() >= deadline {
                return waiting;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub(crate) fn acquire(&self, reason: &'static str) -> Result<SlotPermit, WeftonError> {
        let mut current = self.used.load(Ordering::SeqCst);
        loop {
            if current >= self.cap {
                return Err(egress_error(reason, "egress slot budget is full"));
            }
            match self.used.compare_exchange(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Ok(SlotPermit {
                        used: Arc::clone(&self.used),
                    });
                }
                Err(seen) => current = seen,
            }
        }
    }

    pub(crate) fn in_use(&self) -> usize {
        self.used.load(Ordering::SeqCst)
    }
}

pub(crate) struct SlotPermit {
    used: Arc<AtomicUsize>,
}

impl Drop for SlotPermit {
    fn drop(&mut self) {
        self.used.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct ConnectDecision {
    pub host: String,
    pub port: u16,
    pub dial_addr: SocketAddr,
    pub upstream: TcpStream,
    pub head_len: usize,
}

fn run_owned<T: Send + 'static>(
    budget_ms: u64,
    permit: Option<SlotPermit>,
    pending: &Mutex<Vec<std::thread::JoinHandle<()>>>,
    shutdown: &AtomicBool,
    f: impl FnOnce(Arc<CancelToken>) -> Result<T, WeftonError> + Send + 'static,
) -> Result<T, WeftonError> {
    let cancel = Arc::new(CancelToken::new());
    let cancel_in = Arc::clone(&cancel);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut worker = Some(std::thread::spawn(move || {
        lower_thread_priority();
        let _held = permit;
        let _ = tx.send(f(cancel_in));
    }));
    let deadline = Instant::now() + Duration::from_millis(budget_ms.max(1));
    loop {
        if shutdown.load(Ordering::SeqCst) {
            cancel.cancel();
            if let Some(handle) = worker.take()
                && let Ok(mut owned) = pending.lock()
            {
                owned.push(handle);
            }
            return Err(egress_error("egress_cancelled", "egress is stopping"));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            cancel.request();
            if let Some(handle) = worker.take()
                && let Ok(mut owned) = pending.lock()
            {
                owned.push(handle);
            }
            return Err(egress_error(
                "egress_op_over_budget",
                "bounded egress operation exceeded its bound",
            ));
        }
        match rx.recv_timeout(left.min(Duration::from_millis(20))) {
            Ok(result) => {
                if let Some(handle) = worker.take() {
                    let _ = handle.join();
                }
                return result;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(handle) = worker.take() {
                    let _ = handle.join();
                }
                return Err(egress_error(
                    "egress_op_over_budget",
                    "bounded egress operation exceeded its bound",
                ));
            }
        }
    }
}

pub(crate) fn forward_prefix(
    upstream: &mut TcpStream,
    prefix: &[u8],
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let _ = upstream.set_write_timeout(Some(Duration::from_millis(250)));
    let mut done = 0usize;
    while done < prefix.len() {
        if stop.load(Ordering::SeqCst) {
            return Err(std::io::Error::from(std::io::ErrorKind::ConnectionAborted));
        }
        match upstream.write(&prefix[done..]) {
            Ok(0) => {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero));
            }
            Ok(n) => done += n,
            Err(e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    upstream.flush()
}

fn record_denied(counters: &Mutex<EgressCounters>) {
    if let Ok(mut c) = counters.lock() {
        c.tunnels_denied += 1;
    }
}

pub fn decide_connect(
    head: &[u8],
    approved: &[(String, u16)],
    resolver_gate: &SlotGate,
    deps: &EgressDeps,
    budget_ms: u64,
    counters: &Mutex<EgressCounters>,
    dial_cancel: &AtomicBool,
) -> Result<ConnectDecision, WeftonError> {
    let end = deps.clock.now() + Duration::from_millis(budget_ms);
    let (host, port, head_len) =
        parse_connect_head(head).inspect_err(|_| record_denied(counters))?;
    if !is_dns_hostname(&host) {
        record_denied(counters);
        return Err(egress_error(
            "egress_hostname_denied",
            "CONNECT host is not an allowed DNS hostname",
        ));
    }
    if port != APPROVED_PORT {
        record_denied(counters);
        return Err(egress_error(
            "egress_port_denied",
            "CONNECT port is not the approved port",
        ));
    }
    if !approved
        .iter()
        .any(|(name, approved_port)| *approved_port == port && name.eq_ignore_ascii_case(&host))
    {
        record_denied(counters);
        return Err(egress_error(
            "egress_authority_denied",
            "CONNECT authority is not in the approved endpoint set",
        ));
    }
    let permit = resolver_gate
        .acquire("egress_resolver_busy")
        .inspect_err(|_| record_denied(counters))?;
    if dial_cancel.load(Ordering::SeqCst) {
        record_denied(counters);
        return Err(egress_error("egress_cancelled", "egress is stopping"));
    }
    let left = end.saturating_duration_since(deps.clock.now()).as_millis() as u64;
    if left == 0 {
        record_denied(counters);
        return Err(egress_error("egress_deadline", "no budget remains"));
    }
    let resolve_budget = left.min(RESOLVE_BUDGET_MS);
    let host_owned = host.clone();
    let resolver = Arc::clone(&deps.resolver);
    let pending = resolver_gate.pending_registry();
    let answers = run_owned(
        resolve_budget,
        Some(permit),
        pending,
        dial_cancel,
        move |cancel| resolver.resolve(&host_owned, resolve_budget, &cancel),
    )
    .inspect_err(|_| record_denied(counters))?;
    if let Ok(mut c) = counters.lock() {
        c.resolutions += 1;
    }
    if answers.is_empty() || answers.len() > MAX_ANSWERS {
        record_denied(counters);
        return Err(egress_error(
            "egress_answers_denied",
            "DNS answer count is outside the bound",
        ));
    }
    let canonical: Vec<IpAddr> = answers.iter().map(canonical_ip).collect();
    for addr in &canonical {
        if !is_global_ip(addr) {
            record_denied(counters);
            return Err(egress_error(
                "egress_address_denied",
                "a resolved address is not globally routable",
            ));
        }
    }
    let left = end.saturating_duration_since(deps.clock.now()).as_millis() as u64;
    if left == 0 {
        record_denied(counters);
        return Err(egress_error("egress_deadline", "no budget remains"));
    }
    let refresh_budget = left.min(RESOLVE_BUDGET_MS);
    let ifaces = Arc::clone(&deps.ifaces);
    let current = run_owned(
        refresh_budget,
        None,
        resolver_gate.pending_registry(),
        dial_cancel,
        move |cancel| ifaces.local_addresses(refresh_budget, &cancel),
    )
    .inspect_err(|_| {
        if let Ok(mut c) = counters.lock() {
            c.interface_refresh_failed += 1;
        }
        record_denied(counters);
    })?;
    if current.is_empty() {
        if let Ok(mut c) = counters.lock() {
            c.interface_refresh_failed += 1;
        }
        record_denied(counters);
        return Err(egress_error(
            "egress_interfaces_unknown",
            "host interface evidence is incomplete",
        ));
    }
    if let Ok(mut c) = counters.lock() {
        c.interface_refreshes += 1;
    }
    let local: Vec<IpAddr> = current.iter().map(canonical_ip).collect();
    for addr in &canonical {
        if local.iter().any(|known| known == addr) {
            record_denied(counters);
            return Err(egress_error(
                "egress_address_denied",
                "a resolved address is a host-local address",
            ));
        }
    }
    let dial_addr = SocketAddr::new(canonical[0], port);
    if dial_cancel.load(Ordering::SeqCst) {
        record_denied(counters);
        return Err(egress_error("egress_cancelled", "egress is stopping"));
    }
    let left = end.saturating_duration_since(deps.clock.now()).as_millis() as u64;
    if left == 0 {
        record_denied(counters);
        return Err(egress_error("egress_deadline", "no budget remains"));
    }
    let upstream = deps
        .dialer
        .dial(dial_addr, left.min(DIAL_TIMEOUT_MS))
        .inspect_err(|_| record_denied(counters))?;
    Ok(ConnectDecision {
        host,
        port,
        dial_addr,
        upstream,
        head_len,
    })
}

pub enum StreamBox {
    Tcp(TcpStream),
    #[cfg(windows)]
    Pipe(PipeStream),
    #[cfg(test)]
    Partial(PartialWriter),
}

#[cfg(test)]
pub struct PartialWriter {
    pub allowance: Arc<AtomicUsize>,
    pub sink: Arc<Mutex<Vec<u8>>>,
}

#[cfg(test)]
impl Write for PartialWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut left = self.allowance.load(Ordering::SeqCst);
        loop {
            if left == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
            }
            let accepted = left.min(buf.len());
            match self.allowance.compare_exchange(
                left,
                left - accepted,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    if let Ok(mut sink) = self.sink.lock() {
                        sink.extend_from_slice(&buf[..accepted]);
                    }
                    return Ok(accepted);
                }
                Err(seen) => left = seen,
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for StreamBox {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            StreamBox::Tcp(s) => s.read(buf),
            #[cfg(windows)]
            StreamBox::Pipe(p) => p.read(buf),
            #[cfg(test)]
            StreamBox::Partial(_) => Ok(0),
        }
    }
}

impl Write for StreamBox {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            StreamBox::Tcp(s) => s.write(buf),
            #[cfg(windows)]
            StreamBox::Pipe(p) => p.write(buf),
            #[cfg(test)]
            StreamBox::Partial(p) => p.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            StreamBox::Tcp(s) => s.flush(),
            #[cfg(windows)]
            StreamBox::Pipe(p) => p.flush(),
            #[cfg(test)]
            StreamBox::Partial(p) => p.flush(),
        }
    }
}

pub struct RelayOutcome {
    pub client_to_upstream: u64,
    pub upstream_to_client: u64,
    pub capped: bool,
}

const RELAY_CHUNK: usize =
    ((MAX_BYTES_PER_DIRECTION - super::LOCAL_PIPE_WINDOW as u64) / 2) as usize;

fn relay_write(
    dst: &mut StreamBox,
    buf: &[u8],
    stop: &AtomicBool,
    cancel: &AtomicBool,
) -> std::io::Result<usize> {
    let mut done = 0usize;
    while done < buf.len() {
        if stop.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
            break;
        }
        match dst.write(&buf[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                continue;
            }
            Err(e) => {
                if done == 0 {
                    return Err(e);
                }
                break;
            }
        }
    }
    Ok(done)
}

#[allow(clippy::too_many_arguments)]
pub fn relay_pair(
    client_read: StreamBox,
    client_write: StreamBox,
    upstream_read: StreamBox,
    upstream_write: StreamBox,
    stop: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    counters: &Mutex<EgressCounters>,
    activity: Arc<Mutex<Instant>>,
    seed_c2s: u64,
    clock: Arc<dyn EgressClock>,
) -> RelayOutcome {
    let c2s_bytes = Arc::new(AtomicU64::new(seed_c2s));
    let s2c_bytes = Arc::new(AtomicU64::new(0));
    let peak_c2s = Arc::new(AtomicU64::new(0));
    let peak_s2c = Arc::new(AtomicU64::new(0));

    let pump = |mut src: StreamBox,
                mut dst: StreamBox,
                tally: Arc<AtomicU64>,
                peak: Arc<AtomicU64>,
                stop: Arc<AtomicBool>,
                cancel: Arc<AtomicBool>,
                activity: Arc<Mutex<Instant>>,
                clock: Arc<dyn EgressClock>| {
        lower_thread_priority();
        match &src {
            StreamBox::Tcp(s) => {
                let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
            }
            #[cfg(windows)]
            StreamBox::Pipe(_) => {}
            #[cfg(test)]
            StreamBox::Partial(_) => {}
        }
        match &dst {
            StreamBox::Tcp(s) => {
                let _ = s.set_write_timeout(Some(Duration::from_millis(250)));
            }
            #[cfg(windows)]
            StreamBox::Pipe(_) => {}
            #[cfg(test)]
            StreamBox::Partial(_) => {}
        }
        let mut buf = vec![0u8; RELAY_CHUNK];
        loop {
            if stop.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                break;
            }
            let n = match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(_) => break,
            };
            peak.fetch_max(n as u64, Ordering::Relaxed);
            match relay_write(&mut dst, &buf[..n], &stop, &cancel) {
                Ok(wrote) => {
                    tally.fetch_add(wrote as u64, Ordering::SeqCst);
                    if wrote < n {
                        break;
                    }
                }
                Err(_) => break,
            }
            let _ = dst.flush();
            if let Ok(mut last) = activity.lock() {
                *last = clock.now();
            }
        }
        cancel.store(true, Ordering::SeqCst);
    };

    let t1 = Arc::clone(&c2s_bytes);
    let p1 = Arc::clone(&peak_c2s);
    let s1 = Arc::clone(&stop);
    let k1 = Arc::clone(&cancel);
    let a1 = Arc::clone(&activity);
    let c1 = Arc::clone(&clock);
    let h1 = std::thread::spawn(move || pump(client_read, upstream_write, t1, p1, s1, k1, a1, c1));
    let t2 = Arc::clone(&s2c_bytes);
    let p2 = Arc::clone(&peak_s2c);
    let s2 = Arc::clone(&stop);
    let k2 = Arc::clone(&cancel);
    let a2 = Arc::clone(&activity);
    let c2 = Arc::clone(&clock);
    let h2 = std::thread::spawn(move || pump(upstream_read, client_write, t2, p2, s2, k2, a2, c2));
    let _ = h1.join();
    let _ = h2.join();

    let c2s = c2s_bytes.load(Ordering::SeqCst);
    let s2c = s2c_bytes.load(Ordering::SeqCst);
    if let Ok(mut c) = counters.lock() {
        c.bytes_client_to_upstream = c.bytes_client_to_upstream.saturating_add(c2s);
        c.bytes_upstream_to_client = c.bytes_upstream_to_client.saturating_add(s2c);
        c.peak_buffered_client_to_upstream = c
            .peak_buffered_client_to_upstream
            .max(peak_c2s.load(Ordering::Relaxed));
        c.peak_buffered_upstream_to_client = c
            .peak_buffered_upstream_to_client
            .max(peak_s2c.load(Ordering::Relaxed));
    }
    RelayOutcome {
        client_to_upstream: c2s,
        upstream_to_client: s2c,
        capped: false,
    }
}
