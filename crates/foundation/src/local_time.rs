//! The clock on the person's wall: which day it is on this computer, and when
//! that day turns. Standard Rust knows only UTC, so the program names the
//! source of the offset at its start.

/// Seconds since the epoch seen as this computer's local time.
struct Local {
    /// Days since 1970-01-01 of the local date.
    date: i64,
    /// Seconds since local midnight.
    clock: i64,
    /// Local time minus UTC, in seconds.
    offset: i64,
}

/// The calendar date of a day number.
fn date_of(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// Local time minus UTC, in seconds, at a moment.
pub type OffsetAt = fn(i64) -> Option<i64>;

static OFFSET: std::sync::OnceLock<OffsetAt> = std::sync::OnceLock::new();

/// Name where the offset comes from: the program does so first of all, with
/// the operating system's own answer. Until then local time is UTC.
pub fn install(offset: OffsetAt) {
    let _ = OFFSET.set(offset);
}

fn local(unix: u64) -> Local {
    local_at(i64::try_from(unix).unwrap_or(i64::MAX / 2))
}

fn local_at(unix: i64) -> Local {
    let offset = OFFSET.get().and_then(|at| at(unix)).unwrap_or(0);
    let shown = unix.saturating_add(offset);
    Local {
        date: shown.div_euclid(86_400),
        clock: shown.rem_euclid(86_400),
        offset,
    }
}

/// The number of the local day, one higher every local midnight.
pub fn local_day(unix: u64) -> u64 {
    u64::try_from(local(unix).date).unwrap_or(0)
}

/// The date of a day number of [`local_day`].
pub fn day_text(day: u64) -> String {
    date_text(i64::try_from(day).unwrap_or(0))
}

/// The date on the person's clock at a moment, also before 1970.
pub fn local_date(unix: i64) -> String {
    date_text(local_at(unix).date)
}

fn date_text(days: i64) -> String {
    let (year, month, day) = date_of(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Interpret a wall-clock timestamp encoded as UTC. During a daylight-saving
/// overlap or gap it does not name one instant.
pub fn resolve_wall_clock(wall: u64) -> Option<u64> {
    let wall = i64::try_from(wall).ok()?;
    let mut answer = None;
    for sample in [wall.checked_sub(86_400)?, wall, wall.checked_add(86_400)?] {
        let now = wall.checked_sub(local_at(sample).offset)?;
        if now.checked_add(local_at(now).offset)? == wall {
            if answer.is_some_and(|previous| previous != now) {
                return None;
            }
            answer = Some(now);
        }
    }
    u64::try_from(answer?).ok()
}

/// The first second of the next local day. A day may be an hour longer or
/// shorter where the clocks change, so the guess is checked against the clock.
pub fn next_local_day(unix: u64) -> u64 {
    let today = local(unix);
    let mut at = unix.saturating_add_signed(86_400 - today.clock);
    for _ in 0..3 {
        let seen = local(at);
        let off = (seen.date - today.date - 1) * 86_400 + seen.clock;
        if off == 0 {
            break;
        }
        let earlier = at.saturating_add_signed(-off);
        // Midnight itself can be skipped by a clock change: the day then
        // begins at the first second that exists.
        if off > 0 && local(earlier).date <= today.date {
            break;
        }
        at = earlier;
    }
    at.max(unix.saturating_add(1))
}

/// The wall-clock hour and minute a moment shows on this computer.
pub fn local_hhmm(unix: u64) -> String {
    let seen = local(unix);
    format!("{:02}:{:02}", seen.clock / 3_600, seen.clock / 60 % 60)
}

/// A moment as the person's clock shows it, with its distance from UTC.
pub fn local_text(unix: u64) -> String {
    let seen = local(unix);
    let (year, month, day) = date_of(seen.date);
    let sign = if seen.offset < 0 { '-' } else { '+' };
    let ahead = seen.offset.abs() / 60;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} {sign}{:02}:{:02}",
        seen.clock / 3_600,
        seen.clock / 60 % 60,
        ahead / 60,
        ahead % 60
    )
}

/// A local date and time with second precision and the offset at that instant.
pub fn local_text_with_seconds(unix: i64) -> String {
    let seen = local_at(unix);
    let date = date_text(seen.date);
    let sign = if seen.offset < 0 { '-' } else { '+' };
    let ahead = seen.offset.abs() / 60;
    format!(
        "{date} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
        seen.clock / 3_600,
        seen.clock / 60 % 60,
        seen.clock % 60,
        ahead / 60,
        ahead % 60,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_numbers_have_their_dates() {
        for (days, date) in [
            (0, (1970, 1, 1)),
            (19_782, (2024, 2, 29)),
            (20_811, (2026, 12, 24)),
        ] {
            assert_eq!(date_of(days), date);
        }
    }

    /// A zone east of UTC whose clock goes forward an hour at local midnight
    /// (that midnight does not exist) and back again a hundred days later.
    fn zone(unix: i64) -> Option<i64> {
        let forward = 1_767_196_800 - 8 * 3_600;
        let summer = (forward..forward + 100 * 86_400).contains(&unix);
        Some(8 * 3_600 + i64::from(summer) * 3_600)
    }

    #[test]
    fn the_next_day_begins_where_the_day_number_changes() {
        install(zone);
        for hour in 0..(24 * 400) {
            let now = 1_766_000_000 + hour * 3_600 + 17;
            let next = next_local_day(now);
            assert!(next > now && next - now <= 26 * 3_600, "{now} {next}");
            assert_eq!(local_day(next), local_day(now) + 1, "{now} {next}");
            assert_eq!(local_day(next - 1), local_day(now), "{now} {next}");
        }
        assert_eq!(local_text(1_766_000_000), "2025-12-18 03:33 +08:00");
    }
}
