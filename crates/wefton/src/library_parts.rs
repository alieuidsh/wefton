//! Hands the program's one verified downloader to the library's optional
//! parts. Never inside a sandbox, and only for a command a person or the
//! leader runs: a process that serves a sandboxed agent's request does not
//! call [`allow_downloads`].

use std::path::PathBuf;
use std::sync::Arc;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::http::{HttpPort as _, HttpTransferRequest};
use wefton_foundation::core_error::WeftonError;
use wefton_library::parts::{PartFetch, PartRequest};

/// Longest one file may take; what arrived is kept and continued next time.
const PART_DEADLINE_MS: u64 = 30 * 60 * 1000;

struct SharedDownloader;

impl PartFetch for SharedDownloader {
    fn fetch(&self, request: &PartRequest<'_>) -> Result<PathBuf, WeftonError> {
        let stage = std::path::absolute(request.stage).unwrap_or_else(|_| request.stage.into());
        wefton_artifacts::http_transfer::HttpAdapter
            .transfer(&HttpTransferRequest {
                source_ref: request.url.to_owned(),
                staging_destination: stage,
                max_bytes: request.max_bytes,
                expected_sha512_sri: Some(format!("sha256:{}", request.sha256)),
                declared_redirect_host: request.redirect.map(str::to_owned),
                deadline: PlatformDeadline {
                    operation_id: "library-parts".to_owned(),
                    phase: "download".to_owned(),
                    remaining_ms: PART_DEADLINE_MS,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Unconfirmed,
                },
            })
            .map(|result| result.staged_path)
    }
}

/// Call at the start of a command that may download a part.
pub fn allow_downloads() {
    if wefton_cli::sandbox_role::in_sandbox() || wefton_cli::sandbox_role::channel_present() {
        return;
    }
    wefton_library::parts::set_downloader(
        Arc::new(SharedDownloader),
        Arc::new(|line| {
            wefton_foundation::eprintln_clean!("{line}");
        }),
    );
}
