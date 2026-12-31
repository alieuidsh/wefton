use super::support::{self, Cancel, Fixture};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_execution_ports::http::HttpPort;
use wefton_foundation::core_error::ErrorCode;

fn run(mode: u8) -> bool {
    let mut fixture = Fixture::new(200, 0, false, false);
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = fixture.port;
    let hosts = match mode {
        1 => vec![],
        2 => vec![format!("127.0.0.2:{port}")],
        3 => vec![format!("127.0.0.1:{}", held.local_addr().unwrap().port())],
        4 => vec!["127.0.0.1".to_owned()],
        7 => vec![String::new()],
        8 => vec!["   ".to_owned()],
        9 => vec![format!("資料:{port}")],
        10 => vec!["127.0.0.1:bad".to_owned()],
        11 => vec![format!("127.0.0.1:{port}"), format!("127.0.0.1:{port}")],
        _ => vec![format!("127.0.0.1:{port}")],
    };
    let cancel = Cancel::default();
    cancel.flag.store(mode == 6, Ordering::SeqCst);
    let state = if mode == 5 || mode == 6 {
        Some(&cancel as &dyn wefton_contracts::turn_contract::CancellationState)
    } else {
        None
    };
    let result = HttpAdapter.transfer_from_hosts(&fixture.request(3, 2000), &hosts, state);
    if mode == 0 || mode == 5 || mode == 11 {
        return result.as_ref().is_ok_and(|r| fixture.success(r))
            && fixture.requests.load(Ordering::SeqCst) == 1
            && (mode != 5 || cancel.polls.load(Ordering::SeqCst) > 0);
    }
    let expected = if mode == 6 {
        support::error(
            ErrorCode::IoError,
            "http transfer cancelled",
            "http_cancelled",
        )
    } else {
        support::error(
            ErrorCode::Forbidden,
            "http host not admitted",
            "http_host_not_admitted",
        )
    };
    result == Err(expected)
        && fixture.finish() == (0, 0)
        && fixture.requests.load(Ordering::SeqCst) == 0
        && fixture.intact()
        && fixture.no_owned()
        && (mode != 6 || cancel.polls.load(Ordering::SeqCst) > 0)
}

pub(crate) fn n01_hosts_admitted() -> bool {
    run(0)
}

pub(crate) fn n01_hosts_empty() -> bool {
    run(1)
}

pub(crate) fn n01_hosts_wrong_host() -> bool {
    run(2)
}

pub(crate) fn n01_hosts_wrong_port() -> bool {
    run(3)
}

pub(crate) fn n01_hosts_bare_explicit_port() -> bool {
    run(4)
}

pub(crate) fn n01_hosts_cancel_control() -> bool {
    run(5)
}

pub(crate) fn n01_hosts_cancelled() -> bool {
    run(6)
}

pub(crate) fn n01_hosts_empty_entry() -> bool {
    run(7)
}

pub(crate) fn n01_hosts_whitespace_entry() -> bool {
    run(8)
}

pub(crate) fn n01_hosts_unicode_entry() -> bool {
    run(9)
}

pub(crate) fn n01_hosts_malformed_entry() -> bool {
    run(10)
}

pub(crate) fn n01_hosts_duplicates() -> bool {
    run(11)
}

fn policy(source: &str, host: &str, admitted: bool) -> bool {
    let hosts = vec![host.to_owned()];
    let expected = if admitted {
        Ok(())
    } else {
        Err(support::error(
            ErrorCode::Forbidden,
            "http host not admitted",
            "http_host_not_admitted",
        ))
    };
    super::transfer_policy::admit_source(source, Some(&hosts)) == expected
}
pub(crate) fn n01_hosts_case_control() -> bool {
    policy("https://LOCALHOST/artifact", "LOCALHOST", true)
}
pub(crate) fn n01_hosts_case_difference() -> bool {
    policy("https://LOCALHOST/artifact", "localhost", false)
}
pub(crate) fn n01_hosts_implicit_port() -> bool {
    policy("https://example.test/artifact", "example.test", true)
}
pub(crate) fn n01_hosts_implicit_named_port() -> bool {
    policy("https://example.test/artifact", "example.test:443", false)
}
pub(crate) fn n01_hosts_unrestricted() -> bool {
    super::transfer_policy::admit_source("https://example.test/artifact", None) == Ok(())
}
