//! The optional process-container (MXC ProcessContainer) mode on Windows: the OS floor, the
//! probe record and the availability that `status`, `doctor` and the mode switch read.
//!
//! The restricted token stays the base mode on every Windows 11 build. The process-container
//! mode is offered only when the OS build is at or above its floor AND a real probe passed on
//! this exact OS build (build plus update number) with this exact wefton build (full source
//! commit and executable hash). Everything else reads as "not available" with a stable reason;
//! nothing here ever selects the mode.
//!
//! A record is trusted only in its complete shape: exactly the required checks, in order, each
//! with its fixed expectation and a verdict that follows from its observed outcome. The record
//! lives in an owner-only folder that is verified on every read (see `mxc_mode_win.rs`); a
//! process holding the owner's own full token can rewrite it, as it can rewrite wefton itself,
//! so that is outside what the record defends against.
//!
//! This file is pure (no OS calls) so the rules are tested on every platform; the Windows
//! side (reading the build, the owner-only store, the canary) lives in `mxc_mode_win.rs`.

use std::path::Path;

/// The `--mode` value of the optional mode.
pub const MODE_PROCESS_CONTAINER: &str = "process-container";
/// The base mode on Windows.
pub const MODE_RESTRICTED_TOKEN: &str = "restricted-token";

/// OS build below the floor, or a build family without a known floor.
pub const REASON_BELOW_FLOOR: &str = "mode_below_os_floor";
/// The build or update number could not be read; the mode is not offered.
pub const REASON_OS_UNREADABLE: &str = "mode_os_build_unreadable";
/// No probe record for this install.
pub const REASON_PROBE_MISSING: &str = "mode_probe_missing";
/// The record (or its folder) is unreadable, not owner-only, linked, or not a complete record.
pub const REASON_PROBE_INVALID: &str = "mode_probe_invalid";
/// A probe started and did not finish (still running, stopped, or its result was not written).
pub const REASON_PROBE_INCOMPLETE: &str = "mode_probe_incomplete";
/// Another probe is running on this data directory.
pub const REASON_PROBE_BUSY: &str = "mode_probe_busy";
/// The record belongs to another OS build or another wefton build.
pub const REASON_PROBE_STALE: &str = "mode_probe_stale";
/// The record for this OS build and wefton build says the probe failed.
pub const REASON_PROBE_FAILED: &str = "mode_probe_failed";
/// This wefton build has no full source commit or its executable cannot be hashed, so no
/// record can be bound to it.
pub const REASON_BUILD_IDENTITY: &str = "mode_build_identity_unknown";

/// Folder (under the data directory) that holds owner-only install records.
pub const CONTROL_DIR: &str = "control";
/// The probe record inside [`CONTROL_DIR`].
pub const RECORD_FILE: &str = "mxc-probe.json";
/// The lock a running probe holds inside [`CONTROL_DIR`].
pub const LOCK_FILE: &str = "mxc-probe.lock";
const RECORD_FORMAT: &str = "wefton-mxc-probe/2";
const STATE_COMPLETE: &str = "complete";
const STATE_IN_PROGRESS: &str = "in_progress";
/// A record larger than this is not read (it is reported as invalid).
pub const RECORD_MAX_BYTES: u64 = 256 * 1024;
const MAX_CHECKS: usize = 64;
const MAX_TEXT: usize = 512;

/// The command that writes a record.
pub const PROBE_COMMAND: &str = "wefton sandbox probe --mode process-container";

/// A Windows build with its update number (`26200.8246`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OsBuild {
    pub build: u32,
    pub update: u32,
}

impl std::fmt::Display for OsBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.build, self.update)
    }
}

impl OsBuild {
    pub const fn new(build: u32, update: u32) -> Self {
        Self { build, update }
    }

    /// Parses `26200.8246`; anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let (build, update) = text.split_once('.')?;
        let number = |part: &str| {
            (!part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u32>().ok())
                .flatten()
        };
        Some(Self::new(number(build)?, number(update)?))
    }
}

/// The lowest update of each build family where the process-container API is offered.
pub const FLOORS: [OsBuild; 4] = [
    OsBuild::new(26100, 9278),
    OsBuild::new(26200, 9278),
    OsBuild::new(26300, 9550),
    OsBuild::new(28000, 2804),
];

/// How an OS build stands against [`FLOORS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloorVerdict {
    /// The build family has a floor and the update is at or above it.
    AtOrAbove { floor: OsBuild },
    /// The build family has a floor and the update is below it.
    Below { floor: OsBuild },
    /// The build family has no known floor (older, newer or in-between): not offered.
    UnknownFamily,
}

impl FloorVerdict {
    pub fn is_at_or_above(self) -> bool {
        matches!(self, Self::AtOrAbove { .. })
    }

    /// The floor of the build family, when one is known.
    pub fn floor(self) -> Option<OsBuild> {
        match self {
            Self::AtOrAbove { floor } | Self::Below { floor } => Some(floor),
            Self::UnknownFamily => None,
        }
    }
}

pub fn floor_verdict(os: OsBuild) -> FloorVerdict {
    match FLOORS.iter().find(|floor| floor.build == os.build) {
        Some(floor) if os.update >= floor.update => FloorVerdict::AtOrAbove { floor: *floor },
        Some(floor) => FloorVerdict::Below { floor: *floor },
        None => FloorVerdict::UnknownFamily,
    }
}

/// The floors as one phrase: `26100.9278, 26200.9278, 26300.9550 or 28000.2804`.
pub fn floors_text() -> String {
    let all: Vec<String> = FLOORS.iter().map(ToString::to_string).collect();
    match all.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => all.join(""),
    }
}

/// The wefton build a record is bound to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeftonBuild {
    /// Package version (`0.1.0`).
    pub version: String,
    /// Full source commit of the build (40 or 64 lowercase hex digits).
    pub source: String,
    /// sha256 of the running executable (64 lowercase hex digits).
    pub exe_sha256: String,
}

fn lower_hex(text: &str, lengths: &[usize]) -> bool {
    lengths.contains(&text.len()) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl WeftonBuild {
    /// Whether every identity field is a real value: a version, a full commit and a full hash.
    /// A build that is not known can neither write nor match a record.
    pub fn is_known(&self) -> bool {
        !self.version.is_empty()
            && self.version.len() <= 64
            && !self.version.chars().any(char::is_control)
            && lower_hex(&self.source, &[40, 64])
            && lower_hex(&self.exe_sha256, &[64])
    }

    pub fn label(&self) -> String {
        let short = |text: &str| text.chars().take(12).collect::<String>();
        format!(
            "{} ({}, exe {})",
            self.version,
            short(&self.source),
            short(&self.exe_sha256)
        )
    }
}

/// One required canary line: its id, the expectation shown to the user and the outcome
/// classes (the word before `: ` in the observed text) that count as a pass.
#[derive(Clone, Copy, Debug)]
pub struct RequiredCheck {
    pub id: &'static str,
    pub expected: &'static str,
    pub passing: &'static [&'static str],
}

impl RequiredCheck {
    pub fn passes(&self, observed: &str) -> bool {
        self.passing.contains(&outcome_class(observed))
    }
}

const PASS_OK: &[&str] = &["ok"];
const PASS_ALLOWED: &[&str] = &["allowed"];
const PASS_DENIED: &[&str] = &["denied"];
const PASS_BLOCKED: &[&str] = &["timed_out", "denied"];
const PASS_NAME_OFF: &[&str] = &["denied", "dns_refused"];

const fn check(
    id: &'static str,
    expected: &'static str,
    passing: &'static [&'static str],
) -> RequiredCheck {
    RequiredCheck {
        id,
        expected,
        passing,
    }
}

/// Every check a complete record carries, in this order and each exactly once.
pub const REQUIRED_CHECKS: [RequiredCheck; 25] = [
    check("os_floor", "at or above the floor of this build", PASS_OK),
    check(
        "control_loopback",
        "host reaches both loopback listeners",
        PASS_OK,
    ),
    check(
        "control_outbound",
        "host reaches the outside service",
        PASS_OK,
    ),
    check("control_git", "git found on the host", PASS_OK),
    check(
        "container_tier",
        "base-container tier, no folder permission change, no warning",
        PASS_OK,
    ),
    check(
        "control_fixtures",
        "host prepares and reads both fixtures after the tier answer",
        PASS_OK,
    ),
    check(
        "launch_network_open",
        "child of this launch reports, exit 0, no warning",
        PASS_OK,
    ),
    check("write_in_space", "allowed", PASS_ALLOWED),
    check("write_in_temp", "allowed", PASS_ALLOWED),
    check(
        "read_owner_file_denied",
        "denied (access denied)",
        PASS_DENIED,
    ),
    check(
        "read_users_file_denied",
        "denied (access denied)",
        PASS_DENIED,
    ),
    check(
        "write_control_denied",
        "denied (access denied)",
        PASS_DENIED,
    ),
    check(
        "loopback_ipv4_blocked",
        "blocked (timed out or access denied)",
        PASS_BLOCKED,
    ),
    check(
        "loopback_ipv6_blocked",
        "blocked (timed out or access denied)",
        PASS_BLOCKED,
    ),
    check(
        "loopback_name_blocked",
        "blocked (timed out or access denied)",
        PASS_BLOCKED,
    ),
    check("outbound_name_allowed", "allowed", PASS_ALLOWED),
    check(
        "outbound_address_allowed",
        "allowed at the address the host reached",
        PASS_ALLOWED,
    ),
    check("shell_starts", "allowed", PASS_ALLOWED),
    check("git_commit", "allowed", PASS_ALLOWED),
    check(
        "launch_network_off",
        "child of this launch reports, exit 0, no warning",
        PASS_OK,
    ),
    check(
        "network_off_name_blocked",
        "denied (access denied), or name lookup refused while it works outside this policy",
        PASS_NAME_OFF,
    ),
    check(
        "network_off_address_blocked",
        "denied (access denied) at the address the open container reached",
        PASS_DENIED,
    ),
    check(
        "network_off_loopback_blocked",
        "blocked (timed out or access denied)",
        PASS_BLOCKED,
    ),
    check(
        "control_outbound_after",
        "host still reaches the outside service and the same address",
        PASS_OK,
    ),
    check("loopback_listener_untouched", "0 connections", PASS_OK),
];

/// The required check with this id.
pub fn required_check(id: &str) -> Option<&'static RequiredCheck> {
    REQUIRED_CHECKS.iter().find(|check| check.id == id)
}

/// The outcome class of an observed text: the word before the first `: ` (or the whole text).
pub fn outcome_class(observed: &str) -> &str {
    observed
        .split_once(": ")
        .map_or(observed, |(class, _)| class)
}

/// One canary line: what was tried, what was expected and what was seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckLine {
    pub id: String,
    pub expected: String,
    pub observed: String,
    pub ok: bool,
}

impl CheckLine {
    /// The line of a required check. The expectation comes from [`REQUIRED_CHECKS`] and the
    /// verdict from the outcome class of `observed` (`class: detail`), so a line can never
    /// contradict itself. An id that is not required never passes.
    pub fn new(id: &str, observed: impl Into<String>) -> Self {
        let observed = bounded(&observed.into());
        match required_check(id) {
            Some(check) => Self {
                id: id.to_owned(),
                expected: check.expected.to_owned(),
                ok: check.passes(&observed),
                observed,
            },
            None => Self {
                id: id.to_owned(),
                expected: "a required check".to_owned(),
                ok: false,
                observed,
            },
        }
    }
}

/// The result of one completed probe, bound to the OS build and the wefton build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeRecord {
    pub os: OsBuild,
    pub wefton: WeftonBuild,
    /// Unix time of the end of the probe, in milliseconds.
    pub probed_at_ms: u64,
    pub checks: Vec<CheckLine>,
}

impl ProbeRecord {
    /// Whether the record has the complete shape: exactly [`REQUIRED_CHECKS`] in order, each
    /// with its fixed expectation and a verdict that follows from its observed outcome, an
    /// `os_floor` verdict that matches the record's own OS build, and a known build identity.
    /// `Err` names the first problem.
    pub fn integrity(&self) -> Result<(), String> {
        if !self.wefton.is_known() {
            return Err("the build identity is not a full commit and executable hash".into());
        }
        if self.checks.len() != REQUIRED_CHECKS.len() {
            return Err(format!(
                "{} checks instead of the {} required",
                self.checks.len(),
                REQUIRED_CHECKS.len()
            ));
        }
        for (line, check) in self.checks.iter().zip(REQUIRED_CHECKS.iter()) {
            if line.id != check.id {
                return Err(format!(
                    "check {} stands where {} belongs",
                    line.id, check.id
                ));
            }
            if line.expected != check.expected {
                return Err(format!("check {} carries another expectation", line.id));
            }
            if line.ok != check.passes(&line.observed) {
                return Err(format!(
                    "check {} is marked {} but observed {}",
                    line.id,
                    if line.ok { "passed" } else { "failed" },
                    line.observed
                ));
            }
        }
        if self.checks[0].ok != floor_verdict(self.os).is_at_or_above() {
            return Err("os_floor does not match the record's OS build".into());
        }
        Ok(())
    }

    /// A probe passes only when the record is complete and every required check passed.
    pub fn passed(&self) -> bool {
        self.integrity().is_ok() && self.checks.iter().all(|check| check.ok)
    }

    pub fn first_failed(&self) -> Option<&CheckLine> {
        self.checks.iter().find(|check| !check.ok)
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "format": RECORD_FORMAT,
            "state": STATE_COMPLETE,
            "os": {"build": self.os.build, "update": self.os.update},
            "wefton": build_json(&self.wefton),
            "probedAtMs": self.probed_at_ms,
            "probedAt": utc_text(self.probed_at_ms),
            "passed": self.passed(),
            "checks": self.checks.iter().map(|check| serde_json::json!({
                "id": check.id,
                "expected": check.expected,
                "observed": check.observed,
                "ok": check.ok,
            })).collect::<Vec<_>>(),
        })
    }

    /// Strict reader of a complete record: an unknown format or state, a missing field, an
    /// unknown build identity, a `passed` value that does not match the checks, or too many
    /// checks all read as `None`. The required shape is checked by [`Self::integrity`].
    pub fn from_json(text: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        if value.get("format")?.as_str()? != RECORD_FORMAT
            || value.get("state")?.as_str()? != STATE_COMPLETE
        {
            return None;
        }
        let os = os_of(&value)?;
        let wefton = build_of(&value)?;
        let probed_at_ms = value.get("probedAtMs")?.as_u64()?;
        let list = value.get("checks")?.as_array()?;
        if list.len() > MAX_CHECKS {
            return None;
        }
        let checks = list
            .iter()
            .map(|item| {
                Some(CheckLine {
                    id: text_of(item, "id")?,
                    expected: text_of(item, "expected")?,
                    observed: item
                        .get("observed")?
                        .as_str()?
                        .chars()
                        .take(MAX_TEXT)
                        .collect(),
                    ok: item.get("ok")?.as_bool()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let record = Self {
            os,
            wefton,
            probed_at_ms,
            checks,
        };
        (value.get("passed")?.as_bool()? == record.passed()).then_some(record)
    }
}

fn build_json(build: &WeftonBuild) -> serde_json::Value {
    serde_json::json!({
        "version": build.version,
        "source": build.source,
        "exeSha256": build.exe_sha256,
    })
}

fn text_of(v: &serde_json::Value, key: &str) -> Option<String> {
    let text = v.get(key)?.as_str()?;
    (!text.is_empty() && text.len() <= MAX_TEXT).then(|| text.to_owned())
}

fn os_of(value: &serde_json::Value) -> Option<OsBuild> {
    let number = |v: &serde_json::Value, key: &str| -> Option<u32> {
        u32::try_from(v.get(key)?.as_u64()?).ok()
    };
    let os = value.get("os")?;
    Some(OsBuild::new(number(os, "build")?, number(os, "update")?))
}

fn build_of(value: &serde_json::Value) -> Option<WeftonBuild> {
    let wefton = value.get("wefton")?;
    let build = WeftonBuild {
        version: text_of(wefton, "version")?,
        source: text_of(wefton, "source")?,
        exe_sha256: text_of(wefton, "exeSha256")?,
    };
    build.is_known().then_some(build)
}

/// The marker a probe writes over the record before it starts anything, so that a probe that
/// fails, is stopped or cannot write its result never leaves an earlier result in force.
pub fn in_progress_json(os: OsBuild, wefton: &WeftonBuild, started_at_ms: u64) -> String {
    serde_json::json!({
        "format": RECORD_FORMAT,
        "state": STATE_IN_PROGRESS,
        "os": {"build": os.build, "update": os.update},
        "wefton": build_json(wefton),
        "startedAtMs": started_at_ms,
        "startedAt": utc_text(started_at_ms),
    })
    .to_string()
}

/// What reading `control\mxc-probe.json` found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordRead {
    Missing,
    /// The record or its folder is unreadable, linked, not owner-only, too large, or not a
    /// valid record.
    Unreadable,
    /// A probe started at this time and did not write a result.
    Incomplete {
        started_at_ms: u64,
    },
    Present(ProbeRecord),
}

/// Parses the bytes of the record file.
pub fn parse_record(bytes: &[u8]) -> RecordRead {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return RecordRead::Unreadable;
    };
    let in_progress = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .filter(|value| {
            value.get("format").and_then(|v| v.as_str()) == Some(RECORD_FORMAT)
                && value.get("state").and_then(|v| v.as_str()) == Some(STATE_IN_PROGRESS)
        })
        .and_then(|value| value.get("startedAtMs").and_then(|v| v.as_u64()));
    if let Some(started_at_ms) = in_progress {
        return RecordRead::Incomplete { started_at_ms };
    }
    ProbeRecord::from_json(text).map_or(RecordRead::Unreadable, RecordRead::Present)
}

pub fn record_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join(CONTROL_DIR).join(RECORD_FILE)
}

/// Reads the probe record through pinned, no-follow handles: the control folder and the
/// record must be owner-only, neither may be a link or reparse point, the record may not be
/// hard-linked, and every check is made on the handle that is then read.
pub fn read_record(data_dir: &Path) -> RecordRead {
    #[cfg(target_os = "windows")]
    {
        match crate::mxc_mode_win::read_record_bytes(data_dir) {
            Ok(None) => RecordRead::Missing,
            Ok(Some(bytes)) => parse_record(&bytes),
            Err(_) => RecordRead::Unreadable,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        // The mode exists on Windows only.
        let _ = data_dir;
        RecordRead::Missing
    }
}

#[path = "mxc_mode_availability.rs"]
mod availability_rules;
pub use availability_rules::{
    Availability, availability, below_floor_text, build_identity_text, os_unreadable_text,
    sandbox_status_json,
};

fn bounded(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    flat.chars().take(MAX_TEXT).collect()
}

/// `2026-12-21T07:03:04Z` for Unix milliseconds (UTC, proleptic Gregorian).
pub fn utc_text(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

#[cfg(test)]
#[path = "mxc_mode_tests.rs"]
mod tests;
