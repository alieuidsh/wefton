use super::engine::{
    CancelToken, EgressDeps, SlotGate, SlotPermit, StreamBox, decide_connect, forward_prefix, lock,
    lower_thread_priority, relay_pair, system_deps,
};
#[cfg(test)]
use super::live_contains;
#[cfg(windows)]
use super::pipe::windows_listen;
use super::{
    APPROVED_PORT, EgressCounters, EgressSpec, HEAD_TIMEOUT_MS, IDLE_MS, MAX_HEAD_BYTES,
    MAX_METADATA_RECORDS, MAX_TUNNELS, MetadataRecord, PRE_READY_MS, RESOLVE_BUDGET_MS,
    RESOLVER_SLOTS, STOP_JOIN_MS, StepTimings, appcontainer_sid_len, egress_error, invalid_input,
    is_dns_hostname, random_pipe_name, release_pipe_name, reserve_pipe_name,
};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::WeftonError;

pub(crate) struct TunnelRecord {
    pub(crate) id: u64,
    pub(crate) done_rx: std::sync::mpsc::Receiver<()>,
    pub(crate) cancel_sockets: Vec<TcpStream>,
    pub(crate) last_activity: Arc<Mutex<Instant>>,
    pub(crate) idle_marked: bool,
    pub(crate) cancel: Arc<AtomicBool>,
}

pub(crate) fn complete_tunnel(
    live: &Mutex<Vec<TunnelRecord>>,
    id: u64,
    permit: SlotPermit,
    done_tx: std::sync::mpsc::Sender<()>,
) {
    drop(permit);
    if let Ok(mut live) = live.lock() {
        live.retain(|record| record.id != id);
    }
    let _ = done_tx.send(());
}

pub(crate) struct Inner {
    pub(crate) pipe_id: String,
    pub(crate) attempt_id: String,
    pub(crate) endpoints: Vec<(String, u16)>,
    pub(crate) start_addrs: Vec<IpAddr>,
    pub(crate) shutdown: Arc<AtomicBool>,
    pub(crate) tunnels: SlotGate,
    pub(crate) resolver_gate: SlotGate,
    pub(crate) next_tunnel: AtomicU64,
    pub(crate) next_meta: AtomicU64,
    pub(crate) idle_scan_ms: AtomicU64,
    pub(crate) head_timeout_ms: u64,
    pub(crate) io_budget_ms: u64,
    pub(crate) absolute_end: Option<Instant>,
    pub(crate) counters: Mutex<EgressCounters>,
    pub(crate) metadata: Mutex<Vec<MetadataRecord>>,
    pub(crate) deps: EgressDeps,
    pub(crate) step: Mutex<StepTimings>,
    pub(crate) live: Mutex<Vec<TunnelRecord>>,
    pub(crate) watchdog: Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(windows)]
    pub(crate) listener: Mutex<Vec<std::thread::JoinHandle<()>>>,
    #[cfg(windows)]
    pub(crate) sid: Vec<u8>,
}

#[derive(Clone)]
pub struct WinEgress {
    pub(crate) inner: Arc<Inner>,
}

impl std::fmt::Debug for WinEgress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinEgress")
            .field("pipe_id", &self.inner.pipe_id)
            .field("attempt_id", &self.inner.attempt_id)
            .finish_non_exhaustive()
    }
}

impl WinEgress {
    pub fn start(spec: EgressSpec) -> Result<(WinEgress, String), WeftonError> {
        Self::start_with(spec, system_deps())
    }

    pub fn start_with(
        spec: EgressSpec,
        deps: EgressDeps,
    ) -> Result<(WinEgress, String), WeftonError> {
        Self::start_bounded(spec, deps, None)
    }

    #[cfg(windows)]
    pub(crate) fn start_before(
        spec: EgressSpec,
        launch_end: Instant,
        turn_end: Instant,
    ) -> Result<(WinEgress, String), WeftonError> {
        Self::start_bounded(spec, system_deps(), Some((launch_end, turn_end)))
    }

    fn start_bounded(
        spec: EgressSpec,
        deps: EgressDeps,
        bound: Option<(Instant, Instant)>,
    ) -> Result<(WinEgress, String), WeftonError> {
        let total = deps.clock.now();
        let t = deps.clock.now();
        Self::validate_spec(&spec)?;
        let validate_ms = deps.clock.now().saturating_duration_since(t).as_millis() as u64;
        let validated_at = deps.clock.now();

        let t = deps.clock.now();
        let pipe_id = random_pipe_name()?;
        reserve_pipe_name(&pipe_id)?;
        let random_name_ms = deps.clock.now().saturating_duration_since(t).as_millis() as u64;

        let t = deps.clock.now();
        let remaining = Duration::from_millis(spec.deadline.remaining_ms);
        let absolute_ms = if matches!(
            spec.deadline.clock_evidence,
            wefton_contracts::platform_records::ClockEvidence::Verified
                | wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline { .. }
        ) && let Some(absolute) = spec.deadline.absolute_not_after_utc
        {
            absolute
                .duration_since(std::time::SystemTime::now())
                .unwrap_or(Duration::ZERO)
        } else {
            remaining
        };
        let effective = remaining.min(absolute_ms);
        let Some(turn_end) = total.checked_add(effective) else {
            release_pipe_name(&pipe_id);
            return Err(egress_error("egress_deadline", "deadline is out of range"));
        };
        let (ready_by, turn_end) = match bound {
            Some((launch_end, caller_end)) => (launch_end, turn_end.min(caller_end)),
            None => (validated_at + Duration::from_millis(PRE_READY_MS), turn_end),
        };
        let ready_by = ready_by.min(turn_end);
        let effective_ms = turn_end
            .saturating_duration_since(deps.clock.now())
            .as_millis() as u64;
        let ready_ms = ready_by
            .saturating_duration_since(deps.clock.now())
            .as_millis() as u64;
        if ready_ms == 0 || effective_ms == 0 {
            release_pipe_name(&pipe_id);
            return Err(egress_error("egress_deadline", "no budget remains"));
        }
        let absolute_end = Some(turn_end);
        let snapshot_budget = ready_ms.min(RESOLVE_BUDGET_MS);
        let shutdown_probe = CancelToken::new();
        let start_addrs = deps
            .ifaces
            .local_addresses(snapshot_budget, &shutdown_probe)
            .inspect_err(|_| release_pipe_name(&pipe_id))?;
        if deps.clock.now() >= ready_by {
            release_pipe_name(&pipe_id);
            return Err(egress_error(
                "egress_deadline",
                "the host interface snapshot exceeded the remaining budget",
            ));
        }
        if start_addrs.is_empty() {
            release_pipe_name(&pipe_id);
            return Err(egress_error(
                "egress_interfaces_unknown",
                "host interface evidence is incomplete",
            ));
        }
        let snapshot_ms = deps.clock.now().saturating_duration_since(t).as_millis() as u64;

        let endpoints: Vec<(String, u16)> = spec
            .endpoints
            .iter()
            .map(|e| (e.host.to_ascii_lowercase(), e.port))
            .collect();
        let inner = Arc::new(Inner {
            pipe_id: pipe_id.clone(),
            attempt_id: spec.attempt_id.clone(),
            endpoints,
            start_addrs,
            shutdown: Arc::new(AtomicBool::new(false)),
            tunnels: SlotGate::new(MAX_TUNNELS),
            resolver_gate: SlotGate::new(RESOLVER_SLOTS),
            next_tunnel: AtomicU64::new(1),
            next_meta: AtomicU64::new(1),
            idle_scan_ms: AtomicU64::new(IDLE_MS),
            head_timeout_ms: HEAD_TIMEOUT_MS.min(effective_ms.max(1)),
            io_budget_ms: 30_000.min(effective_ms.max(1)),
            absolute_end,
            counters: Mutex::new(EgressCounters::default()),
            metadata: Mutex::new(Vec::new()),
            deps,
            step: Mutex::new(StepTimings {
                validate_ms,
                random_name_ms,
                snapshot_ms,
                listen_ready_ms: 0,
                total_ms: 0,
            }),
            live: Mutex::new(Vec::new()),
            watchdog: Mutex::new(None),
            #[cfg(windows)]
            listener: Mutex::new(Vec::new()),
            #[cfg(windows)]
            sid: spec.appcontainer_sid.clone(),
        });
        let owner = WinEgress {
            inner: Arc::clone(&inner),
        };
        let watch_owner = owner.clone();
        let watchdog = std::thread::spawn(move || {
            lower_thread_priority();
            watch_owner.watchdog_loop();
        });
        if lock(&owner.inner.watchdog, "watchdog slot unavailable")
            .map(|mut g| *g = Some(watchdog))
            .is_err()
        {
            owner.shutdown_now();
            release_pipe_name(&pipe_id);
            return Err(invalid_input(
                "egress_internal",
                "watchdog slot unavailable",
            ));
        }
        #[cfg(windows)]
        if let Err(e) = windows_listen(&owner) {
            owner.shutdown_now();
            owner.join_watchdog();
            release_pipe_name(&pipe_id);
            return Err(e);
        }
        let listen_ready_ms = owner
            .now()
            .saturating_duration_since(validated_at)
            .as_millis() as u64;
        if owner.now() >= ready_by {
            owner.shutdown_now();
            owner.join_watchdog();
            #[cfg(windows)]
            {
                // Thread-join bounds always use the real clock: a frozen test
                // clock must never extend or collapse a live join wait.
                let end = Instant::now() + Duration::from_millis(STOP_JOIN_MS);
                let listeners = owner
                    .inner
                    .listener
                    .lock()
                    .map(|mut guard| std::mem::take(&mut *guard))
                    .unwrap_or_default();
                for handle in listeners {
                    join_before(handle, end);
                }
            }
            release_pipe_name(&pipe_id);
            return Err(egress_error(
                "egress_not_ready",
                "egress was not ready inside its pre-ready bound",
            ));
        }
        if let Ok(mut step) = owner.inner.step.lock() {
            step.listen_ready_ms = listen_ready_ms;
            step.total_ms = owner.now().saturating_duration_since(total).as_millis() as u64;
        }
        owner.push_metadata("start", "", APPROVED_PORT, "ready");
        Ok((owner, pipe_id))
    }

    fn validate_spec(spec: &EgressSpec) -> Result<(), WeftonError> {
        let _ = &spec.authority;
        if spec.request_id.is_empty() || spec.reason_code.is_empty() {
            return Err(invalid_input(
                "egress_spec_incomplete",
                "egress spec needs request identity",
            ));
        }
        if spec.attempt_id.is_empty() {
            return Err(invalid_input(
                "egress_attempt_missing",
                "egress needs an attempt-bound identity",
            ));
        }
        match spec.network_mode {
            NetworkMode::None => {
                return Err(egress_error(
                    "egress_none_no_start",
                    "network None starts no egress helper",
                ));
            }
            NetworkMode::Allowlist => {
                return Err(egress_error(
                    "egress_allowlist_unsupported",
                    "allowlist mode is not served by this egress",
                ));
            }
            NetworkMode::Full => {}
        }
        if spec.endpoints.is_empty() || spec.endpoints.len() > 64 {
            return Err(invalid_input(
                "egress_endpoints_out_of_bound",
                "approved endpoint set size is outside its bound",
            ));
        }
        for endpoint in &spec.endpoints {
            if !is_dns_hostname(&endpoint.host) {
                return Err(egress_error(
                    "egress_endpoint_denied",
                    "approved set holds a non-DNS endpoint",
                ));
            }
            if endpoint.port != APPROVED_PORT {
                return Err(egress_error(
                    "egress_endpoint_denied",
                    "approved set holds a non-approved port",
                ));
            }
        }
        if spec.appcontainer_sid.is_empty() {
            return Err(invalid_input(
                "egress_sid_missing",
                "egress needs the intended AppContainer SID",
            ));
        }
        if appcontainer_sid_len(&spec.appcontainer_sid).is_none() {
            return Err(invalid_input(
                "egress_sid_invalid",
                "intended SID is not a complete AppContainer SID",
            ));
        }
        Ok(())
    }

    pub fn pipe_id(&self) -> &str {
        &self.inner.pipe_id
    }

    pub fn attempt_id(&self) -> &str {
        &self.inner.attempt_id
    }

    pub fn start_snapshot(&self) -> Vec<IpAddr> {
        self.inner.start_addrs.clone()
    }

    pub fn step_timings(&self) -> StepTimings {
        match self.inner.step.lock() {
            Ok(step) => step.clone(),
            Err(_) => StepTimings::default(),
        }
    }

    pub fn counters(&self) -> EgressCounters {
        match self.inner.counters.lock() {
            Ok(counters) => counters.clone(),
            Err(_) => EgressCounters::default(),
        }
    }

    pub fn metadata(&self) -> Vec<MetadataRecord> {
        match self.inner.metadata.lock() {
            Ok(log) => log.clone(),
            Err(_) => Vec::new(),
        }
    }

    pub(super) fn now(&self) -> Instant {
        self.inner.deps.clock.now()
    }

    pub fn active_tunnels(&self) -> usize {
        self.inner.tunnels.in_use()
    }

    pub fn resolver_slots_in_use(&self) -> usize {
        self.inner.resolver_gate.in_use()
    }

    pub fn set_idle_scan_ms(&self, ms: u64) {
        self.inner.idle_scan_ms.store(ms.max(1), Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn is_name_live(name: &str) -> bool {
        live_contains(name)
    }

    pub(crate) fn push_metadata(&self, kind: &str, host: &str, port: u16, verdict: &str) {
        let seq = self.inner.next_meta.fetch_add(1, Ordering::SeqCst);
        let record = MetadataRecord {
            seq,
            kind: kind.to_string(),
            attempt_id: self.inner.attempt_id.clone(),
            host: host.to_string(),
            port,
            verdict: verdict.to_string(),
            elapsed_ms: 0,
        };
        if let Ok(mut log) = self.inner.metadata.lock() {
            if log.len() >= MAX_METADATA_RECORDS {
                if let Ok(mut c) = self.inner.counters.lock() {
                    c.metadata_overflow += 1;
                }
                return;
            }
            log.push(record);
        }
    }

    pub fn handle_client(&self, client: TcpStream) -> Result<u64, WeftonError> {
        let permit = self.inner.tunnels.acquire("egress_busy").inspect_err(|_| {
            if let Ok(mut c) = self.inner.counters.lock() {
                c.tunnels_denied += 1;
            }
            self.push_metadata("connect", "", 0, "busy");
        })?;
        let id = self.inner.next_tunnel.fetch_add(1, Ordering::SeqCst);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let cancel_clone = client.try_clone().map_err(|_| {
            self.push_metadata("connect", "", 0, "cancel_clone_failed");
            egress_error("egress_io_failed", "client stream is not clonable")
        })?;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut live = lock(&self.inner.live, "tunnel registry unavailable")?;
            live.push(TunnelRecord {
                id,
                done_rx,
                cancel_sockets: vec![cancel_clone],
                last_activity: Arc::new(Mutex::new(self.now())),
                idle_marked: false,
                cancel: Arc::clone(&cancel),
            });
        }
        let this = self.clone();
        std::thread::spawn(move || {
            lower_thread_priority();
            this.serve_one(id, client, done_tx, cancel, permit);
        });
        Ok(id)
    }

    fn serve_one(
        &self,
        id: u64,
        client: TcpStream,
        done_tx: std::sync::mpsc::Sender<()>,
        cancel: Arc<AtomicBool>,
        permit: SlotPermit,
    ) {
        let verdict = self.serve_one_inner(id, &client, &cancel);
        drop(client);
        self.push_metadata("tunnel", "", 0, verdict);
        complete_tunnel(&self.inner.live, id, permit, done_tx);
    }

    fn serve_one_inner(
        &self,
        id: u64,
        client: &TcpStream,
        cancel: &Arc<AtomicBool>,
    ) -> &'static str {
        let budget_at_start = self.connect_budget_ms();
        let head_deadline = self.now()
            + Duration::from_millis(self.inner.head_timeout_ms.min(budget_at_start.max(1)));
        let head_started = self.now();
        let mut reader = match client.try_clone() {
            Ok(reader) => reader,
            Err(_) => {
                if let Ok(mut c) = self.inner.counters.lock() {
                    c.tunnels_denied += 1;
                }
                return "denied_head";
            }
        };
        let mut head: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 1024];
        let head_len = loop {
            if self.inner.shutdown.load(Ordering::SeqCst) || cancel.load(Ordering::SeqCst) {
                break None;
            }
            let left = head_deadline.saturating_duration_since(self.now());
            if left.is_zero() {
                break None;
            }
            if reader
                .set_read_timeout(Some(left.min(Duration::from_millis(250))))
                .is_err()
            {
                break None;
            }
            match reader.read(&mut chunk) {
                Ok(0) => break None,
                Ok(n) => head.extend_from_slice(&chunk[..n]),
                Err(e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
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
        let _ = reader.set_read_timeout(None);
        let _ = client.set_read_timeout(None);
        drop(reader);
        let _head_len = match head_len {
            Some(len) => len,
            None => {
                let _ = client_reply(client, 400);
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
                    let _ = client_reply(client, 502);
                    return "denied_forward";
                }
                if client_reply(client, 200).is_err() {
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
                let client_read = match client.try_clone() {
                    Ok(side) => side,
                    Err(_) => return "denied_reply",
                };
                let client_write = match client.try_clone() {
                    Ok(side) => side,
                    Err(_) => return "denied_reply",
                };
                let upstream_read = match upstream.try_clone() {
                    Ok(side) => side,
                    Err(_) => return "denied_reply",
                };
                let outcome = relay_pair(
                    StreamBox::Tcp(client_read),
                    StreamBox::Tcp(client_write),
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
                let _ = client_reply(client, 403);
                "denied"
            }
        }
    }

    fn watchdog_loop(&self) {
        while !self.inner.shutdown.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
            let idle_ms = self.inner.idle_scan_ms.load(Ordering::SeqCst);
            if let Ok(mut live) = self.inner.live.lock() {
                let now = self.now();
                for record in live.iter_mut() {
                    let idle = record
                        .last_activity
                        .lock()
                        .map(|last| now.saturating_duration_since(*last).as_millis() as u64)
                        .unwrap_or(0);
                    if idle > idle_ms && !record.idle_marked {
                        record.idle_marked = true;
                        record.cancel.store(true, Ordering::SeqCst);
                        for stream in &record.cancel_sockets {
                            let _ = stream.shutdown(std::net::Shutdown::Both);
                        }
                        if let Ok(mut c) = self.inner.counters.lock() {
                            c.tunnels_closed_idle += 1;
                        }
                    }
                }
            }
        }
        self.cancel_all_io();
    }

    fn cancel_all_io(&self) {
        if let Ok(live) = self.inner.live.lock() {
            for record in live.iter() {
                record.cancel.store(true, Ordering::SeqCst);
                for stream in &record.cancel_sockets {
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                }
            }
        }
    }

    pub(crate) fn connect_budget_ms(&self) -> u64 {
        match self.inner.absolute_end {
            Some(end) => self
                .inner
                .io_budget_ms
                .min(end.saturating_duration_since(self.now()).as_millis() as u64),
            None => self.inner.io_budget_ms,
        }
    }

    pub(crate) fn shutdown_now(&self) {
        self.inner.shutdown.store(true, Ordering::SeqCst);
        self.cancel_all_io();
    }

    pub(crate) fn join_watchdog(&self) {
        let handle = self
            .inner
            .watchdog
            .lock()
            .map(|mut g| g.take())
            .unwrap_or(None);
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    pub fn stop(self) -> Result<StopEvidence, WeftonError> {
        // Joins always run on the real clock (see the note at the error-path
        // join above): budgets use the injected clock, thread waits do not.
        self.stop_before(Instant::now() + Duration::from_millis(STOP_JOIN_MS))
    }

    pub(super) fn stop_before(self, end: Instant) -> Result<StopEvidence, WeftonError> {
        let started = Instant::now();
        self.shutdown_now();
        let mut unconfirmed = 0usize;
        let watchdog = self
            .inner
            .watchdog
            .lock()
            .map(|mut guard| guard.take())
            .unwrap_or(None);
        if let Some(handle) = watchdog
            && !join_before(handle, end)
        {
            unconfirmed += 1;
        }
        #[cfg(windows)]
        {
            let listeners = self
                .inner
                .listener
                .lock()
                .map(|mut guard| std::mem::take(&mut *guard))
                .unwrap_or_default();
            for handle in listeners {
                if !join_before(handle, end) {
                    unconfirmed += 1;
                }
            }
        }
        let mut pending: Vec<(u64, std::sync::mpsc::Receiver<()>)> = Vec::new();
        if let Ok(mut live) = self.inner.live.lock() {
            for record in live.drain(..) {
                pending.push((record.id, record.done_rx));
            }
        }
        for (id, rx) in pending {
            let left = end.saturating_duration_since(Instant::now());
            if rx.recv_timeout(left).is_err() {
                unconfirmed += 1;
                let _ = id;
            }
        }
        unconfirmed += self.inner.resolver_gate.join_pending(end);
        release_pipe_name(self.inner.pipe_id.as_str());
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let evidence = StopEvidence {
            pipe_id: self.inner.pipe_id.clone(),
            tunnels_unconfirmed: unconfirmed,
            active_after: self.inner.tunnels.in_use(),
            elapsed_ms,
            counters: self.counters(),
        };
        if unconfirmed > 0 || evidence.active_after > 0 {
            return Err(invalid_input(
                "egress_stop_unconfirmed",
                "tunnel joins did not complete inside the stop bound",
            ));
        }
        Ok(evidence)
    }
}

fn join_before(handle: std::thread::JoinHandle<()>, deadline: Instant) -> bool {
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = handle.join();
    true
}

fn client_reply(client: &TcpStream, status: u16) -> std::io::Result<()> {
    let line: &[u8] = match status {
        200 => b"HTTP/1.1 200 Connection Established\r\nContent-Length: 0\r\n\r\n",
        400 => b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        403 => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        502 => b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        _ => b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    };
    let mut writer = client.try_clone()?;
    writer.write_all(line)?;
    writer.flush()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopEvidence {
    pub pipe_id: String,
    pub tunnels_unconfirmed: usize,
    pub active_after: usize,
    pub elapsed_ms: u64,
    pub counters: EgressCounters,
}
