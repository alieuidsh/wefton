use std::time::{Duration, SystemTime};

const BURN_WINDOW_SECS: u64 = 3600;
const SECS_PER_HOUR: f64 = 3600.0;
const OVER_FACTOR: f64 = 1.5;
const UNDER_FACTOR: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceStatus {
    OverPace,
    OnPace,
    UnderPace,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaceWindow {
    pub window: String,
    pub remaining_percent: f64,
    pub reserve_percent: f64,
    pub reset_at: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaceReading {
    pub observed_at: SystemTime,
    pub used_percent: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaceLine {
    pub allowance_per_hour: Option<f64>,
    pub hours_left: Option<f64>,
    pub burn_per_hour: Option<f64>,
    pub status: PaceStatus,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PoolPaceLine {
    pub window: Option<String>,
    pub reset_at: Option<SystemTime>,
    pub remaining_percent: Option<f64>,
    pub reserve_percent: Option<f64>,
    pub allowance_per_hour: Option<f64>,
    pub hours_left: Option<f64>,
    pub burn_per_hour: Option<f64>,
    pub status: PaceStatus,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaceLineView<'a> {
    pub runtime: &'a str,
    pub window: &'a str,
    pub remaining_percent: Option<f64>,
    pub reserve_percent: f64,
    pub allowance_per_hour: Option<f64>,
    pub hours_left: Option<f64>,
    pub burn_per_hour: Option<f64>,
    pub status: PaceStatus,
}

pub fn allowance_per_hour(
    remaining_percent: f64,
    reserve_percent: f64,
    reset_at: Option<SystemTime>,
    now: SystemTime,
) -> Option<f64> {
    if !remaining_percent.is_finite()
        || !reserve_percent.is_finite()
        || reserve_percent < 0.0
        || reserve_percent > 100.0
    {
        return None;
    }
    let reset = reset_at?;
    let hours = reset
        .duration_since(now)
        .map(|delta| delta.as_secs_f64() / SECS_PER_HOUR)
        .unwrap_or(-1.0);
    if !hours.is_finite() || hours <= 0.0 {
        return None;
    }
    Some((remaining_percent - reserve_percent).max(0.0) / hours)
}

pub fn burn_per_hour(readings: &[PaceReading], now: SystemTime) -> Option<f64> {
    let mut kept: Vec<&PaceReading> = readings
        .iter()
        .filter(|reading| {
            reading.observed_at <= now
                && now
                    .duration_since(reading.observed_at)
                    .is_ok_and(|age| age <= Duration::from_secs(BURN_WINDOW_SECS))
        })
        .collect();
    if kept.len() < 2 {
        return None;
    }
    kept.sort_by_key(|reading| reading.observed_at);
    for pair in kept.windows(2) {
        let gap = pair[1]
            .observed_at
            .duration_since(pair[0].observed_at)
            .unwrap_or(Duration::ZERO);
        if gap > Duration::from_secs(BURN_WINDOW_SECS) {
            return None;
        }
    }
    let oldest = kept.first().expect("kept has at least 2 readings");
    let newest = kept.last().expect("kept has at least 2 readings");
    let elapsed = newest
        .observed_at
        .duration_since(oldest.observed_at)
        .unwrap_or(Duration::ZERO)
        .as_secs_f64()
        / SECS_PER_HOUR;
    if !elapsed.is_finite() || elapsed == 0.0 {
        return None;
    }
    let burn = (newest.used_percent - oldest.used_percent) / elapsed;
    if burn.is_finite() { Some(burn) } else { None }
}

pub fn pace_status(allowance: Option<f64>, burn: Option<f64>) -> PaceStatus {
    let (Some(allowance), Some(burn)) = (allowance, burn) else {
        return PaceStatus::Unknown;
    };
    if !allowance.is_finite() || !burn.is_finite() || allowance < 0.0 {
        return PaceStatus::Unknown;
    }
    if (allowance == 0.0 && burn > 0.0) || (allowance > 0.0 && burn > OVER_FACTOR * allowance) {
        return PaceStatus::OverPace;
    }
    if burn < UNDER_FACTOR * allowance {
        return PaceStatus::UnderPace;
    }
    PaceStatus::OnPace
}

pub fn window_line(window: &PaceWindow, readings: &[PaceReading], now: SystemTime) -> PaceLine {
    let allowance = allowance_per_hour(
        window.remaining_percent,
        window.reserve_percent,
        window.reset_at,
        now,
    );
    let hours_left = window.reset_at.and_then(|reset| {
        reset
            .duration_since(now)
            .map(|delta| delta.as_secs_f64() / SECS_PER_HOUR)
            .ok()
            .filter(|hours| hours.is_finite() && *hours > 0.0)
    });
    let burn = burn_per_hour(readings, now);
    let status = pace_status(allowance, burn);
    PaceLine {
        allowance_per_hour: allowance,
        hours_left,
        burn_per_hour: burn,
        status,
    }
}

pub fn pool_line(
    windows: &[PaceWindow],
    readings: &[PaceReading],
    now: SystemTime,
) -> PoolPaceLine {
    let burn = burn_per_hour(readings, now);
    let mut best: Option<(&PaceWindow, f64, f64)> = None;
    for window in windows {
        let Some(allowance) = allowance_per_hour(
            window.remaining_percent,
            window.reserve_percent,
            window.reset_at,
            now,
        ) else {
            continue;
        };
        let hours = window
            .reset_at
            .and_then(|reset| {
                reset
                    .duration_since(now)
                    .map(|delta| delta.as_secs_f64() / SECS_PER_HOUR)
                    .ok()
            })
            .unwrap_or(f64::INFINITY);
        let replace = match &best {
            None => true,
            Some((known, known_allowance, known_hours)) => {
                allowance < *known_allowance
                    || (allowance == *known_allowance
                        && (hours < *known_hours
                            || (hours == *known_hours && window.window < known.window)))
            }
        };
        if replace {
            best = Some((window, allowance, hours));
        }
    }
    match best {
        None => PoolPaceLine {
            window: None,
            reset_at: None,
            remaining_percent: None,
            reserve_percent: None,
            allowance_per_hour: None,
            hours_left: None,
            burn_per_hour: burn,
            status: PaceStatus::Unknown,
        },
        Some((window, allowance, _)) => {
            let hours_left = window.reset_at.and_then(|reset| {
                reset
                    .duration_since(now)
                    .map(|delta| delta.as_secs_f64() / SECS_PER_HOUR)
                    .ok()
                    .filter(|hours| hours.is_finite() && *hours > 0.0)
            });
            PoolPaceLine {
                window: Some(window.window.clone()),
                reset_at: window.reset_at,
                remaining_percent: Some(window.remaining_percent),
                reserve_percent: Some(window.reserve_percent),
                allowance_per_hour: Some(allowance),
                hours_left,
                burn_per_hour: burn,
                status: pace_status(Some(allowance), burn),
            }
        }
    }
}

pub fn should_warn(previous: Option<PaceStatus>, current: PaceStatus) -> bool {
    current == PaceStatus::OverPace && previous != Some(PaceStatus::OverPace)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaceWarnState {
    pub last: Option<PaceStatus>,
    pub crossings: u64,
}

impl PaceWarnState {
    pub fn new() -> Self {
        Self {
            last: None,
            crossings: 0,
        }
    }

    pub fn transition(&mut self, current: PaceStatus) -> Option<u64> {
        if current == PaceStatus::Unknown {
            return None;
        }
        let previous = self.last;
        self.last = Some(current);
        if should_warn(previous, current) {
            self.crossings += 1;
            Some(self.crossings)
        } else {
            None
        }
    }
}

impl Default for PaceWarnState {
    fn default() -> Self {
        Self::new()
    }
}
