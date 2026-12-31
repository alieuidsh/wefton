//! Full-function library access from inside a sandbox: inside a
//! sandbox the library database cannot be mounted (it is a
//! WAL SQLite store), so document queries ride the existing per-turn
//! `worker_cli` channel. The host side hard-locks the scope to the
//! session's own project plus global; the sandbox side never names a
//! scope or project at all. Keyword and vector legs both run host-side,
//! so the sandbox gets full function, never a degraded snapshot.

use std::io;
#[cfg(target_os = "linux")]
use std::time::Instant;

use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_library::search::{FindMode, FindScope, HybridFindRequest};

#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use wefton_isolation_backends::worker_cli_mount::SOCKET;

/// True when the turn's channel socket is present: library legs ride
/// it to the host, which decides from its own role binding. Socket
/// presence is a launcher-made capability fact, never a role claim.
fn in_sandbox_channel() -> bool {
    wefton_cli::sandbox_role::channel_present()
}

/// Framed channel request (4-byte big-endian length + JSON), matching
/// `worker_cli_wire::write`/`read` with a hard deadline: 5 s, and 30 s for
/// `docs-query`, whose first answer loads the embedding model (3 s and more).
/// Shared by the library legs and the retrieval forwarders: the guest side of
/// the turn's own endpoint.
#[cfg(target_os = "linux")]
pub(crate) fn channel_request(args: &[String]) -> io::Result<Vec<u8>> {
    use std::io::{Read as _, Write as _};
    let seconds = if args.first().is_some_and(|name| name == "docs-query") {
        30
    } else {
        5
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(seconds);
    let bytes = serde_json::to_vec(args).map_err(io::Error::other)?;
    if bytes.len() > 64 * 1024 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut socket = UnixStream::connect(SOCKET)?;
    let remaining = |deadline: Instant| -> io::Result<std::time::Duration> {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
    };
    socket.set_write_timeout(Some(remaining(deadline)?))?;
    let len = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    socket.write_all(&len.to_be_bytes())?;
    socket.write_all(&bytes)?;
    socket.set_read_timeout(Some(remaining(deadline)?))?;
    let mut len_buf = [0u8; 4];
    socket.read_exact(&mut len_buf)?;
    let resp_len = u32::from_be_bytes(len_buf) as usize;
    if resp_len > 256 * 1024 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut resp = vec![0u8; resp_len];
    socket.read_exact(&mut resp)?;
    Ok(resp)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn channel_request(_args: &[String]) -> io::Result<Vec<u8>> {
    Err(io::ErrorKind::Unsupported.into())
}

fn io_err(e: io::Error) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("sandbox library channel unavailable: {e}"),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("docs_channel_unavailable".into()),
        )]
        .into(),
    }
}

/// Sandbox side: document search over the channel, or `None` on the host
/// (where the caller queries the library directly).
pub fn try_docs_query(
    query: &str,
    mode: FindMode,
    libraries: &[String],
) -> Option<Result<serde_json::Value, WeftonError>> {
    if !in_sandbox_channel() {
        return None;
    }
    let mut args = vec![
        "docs-query".to_owned(),
        query.to_owned(),
        "--mode".to_owned(),
        mode.as_str().to_owned(),
    ];
    for lib in libraries {
        args.push("--library".to_owned());
        args.push(lib.clone());
    }
    Some(match channel_request(&args) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: format!("sandbox library channel returned invalid data: {e}"),
            details: Default::default(),
        }),
        Err(e) => Err(io_err(e)),
    })
}

/// Sandbox side: library status over the channel, or `None` on the host.
pub fn try_library_status(
    _context: &GlobalContext,
) -> Option<Result<serde_json::Value, WeftonError>> {
    if !in_sandbox_channel() {
        return None;
    }
    Some(match channel_request(&["library-status".to_owned()]) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| WeftonError {
            code: ErrorCode::IoError,
            message: format!("sandbox library channel returned invalid data: {e}"),
            details: Default::default(),
        }),
        Err(e) => Err(io_err(e)),
    })
}

/// Host side of `docs-query` (runs from the per-turn host dispatch with
/// the session's data dir and project already pinned by the channel).
/// The scope is hard-locked to Default (own project + global); any scope
/// or project named by the caller is refused by the wire guard before
/// this runs, and the all-projects scope can never be selected here.
pub fn host_docs_query(
    args: &[String],
    data_dir: &std::path::Path,
    project: &str,
    _permit: &crate::channel_permission::Permit,
) -> Result<serde_json::Value, WeftonError> {
    let query = args.get(1).cloned().unwrap_or_default();
    if query.is_empty() || query.len() > 1024 {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "docs-query requires a query of 1 to 1024 bytes".to_owned(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("query_required".into()),
            )]
            .into(),
        });
    }
    let mut mode = FindMode::Hybrid;
    let mut libraries = Vec::new();
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                if let Some(v) = args.get(i + 1) {
                    mode = FindMode::parse(v)?;
                    i += 1;
                }
            }
            "--library" => {
                if let Some(v) = args.get(i + 1) {
                    libraries.push(v.clone());
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let registry = wefton_library::Registry::new(data_dir.to_path_buf());
    let mut request = HybridFindRequest::new(query);
    request.scope = FindScope::Default;
    request.project = Some(project.to_owned());
    request.mode = mode;
    request.libraries = libraries;
    request.k = 50;
    let backend = crate::library_command::keyword_backend();
    let mut cache = wefton_library::embed::VectorIndexCache::new();
    let result = registry.hybrid_find(&backend, None, Some(&mut cache), &request)?;
    let mut value = result.json();
    if let Some(object) = value.as_object_mut() {
        object.remove("results");
    }
    Ok(value)
}

/// Host side of `library-status`: Default-scope library state for the
/// session's project (own project plus global libraries only).
pub fn host_library_status(
    data_dir: &std::path::Path,
    project: &str,
    _permit: &crate::channel_permission::Permit,
) -> Result<serde_json::Value, WeftonError> {
    let registry = wefton_library::Registry::new(data_dir.to_path_buf());
    let mut value = registry.status(&wefton_library::query::StatusRequest {
        library: None,
        project: Some(project.to_owned()),
        show_skipped: false,
    })?;
    if let Some(list) = value["libraries"].as_array_mut() {
        let own = format!("project:{project}");
        list.retain(|lib| {
            let scope = lib["scope"].as_str().unwrap_or("global");
            scope == "global" || scope == own
        });
    }
    // Agents read names and counts, never the person's host folders.
    if let Some(list) = value["libraries"].as_array_mut() {
        for lib in list {
            if let Some(obj) = lib.as_object_mut() {
                obj.remove("root");
            }
        }
    }
    Ok(value)
}
