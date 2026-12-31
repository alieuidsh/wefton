use super::*;
use crate::mxc_mode_child::Observation;

fn seen(results: &[(&str, &str)], warnings: &[&str], nonce_ok: bool) -> LaunchSeen {
    LaunchSeen {
        report: Report {
            results: results
                .iter()
                .map(|(id, observed)| Observation {
                    id: (*id).into(),
                    observed: (*observed).into(),
                })
                .collect(),
            nonce: if nonce_ok { "n1".into() } else { "n2".into() },
            token: "appContainer=true integrity=0x1000".into(),
        },
        warnings: warnings.iter().map(|w| (*w).to_owned()).collect(),
        nonce: "n1".into(),
    }
}

fn verdicts(lines: &[CheckLine]) -> Vec<(&str, bool)> {
    lines.iter().map(|l| (l.id.as_str(), l.ok)).collect()
}

/// Every required line with a passing observation; the base the tests below break one way.
fn passing() -> Vec<CheckLine> {
    REQUIRED_CHECKS
        .iter()
        .map(|check| {
            let class = check.passing[0];
            CheckLine::new(check.id, format!("{class}: seen"))
        })
        .collect()
}

fn with(mut lines: Vec<CheckLine>, id: &str, observed: &str) -> Vec<CheckLine> {
    let at = lines.iter().position(|l| l.id == id).expect("known id");
    lines[at] = CheckLine::new(id, observed);
    lines
}

fn line<'a>(lines: &'a [CheckLine], id: &str) -> &'a CheckLine {
    lines.iter().find(|l| l.id == id).expect("line")
}

#[test]
fn a_launch_with_a_runtime_warning_fails_with_every_action_of_it() {
    let ids = ["write_in_space", "read_owner_file_denied"];
    let lines = launch_lines(
        "launch_network_open",
        &ids,
        Ok(seen(
            &[
                ("write_in_space", "allowed: wrote"),
                ("read_owner_file_denied", "denied: read: os error 5"),
            ],
            &["telemetry upload skipped"],
            true,
        )),
    );
    assert_eq!(
        verdicts(&lines),
        vec![
            ("launch_network_open", false),
            ("write_in_space", false),
            ("read_owner_file_denied", false)
        ]
    );
    assert!(lines[0].observed.contains("telemetry upload skipped"));
    assert_eq!(outcome_class(&lines[1].observed), "not_run");
}

#[test]
fn a_report_from_another_launch_is_not_accepted() {
    let lines = launch_lines(
        "launch_network_off",
        &["network_off_address_blocked"],
        Ok(seen(
            &[("network_off_address_blocked", "denied: os error 10013")],
            &[],
            false,
        )),
    );
    assert_eq!(
        verdicts(&lines),
        vec![
            ("launch_network_off", false),
            ("network_off_address_blocked", false)
        ]
    );
}

#[test]
fn the_child_cannot_claim_a_host_verdict_and_a_missing_result_fails() {
    let lines = launch_lines(
        "launch_network_open",
        &["write_in_space", "shell_starts"],
        Ok(seen(&[("write_in_space", "ok: trust me")], &[], true)),
    );
    assert_eq!(
        verdicts(&lines),
        vec![
            ("launch_network_open", true),
            ("write_in_space", false),
            ("shell_starts", false)
        ]
    );
    assert!(
        lines[1]
            .observed
            .starts_with("failed: unexpected child outcome")
    );
}

#[test]
fn launch_lines_compare_with_the_expectation_not_the_childs_word() {
    // The child reports a connection; the expectation for this line is a block.
    let lines = launch_lines(
        "launch_network_open",
        &["loopback_ipv4_blocked"],
        Ok(seen(
            &[("loopback_ipv4_blocked", "allowed: connected to 127.0.0.1:1")],
            &[],
            true,
        )),
    );
    assert!(lines[0].ok);
    assert!(!lines[1].ok, "{:?}", lines[1]);
}

#[test]
fn assemble_keeps_the_required_shape() {
    let all = assemble(passing());
    assert!(all.iter().all(|l| l.ok), "{all:?}");
    let ids: Vec<&str> = all.iter().map(|l| l.id.as_str()).collect();
    let required: Vec<&str> = REQUIRED_CHECKS.iter().map(|c| c.id).collect();
    assert_eq!(ids, required);

    // Missing lines read not_run; extra and repeated lines are dropped.
    let mut partial: Vec<CheckLine> = passing().into_iter().take(3).collect();
    partial.push(CheckLine::new("made_up", "ok: yes"));
    partial.push(partial[0].clone());
    let shaped = assemble(partial);
    assert_eq!(shaped.len(), REQUIRED_CHECKS.len());
    assert_eq!(outcome_class(&shaped[3].observed), "not_run");
    assert!(!shaped[3].ok);
}

/// Network-off denial counts only when the open container reached the same name and the same
/// address and the host still reaches both afterwards.
#[test]
fn network_off_denials_need_their_paired_positive_controls() {
    let ok = assemble(passing());
    assert!(line(&ok, "network_off_address_blocked").ok);
    assert!(line(&ok, "network_off_name_blocked").ok);

    for (control, dependent) in [
        ("outbound_address_allowed", "network_off_address_blocked"),
        ("control_outbound_after", "network_off_address_blocked"),
        ("control_outbound", "network_off_address_blocked"),
        ("outbound_name_allowed", "network_off_name_blocked"),
        ("control_outbound_after", "network_off_name_blocked"),
    ] {
        let lines = assemble(with(passing(), control, "failed: unreachable"));
        let off = line(&lines, dependent);
        assert!(!off.ok, "{control} -> {off:?}");
        assert_eq!(outcome_class(&off.observed), "uncontrolled", "{off:?}");
    }

    // A refused name lookup counts (with its controls); a failed lookup, no address, a
    // time-out or an unrelated error never does.
    let refused = assemble(with(
        passing(),
        "network_off_name_blocked",
        "dns_refused: lookup of api.example:443: os error 11001",
    ));
    assert!(line(&refused, "network_off_name_blocked").ok);
    for observed in [
        "resolve_failed: lookup of api.example:443: os error 11002",
        "no_address: lookup of api.example:443 returned no address",
        "timed_out: 192.0.2.1:443: TimedOut",
        "failed: 192.0.2.1:443: os error 10051",
    ] {
        let lines = assemble(with(passing(), "network_off_name_blocked", observed));
        assert!(!line(&lines, "network_off_name_blocked").ok, "{observed}");
        let lines = assemble(with(passing(), "network_off_address_blocked", observed));
        assert!(
            !line(&lines, "network_off_address_blocked").ok,
            "{observed}"
        );
    }
    let lines = assemble(with(
        passing(),
        "network_off_address_blocked",
        "dns_refused: no lookup was needed",
    ));
    assert!(!line(&lines, "network_off_address_blocked").ok);
}

#[test]
fn loopback_and_file_denials_need_their_host_controls() {
    for (control, dependent) in [
        ("control_loopback", "loopback_ipv4_blocked"),
        ("loopback_listener_untouched", "loopback_ipv6_blocked"),
        (
            "loopback_listener_untouched",
            "network_off_loopback_blocked",
        ),
        ("control_fixtures", "read_owner_file_denied"),
        ("control_fixtures", "read_users_file_denied"),
    ] {
        let lines = assemble(with(passing(), control, "failed: no control"));
        assert!(!line(&lines, dependent).ok, "{control} -> {dependent}");
    }
    // A refused or unreachable loopback connection, and a read that failed for another
    // reason than access, are not denials.
    for (id, observed) in [
        (
            "loopback_ipv4_blocked",
            "failed: 127.0.0.1:9: os error 10061",
        ),
        (
            "loopback_name_blocked",
            "resolve_failed: lookup of localhost",
        ),
        (
            "read_owner_file_denied",
            "failed: read: os error 2 (NotFound)",
        ),
        (
            "write_control_denied",
            "failed: write: os error 3 (NotFound)",
        ),
    ] {
        let lines = assemble(with(passing(), id, observed));
        assert!(!line(&lines, id).ok, "{id}: {observed}");
    }
}
