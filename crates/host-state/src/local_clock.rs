//! The operating system's answer to "how far is local time from UTC".

/// Local time minus UTC, in seconds, at a moment.
#[allow(unsafe_code)]
pub fn utc_offset(unix: i64) -> Option<i64> {
    let time = libc::time_t::try_from(unix).ok()?;
    // SAFETY: `tm` is plain data for which all zeroes is a valid value.
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals of the right type and the call
    // keeps neither.
    #[cfg(unix)]
    let ok = unsafe { !libc::localtime_r(&time, &mut out).is_null() };
    // SAFETY: as above; this form takes its arguments the other way round.
    #[cfg(windows)]
    let ok = unsafe { libc::localtime_s(&mut out, &time) == 0 };
    ok.then(|| {
        let (year, month) = (i64::from(out.tm_year) + 1900, i64::from(out.tm_mon) + 1);
        days_of(year, month, i64::from(out.tm_mday)) * 86_400
            + i64::from(out.tm_hour) * 3_600
            + i64::from(out.tm_min) * 60
            + i64::from(out.tm_sec)
            - unix
    })
}

/// Days since 1970-01-01 of a calendar date (Howard Hinnant's algorithm).
fn days_of(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * shifted + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_have_their_day_numbers() {
        assert_eq!(days_of(1970, 1, 1), 0);
        assert_eq!(days_of(2024, 2, 29), 19_782);
        assert_eq!(days_of(2026, 12, 24), 20_811);
    }

    #[test]
    fn the_offset_is_one_a_place_on_earth_can_have() {
        for unix in [0, 1_766_000_000, 1_782_000_000] {
            let offset = utc_offset(unix).unwrap();
            assert!((-12 * 3_600..=14 * 3_600).contains(&offset), "{offset}");
            assert_eq!(offset % 60, 0);
        }
    }
}
