use std::time::{Duration, SystemTime};

pub fn maintenance_due(now: SystemTime, last_ok: Option<SystemTime>, interval: Duration) -> bool {
    match last_ok {
        None => true,
        Some(last) => now
            .duration_since(last)
            .is_ok_and(|elapsed| elapsed >= interval),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_maintenance_due_boundaries() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(30_000);
        let interval = Duration::from_secs(6 * 60 * 60);
        assert!(maintenance_due(now, None, interval));
        assert!(!maintenance_due(
            now,
            Some(now - Duration::from_secs(5 * 3600 + 59 * 60)),
            interval,
        ));
        assert!(maintenance_due(now, Some(now - interval), interval));
        assert!(!maintenance_due(
            now,
            Some(now + Duration::from_secs(1)),
            interval
        ));
    }
}
