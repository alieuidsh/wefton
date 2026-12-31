//! Read the real machine for the meaning-search question, without
//! any download: system, processor features, memory, disk and cores.

use wefton_setup_rules::meaning_machine::MeaningMachine;

/// Read the real machine. Disk is measured on the disk that holds
/// `data_dir` (or its nearest existing ancestor). Every read is
/// bounded; what cannot be read becomes zero (unknown), and the
/// classifier asks plainly rather than guessing from it.
pub(crate) fn detect(data_dir: &std::path::Path) -> MeaningMachine {
    MeaningMachine {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_features: detect_cpu_features(),
        total_memory_mb: detect_total_memory_mb().unwrap_or(0),
        free_disk_mb: detect_free_disk_mb(data_dir).unwrap_or(0),
        cores: std::thread::available_parallelism()
            .map(|cores| cores.get() as u64)
            .unwrap_or(0),
    }
}

#[cfg(target_os = "linux")]
fn read_first(path: &str, max: u64) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(max).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(target_os = "linux")]
fn detect_cpu_features() -> Vec<String> {
    // The flags of the first processor block are enough: features do
    // not differ between cores.
    let Some(text) = read_first("/proc/cpuinfo", 8192) else {
        return Vec::new();
    };
    for line in text.lines() {
        if let Some(flags) = line
            .trim_start()
            .strip_prefix("flags")
            .and_then(|rest| rest.split_once(':'))
            .map(|(_, flags)| flags)
        {
            return flags
                .split_ascii_whitespace()
                .map(|flag| flag.to_ascii_lowercase())
                .collect();
        }
    }
    Vec::new()
}

#[cfg(not(target_os = "linux"))]
fn detect_cpu_features() -> Vec<String> {
    Vec::new()
}

#[cfg(target_os = "linux")]
pub(crate) fn detect_total_memory_mb() -> Option<u64> {
    let text = read_first("/proc/meminfo", 4096)?;
    for line in text.lines() {
        let mut parts = line.split_ascii_whitespace();
        if parts.next() == Some("MemTotal:") {
            return parts.next()?.parse::<u64>().ok().map(|kb| kb / 1024);
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn detect_total_memory_mb() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn detect_free_disk_mb(data_dir: &std::path::Path) -> Option<u64> {
    let dir = data_dir.ancestors().find(|dir| dir.is_dir())?;
    let stat = rustix::fs::statvfs(dir).ok()?;
    let free = (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64);
    // Reserve zero for an unknown reading. A full disk is known.
    Some((free / (1024 * 1024)).max(1))
}

#[cfg(not(target_os = "linux"))]
fn detect_free_disk_mb(_data_dir: &std::path::Path) -> Option<u64> {
    None
}
