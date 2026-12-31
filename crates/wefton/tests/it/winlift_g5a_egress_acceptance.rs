//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::net::IpAddr;

use wefton_isolation_backends::win_egress::{
    APPROVED_PORT, is_dns_hostname, is_global_ip, parse_connect_head,
};

#[test]
fn winlift_g5a_egress_framing_strict() {
    for bad in [
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nNoColonHere\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\n Fold: x\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\n: novalue\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nH: café\r\n\r\n",
        "CONNECT proxy.example.com:+443 HTTP/1.1\r\n\r\n",
        "CONNECT proxy.example.com:00443 HTTP/1.1\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nH: ok\r\nBADLINE\r\n\r\n",
        "CONNECT proxy.example.com:443 HTTP/1.1\r\nH: ok\r\n",
    ] {
        assert!(
            parse_connect_head(bad.as_bytes()).is_err(),
            "strict head refuses {bad:?}"
        );
    }
    let mut ctl = b"CONNECT proxy.example.com:443 HTTP/1.1\r\nH: v".to_vec();
    ctl.push(0x01);
    ctl.extend_from_slice(b"ue\r\n\r\n");
    assert!(parse_connect_head(&ctl).is_err());
    let good = "CONNECT proxy.example.com:443 HTTP/1.1\r\nHost: proxy.example.com:443\r\nX-A: b: c\r\nEmpty:\r\n\r\n";
    let (host, port, head_len) = parse_connect_head(good.as_bytes()).unwrap();
    assert_eq!(host, "proxy.example.com");
    assert_eq!(port, APPROVED_PORT);
    assert_eq!(head_len, good.len());
    let mut over = b"CONNECT proxy.example.com:443 HTTP/1.1\r\nH: ".to_vec();
    over.extend_from_slice(&vec![b'A'; 8200]);
    over.extend_from_slice(b"\r\n\r\n");
    assert!(parse_connect_head(&over).is_err());
}

#[test]
fn winlift_g5a_egress_hostname_refusals() {
    for refused in [
        "192.0.2.9",
        "[2001:db8::1]",
        "localhost",
        "proxy.local",
        "*.example.com",
        "proxy.example.com.",
        "-bad.example.com",
        "singlelabel",
    ] {
        assert!(!is_dns_hostname(refused), "refuses hostname {refused}");
    }
    assert!(is_dns_hostname("proxy.example.com"));
    assert!(is_dns_hostname("a-b.example.co.uk"));
}

#[test]
fn winlift_g5a_egress_address_policy() {
    for refused in [
        "192.0.2.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "100.64.0.1",
        "0.0.0.0",
        "2001:db8::1",
        "fc00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:192.0.2.1",
    ] {
        assert!(
            !is_global_ip(&refused.parse::<IpAddr>().unwrap()),
            "refuses {refused}"
        );
    }
    for allowed in ["9.9.9.9", "8.8.8.8", "2606:4700:4700::1111"] {
        assert!(
            is_global_ip(&allowed.parse::<IpAddr>().unwrap()),
            "allows {allowed}"
        );
    }
}
