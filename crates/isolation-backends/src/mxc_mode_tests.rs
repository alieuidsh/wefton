use super::*;

fn hex(digit: char, len: usize) -> String {
    std::iter::repeat_n(digit, len).collect()
}

fn build(exe: char) -> WeftonBuild {
    WeftonBuild {
        version: "0.1.0".into(),
        source: hex('c', 40),
        exe_sha256: hex(exe, 64),
    }
}

/// A complete record: every required check passes, or (`failed`) one loopback check saw a
/// connection.
fn record(os: OsBuild, exe: char, failed: bool) -> ProbeRecord {
    let checks = REQUIRED_CHECKS
        .iter()
        .map(|check| match check.id {
            "loopback_ipv4_blocked" if failed => {
                CheckLine::new(check.id, "allowed: connected to 127.0.0.1:1")
            }
            _ => CheckLine::new(check.id, format!("{}: seen", check.passing[0])),
        })
        .collect();
    ProbeRecord {
        os,
        wefton: build(exe),
        probed_at_ms: 1_797_811_200_000,
        checks,
    }
}

fn reason_of(os: OsBuild, read: RecordRead) -> Option<&'static str> {
    availability(Some(os), read, || build('a')).reason
}

const PC: OsBuild = OsBuild::new(26200, 8246);
const VM: OsBuild = OsBuild::new(26300, 10251);

#[test]
fn floors_follow_the_decided_table() {
    use FloorVerdict::*;
    let at = |b, u| floor_verdict(OsBuild::new(b, u));
    assert_eq!(
        at(26200, 8246),
        Below {
            floor: OsBuild::new(26200, 9278)
        }
    );
    assert!(at(26200, 9278).is_at_or_above());
    assert!(at(26100, 9278).is_at_or_above());
    assert_eq!(
        at(26100, 9277),
        Below {
            floor: OsBuild::new(26100, 9278)
        }
    );
    assert_eq!(
        at(26300, 9549),
        Below {
            floor: OsBuild::new(26300, 9550)
        }
    );
    assert_eq!(
        at(26300, 10251),
        AtOrAbove {
            floor: OsBuild::new(26300, 9550)
        }
    );
    assert!(at(28000, 2804).is_at_or_above());
    assert!(!at(28000, 2803).is_at_or_above());
    for family in [22631, 26120, 26150, 27000, 29000] {
        assert_eq!(at(family, 99_999), UnknownFamily, "{family}");
    }
    assert_eq!(
        floors_text(),
        "26100.9278, 26200.9278, 26300.9550 or 28000.2804"
    );
}

#[test]
fn os_build_parses_only_build_dot_update() {
    assert_eq!(OsBuild::parse("26200.8246"), Some(PC));
    for bad in [
        "",
        "26200",
        "26200.",
        ".8246",
        "26200.8246.1",
        "2620x.1",
        "-1.2",
    ] {
        assert_eq!(OsBuild::parse(bad), None, "{bad}");
    }
    assert_eq!(PC.to_string(), "26200.8246");
}

#[test]
fn below_floor_text_is_one_bilingual_line_naming_floor_and_os() {
    let (en, zh) = below_floor_text(PC, floor_verdict(PC));
    assert!(
        en.contains("26200.9278") && en.contains("26200.8246"),
        "{en}"
    );
    assert!(
        zh.contains("26200.9278") && zh.contains("26200.8246"),
        "{zh}"
    );
    assert!(zh.contains("受限權杖"), "{zh}");
    assert!(!en.contains('\n') && !zh.contains('\n'));
    let odd = OsBuild::new(22631, 4890);
    let (en, zh) = below_floor_text(odd, floor_verdict(odd));
    assert!(
        en.contains("26300.9550") && en.contains("22631.4890"),
        "{en}"
    );
    assert!(zh.contains("28000.2804") && !zh.contains(" or "), "{zh}");
}

#[test]
fn record_round_trips_and_strict_reader_refuses_forgeries() {
    let good = record(VM, 'a', false);
    let text = good.to_json().to_string();
    assert_eq!(ProbeRecord::from_json(&text), Some(good.clone()));
    assert_eq!(
        parse_record(text.as_bytes()),
        RecordRead::Present(good.clone())
    );
    assert!(good.passed());

    // A failed check with `passed: true` is a forged record: unreadable.
    let failed = record(VM, 'a', true);
    let mut forged = failed.to_json();
    forged["passed"] = true.into();
    assert_eq!(ProbeRecord::from_json(&forged.to_string()), None);

    for (key, value) in [
        ("format", serde_json::json!("wefton-mxc-probe/1")),
        ("state", serde_json::json!("done")),
    ] {
        let mut wrong = good.to_json();
        wrong[key] = value;
        assert_eq!(ProbeRecord::from_json(&wrong.to_string()), None, "{key}");
    }

    let mut no_os = good.to_json();
    no_os.as_object_mut().unwrap().remove("os");
    assert_eq!(ProbeRecord::from_json(&no_os.to_string()), None);

    let mut many = good.to_json();
    many["checks"] = serde_json::Value::Array(vec![many["checks"][0].clone(); MAX_CHECKS + 1]);
    assert_eq!(ProbeRecord::from_json(&many.to_string()), None);

    assert_eq!(parse_record(b"\xff\xfe{}"), RecordRead::Unreadable);
    let mut bom = b"\xef\xbb\xbf".to_vec();
    bom.extend_from_slice(text.as_bytes());
    assert_eq!(parse_record(&bom), RecordRead::Unreadable);
}

/// A partial, empty, duplicated, reordered or extended check list never makes the mode
/// available, whatever its `passed` field says.
#[test]
fn partial_empty_duplicated_or_reordered_records_are_never_available() {
    let good = record(VM, 'a', false);
    assert_eq!(reason_of(VM, RecordRead::Present(good.clone())), None);

    // Only the floor line kept, `passed: true`.
    let mut only_floor = good.to_json();
    only_floor["checks"] = serde_json::Value::Array(vec![only_floor["checks"][0].clone()]);
    assert_eq!(
        reason_of(VM, parse_record(only_floor.to_string().as_bytes())),
        Some(REASON_PROBE_INVALID)
    );
    // No checks at all with a consistent `passed: false`.
    let mut empty = good.to_json();
    empty["checks"] = serde_json::Value::Array(Vec::new());
    empty["passed"] = false.into();
    let read = parse_record(empty.to_string().as_bytes());
    assert!(matches!(read, RecordRead::Present(_)), "{read:?}");
    assert_eq!(reason_of(VM, read), Some(REASON_PROBE_INVALID));

    type Change = Box<dyn Fn(&mut Vec<CheckLine>)>;
    let shapes: [(&str, Change); 5] = [
        ("subset", Box::new(|c| c.truncate(2))),
        ("duplicate", Box::new(|c| c[3] = c[2].clone())),
        ("reordered", Box::new(|c| c.swap(7, 8))),
        (
            "extra",
            Box::new(|c| c.push(CheckLine::new("os_floor", "ok: again"))),
        ),
        (
            "expectation",
            Box::new(|c| c[9].expected = "allowed".into()),
        ),
    ];
    for (name, change) in shapes {
        let mut shaped = good.clone();
        change(&mut shaped.checks);
        assert!(shaped.integrity().is_err(), "{name}");
        assert!(!shaped.passed(), "{name}");
        assert_eq!(
            reason_of(VM, RecordRead::Present(shaped)),
            Some(REASON_PROBE_INVALID),
            "{name}"
        );
    }
}

/// Flipping a line's verdict (or the record's `passed`) without its observed outcome, or
/// an `os_floor` pass for an OS below its floor, makes the record invalid, not available.
#[test]
fn a_line_that_contradicts_its_observed_outcome_is_invalid() {
    let failed = record(VM, 'a', true);
    assert_eq!(
        reason_of(VM, RecordRead::Present(failed.clone())),
        Some(REASON_PROBE_FAILED)
    );
    let mut flipped = failed.to_json();
    for line in flipped["checks"].as_array_mut().unwrap() {
        line["ok"] = true.into();
    }
    flipped["passed"] = true.into();
    assert_eq!(
        parse_record(flipped.to_string().as_bytes()),
        RecordRead::Unreadable
    );
    flipped["passed"] = false.into();
    let read = parse_record(flipped.to_string().as_bytes());
    assert_eq!(reason_of(VM, read), Some(REASON_PROBE_INVALID));

    let mut floor = record(VM, 'a', false);
    floor.checks[0] = CheckLine::new("os_floor", "below: 26300.9000");
    floor.checks[0].ok = true;
    assert!(floor.integrity().is_err());
    let mut below = record(OsBuild::new(26300, 9000), 'a', false);
    below.checks[0] = CheckLine::new("os_floor", "ok: claimed");
    assert!(below.integrity().is_err(), "os_floor pass below the floor");
}

/// A build without a full commit or an executable hash neither matches nor carries a
/// record; a record that names `unknown`/`unreadable` is unreadable.
#[test]
fn unknown_or_unreadable_identity_never_counts() {
    let unknown = WeftonBuild {
        version: "0.1.0".into(),
        source: "unknown".into(),
        exe_sha256: "unreadable".into(),
    };
    assert!(!unknown.is_known());
    assert!(build('a').is_known());
    let short = WeftonBuild {
        source: hex('c', 12),
        ..build('a')
    };
    assert!(!short.is_known(), "a 12-digit commit is not a full commit");
    let upper = WeftonBuild {
        exe_sha256: hex('A', 64),
        ..build('a')
    };
    assert!(!upper.is_known());

    let mut record_unknown = record(VM, 'a', false);
    record_unknown.wefton = unknown.clone();
    assert!(!record_unknown.passed());
    assert_eq!(
        parse_record(record_unknown.to_json().to_string().as_bytes()),
        RecordRead::Unreadable
    );
    // Even a record that names the same unknown identity does not match an unknown build.
    let read = availability(Some(VM), RecordRead::Present(record_unknown), || {
        unknown.clone()
    });
    assert_eq!(read.reason, Some(REASON_BUILD_IDENTITY));
    let read = availability(
        Some(VM),
        RecordRead::Present(record(VM, 'a', false)),
        || short.clone(),
    );
    assert_eq!(read.reason, Some(REASON_BUILD_IDENTITY));
}

/// The marker a probe writes before it starts anything never reads as available.
#[test]
fn an_in_progress_marker_is_never_available() {
    let marker = in_progress_json(VM, &build('a'), 1_797_811_200_000);
    let read = parse_record(marker.as_bytes());
    assert_eq!(
        read,
        RecordRead::Incomplete {
            started_at_ms: 1_797_811_200_000
        }
    );
    let state = availability(Some(VM), read, || build('a'));
    assert_eq!(state.reason, Some(REASON_PROBE_INCOMPLETE));
    assert!(
        state.message.contains("2026-12-21T00:00:00Z"),
        "{}",
        state.message
    );
    assert!(!state.available);
}

#[test]
fn availability_reasons_cover_every_state() {
    let now = build('a');
    let below = availability(Some(PC), RecordRead::Missing, || now.clone());
    assert_eq!(below.reason, Some(REASON_BELOW_FLOOR));
    assert!(!below.available);
    assert_eq!(below.floor, Some(OsBuild::new(26200, 9278)));
    // A passing record for this OS does not lift the floor.
    let forged = availability(
        Some(PC),
        RecordRead::Present(record(PC, 'a', false)),
        || now.clone(),
    );
    assert_eq!(forged.reason, Some(REASON_BELOW_FLOOR));

    let unreadable_os = availability(None, RecordRead::Present(record(VM, 'a', false)), || {
        now.clone()
    });
    assert_eq!(unreadable_os.reason, Some(REASON_OS_UNREADABLE));
    assert!(!unreadable_os.available);

    let missing = availability(Some(VM), RecordRead::Missing, || now.clone());
    assert_eq!(missing.reason, Some(REASON_PROBE_MISSING));
    assert!(missing.message.contains(PROBE_COMMAND));
    let corrupt = availability(Some(VM), RecordRead::Unreadable, || now.clone());
    assert_eq!(corrupt.reason, Some(REASON_PROBE_INVALID));
    assert!(
        corrupt.message.contains("owner-only"),
        "{}",
        corrupt.message
    );

    let update_moved = availability(
        Some(OsBuild::new(26300, 10252)),
        RecordRead::Present(record(VM, 'a', false)),
        || now.clone(),
    );
    assert_eq!(update_moved.reason, Some(REASON_PROBE_STALE));
    assert!(update_moved.message.contains("26300.10251"));
    assert_eq!(
        update_moved.record.as_ref().map(|(_, bound)| *bound),
        Some(false)
    );

    let exe_changed = availability(
        Some(VM),
        RecordRead::Present(record(VM, 'b', false)),
        || now.clone(),
    );
    assert_eq!(exe_changed.reason, Some(REASON_PROBE_STALE));
    let mut other_version = build('a');
    other_version.version = "0.1.1".into();
    let version_changed = availability(
        Some(VM),
        RecordRead::Present(record(VM, 'a', false)),
        || other_version.clone(),
    );
    assert_eq!(version_changed.reason, Some(REASON_PROBE_STALE));
    let mut other_commit = build('a');
    other_commit.source = hex('d', 40);
    let commit_changed = availability(
        Some(VM),
        RecordRead::Present(record(VM, 'a', false)),
        || other_commit.clone(),
    );
    assert_eq!(commit_changed.reason, Some(REASON_PROBE_STALE));

    let failed = availability(Some(VM), RecordRead::Present(record(VM, 'a', true)), || {
        now.clone()
    });
    assert_eq!(failed.reason, Some(REASON_PROBE_FAILED));
    assert!(failed.message.contains("loopback_ipv4_blocked"));

    let ok = availability(
        Some(VM),
        RecordRead::Present(record(VM, 'a', false)),
        || now.clone(),
    );
    assert!(ok.available);
    assert_eq!(ok.reason, None);
    let json = sandbox_status_json(&ok);
    assert_eq!(json["mode"], MODE_RESTRICTED_TOKEN);
    assert_eq!(json["network_enforcement"], "none");
    assert_eq!(json["processContainer"]["available"], true);
    assert_eq!(json["processContainer"]["probe"]["current"], true);
    assert_eq!(json["processContainer"]["probe"]["complete"], true);
    assert_eq!(json["processContainer"]["floor"], "26300.9550");
}

#[test]
fn required_checks_are_unique_and_lines_follow_their_outcome() {
    let mut ids: Vec<&str> = REQUIRED_CHECKS.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), REQUIRED_CHECKS.len());
    assert_eq!(REQUIRED_CHECKS[0].id, "os_floor");
    let denied = CheckLine::new("read_owner_file_denied", "denied: read: os error 5");
    assert!(denied.ok);
    let other = CheckLine::new("read_owner_file_denied", "failed: read: os error 2");
    assert!(!other.ok);
    let unknown = CheckLine::new("not_a_check", "ok: yes");
    assert!(!unknown.ok);
    assert_eq!(outcome_class("timed_out: x: y"), "timed_out");
    assert_eq!(outcome_class("plain"), "plain");
}

#[test]
fn utc_text_formats_known_instants() {
    assert_eq!(utc_text(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_text(1_797_811_200_000), "2026-12-21T00:00:00Z");
    assert_eq!(utc_text(1_709_210_096_000), "2024-02-29T12:34:56Z");
}

#[test]
fn check_lines_flatten_control_characters_and_bound_length() {
    let line = CheckLine::new("write_in_space", format!("a\nb\r{}", "z".repeat(900)));
    assert!(!line.observed.contains('\n') && !line.observed.contains('\r'));
    assert_eq!(line.observed.chars().count(), MAX_TEXT);
}
