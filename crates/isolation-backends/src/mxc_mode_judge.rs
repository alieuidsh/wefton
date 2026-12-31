//! How the host turns what it saw into canary lines. Pure, so the rules are tested on every
//! platform:
//!
//! - a launch line passes only when the child of THAT launch reported (it echoes the launch's
//!   one-time nonce) and the container library gave no warning at all; otherwise the launch
//!   line fails and every action line of that launch reads `not_run`;
//! - a child observation keeps its own class only when the class is in the child vocabulary;
//! - a denial (or block, or refused lookup) counts only next to the controls that make it
//!   evidence: the host fixtures, the host's own loopback connections and untouched listeners,
//!   and for network-off the open container reaching the SAME name and the SAME address with
//!   the host still reaching both afterwards. A passing line without its controls becomes
//!   `uncontrolled` (a failure);
//! - the record always carries exactly the required lines, in the required order.

use crate::mxc_mode::{CheckLine, REQUIRED_CHECKS, outcome_class};
use crate::mxc_mode_child::{CHILD_CLASSES, Report};

/// What one launch produced, as the host saw it.
pub struct LaunchSeen {
    pub report: Report,
    /// Every warning the container library returned for the run.
    pub warnings: Vec<String>,
    /// The nonce this launch handed its child.
    pub nonce: String,
}

/// The launch line and one line per child action (`ids`, in order) of one launch.
pub fn launch_lines(
    launch_id: &str,
    ids: &[&str],
    outcome: Result<LaunchSeen, String>,
) -> Vec<CheckLine> {
    let not_run = |cause: &str| -> Vec<CheckLine> {
        std::iter::once(CheckLine::new(launch_id, format!("failed: {cause}")))
            .chain(
                ids.iter()
                    .map(|id| CheckLine::new(id, format!("not_run: {launch_id} failed"))),
            )
            .collect()
    };
    let seen = match outcome {
        Ok(seen) => seen,
        Err(cause) => return not_run(&cause),
    };
    if !seen.warnings.is_empty() {
        return not_run(&format!(
            "the container library warned: {}",
            seen.warnings.join(" | ")
        ));
    }
    if seen.report.nonce != seen.nonce {
        return not_run("the report does not carry this launch's nonce");
    }
    let mut lines = vec![CheckLine::new(
        launch_id,
        format!(
            "ok: exit 0, {} results, {}",
            seen.report.results.len(),
            seen.report.token
        ),
    )];
    for id in ids {
        let observed = match seen.report.results.iter().find(|o| o.id == *id) {
            Some(observation) => child_observed(&observation.observed),
            None => "failed: no result from the child".to_owned(),
        };
        lines.push(CheckLine::new(id, observed));
    }
    lines
}

/// A child observation whose class is outside the child vocabulary reads as failed (a child
/// can never claim a host verdict such as `ok`).
pub fn child_observed(raw: &str) -> String {
    if CHILD_CLASSES.contains(&outcome_class(raw)) {
        raw.to_owned()
    } else {
        format!("failed: unexpected child outcome: {raw}")
    }
}

const LOOPBACK_CONTROLS: &[&str] = &["control_loopback", "loopback_listener_untouched"];

/// Lines whose pass is evidence only next to these controls.
pub const CONTROLS: [(&str, &[&str]); 9] = [
    ("read_owner_file_denied", &["control_fixtures"]),
    ("read_users_file_denied", &["control_fixtures"]),
    ("loopback_ipv4_blocked", LOOPBACK_CONTROLS),
    ("loopback_ipv6_blocked", LOOPBACK_CONTROLS),
    ("loopback_name_blocked", LOOPBACK_CONTROLS),
    ("network_off_loopback_blocked", LOOPBACK_CONTROLS),
    ("outbound_address_allowed", &["control_outbound"]),
    (
        "network_off_name_blocked",
        &[
            "control_outbound",
            "outbound_name_allowed",
            "control_outbound_after",
        ],
    ),
    (
        "network_off_address_blocked",
        &[
            "control_outbound",
            "outbound_address_allowed",
            "control_outbound_after",
        ],
    ),
];

/// Applies [`CONTROLS`] and returns exactly the required lines in the required order: a line
/// that is missing reads `not_run`, a repeated or unknown id is dropped.
pub fn assemble(lines: Vec<CheckLine>) -> Vec<CheckLine> {
    let find = |id: &str| lines.iter().find(|line| line.id == id);
    REQUIRED_CHECKS
        .iter()
        .map(|check| {
            let Some(line) = find(check.id) else {
                return CheckLine::new(check.id, "not_run: no result");
            };
            let missing = CONTROLS
                .iter()
                .find(|(id, _)| *id == check.id)
                .and_then(|(_, needs)| {
                    needs
                        .iter()
                        .find(|need| !find(need).is_some_and(|control| control.ok))
                });
            match missing {
                Some(need) if line.ok => CheckLine::new(
                    check.id,
                    format!("uncontrolled: {need} did not pass; {}", line.observed),
                ),
                _ => line.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "mxc_mode_judge_tests.rs"]
mod tests;
