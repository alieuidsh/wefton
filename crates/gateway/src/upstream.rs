//! The way to a provider. A destination on this machine is always reached
//! directly, whatever the environment says and whatever other providers there
//! are; any other honours the person's proxy settings (`HTTPS_PROXY`,
//! `ALL_PROXY`, `NO_PROXY`), because many networks allow nothing else.

use hyper_util::client::proxy::matcher::Matcher;
use reqwest::{Client, Url};

/// Whether an address is on this machine.
fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.strip_suffix('.')
        .unwrap_or(host)
        .eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.to_canonical().is_loopback())
}

/// The clients of one configuration. Neither follows a redirect: the key goes
/// to the configured address only.
pub struct Upstreams {
    direct: Client,
    outside: Client,
}

impl Upstreams {
    pub fn new() -> Result<Self, reqwest::Error> {
        let client = || {
            Client::builder()
                // No connection is kept for the next request. A provider may
                // close a kept one at any moment, and a request sent into that
                // moment fails without an answer: whether it was worked on, and
                // charged, nobody knows, so it could not simply be sent again.
                // A new connection costs little beside an answer of a model.
                .pool_max_idle_per_host(0)
                .redirect(reqwest::redirect::Policy::none())
        };
        Ok(Self {
            direct: client().no_proxy().build()?,
            outside: client().build()?,
        })
    }

    pub fn to(&self, url: &Url) -> &Client {
        if is_loopback(url) {
            &self.direct
        } else {
            &self.outside
        }
    }
}

/// A bounded diagnostic from the client's own classifications. Error chains
/// can include server-chosen certificate names and other untrusted text.
pub(crate) fn cause(error: &reqwest::Error) -> String {
    let text = if error.is_timeout() {
        "upstream request timed out / 上游請求逾時"
    } else if error.is_connect() {
        "upstream connection or TLS negotiation failed / 上游連線或 TLS 協商失敗"
    } else if error.is_body() || error.is_decode() {
        "upstream response body could not be read / 無法讀取上游回應內容"
    } else {
        "upstream request failed before a complete response / 上游請求未收到完整回應即失敗"
    };
    text.to_owned()
}

/// The proxy that requests to `address` go through, as `host:port`: never the
/// name or password a proxy address may carry.
pub fn proxy_of(address: &str) -> Option<String> {
    proxy_with(address, &Matcher::from_env())
}

fn proxy_with(address: &str, matcher: &Matcher) -> Option<String> {
    let url = Url::parse(address).ok()?;
    if is_loopback(&url) {
        return None;
    }
    let destination = url.as_str().parse().ok()?;
    let proxy = matcher.intercept(&destination)?;
    let host = proxy.uri().host()?;
    Some(match proxy.uri().port_u16() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_machine_is_loopback() {
        for (address, local) in [
            ("http://127.0.0.1:1/v1/", true),
            ("HTTP://LocalHost:1/v1/", true),
            ("http://[::1]:1/v1/", true),
            ("http://LocalHost.:9/", true),
            ("http://[::ffff:127.0.0.1]/", true),
            ("http://[::ffff:10.0.0.1]/", false),
            ("http://localhost../", false),
            ("https://127.8.8.8/v1/", true),
            ("https://localhost.example.com/v1/", false),
            ("https://api.example.com/v1/", false),
            ("https://10.0.0.1/v1/", false),
        ] {
            let url = Url::parse(address).unwrap();
            assert_eq!(is_loopback(&url), local, "{address}");
        }
    }

    #[test]
    fn a_proxy_is_named_without_its_password() {
        let address = "https://api.example.com/v1/";
        let configured =
            || Matcher::builder().https("http://me:secret-word@proxy.example.com:3128");
        let matcher = configured().build();
        assert_eq!(
            proxy_with(address, &matcher).as_deref(),
            Some("proxy.example.com:3128")
        );
        assert_eq!(proxy_with("https://localhost:9/v1/", &matcher), None);
        assert_eq!(
            proxy_with(address, &configured().no("api.example.com").build()),
            None
        );
        let ipv6 = Matcher::builder().https("http://[::1]:3128").build();
        assert_eq!(proxy_with(address, &ipv6).as_deref(), Some("[::1]:3128"));
    }
}
