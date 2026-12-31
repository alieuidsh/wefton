pub fn memory_events_oom_kill_count(events: &str) -> Option<u64> {
    let mut total: Option<u64> = None;
    for line in events.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("oom_kill") {
            continue;
        }
        if let Some(value) = parts.next().and_then(|word| word.parse::<u64>().ok()) {
            total = Some(total.unwrap_or(0).saturating_add(value));
        }
    }
    total
}

pub fn memory_events_oom_killed(events: &str) -> bool {
    memory_events_oom_kill_count(events).is_some_and(|count| count > 0)
}

pub fn read_oom_kill_count(cgroup: &std::path::Path) -> Option<u64> {
    memory_events_oom_kill_count(&read_capped(&cgroup.join("memory.events"))?)
}

fn read_capped(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(64 * 1024).read_to_string(&mut text).ok()?;
    if text.len() >= 64 * 1024 {
        return None;
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_oom_kills_and_ignores_other_lines() {
        assert_eq!(memory_events_oom_kill_count("oom_kill 0\n"), Some(0));
        assert_eq!(memory_events_oom_kill_count("oom_kill 3\n"), Some(3));
        assert_eq!(
            memory_events_oom_kill_count("low 1\noom_kill 2\nhigh 3\nmax 4\n"),
            Some(2)
        );
        assert_eq!(memory_events_oom_kill_count(""), None);
        assert_eq!(memory_events_oom_kill_count("oom_kill\n"), None);
        assert_eq!(memory_events_oom_kill_count("oom_kill many\n"), None);
        assert_eq!(memory_events_oom_kill_count("oom_killer 9\n"), None);
    }

    #[test]
    fn killed_iff_count_positive() {
        assert!(!memory_events_oom_killed("oom_kill 0\n"));
        assert!(memory_events_oom_killed("oom_kill 1\n"));
        assert!(!memory_events_oom_killed("oom_kill many\n"));
        assert!(!memory_events_oom_killed(""));
    }

    #[test]
    fn missing_or_oversized_events_is_no_evidence() {
        assert_eq!(
            read_oom_kill_count(std::path::Path::new("/nonexistent-cgroup")),
            None
        );
        let dir = std::env::temp_dir().join(format!("wefton-oom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill 5\n").unwrap();
        assert_eq!(read_oom_kill_count(&dir), Some(5));
        let big = "x".repeat(64 * 1024);
        std::fs::write(dir.join("memory.events"), big).unwrap();
        assert_eq!(read_oom_kill_count(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
