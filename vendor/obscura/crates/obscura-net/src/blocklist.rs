use std::collections::HashSet;
use std::sync::OnceLock;

/// Domains blocked in addition to the page's own rules. No third-party
/// list ships with the engine: the program carries no bundled block list,
/// so the tracker filter allows every host unless entries are added here.
static EXTRA_DOMAINS: &[&str] = &[];

fn blocklist() -> &'static HashSet<&'static str> {
    static BLOCKLIST: OnceLock<HashSet<&str>> = OnceLock::new();
    BLOCKLIST.get_or_init(|| EXTRA_DOMAINS.iter().copied().collect())
}

fn blocked_in(host: &str, blocked: &HashSet<&str>) -> bool {
    if blocked.contains(host) {
        return true;
    }
    let mut domain = host;
    while let Some(pos) = domain.find('.') {
        domain = &domain[pos + 1..];
        if blocked.contains(domain) {
            return true;
        }
    }
    false
}

pub fn is_blocked(host: &str) -> bool {
    blocked_in(host, blocklist())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> HashSet<&'static str> {
        HashSet::from(["example-tracker.test", "ads.example.test"])
    }

    #[test]
    fn test_exact_match() {
        let blocked = sample();
        assert!(blocked_in("example-tracker.test", &blocked));
        assert!(blocked_in("ads.example.test", &blocked));
    }

    #[test]
    fn test_subdomain_match() {
        let blocked = sample();
        assert!(blocked_in("www.example-tracker.test", &blocked));
        assert!(blocked_in("a.b.ads.example.test", &blocked));
    }

    #[test]
    fn test_not_blocked() {
        let blocked = sample();
        assert!(!blocked_in("example.test", &blocked));
        assert!(!blocked_in("other.test", &blocked));
        assert!(!blocked_in("example-tracker.test.evil.test", &blocked));
    }

    #[test]
    fn test_no_bundled_list() {
        assert!(blocklist().is_empty());
    }

    #[test]
    fn test_engine_allows_former_list_domains() {
        assert!(!is_blocked("adnxs.com"));
        assert!(!is_blocked("criteo.com"));
        assert!(!is_blocked("google-analytics.com"));
        assert!(!is_blocked("www.google-analytics.com"));
        assert!(!is_blocked("doubleclick.net"));
    }
}
