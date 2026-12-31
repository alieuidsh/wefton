mod transfer;
mod transfer_io;
mod transfer_policy;

pub use transfer_policy::WEFTON_LATEST_RELEASE;

fn ensure_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// The one fixed User-Agent every artifact transfer sends: the product name
/// and its version, never a browser string.
pub fn product_user_agent() -> String {
    format!("wefton/{}", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpAdapter;

impl HttpAdapter {
    /// Fetch one asset from the latest wefton release using the runtime
    /// transfer engine and the release's bounded redirect policy.
    pub fn wefton_release_asset(
        &self,
        request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        transfer::wefton_release_asset(request)
    }
}

impl wefton_execution_ports::http::HttpPort for HttpAdapter {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        transfer::acquire(_request, Some(_hosts), _cancellation)
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        transfer::acquire(_request, None, None)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn provider_install_allows_two_clients() {
        let first = super::transfer::build_client();
        let second = super::transfer::build_client();
        assert!(first.is_ok() && second.is_ok());
    }
}
