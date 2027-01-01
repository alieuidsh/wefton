//! The model relay of one turn, Linux only.
//!
//! The host starts the embedded gateway with the person's key and a token that
//! is good for this turn, and offers it on a unix socket that is bound into
//! that turn's sandbox. In the sandbox [`forward_main`] listens on loopback and
//! passes to the socket, so the turn needs no network of its own for the model.
//! The key stays on the host; dropping the [`TurnRelay`] ends the token.

use std::ffi::OsString;
use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::json;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort};

use wefton_contracts::turn_contract::{RouteBusy, TurnProviderUsage, TurnRequest, TurnUsage};
use wefton_contracts::usage_records::TokenCounters;
use wefton_gateway::budget::{AdmitFail, Ask, Books, Ended, Grant, NotAdmitted, TurnBudget};
use wefton_gateway::state::{EntryHealth, EntryState, HealthSink};

use wefton_usage::api_route::{self, Limit};

use super::gateway_host::{GatewayHost, LaunchedGateway};

/// The first argument that turns the program into the forwarder of a sandbox.
pub const FORWARD_FLAG: &str = "--wefton-relay-forward";

/// How long the requests of an ended turn may take to settle.
const SETTLE_WAIT: Duration = Duration::from_secs(5);

/// Where a turn's requests go. The key is used here and nowhere else.
pub struct Upstream<'a> {
    pub provider: &'a str,
    pub base_url: &'a str,
    pub key: &'a str,
    pub model: &'a str,
    /// Tokens this turn may use.
    pub turn_tokens: u64,
    /// The account of today, shared by every turn of the route.
    pub day: Arc<StoredDay>,
    /// The turn's own private session folder, already there. The relay
    /// makes only its own socket folder inside it; nothing goes to /tmp.
    pub session_dir: &'a Path,
}

fn refused(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{en} / {zh}"),
        details: [("reason".to_string(), JsonValue::String(reason.to_string()))].into(),
    }
}

fn unavailable() -> WeftonError {
    refused(
        "turn_relay_unavailable",
        "the model relay of this turn could not be started; nothing was sent",
        "無法啟動本回合的模型轉接；未送出任何資料",
    )
}

/// One running relay. Dropping it ends the accept thread, stops the
/// gateway and removes the socket.
pub struct TurnRelay {
    // Held for their Drop: the gateway stops, then the folder goes, and
    // the route's secrets unregister last, so every text written while
    // the relay dies is still masked.
    gateway: LaunchedGateway,
    stopping: Arc<AtomicBool>,
    accept: Option<std::thread::JoinHandle<()>>,
    socket: PathBuf,
    // None when the socket lives in a folder the caller owns.
    _folder: Option<tempfile::TempDir>,
    model: String,
    api: String,
    budget: Arc<TurnBudget>,
    books: Arc<StoredBooks>,
    secrets: Vec<wefton_foundation::redact::ScopedSecret>,
}

impl std::fmt::Debug for TurnRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnRelay")
            .field("socket", &self.socket)
            .field("model", &self.model)
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

impl TurnRelay {
    /// The host socket to bind into the sandbox.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The token of this turn. It goes into the program's private
    /// configuration file, never into arguments or the environment.
    pub fn token(&self) -> &str {
        self.gateway.token()
    }

    /// The only model name the token is good for: the name of the route.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The wire form the program has to speak.
    pub fn api(&self) -> &str {
        &self.api
    }

    /// The end of the turn: nothing new is accepted, requests under way get
    /// a moment to end by themselves, the gateway stops, and only then are
    /// the books read. An attempt still open at the stop settles as cut.
    pub fn finish(&mut self) {
        self.stop_accepting();
        let until = std::time::Instant::now() + SETTLE_WAIT;
        while self.budget.open_attempts() > 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.gateway.stop();
        // The last request's task may settle a moment after the stop.
        let until = std::time::Instant::now() + SETTLE_WAIT;
        while self.budget.open_attempts() > 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.books.end();
    }

    /// Say whose turn this is, so that what it used is found again when its
    /// host ends before the turn is recorded.
    pub fn name_turn(&self, turn: &TurnRequest) -> Result<(), WeftonError> {
        self.books.name_turn(turn)
    }

    fn stop_accepting(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        // The loop polls the flag, so it ends even when nothing connects.
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }

    /// What all requests of the turn used; `None` when none was sent. The
    /// providers say which entry really served each request.
    pub fn usage(&self) -> Option<TurnUsage> {
        let totals = self.budget.totals();
        let used = totals.requests > 0
            || totals.counted() > 0
            || totals.cache_read.is_some_and(|cached| cached > 0);
        used.then(|| TurnUsage {
            counters: TokenCounters {
                input_count: Some(totals.input),
                output_count: Some(totals.output),
                cache_read_count: totals.cache_read,
                cache_write_count: totals.cache_write,
                total_count: totals.counted().checked_add(totals.cache_read.unwrap_or(0)),
            },
            source: api_route::RUNTIME.to_string(),
            model: Some(self.model.clone()),
            providers: self
                .budget
                .provider_totals()
                .into_iter()
                .map(|((provider, model), served)| TurnProviderUsage {
                    provider,
                    model,
                    day: Some(served.day),
                    requests: served.sums.requests,
                    input: Some(served.sums.input),
                    output: Some(served.sums.output),
                    cache_read: served.sums.cache_read,
                    cache_write: served.sums.cache_write,
                    estimated: served.sums.estimated,
                    cost: served.sums.cost,
                })
                .collect(),
            reasoning_count: None,
            requests: Some(totals.requests),
        })
    }

    /// The limit that ended the turn: not a fault to retry.
    pub fn limit_reached(&self) -> Option<AdmitFail> {
        self.budget.limit_reached()
    }

    /// Whether the program got an answer in this turn.
    pub fn answered(&self) -> bool {
        self.budget.answered()
    }

    /// The last request found the route busy: the turn is a wait, not a fault.
    pub fn busy(&self) -> Option<RouteBusy> {
        self.budget.busy().map(|busy| RouteBusy {
            named: busy.named,
            unnamed: busy.unnamed,
            others: busy.others,
            others_zh: busy.others_zh,
        })
    }

    /// The address the program uses when the forwarder listens on `port`.
    pub fn base_url(port: u16) -> String {
        format!("http://127.0.0.1:{port}/v1")
    }
}

impl Drop for TurnRelay {
    fn drop(&mut self) {
        self.stop_accepting();
        let _ = std::fs::remove_file(&self.socket);
        let _ = self.gateway.stop();
    }
}

fn pipe<R, W>(mut from: R, mut to: W, done: impl FnOnce(&W))
where
    R: std::io::Read,
    W: Write,
{
    let _ = std::io::copy(&mut from, &mut to);
    done(&to);
}

/// At most this many proxied connections at once; the rest are
/// refused by closing them. A turn talks to one model at a time.
const MAX_RELAY_CONNECTIONS: u64 = 32;

/// One proxied connection against the cap. Both copy threads hold it,
/// so the count drops when the slower direction ends.
struct ConnectionGuard {
    live: Arc<AtomicU64>,
}

impl ConnectionGuard {
    fn acquire(live: &Arc<AtomicU64>) -> Option<Arc<ConnectionGuard>> {
        let mut now = live.load(Ordering::SeqCst);
        loop {
            if now >= MAX_RELAY_CONNECTIONS {
                return None;
            }
            match live.compare_exchange_weak(now, now + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => {
                    return Some(Arc::new(ConnectionGuard { live: live.clone() }));
                }
                Err(seen) => now = seen,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Copy one way with every piece masked: a key split across pieces is
/// still masked, because `feed` holds the tail back for the next piece.
fn pipe_masked<R, W>(mut from: R, mut to: W, masking: &mut RelayMasking, done: impl FnOnce(&W))
where
    R: std::io::Read,
    W: Write,
{
    let mut piece = [0u8; 8192];
    loop {
        match from.read(&mut piece) {
            Ok(0) => break,
            Ok(seen) => {
                if to.write_all(&masking.feed(&piece[..seen])).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = to.write_all(&masking.finish());
    done(&to);
}

/// Pass every accepted connection to the gateway until `stop` is set.
/// The listener goes nonblocking and the flag is polled, so the loop
/// ends on its own; past the cap a connection is closed at once. When
/// the listener cannot go nonblocking the loop serves nothing, so the
/// relay fails closed instead of leaking its thread.
fn accept_loop(
    listener: UnixListener,
    stop: &AtomicBool,
    port: u16,
    live: Arc<AtomicU64>,
    masking: &RelayMasking,
) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((unix, _)) => {
                let Some(guard) = ConnectionGuard::acquire(&live) else {
                    continue;
                };
                if let Ok(tcp) = TcpStream::connect(("127.0.0.1", port)) {
                    join_masked(tcp, unix, masking, guard);
                }
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Copy both ways until both sides are finished. The guard, when one is
/// passed, is held by both copy threads.
fn join(tcp: TcpStream, unix: UnixStream, guard: Option<Arc<ConnectionGuard>>) {
    let (Ok(tcp_back), Ok(unix_back)) = (tcp.try_clone(), unix.try_clone()) else {
        return;
    };
    let first = guard.clone();
    std::thread::spawn(move || {
        let _held = first;
        pipe(tcp_back, unix_back, |to| {
            let _ = to.shutdown(Shutdown::Write);
        });
    });
    std::thread::spawn(move || {
        let _held = guard;
        pipe(unix, tcp, |to| {
            let _ = to.shutdown(Shutdown::Write);
        });
    });
}

/// Copy both ways with what `tcp` sends toward `unix` masked: the host
/// side of the relay, where `tcp` is the gateway and `unix` leads to the
/// sandbox. The sandbox-side forwarder uses [`join`]: it must never see
/// the key's forms.
fn join_masked(
    tcp: TcpStream,
    unix: UnixStream,
    masking: &RelayMasking,
    guard: Arc<ConnectionGuard>,
) {
    let (Ok(tcp_back), Ok(unix_back)) = (tcp.try_clone(), unix.try_clone()) else {
        return;
    };
    let mut toward_sandbox = masking.clone();
    let first = guard.clone();
    std::thread::spawn(move || {
        let _held = first;
        pipe_masked(tcp_back, unix_back, &mut toward_sandbox, |to| {
            let _ = to.shutdown(Shutdown::Write);
        });
    });
    std::thread::spawn(move || {
        let _held = guard;
        pipe(unix, tcp, |to| {
            let _ = to.shutdown(Shutdown::Write);
        });
    });
}

/// The one masking for everything that leaves the relay toward the
/// sandbox: the exact bytes of every entry's key, its JSON-escaped form,
/// and its base64 form. Byte search, longest first, never by pattern: the
/// agent's own work passes through byte for byte. A hit is overwritten
/// with `*` per byte, keeping the length: this masking runs on framed
/// HTTP bytes, where a shorter replacement would corrupt chunk sizes and
/// content lengths. `feed` holds back only
/// an end that could be the beginning of a held form, so a key split across
/// pieces is still masked while the end of an answer on a connection that
/// stays open goes out at once; `finish` flushes what is held.
#[derive(Clone)]
struct RelayMasking {
    /// Held forms, longest first; empty forms are never held.
    forms: Vec<Vec<u8>>,
    /// First bytes of held forms, to skip plain bytes fast.
    starts: [bool; 256],
    held: Vec<u8>,
}

impl RelayMasking {
    fn new(forms: &[Vec<u8>]) -> Self {
        let mut forms: Vec<Vec<u8>> = forms
            .iter()
            .filter(|form| !form.is_empty())
            .cloned()
            .collect();
        forms.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
        forms.dedup();
        let mut starts = [false; 256];
        for form in &forms {
            starts[form[0] as usize] = true;
        }
        Self {
            forms,
            starts,
            held: Vec::new(),
        }
    }

    /// Mask one piece of a stream; an end that may begin a form waits.
    fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.held.extend_from_slice(bytes);
        self.mask_held(false)
    }

    /// Flush what is still held, masked.
    fn finish(&mut self) -> Vec<u8> {
        self.mask_held(true)
    }

    /// Mask one whole body.
    #[cfg(test)]
    fn mask_bytes(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = self.feed(bytes);
        out.extend_from_slice(&self.finish());
        out
    }

    /// One left-to-right pass over the held bytes: at each byte the
    /// longest held form wins and anything else passes unchanged. Unless
    /// this is the `last` piece, the pass stops where everything left could
    /// still grow into a form.
    fn mask_held(&mut self, last: bool) -> Vec<u8> {
        let held = &self.held;
        let mut out = Vec::with_capacity(held.len());
        let mut at = 0;
        while at < held.len() {
            let left = &held[at..];
            if !self.starts[left[0] as usize] {
                out.push(left[0]);
                at += 1;
                continue;
            }
            if !last
                && self
                    .forms
                    .iter()
                    .any(|form| form.len() > left.len() && form.starts_with(left))
            {
                break;
            }
            match self.forms.iter().find(|form| left.starts_with(form)) {
                Some(form) => {
                    out.extend(std::iter::repeat_n(b'*', form.len()));
                    at += form.len();
                }
                None => {
                    out.push(left[0]);
                    at += 1;
                }
            }
        }
        self.held.drain(..at);
        out
    }
}

/// A route's keys, held for the turn: the scoped registrations that make
/// every host-side scrub mask them, and the byte forms the wire masking
/// holds. Built before the first request; dropped with the relay.
struct RouteSecrets {
    guards: Vec<wefton_foundation::redact::ScopedSecret>,
    forms: Vec<Vec<u8>>,
}

/// Register every entry's key as a held secret for the turn, in every form
/// the gateway masks. A key shorter than the redaction floor
/// cannot be held, so the relay refuses it outright: serving with a key
/// that masking cannot see would leak it.
fn hold_route_secrets(entries: &[Entry<'_>]) -> Result<RouteSecrets, WeftonError> {
    // Same floor as `wefton_foundation::redact` (REMEMBER_MIN): shorter
    // values would mask ordinary words.
    const HOLD_MIN: usize = 8;
    let mut texts: Vec<String> = Vec::new();
    for entry in entries {
        if entry.key.len() < HOLD_MIN {
            return Err(refused(
                "route_key_too_short",
                "the route's key is too short to mask safely; use a key of at least 8 characters",
                "此路由的金鑰太短，無法安全遮罩；請使用至少 8 個字元的金鑰",
            ));
        }
        for form in wefton_gateway::routes::key_forms(entry.key) {
            if !texts.contains(&form) {
                texts.push(form);
            }
        }
    }
    let mut guards = Vec::with_capacity(texts.len());
    for text in &texts {
        if let Some(guard) = wefton_foundation::redact::remember_scoped_secret(text) {
            guards.push(guard);
        }
    }
    let forms = texts.iter().map(|text| text.as_bytes().to_vec()).collect();
    Ok(RouteSecrets { guards, forms })
}

/// One entry behind the route's model name, with its key.
pub(crate) struct Entry<'a> {
    pub(crate) provider: &'a str,
    pub(crate) base_url: &'a str,
    pub(crate) key: &'a str,
    pub(crate) model: &'a str,
}

/// The gateway configuration for a route: every entry's provider with its
/// own key, the route's model name with the entries in order, and each
/// known provider's wire format and compat flags as data.
pub(crate) fn route_config(
    name: &str,
    entries: &[Entry<'_>],
) -> Result<wefton_gateway::config::Config, WeftonError> {
    let table = wefton_model_rules::gateway_oxllm::provider_table()?;
    let row_of = |provider: &str| table.iter().find(|row| row.id == provider);
    let mut providers: Vec<serde_json::Value> = Vec::new();
    for entry in entries {
        // Two entries of one provider are two models behind one key.
        if let Some(known) = providers
            .iter_mut()
            .find(|known| known["name"] == entry.provider)
        {
            if let Some(models) = known["models"].as_array_mut()
                && !models.iter().any(|model| model == entry.model)
            {
                models.push(entry.model.into());
            }
            continue;
        }
        let row = row_of(entry.provider);
        let mut provider = json!({
            "name": entry.provider,
            "enabled": true,
            "base_url": entry.base_url,
            "api_key": entry.key,
            "models": [entry.model],
            "api": row.map_or("openai", |row| row.api.as_str()),
        });
        if let Some(supports_store) = row.and_then(|row| row.compat_supports_store) {
            // The gateway reads `supports_store`; a camelCase key
            // would be silently ignored.
            provider["compat"] = json!({ "supports_store": supports_store });
        }
        providers.push(provider);
    }
    let targets: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| json!({ "provider": entry.provider, "model": entry.model }))
        .collect();
    let mut virtual_models = serde_json::Map::new();
    virtual_models.insert(name.to_owned(), serde_json::Value::Array(targets.clone()));
    // pi starts with a fixed `--model wefton` (the sandbox argument list
    // is fixed before the turn), so the turn's entries answer that name
    // too. Same entries, same budget: no other route opens.
    virtual_models.insert(
        wefton_transports::pi_pi::PI_MODEL.to_owned(),
        serde_json::Value::Array(targets),
    );
    serde_json::from_value(json!({
        "server": {"host": "127.0.0.1", "port": 0},
        "providers": providers,
        "virtual_models": virtual_models,
    }))
    .map_err(|_| unavailable())
}

/// Start the relay for one turn to one provider, with its socket in a folder
/// of its own inside the session folder.
pub fn open_relay(upstream: &Upstream<'_>) -> Result<TurnRelay, WeftonError> {
    let place = Place::folder(upstream.session_dir)?;
    open_upstream(upstream, place)
}

/// As [`open_relay`], with the socket at a fixed path.
pub fn open_relay_at(upstream: &Upstream<'_>, socket: &Path) -> Result<TurnRelay, WeftonError> {
    open_upstream(upstream, Place::at(socket)?)
}

fn open_upstream(upstream: &Upstream<'_>, place: Place) -> Result<TurnRelay, WeftonError> {
    let books = StoredBooks::fixed(&upstream.day, upstream.turn_tokens);
    serve(
        upstream.provider,
        &api_route::client_api(upstream.provider),
        &[Entry {
            provider: upstream.provider,
            base_url: upstream.base_url,
            key: upstream.key,
            model: upstream.model,
        }],
        books,
        RelaySource::Explicit(None),
        place,
    )
}

/// Where the relay's socket lies.
pub(crate) struct Place {
    socket: PathBuf,
    /// Set when the relay made the folder and removes it again.
    folder: Option<tempfile::TempDir>,
}

impl Place {
    /// A private folder inside the turn's session folder. Nothing goes to
    /// /tmp and no start removes anything by a pattern of names; what a
    /// killed turn leaves goes away with its session.
    pub(crate) fn folder(session_dir: &Path) -> Result<Self, WeftonError> {
        let folder = tempfile::Builder::new()
            .prefix("turn-relay-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(session_dir)
            .map_err(|_| unavailable())?;
        Ok(Self {
            socket: folder.path().join("model.sock"),
            folder: Some(folder),
        })
    }

    /// A fixed path in the turn's state folder, which the sandbox mounts. A
    /// file or link a crashed turn left there is removed, never followed.
    fn at(socket: &Path) -> Result<Self, WeftonError> {
        match std::fs::remove_file(socket) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(unavailable()),
        }
        Ok(Self {
            socket: socket.to_path_buf(),
            folder: None,
        })
    }
}

pub(crate) enum RelaySource {
    Explicit(Option<StoredHealth>),
    Stored(super::paid_models::PaidConsent, StoredHealth),
}

/// Start the gateway for the entries and offer it on the socket.
pub(crate) fn serve(
    name: &str,
    api: &str,
    entries: &[Entry<'_>],
    books: StoredBooks,
    source: RelaySource,
    place: Place,
) -> Result<TurnRelay, WeftonError> {
    if entries.is_empty() {
        return Err(unavailable());
    }
    let mut route_secrets = hold_route_secrets(entries)?;
    let config = route_config(name, entries)?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let gateway = GatewayHost::new()?.start(config)?;
    let books = Arc::new(books);
    let free = entries
        .iter()
        .filter(|entry| wefton_model_rules::gateway_oxllm::free_model(entry.provider, entry.model))
        .map(|entry| (entry.provider.to_owned(), entry.model.to_owned()))
        .collect();
    let budget = Arc::new(TurnBudget::on(books.clone()).with_free(free));
    gateway.set_budget(budget.clone());
    let health = match source {
        RelaySource::Stored(_consent, health) => Some(health),
        RelaySource::Explicit(health) => health,
    };
    if let Some(health) = health {
        gateway.set_health_sink(Arc::new(health));
    }
    // The turn's token is held like a key: pi carries it legitimately,
    // but no text may quote it back out.
    if let Some(guard) = wefton_foundation::redact::remember_scoped_secret(gateway.token()) {
        route_secrets.guards.push(guard);
    }
    let masking = RelayMasking::new(&route_secrets.forms);
    let port = gateway.port();
    let Place { socket, folder } = place;
    // A deep session folder can be too long for a socket address; the
    // open folder then stands for its path while binding. The socket
    // itself is still made in the session folder.
    let (_held, address) =
        super::host_service_ipc::socket_address(&socket).map_err(|_| unavailable())?;
    let listener = UnixListener::bind(&address).map_err(|_| unavailable())?;
    drop(_held);
    let stopping = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicU64::new(0));
    let accept = std::thread::spawn({
        let stop = stopping.clone();
        move || accept_loop(listener, &stop, port, live, &masking)
    });
    Ok(TurnRelay {
        gateway,
        stopping,
        accept: Some(accept),
        socket,
        _folder: folder,
        model: name.to_owned(),
        api: api.to_owned(),
        budget,
        books,
        secrets: route_secrets.guards,
    })
}

/// Start the relay for a stored route of this data folder: a named route, a
/// single stored provider, or the route of all keys. Whether a turn may start
/// at all is decided before this, where every other quota is.
pub fn open_turn_relay(
    data_dir: &Path,
    route: &str,
    session_dir: &Path,
) -> Result<TurnRelay, WeftonError> {
    let consent =
        super::paid_models::check(super::paid_models::stored_consent(data_dir), data_dir, None)?;
    open_stored(consent, data_dir, route, Place::folder(session_dir)?)
}

/// As [`open_turn_relay`], with the socket at a fixed path.
pub(crate) fn open_turn_relay_at(
    consent: super::paid_models::PaidConsent,
    data_dir: &Path,
    route: &str,
    socket: &Path,
) -> Result<TurnRelay, WeftonError> {
    open_stored(consent, data_dir, route, Place::at(socket)?)
}

fn open_stored(
    consent: super::paid_models::PaidConsent,
    data_dir: &Path,
    route: &str,
    place: Place,
) -> Result<TurnRelay, WeftonError> {
    let (route, resolved) = crate::api_route_command::resolve_route(consent, data_dir, route)?;
    super::n01_status::settle_dead_attempts(&data_store(data_dir)?)?;
    let mut entries: Vec<Entry<'_>> = Vec::with_capacity(resolved.len());
    for entry in &resolved {
        entries.push(Entry {
            provider: &entry.provider,
            base_url: &entry.base_url,
            key: entry.key()?,
            model: &entry.model,
        });
    }
    serve(
        &route.name,
        &route.api,
        &entries,
        StoredBooks::new(data_dir, &route.name, None),
        RelaySource::Stored(consent, StoredHealth::new(data_dir, &route.name)),
        place,
    )
}

/// The books of one turn in the data folder: they hold over a restart, are
/// shared by turns running at once, and read the limits anew every time.
pub(crate) struct StoredBooks {
    data_dir: PathBuf,
    book: api_route::Book,
    /// Ends the store did not take yet. Until it does, their whole
    /// reservations count.
    unsettled: std::sync::Mutex<Vec<(u64, api_route::Used)>>,
}

impl StoredBooks {
    pub(crate) fn new(data_dir: &Path, route: &str, fixed: Option<api_route::Limits>) -> Self {
        static TURNS: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let runner = api_route::Runner {
            pid,
            started: wefton_process::owner_process::start_identity(pid).unwrap_or_default(),
        };
        let one = TURNS.fetch_add(1, Ordering::SeqCst);
        let id = format!("{}\0{pid}\0{one}\0{}", runner.started, now_unix());
        Self {
            data_dir: data_dir.to_path_buf(),
            book: api_route::Book {
                id: wefton_foundation::sha256_hex(id.as_bytes()),
                route: route.to_owned(),
                runner,
                fixed,
            },
            unsettled: std::sync::Mutex::default(),
        }
    }

    /// One account with limits given by the caller, for a relay that no
    /// stored route describes.
    pub(crate) fn fixed(day: &StoredDay, turn_tokens: u64) -> Self {
        let limits = api_route::Limits {
            turn: Limit::Tokens(turn_tokens),
            day: Limit::Tokens(day.limit),
            single: true,
        };
        Self::new(&day.data_dir, &day.name, Some(limits))
    }

    fn name_turn(&self, turn: &TurnRequest) -> Result<(), WeftonError> {
        api_route::name_turn(
            &data_store(&self.data_dir)?,
            &self.book,
            &turn.project_id,
            &turn.agent_id,
            &turn.turn_id,
            std::slice::from_ref(&turn.message_id),
            now_unix(),
        )
    }

    /// Offer the store again what it did not take.
    fn settle_rest(&self, store: &dyn StorePort) {
        let mut rest = self
            .unsettled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rest.retain(|(attempt, used)| {
            api_route::settle(store, &self.book.id, *attempt, used).is_err()
        });
    }

    /// The turn is over. A turn with a name keeps its row until its record is
    /// written; any other has nothing left to say.
    pub(crate) fn end(&self) {
        let Ok(store) = data_store(&self.data_dir) else {
            return;
        };
        self.settle_rest(&store);
        let named = store
            .get(api_route::TURNS, &self.book.id)
            .is_ok_and(|row| row.is_some_and(|row| row.fields.contains_key("project")));
        if !named {
            let _ = api_route::drop_settled(&store, &self.book.id);
        }
    }
}

impl Books for StoredBooks {
    fn open(&self, ask: &Ask<'_>) -> Result<Grant, NotAdmitted> {
        // Without its books nothing is let through.
        let store = data_store(&self.data_dir).map_err(|_| NotAdmitted::NoBooks)?;
        self.settle_rest(&store);
        let asked = api_route::Reserve {
            attempt: ask.attempt,
            provider: ask.provider,
            model: ask.model,
            input: ask.input,
            want: ask.want,
            taken: ask.taken,
            free: ask.free,
        };
        match api_route::reserve(&store, &self.book, &asked, now_unix()) {
            Ok(Ok(got)) => Ok(Grant {
                limited: got.limited,
                tokens: got.tokens,
                day: got.day,
            }),
            Ok(Err(spent)) => Err(NotAdmitted::Limit(match spent {
                api_route::Spent::Turn(limit) => AdmitFail::Turn { limit },
                api_route::Spent::RouteDay(limit) => AdmitFail::RouteDay { limit },
                api_route::Spent::ProviderDay(limit) => AdmitFail::ProviderDay {
                    provider: ask.provider.to_owned(),
                    limit,
                },
            })),
            Err(_) => Err(NotAdmitted::NoBooks),
        }
    }

    fn settle(&self, ended: &Ended<'_>) {
        let sums = &ended.sums;
        let used = api_route::Used {
            counted: ended.keep,
            requests: sums.requests,
            input: sums.input,
            output: sums.output,
            cache_read: sums.cache_read,
            cache_write: sums.cache_write,
            estimated: sums.estimated,
            free: ended.free,
            cost: sums.cost,
            reported: ended.reported,
        };
        let booked = data_store(&self.data_dir)
            .and_then(|store| api_route::settle(&store, &self.book.id, ended.attempt, &used));
        if booked.is_err() {
            self.unsettled
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((ended.attempt, used));
        }
    }

    fn refused(&self, limit: &AdmitFail) {
        let (name, limit) = match limit {
            AdmitFail::Turn { .. } => return,
            AdmitFail::RouteDay { limit } => (self.book.route.as_str(), *limit),
            AdmitFail::ProviderDay { provider, limit } => (provider.as_str(), *limit),
        };
        if let Ok(store) = data_store(&self.data_dir) {
            let _ = api_route::refused(&store, name, Limit::Tokens(limit), now_unix());
        }
    }
}

/// One name's day account in the data folder.
pub struct StoredDay {
    data_dir: PathBuf,
    name: String,
    limit: u64,
}

impl StoredDay {
    pub fn new(data_dir: &Path, name: &str, limit: u64) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            name: name.to_owned(),
            limit,
        }
    }

    /// Tokens counted today.
    pub fn used(&self) -> Result<u64, WeftonError> {
        Ok(api_route::day_use(&data_store(&self.data_dir)?, &self.name, now_unix())?.used)
    }
}

/// Entry health notes of one route, so `api-route list` shows them with no
/// gateway running.
const HEALTH: &str = "api-route-health";

fn now_unix() -> u64 {
    // The day is the one on this computer's clock.
    wefton_foundation::local_time::install(wefton_host_state::local_clock::utc_offset);
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn data_store(data_dir: &Path) -> Result<impl StorePort, WeftonError> {
    super::n01_status::open_store(data_dir, data_dir.to_path_buf())
}

/// Entry health of one route, persisted so `api-route list` shows it with
/// no gateway running. A note never breaks a request: failures are dropped.
#[derive(Debug)]
pub struct StoredHealth {
    data_dir: PathBuf,
    route: String,
}

impl StoredHealth {
    pub fn new(data_dir: &Path, route: &str) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            route: route.to_owned(),
        }
    }
}

impl HealthSink for StoredHealth {
    fn note(&self, provider: &str, model: Option<&str>, health: EntryHealth) {
        let Ok(store) = data_store(&self.data_dir) else {
            return;
        };
        let model = model.unwrap_or_default().to_owned();
        let state = match health.state {
            EntryState::Well => "well",
            EntryState::Waiting => "waiting",
            EntryState::Off => "off",
        }
        .to_owned();
        let entry = JsonValue::Object(
            [
                (
                    "provider".to_string(),
                    JsonValue::String(provider.to_owned()),
                ),
                ("model".to_string(), JsonValue::String(model.clone())),
                ("state".to_string(), JsonValue::String(state)),
                (
                    "until".to_string(),
                    health.until_unix.map_or(JsonValue::Null, |until| {
                        JsonValue::Number(JsonNumber::Unsigned(until))
                    }),
                ),
                (
                    "reason".to_string(),
                    JsonValue::String(health.reason.chars().take(128).collect()),
                ),
                (
                    "updated".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(now_unix())),
                ),
            ]
            .into(),
        );
        if store.get(HEALTH, &self.route).ok().flatten().is_none() {
            let _ = store.insert(
                HEALTH,
                &InsertRecord {
                    id: self.route.clone(),
                    fields: [("entries".to_string(), JsonValue::Array(Vec::new()))].into(),
                },
            );
        }
        let _ = store.update(HEALTH, &self.route, None, &mut |row| {
            let mut kept: Vec<JsonValue> = match row.fields.get("entries") {
                Some(JsonValue::Array(entries)) => entries
                    .iter()
                    .filter(|kept| {
                        let cell = |name: &str| match kept {
                            JsonValue::Object(fields) => fields.get(name),
                            _ => None,
                        };
                        cell("provider").and_then(|value| match value {
                            JsonValue::String(seen) => Some(seen.as_str()),
                            _ => None,
                        }) != Some(provider)
                            || cell("model").and_then(|value| match value {
                                JsonValue::String(seen) => Some(seen.as_str()),
                                _ => None,
                            }) != Some(model.as_str())
                    })
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            kept.push(entry.clone());
            while kept.len() > 64 {
                kept.remove(0);
            }
            row.fields
                .insert("entries".to_string(), JsonValue::Array(kept));
            Ok(Some(row.clone()))
        });
    }
}

/// Listen on loopback, pass every connection to `socket`, run the program and
/// end with its exit code.
fn forward(socket: PathBuf, port: u16, program: &[OsString]) -> std::io::Result<i32> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    // A path too long for a socket address is reached through its open folder.
    let (held, address) =
        super::host_service_ipc::socket_address(&socket).map_err(std::io::Error::other)?;
    let live = Arc::new(AtomicU64::new(0));
    std::thread::spawn(move || {
        let _held = held;
        for stream in listener.incoming() {
            let Ok(tcp) = stream else {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            // Past the cap a connection is closed at once.
            let Some(guard) = ConnectionGuard::acquire(&live) else {
                continue;
            };
            if let Ok(unix) = UnixStream::connect(&address) {
                join(tcp, unix, Some(guard));
            }
        }
    });
    let status = std::process::Command::new(&program[0])
        .args(&program[1..])
        .status()?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

/// A test-only holder: open the relay for `route`, write the socket path
/// and token to `ready`, then park until killed. The crash test kills it
/// mid-request to prove the token dies, the day's count stays right, and
/// the leftover stays inside the session. Takes `<data-dir> <route> <ready>`.
#[cfg(feature = "test-runtime")]
pub fn relay_hold_main(mut args: impl Iterator<Item = OsString>) -> ! {
    let parts: Vec<String> = args
        .by_ref()
        .take(3)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let code = match parts.as_slice() {
        [data_dir, route, ready] => {
            match open_turn_relay(Path::new(data_dir), route, Path::new(data_dir)) {
                Ok(relay) => {
                    let held = format!("{}\n{}\n", relay.socket().display(), relay.token());
                    // The relay must outlive this frame: the gateway, socket,
                    // and folder die with the process, which is the point.
                    std::mem::forget(relay);
                    if std::fs::write(ready, held).is_err() {
                        1
                    } else {
                        loop {
                            std::thread::sleep(Duration::from_secs(3_600));
                        }
                    }
                }
                Err(_) => 1,
            }
        }
        _ => 2,
    };
    std::process::exit(code)
}

/// `<socket> <port> -- <program> [argument...]`, inside a sandbox.
pub fn forward_main(mut args: impl Iterator<Item = OsString>) -> ! {
    let socket = args.next().map(PathBuf::from);
    let port = args
        .next()
        .and_then(|port| port.to_str().and_then(|port| port.parse::<u16>().ok()));
    let separator = args.next();
    let program: Vec<OsString> = args.collect();
    let code = match (socket, port, separator) {
        (Some(socket), Some(port), Some(separator)) if separator == "--" && !program.is_empty() => {
            forward(socket, port, &program).unwrap_or(126)
        }
        _ => 2,
    };
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The accept loop ends on `stop` even when no wakeup connection can
    /// reach it: the socket path is unlinked, so connecting fails.
    #[test]
    fn the_accept_loop_ends_without_a_wakeup_connection() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("model.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::fs::remove_file(&socket).unwrap();
        assert!(UnixStream::connect(&socket).is_err());
        let stop = Arc::new(AtomicBool::new(false));
        let live = Arc::new(AtomicU64::new(0));
        let worker = std::thread::spawn({
            let stop = stop.clone();
            move || accept_loop(listener, &stop, 1, live, &RelayMasking::new(&[]))
        });
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        // A leaked loop fails the test, not the suite.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = worker.join();
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the accept loop ends after stop");
    }

    /// The compat flag is written as the gateway reads it: Gemini says
    /// it takes no `store`, and the built config must carry that.
    #[test]
    fn route_config_names_the_compat_flag_as_the_gateway_reads_it() {
        let config = route_config(
            "mix",
            &[Entry {
                provider: "gemini",
                base_url: "https://generativelanguage.googleapis.com/v1beta/openai/",
                key: "k",
                model: "gemini-3.1-flash-lite",
            }],
        )
        .unwrap();
        let provider = config
            .providers
            .iter()
            .find(|provider| provider.name == "gemini")
            .unwrap();
        assert_eq!(
            provider
                .compat
                .as_ref()
                .and_then(|compat| compat.supports_store),
            Some(false)
        );
    }

    #[test]
    fn route_config_gemini_gets_supports_store_false() {
        let config = route_config(
            "route",
            &[Entry {
                provider: "gemini",
                base_url: "http://127.0.0.1:9/v1/",
                key: "k",
                model: "m",
            }],
        )
        .unwrap();
        assert_eq!(
            config.providers[0]
                .compat
                .as_ref()
                .and_then(|compat| compat.supports_store),
            Some(false)
        );
    }

    /// A key with a character JSON escapes, so the escaped form differs.
    const MASK_KEY: &str = "mask-key-\"quoted\"-0123456789";

    /// The key escaped for JSON (1) or in base64 (2).
    fn mask_form(at: usize) -> String {
        wefton_gateway::routes::key_forms(MASK_KEY).remove(at)
    }

    fn masker() -> RelayMasking {
        let forms: Vec<_> = wefton_gateway::routes::key_forms(MASK_KEY)
            .into_iter()
            .map(String::into_bytes)
            .collect();
        RelayMasking::new(&forms)
    }

    #[test]
    fn relay_masking_masks_plain_escaped_and_base64() {
        let escaped = mask_form(1);
        let b64 = mask_form(2);
        let text = format!("plain {MASK_KEY} escaped {escaped} base64 {b64} tail");
        let masked = masker().mask_bytes(text.as_bytes());
        let masked = String::from_utf8(masked).unwrap();
        // Length-preserving: framed bytes keep their sizes.
        assert_eq!(masked.len(), text.len());
        assert!(!masked.contains(MASK_KEY), "{masked}");
        assert!(!masked.contains(&escaped), "{masked}");
        assert!(!masked.contains(&b64), "{masked}");
        let filled = |form: &str| "*".repeat(form.len());
        assert!(
            masked.contains(&format!("plain {}", filled(MASK_KEY))),
            "{masked}"
        );
        assert!(
            masked.contains(&format!("escaped {}", filled(&escaped))),
            "{masked}"
        );
        assert!(
            masked.contains(&format!("base64 {}", filled(&b64))),
            "{masked}"
        );
    }

    #[test]
    fn relay_masking_masks_a_key_split_at_every_byte() {
        let forms = wefton_gateway::routes::key_forms(MASK_KEY);
        assert_eq!(
            forms.len(),
            5,
            "plain, JSON, padded and URL-safe base64, URL"
        );
        for form in forms {
            let text = format!("ab{form}cd");
            let bytes = text.as_bytes();
            let whole = masker().mask_bytes(bytes);
            let whole = String::from_utf8(whole).unwrap();
            assert!(!whole.contains(&form), "{whole}");
            for cut in 0..=bytes.len() {
                let mut masking = masker();
                let mut out = masking.feed(&bytes[..cut]);
                out.extend_from_slice(&masking.feed(&bytes[cut..]));
                out.extend_from_slice(&masking.finish());
                assert_eq!(out, whole.as_bytes(), "form {form:?} cut at {cut}");
            }
        }
    }

    #[test]
    fn relay_masking_leaves_other_bytes_alone() {
        let text = "the agent wrote its own reply with no secret in it";
        assert_eq!(masker().mask_bytes(text.as_bytes()), text.as_bytes());
    }

    /// A connection that stays open gets its whole answer at once: only bytes
    /// that may begin a key wait for what follows.
    #[test]
    fn relay_masking_holds_nothing_back_but_the_beginning_of_a_key() {
        let mut masking = masker();
        let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(masking.feed(answer), answer);
        let (begin, rest) = MASK_KEY.split_at(5);
        assert_eq!(masking.feed(format!("{{{begin}").as_bytes()), b"{");
        let masked = masking.feed(format!("{rest}}}").as_bytes());
        assert!(masked.ends_with(b"}"));
        assert!(!String::from_utf8(masked).unwrap().contains(rest));
    }

    #[test]
    fn short_keys_are_refused_before_the_first_request() {
        let data = tempfile::tempdir().unwrap();
        let error = open_relay(&Upstream {
            provider: "local",
            base_url: "http://127.0.0.1:9/v1/",
            key: "short",
            model: "m",
            turn_tokens: 100_000,
            day: Arc::new(StoredDay::new(data.path(), "local", 100_000)),
            session_dir: data.path(),
        })
        .unwrap_err();
        assert_eq!(
            error.details.get("reason").and_then(|v| match v {
                JsonValue::String(reason) => Some(reason.as_str()),
                _ => None,
            }),
            Some("route_key_too_short")
        );
    }
}
