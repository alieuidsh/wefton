use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Directory for the assets of the latest wefton release.
pub const WEFTON_LATEST_RELEASE: &str =
    "https://github.com/alieuidsh/wefton/releases/latest/download/";
const WEFTON_TAGGED: &str = "/alieuidsh/wefton/releases/download/";

pub(super) fn admit_wefton_release_source(source: &str) -> Result<(), WeftonError> {
    let asset = source
        .strip_prefix(WEFTON_LATEST_RELEASE)
        .unwrap_or_default();
    if asset.is_empty()
        || !asset
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
    {
        return Err(super::transfer_io::redirect_refused());
    }
    admit_source(source, None)
}

pub(super) fn wefton_release_redirect(source: &str, location: &str) -> Result<String, WeftonError> {
    let refused = super::transfer_io::redirect_refused;
    let source = reqwest::Url::parse(source).map_err(|_| refused())?;
    let target = source.join(location).map_err(|_| refused())?;
    let admitted = match target.host_str() {
        Some("github.com") => {
            source.as_str().starts_with(WEFTON_LATEST_RELEASE)
                && target.path().starts_with(WEFTON_TAGGED)
                && target.path_segments().and_then(Iterator::last)
                    == source.path_segments().and_then(Iterator::last)
        }
        Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com") => {
            source.host_str() == Some("github.com")
        }
        _ => false,
    };
    if !admitted
        || target.scheme() != "https"
        || !target.username().is_empty()
        || target.password().is_some()
        || target.port().is_some()
    {
        return Err(refused());
    }
    Ok(target.into())
}

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(reason.to_owned()),
        )]),
    }
}

pub(super) fn admit_source(source: &str, hosts: Option<&[String]>) -> Result<(), WeftonError> {
    let invalid = || {
        error(
            ErrorCode::InvalidInput,
            "http source invalid",
            "http_source_invalid",
        )
    };
    let denied = || {
        error(
            ErrorCode::Forbidden,
            "http source scheme not admitted",
            "http_source_scheme_not_admitted",
        )
    };
    if !source.is_ascii()
        || source
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        || source.contains('\\')
    {
        return Err(invalid());
    }
    let (scheme, rest) = source.split_once(':').ok_or_else(invalid)?;
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    {
        return Err(invalid());
    }
    if scheme != "http" && scheme != "https" {
        return Err(denied());
    }
    let rest = rest.strip_prefix("//").ok_or_else(invalid)?;
    let authority = rest.split(['/', '?', '#']).next().ok_or_else(invalid)?;
    if authority.is_empty() || authority.contains('@') {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(source).map_err(|_| invalid())?;
    #[cfg(debug_assertions)]
    if std::env::var_os("WEFTON_TEST_FETCH_TABLE").is_some_and(|value| value == "loopback-only")
        && !url
            .host_str()
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
    {
        wefton_foundation::eprintln_clean!("test-network-refused: non-loopback HTTP request");
        return Err(denied());
    }
    if url.host().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    if scheme == "http" {
        let literal_host = if let Some(ipv6) = authority.strip_prefix('[') {
            ipv6.split(']').next().unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if !literal_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
        {
            return Err(denied());
        }
    }
    if let Some(hosts) = hosts
        && !hosts.iter().any(|host| host == authority)
    {
        return Err(error(
            ErrorCode::Forbidden,
            "http host not admitted",
            "http_host_not_admitted",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_release_redirects_stay_on_the_tag_and_asset_hosts() {
        let latest = format!("{WEFTON_LATEST_RELEASE}SHA256SUMS");
        assert!(admit_wefton_release_source(&latest).is_ok());
        assert!(admit_wefton_release_source("https://example.com/SHA256SUMS").is_err());
        let tagged = wefton_release_redirect(
            &latest,
            "https://github.com/alieuidsh/wefton/releases/download/v1.2.3/SHA256SUMS",
        )
        .unwrap();
        let cdn =
            "https://release-assets.githubusercontent.com/github-production-release-asset/path";
        assert_eq!(wefton_release_redirect(&tagged, cdn).unwrap(), cdn);
        assert_eq!(wefton_release_redirect(&latest, cdn).unwrap(), cdn);
        for target in [
            "http://release-assets.githubusercontent.com/asset",
            "https://release-assets.githubusercontent.com:8080/asset",
            "https://release-assets.githubusercontent.com.example.com/asset",
            "https://github.com/other/wefton/releases/download/v1/SHA256SUMS",
            "https://github.com/alieuidsh/wefton/releases/download/v1/install.sh",
            "https://example.com/asset",
        ] {
            assert!(
                wefton_release_redirect(&latest, target).is_err(),
                "{target}"
            );
        }
        assert!(wefton_release_redirect(cdn, cdn).is_err());
    }
}
