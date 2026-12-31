#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpTransferRequest {
    pub source_ref: String,
    pub staging_destination: std::path::PathBuf,
    pub max_bytes: u64,
    /// Pinned `sha512-<base64>` SRI digest or `sha256:<hex>` from the source
    /// tree. When set,
    /// the transfer refuses (and removes) bytes that do not match it and
    /// may resume an interrupted attempt with a Range request.
    pub expected_sha512_sri: Option<String>,
    /// The reviewed row's single declared redirect host (with a leading dot:
    /// any host under that name). When `None` every
    /// redirect is refused; when `Some` the transfer follows at most one
    /// redirect to exactly that host (https only, never to an IP literal,
    /// loopback or private address) and verifies the final bytes with the
    /// same SRI and cap. Loopback http fixtures may declare a loopback host
    /// so tests can prove the one-hop path without the internet.
    pub declared_redirect_host: Option<String>,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpTransferResult {
    pub source_ref: String,
    pub staged_path: std::path::PathBuf,
    pub bytes_written: u64,
    pub sha256: String,
}

pub trait HttpPort: Send + Sync {
    fn transfer_from_hosts(
        &self,
        _request: &crate::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<crate::http::HttpTransferResult, wefton_foundation::core_error::WeftonError>;
    fn transfer(
        &self,
        _request: &crate::http::HttpTransferRequest,
    ) -> Result<crate::http::HttpTransferResult, wefton_foundation::core_error::WeftonError>;
}
