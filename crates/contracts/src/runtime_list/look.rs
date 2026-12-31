//! When the program looks at the signed list again, and when a new runtime
//! version it saw may be installed.
//!
//! The owner rule is the same for the follower and the program: a quiet
//! look every 12 hours; any event that shows something new looks now (a
//! look minutes old is not repeated); a newly seen version is looked at
//! again 2 hours later; an unsigned vendor's version installs only after
//! two identical looks 2 hours apart, while signed vendors (Codex,
//! Copilot) install at once; pacing adapts between 2 and 24 hours by
//! vendor activity; a failed look backs off and never counts as quiet.
//!
//! This module is pure over caller-supplied unix seconds. Callers persist
//! the state; a lost, damaged or regressed file only restarts the count.

/// Quiet look spacing: 12 hours. The signed list lives 30 days and the
/// follower publishes within hours, so 12 hours bounds staleness without
/// polling on every command.
pub const QUIET_SECS: u64 = 12 * 3600;
/// Recheck spacing after a newly seen version, and the minimum gap between
/// the two confirming looks: 2 hours, per the owner rule.
pub const MIN_INTERVAL_SECS: u64 = 2 * 3600;
/// Slowest pacing for a vendor quiet for weeks: 24 hours, so no vendor
/// goes unchecked for more than a day.
pub const MAX_INTERVAL_SECS: u64 = 24 * 3600;
/// A look this recent is not repeated, even for an event: 5 minutes.
/// Event bursts (session opens, commands) share one look.
pub const COALESCE_SECS: u64 = 5 * 60;
/// Failed looks back off 2h, 4h, 8h, 16h, then stay at 24h.
pub const MAX_FAILURES: u32 = 5;
/// The persisted look file never exceeds the observation-state bound.
pub const MAX_LOOK_BYTES: usize = 65536;
/// At most this many per-runtime sightings are kept.
pub const MAX_ROW_SIGHTINGS: usize = 32;

/// Pacing adapts by time since the vendor last changed anything: 2 hours
/// at release for quick follow-up, 12 hours after a week, 24 hours after
/// four weeks. Linear in both legs so the spacing is predictable.
pub fn interval_for_age(age_secs: u64) -> u64 {
    const WEEK: u128 = 7 * 86400;
    let age = age_secs as u128;
    let min = MIN_INTERVAL_SECS as u128;
    let quiet = QUIET_SECS as u128;
    let max = MAX_INTERVAL_SECS as u128;
    if age <= WEEK {
        (min + (quiet - min) * age / WEEK) as u64
    } else {
        ((quiet + (max - quiet) * (age - WEEK) / (3 * WEEK)).min(max)) as u64
    }
}

/// When the list was last looked at and when to look again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LookState {
    pub last_look: u64,
    pub next_look: u64,
    pub failures: u32,
    pub changed_at: Option<u64>,
    pub last_sequence: Option<u64>,
}

fn valid_look(state: &LookState, now: u64) -> bool {
    state.last_look <= now
        && state.failures <= MAX_FAILURES
        && state.changed_at.is_none_or(|at| at <= state.last_look)
}

/// A missing or invalid record must be looked at again.
pub fn look_due(previous: Option<&LookState>, now: u64) -> bool {
    match previous {
        Some(state) if valid_look(state, now) => now >= state.next_look,
        _ => true,
    }
}

/// An event that shows something new sets the clock anew: look now unless
/// a look just happened. Only a succeeded last look is brought forward;
/// after a failed look the backoff stands for every caller, so an event
/// burst can never retry a failing source early. A missing or regressed
/// record restarts the count.
pub fn note_event(previous: Option<&LookState>, now: u64) -> LookState {
    match previous {
        Some(state) if valid_look(state, now) => {
            if state.failures == 0 && now - state.last_look >= COALESCE_SECS {
                LookState {
                    next_look: state.next_look.min(now),
                    ..state.clone()
                }
            } else {
                state.clone()
            }
        }
        _ => LookState {
            last_look: 0,
            next_look: 0,
            failures: 0,
            changed_at: None,
            last_sequence: None,
        },
    }
}

/// What one look found: the fetched list's sequence, or its failure.
pub enum LookOutcome {
    Looked { sequence: u64 },
    Failed,
}

/// Fold one look into the schedule. A newly seen sequence is looked at
/// again 2 hours later; an unchanged list follows the adaptive spacing; a
/// failed look backs off and keeps the old last look, so it never counts
/// as "nothing new".
pub fn record_look(previous: Option<&LookState>, now: u64, outcome: LookOutcome) -> LookState {
    let valid = previous.filter(|state| valid_look(state, now));
    match outcome {
        LookOutcome::Failed => {
            let failures = valid.map_or(1, |state| (state.failures + 1).min(MAX_FAILURES));
            let backoff = (MIN_INTERVAL_SECS * 2u64.pow(failures - 1)).min(MAX_INTERVAL_SECS);
            LookState {
                last_look: valid.map_or(0, |state| state.last_look),
                next_look: now.saturating_add(backoff),
                failures,
                changed_at: valid.and_then(|state| state.changed_at),
                last_sequence: valid.and_then(|state| state.last_sequence),
            }
        }
        LookOutcome::Looked { sequence } => {
            let same = valid.and_then(|state| state.last_sequence) == Some(sequence);
            let changed_at = match valid {
                None => None,
                Some(state) if same => state.changed_at,
                Some(_) => Some(now),
            };
            let spacing = match (same, changed_at) {
                (true, Some(at)) => interval_for_age(now.saturating_sub(at)),
                (true, None) => QUIET_SECS,
                (false, _) => MIN_INTERVAL_SECS,
            };
            LookState {
                last_look: now,
                next_look: now.saturating_add(spacing),
                failures: 0,
                changed_at,
                last_sequence: Some(sequence),
            }
        }
    }
}

/// When two looks two hours apart may install a version: which field
/// differed, for the "newer one waits because ..." notice.
pub const DIFFER_VERSION: &str = "version";
pub const DIFFER_ADDRESS: &str = "address";
pub const DIFFER_SIZE: &str = "size";
pub const DIFFER_HASH: &str = "hash";

/// One runtime's last seen install candidate: the exact signed row fields
/// that must repeat before an unsigned vendor's version installs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowSight {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sri: String,
    pub first_seen: u64,
    pub last_seen: u64,
    pub confirmed: bool,
    pub last_difference: Option<String>,
}

fn valid_sight(sight: &RowSight, now: u64) -> bool {
    sight.first_seen <= sight.last_seen
        && sight.last_seen <= now
        && valid_sight_artifact(&sight.version, &sight.url, sight.size, &sight.sri)
}

fn valid_sight_artifact(version: &str, url: &str, size: u64, sri: &str) -> bool {
    if version.is_empty()
        || version.len() > 128
        || !version.bytes().all(|b| b.is_ascii_graphic())
        || url.len() > 2048
        || size == 0
        || size > 1024 * 1024 * 1024
        || !super::document::valid_archive_sri(sri)
    {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let (authority, _) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    !authority.is_empty() && !authority.contains(['@', '#', '?'])
}

/// Record one sighting of a runtime's install candidate. The same
/// version, address, size and hash in two looks 2 hours apart confirms
/// it; anything different restarts the count and notes which field
/// changed. Invalid input records nothing. Returns the sighting and
/// whether this look confirmed it.
pub fn sight_row(
    previous: Option<&RowSight>,
    version: &str,
    url: &str,
    size: u64,
    sri: &str,
    now: u64,
) -> Option<(RowSight, bool)> {
    if !valid_sight_artifact(version, url, size, sri) {
        return None;
    }
    let valid = previous.filter(|sight| valid_sight(sight, now));
    let same = valid.is_some_and(|sight| {
        sight.version == version && sight.url == url && sight.size == size && sight.sri == sri
    });
    if !same {
        let difference = valid.map(|sight| {
            if sight.version != version {
                DIFFER_VERSION
            } else if sight.url != url {
                DIFFER_ADDRESS
            } else if sight.size != size {
                DIFFER_SIZE
            } else {
                DIFFER_HASH
            }
            .to_owned()
        });
        return Some((
            RowSight {
                version: version.to_owned(),
                url: url.to_owned(),
                size,
                sri: sri.to_owned(),
                first_seen: now,
                last_seen: now,
                confirmed: false,
                last_difference: difference,
            },
            false,
        ));
    }
    let before = valid.expect("same sighting has a valid predecessor");
    // Anchored on the first look, like the install gate and the Python
    // clock: looks between must not starve the two-look confirmation
    // by moving the goalpost on every run.
    let confirmed = before.confirmed || now - before.first_seen >= MIN_INTERVAL_SECS;
    Some((
        RowSight {
            version: version.to_owned(),
            url: url.to_owned(),
            size,
            sri: sri.to_owned(),
            first_seen: before.first_seen,
            last_seen: now,
            confirmed,
            last_difference: before.last_difference.clone(),
        },
        confirmed,
    ))
}

/// A persisted confirmation installs only the exact confirmed artifact,
/// seen twice 2 hours apart. Signed vendors skip this gate.
pub fn install_confirmed(
    sight: &RowSight,
    version: &str,
    url: &str,
    size: u64,
    sri: &str,
    now: u64,
) -> bool {
    valid_sight(sight, now)
        && sight.confirmed
        && sight.version == version
        && sight.url == url
        && sight.size == size
        && sight.sri == sri
        && sight.last_seen - sight.first_seen >= MIN_INTERVAL_SECS
}

/// The persisted look file: the list schedule plus per-runtime sightings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LookFile {
    pub look: Option<LookState>,
    pub rows: std::collections::BTreeMap<String, RowSight>,
}

fn opt_u64(value: Option<&serde_json::Value>) -> Option<Option<u64>> {
    match value {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::Number(n)) => n.as_u64().map(Some),
        _ => None,
    }
}

/// Parse the persisted file. Anything missing, oversized or malformed
/// parses to nothing: the count restarts instead of trusting it.
pub fn parse_look_file(bytes: &[u8]) -> Option<LookFile> {
    if bytes.len() > MAX_LOOK_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let serde_json::Value::Object(root) = serde_json::from_str(text).ok()? else {
        return None;
    };
    let look = match root.get("look") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Object(look)) => {
            let number = |key: &str| match look.get(key) {
                Some(serde_json::Value::Number(n)) => n.as_u64(),
                _ => None,
            };
            let failures = number("failures").filter(|n| *n <= MAX_FAILURES as u64)? as u32;
            let changed_at = opt_u64(look.get("changed_at"))?;
            let state = LookState {
                last_look: number("last_look")?,
                next_look: number("next_look")?,
                failures,
                changed_at,
                last_sequence: opt_u64(look.get("last_sequence"))?,
            };
            if state.changed_at.is_some_and(|at| at > state.last_look) {
                return None;
            }
            Some(state)
        }
        _ => return None,
    };
    let mut rows = std::collections::BTreeMap::new();
    match root.get("rows") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Object(map)) => {
            if map.len() > MAX_ROW_SIGHTINGS {
                return None;
            }
            for (id, value) in map {
                if id.is_empty() || id.len() > 128 {
                    return None;
                }
                let serde_json::Value::Object(row) = value else {
                    return None;
                };
                let text = |key: &str| match row.get(key) {
                    Some(serde_json::Value::String(s)) => Some(s.as_str()),
                    _ => None,
                };
                let number = |key: &str| match row.get(key) {
                    Some(serde_json::Value::Number(n)) => n.as_u64(),
                    _ => None,
                };
                let version = text("version")?;
                let url = text("url")?;
                let size = number("size")?;
                let sri = text("sri")?;
                if !valid_sight_artifact(version, url, size, sri) {
                    return None;
                }
                let first_seen = number("first_seen")?;
                let last_seen = number("last_seen")?;
                if first_seen > last_seen {
                    return None;
                }
                let Some(serde_json::Value::Bool(confirmed)) = row.get("confirmed") else {
                    return None;
                };
                let last_difference = match row.get("last_difference") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(d))
                        if matches!(
                            d.as_str(),
                            DIFFER_VERSION | DIFFER_ADDRESS | DIFFER_SIZE | DIFFER_HASH
                        ) =>
                    {
                        Some(d.clone())
                    }
                    _ => return None,
                };
                rows.insert(
                    id.clone(),
                    RowSight {
                        version: version.to_owned(),
                        url: url.to_owned(),
                        size,
                        sri: sri.to_owned(),
                        first_seen,
                        last_seen,
                        confirmed: *confirmed,
                        last_difference,
                    },
                );
            }
        }
        _ => return None,
    }
    Some(LookFile { look, rows })
}

/// Render the file for persistence. Oversized renders fail instead of
/// truncating: the caller keeps the previous file.
pub fn render_look_file(file: &LookFile) -> Option<String> {
    use serde_json::{Map, Value};
    let mut root = Map::new();
    if let Some(look) = &file.look {
        let mut state = Map::new();
        state.insert("last_look".into(), Value::from(look.last_look));
        state.insert("next_look".into(), Value::from(look.next_look));
        state.insert("failures".into(), Value::from(look.failures));
        state.insert(
            "changed_at".into(),
            look.changed_at.map_or(Value::Null, Value::from),
        );
        state.insert(
            "last_sequence".into(),
            look.last_sequence.map_or(Value::Null, Value::from),
        );
        root.insert("look".into(), Value::Object(state));
    }
    if !file.rows.is_empty() {
        let mut rows = Map::new();
        for (id, sight) in &file.rows {
            let mut row = Map::new();
            row.insert("version".into(), Value::from(sight.version.clone()));
            row.insert("url".into(), Value::from(sight.url.clone()));
            row.insert("size".into(), Value::from(sight.size));
            row.insert("sri".into(), Value::from(sight.sri.clone()));
            row.insert("first_seen".into(), Value::from(sight.first_seen));
            row.insert("last_seen".into(), Value::from(sight.last_seen));
            row.insert("confirmed".into(), Value::from(sight.confirmed));
            row.insert(
                "last_difference".into(),
                sight
                    .last_difference
                    .clone()
                    .map_or(Value::Null, Value::from),
            );
            rows.insert(id.clone(), Value::Object(row));
        }
        root.insert("rows".into(), Value::Object(rows));
    }
    let rendered = serde_json::to_string(&Value::Object(root)).ok()?;
    if rendered.len() > MAX_LOOK_BYTES {
        return None;
    }
    Some(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const URL: &str = "https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64";
    const SRI: &str = "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";

    #[test]
    fn quiet_state_looks_again_after_twelve_hours() {
        assert!(look_due(None, NOW));
        // A never-seen sequence is looked at again 2 hours later, like any
        // newly seen version; once it repeats, the quiet spacing applies.
        let first = record_look(None, NOW, LookOutcome::Looked { sequence: 7 });
        assert_eq!(first.last_look, NOW);
        assert_eq!(first.next_look, NOW + MIN_INTERVAL_SECS);
        assert_eq!(first.last_sequence, Some(7));
        let second = record_look(
            Some(&first),
            NOW + MIN_INTERVAL_SECS,
            LookOutcome::Looked { sequence: 7 },
        );
        assert_eq!(second.next_look, NOW + MIN_INTERVAL_SECS + QUIET_SECS);
        assert!(!look_due(
            Some(&second),
            NOW + MIN_INTERVAL_SECS + QUIET_SECS - 1
        ));
        assert!(look_due(
            Some(&second),
            NOW + MIN_INTERVAL_SECS + QUIET_SECS
        ));
    }

    #[test]
    fn event_sets_the_clock_anew_unless_a_look_just_happened() {
        let quiet = record_look(None, NOW, LookOutcome::Looked { sequence: 7 });
        let reset = note_event(Some(&quiet), NOW + COALESCE_SECS);
        assert_eq!(reset.next_look, NOW + COALESCE_SECS);
        assert!(look_due(Some(&reset), NOW + COALESCE_SECS));
        let coalesced = note_event(Some(&quiet), NOW + 1);
        assert_eq!(coalesced.next_look, quiet.next_look);
        assert!(!look_due(Some(&coalesced), NOW + 1));
        let missing = note_event(None, NOW);
        assert!(look_due(Some(&missing), NOW));
    }

    #[test]
    fn new_sequence_is_looked_at_again_two_hours_later() {
        let quiet = record_look(None, NOW, LookOutcome::Looked { sequence: 7 });
        let changed = record_look(
            Some(&quiet),
            NOW + QUIET_SECS,
            LookOutcome::Looked { sequence: 8 },
        );
        assert_eq!(changed.changed_at, Some(NOW + QUIET_SECS));
        assert_eq!(changed.next_look, NOW + QUIET_SECS + MIN_INTERVAL_SECS);
    }

    #[test]
    fn spacing_adapts_between_two_and_twenty_four_hours() {
        assert_eq!(interval_for_age(0), MIN_INTERVAL_SECS);
        assert_eq!(interval_for_age(7 * 86400), QUIET_SECS);
        assert_eq!(interval_for_age(28 * 86400), MAX_INTERVAL_SECS);
        assert_eq!(interval_for_age(u64::MAX), MAX_INTERVAL_SECS);
        let middle = interval_for_age(3 * 86400);
        assert!(middle > MIN_INTERVAL_SECS && middle < QUIET_SECS);
        let late = interval_for_age(14 * 86400);
        assert!(late > QUIET_SECS && late < MAX_INTERVAL_SECS);
        let changed = LookState {
            last_look: NOW,
            next_look: NOW + MIN_INTERVAL_SECS,
            failures: 0,
            changed_at: Some(NOW - 86400),
            last_sequence: Some(9),
        };
        let next = record_look(
            Some(&changed),
            NOW + MIN_INTERVAL_SECS,
            LookOutcome::Looked { sequence: 9 },
        );
        assert_eq!(
            next.next_look,
            NOW + MIN_INTERVAL_SECS + interval_for_age(86400 + MIN_INTERVAL_SECS)
        );
    }

    #[test]
    fn failed_look_backs_off_and_keeps_the_old_last_look() {
        let quiet = record_look(None, NOW, LookOutcome::Looked { sequence: 7 });
        let failed = record_look(Some(&quiet), NOW + 1, LookOutcome::Failed);
        assert_eq!(failed.failures, 1);
        assert_eq!(failed.last_look, NOW);
        assert_eq!(failed.next_look, NOW + 1 + MIN_INTERVAL_SECS);
        assert_eq!(failed.last_sequence, Some(7));
        let again = record_look(Some(&failed), NOW + 2, LookOutcome::Failed);
        assert_eq!(again.next_look, NOW + 2 + 2 * MIN_INTERVAL_SECS);
        let mut state = quiet;
        for _ in 0..10 {
            state = record_look(Some(&state), NOW + 3, LookOutcome::Failed);
        }
        assert_eq!(state.failures, MAX_FAILURES);
        assert_eq!(state.next_look, NOW + 3 + MAX_INTERVAL_SECS);
        let recovered = record_look(Some(&state), NOW + 4, LookOutcome::Looked { sequence: 7 });
        assert_eq!(recovered.failures, 0);
    }

    #[test]
    fn event_after_a_failed_look_keeps_the_backoff_for_every_caller() {
        // One function decides: an event brings a look forward only when
        // the last look succeeded. After a failed look the backoff stands,
        // no matter how many events arrive.
        let quiet = record_look(None, NOW, LookOutcome::Looked { sequence: 7 });
        let failed = record_look(Some(&quiet), NOW + 1, LookOutcome::Failed);
        assert_eq!(failed.failures, 1);
        let backoff = failed.next_look;
        assert!(backoff > NOW + 1);
        for at in [NOW + 2, NOW + 100, NOW + 3600] {
            let noted = note_event(Some(&failed), at);
            assert_eq!(noted.next_look, backoff, "event at {at} moved the backoff");
            assert_eq!(noted.failures, 1);
            assert!(!look_due(Some(&noted), at));
        }
        // Even at the backoff boundary an event adds nothing: the due
        // clock alone releases the next look.
        let at_boundary = note_event(Some(&failed), backoff);
        assert_eq!(at_boundary.next_look, backoff);
        assert!(look_due(Some(&at_boundary), backoff));
        // A succeeded look is brought forward again.
        let recovered = record_look(Some(&failed), backoff, LookOutcome::Looked { sequence: 7 });
        assert_eq!(recovered.failures, 0);
        let brought = note_event(Some(&recovered), backoff + COALESCE_SECS);
        assert_eq!(brought.next_look, backoff + COALESCE_SECS);
        assert!(look_due(Some(&brought), backoff + COALESCE_SECS));
    }

    #[test]
    fn regressed_or_invalid_state_restarts_the_count() {
        let quiet = record_look(None, NOW, LookOutcome::Looked { sequence: 7 });
        assert!(look_due(Some(&quiet), NOW - 1));
        let bad = LookState {
            failures: MAX_FAILURES + 1,
            ..quiet.clone()
        };
        assert!(look_due(Some(&bad), NOW + QUIET_SECS));
        let reset = note_event(Some(&bad), NOW + QUIET_SECS);
        assert_eq!(reset.failures, 0);
        assert!(look_due(Some(&reset), NOW + QUIET_SECS));
    }

    #[test]
    fn two_equal_looks_two_hours_apart_confirm_the_row() {
        let (first, confirmed) = sight_row(None, "2.0.25", URL, 9, SRI, NOW).unwrap();
        assert!(!confirmed);
        assert!(!first.confirmed);
        assert_eq!(first.first_seen, NOW);
        let (early, confirmed) = sight_row(Some(&first), "2.0.25", URL, 9, SRI, NOW + 1).unwrap();
        assert!(!confirmed);
        assert!(!install_confirmed(&early, "2.0.25", URL, 9, SRI, NOW + 1));
        let (second, confirmed) =
            sight_row(Some(&first), "2.0.25", URL, 9, SRI, NOW + MIN_INTERVAL_SECS).unwrap();
        assert!(confirmed);
        assert!(install_confirmed(
            &second,
            "2.0.25",
            URL,
            9,
            SRI,
            NOW + MIN_INTERVAL_SECS
        ));
        assert!(!install_confirmed(
            &second,
            "2.0.26",
            URL,
            9,
            SRI,
            NOW + MIN_INTERVAL_SECS
        ));
    }

    #[test]
    fn frequent_looks_between_do_not_starve_the_two_look_confirmation() {
        // Looks every 30 minutes: the confirmation anchors on the first
        // look, so the row still confirms 2 hours after it.
        let (mut sight, mut confirmed) = sight_row(None, "2.0.25", URL, 9, SRI, NOW).unwrap();
        assert!(!confirmed);
        for step in 1..4 {
            let at = NOW + step * 1800;
            (sight, confirmed) = sight_row(Some(&sight), "2.0.25", URL, 9, SRI, at).unwrap();
            assert!(!confirmed, "nothing confirms before 2 hours pass");
            assert!(!sight.confirmed);
        }
        assert_eq!(sight.first_seen, NOW);
        let (sight, confirmed) =
            sight_row(Some(&sight), "2.0.25", URL, 9, SRI, NOW + MIN_INTERVAL_SECS).unwrap();
        assert!(confirmed);
        assert!(sight.confirmed);
        assert!(install_confirmed(
            &sight,
            "2.0.25",
            URL,
            9,
            SRI,
            NOW + MIN_INTERVAL_SECS
        ));
    }

    #[test]
    fn changed_row_between_two_looks_restarts_and_notes_the_difference() {
        let (first, _) = sight_row(None, "2.0.25", URL, 9, SRI, NOW).unwrap();
        let (changed, confirmed) =
            sight_row(Some(&first), "2.0.26", URL, 9, SRI, NOW + MIN_INTERVAL_SECS).unwrap();
        assert!(!confirmed);
        assert_eq!(changed.first_seen, NOW + MIN_INTERVAL_SECS);
        assert_eq!(changed.last_difference.as_deref(), Some(DIFFER_VERSION));
        assert!(!install_confirmed(
            &changed,
            "2.0.26",
            URL,
            9,
            SRI,
            NOW + MIN_INTERVAL_SECS
        ));
        let at = NOW + MIN_INTERVAL_SECS + 1;
        let (size, _) = sight_row(Some(&changed), "2.0.26", URL, 10, SRI, at).unwrap();
        assert_eq!(size.last_difference.as_deref(), Some(DIFFER_SIZE));
        let (hash, _) = sight_row(
            Some(&size),
            "2.0.26",
            URL,
            10,
            &("sha512-".to_owned() + &("B".to_owned() + &"A".repeat(85) + "==")),
            at,
        )
        .unwrap();
        assert_eq!(hash.last_difference.as_deref(), Some(DIFFER_HASH));
        let (address, _) = sight_row(
            Some(&hash),
            "2.0.26",
            "https://x.ai/cli/unified/agent-host-2.0.26-linux-x86_64",
            10,
            &("sha512-".to_owned() + &("B".to_owned() + &"A".repeat(85) + "==")),
            at,
        )
        .unwrap();
        assert_eq!(address.last_difference.as_deref(), Some(DIFFER_ADDRESS));
        assert!(sight_row(Some(&address), "2.0.26", "http://x.ai/x", 10, SRI, at).is_none());
        assert!(sight_row(Some(&address), "2.0.26", URL, 0, SRI, at).is_none());
    }

    #[test]
    fn look_file_roundtrips_and_rejects_the_unbounded() {
        let file = LookFile {
            look: Some(LookState {
                last_look: NOW,
                next_look: NOW + 1,
                failures: 2,
                changed_at: Some(NOW - 1),
                last_sequence: Some(9),
            }),
            rows: [(
                "xai.grok".to_owned(),
                RowSight {
                    version: "2.0.25".into(),
                    url: URL.into(),
                    size: 9,
                    sri: SRI.into(),
                    first_seen: NOW,
                    last_seen: NOW,
                    confirmed: false,
                    last_difference: None,
                },
            )]
            .into_iter()
            .collect(),
        };
        let rendered = render_look_file(&file).unwrap();
        assert_eq!(parse_look_file(rendered.as_bytes()).as_ref(), Some(&file));
        assert!(parse_look_file(b"{}").unwrap().look.is_none());
        assert!(parse_look_file(&vec![b'x'; MAX_LOOK_BYTES + 1]).is_none());
        assert!(parse_look_file(b"{oops").is_none());
        let mut bad = file.clone();
        bad.rows
            .insert("toolong".repeat(20), bad.rows["xai.grok"].clone());
        assert!(render_look_file(&bad).is_some());
        let overfull: std::collections::BTreeMap<String, RowSight> = (0..=MAX_ROW_SIGHTINGS)
            .map(|n| (format!("r{n}"), bad.rows["xai.grok"].clone()))
            .collect();
        let rendered = render_look_file(&LookFile {
            look: None,
            rows: overfull,
        })
        .unwrap();
        assert!(parse_look_file(rendered.as_bytes()).is_none());
    }
}
