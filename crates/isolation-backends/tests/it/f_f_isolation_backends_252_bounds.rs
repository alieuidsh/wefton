#[test]
fn probe_bound_is_thirty_seconds() {
    assert_eq!(
        wefton_isolation_backends::win_probe::probe_bound_ms(),
        30_000
    );
}

#[test]
fn network_bound_is_ten_seconds() {
    assert_eq!(
        wefton_isolation_backends::win_network::network_apply_bound_ms(),
        10_000
    );
}
