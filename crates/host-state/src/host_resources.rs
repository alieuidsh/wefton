use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct HostResources {
    pub cpu_cores: Option<usize>,
    pub load_1m: Option<f64>,
    pub mem_total_mb: Option<u64>,
    pub mem_available_mb: Option<u64>,
    pub disk_free_mb: Option<u64>,
    pub disk_total_mb: Option<u64>,
}

#[cfg(any(target_os = "linux", test))]
fn parse_meminfo(text: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let key = fields.next();
        let value = fields.next().and_then(|v| v.parse::<u64>().ok());
        if fields.next() != Some("kB") {
            continue;
        }
        match key {
            Some("MemTotal:") => total = value.map(|v| v / 1024),
            Some("MemAvailable:") => available = value.map(|v| v / 1024),
            _ => {}
        }
    }
    (total, available)
}

pub fn host_resources(data_dir: &Path) -> HostResources {
    let mut out = HostResources {
        cpu_cores: std::thread::available_parallelism().ok().map(|n| n.get()),
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    {
        if let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") {
            let count = cpuinfo
                .lines()
                .filter(|line| {
                    line.split_once(':')
                        .is_some_and(|(k, _)| k.trim() == "processor")
                })
                .count();
            if count > 0 {
                out.cpu_cores = Some(count);
            }
        }
        out.load_1m = std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .filter(|n| n.is_finite());
        if let Ok(info) = std::fs::read_to_string("/proc/meminfo") {
            (out.mem_total_mb, out.mem_available_mb) = parse_meminfo(&info);
        }
    }
    if let Ok((total, free)) = crate::fs_disk_space::disk_space(data_dir) {
        out.disk_total_mb = Some(total / 1_000_000);
        out.disk_free_mb = Some(free / 1_000_000);
    }
    out
}

pub fn render_resources(r: &HostResources) -> String {
    fn number(n: Option<u64>) -> String {
        n.map_or_else(|| "unknown".into(), |n| n.to_string())
    }
    let cpu = r
        .cpu_cores
        .map_or_else(|| "unknown".into(), |n| n.to_string());
    let load = r
        .load_1m
        .filter(|n| n.is_finite())
        .map_or_else(|| "unknown".into(), |n| format!("{n:.1}"));
    format!(
        "cpu {cpu} cores, load {load}; ram {}/{} MB free; disk {} MB free",
        number(r.mem_available_mb),
        number(r.mem_total_mb),
        number(r.disk_free_mb)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn render_resources_known_and_unknown() {
        let r = HostResources {
            cpu_cores: Some(4),
            mem_available_mb: Some(8),
            ..Default::default()
        };
        let s = render_resources(&r);
        assert!(s.contains("cpu 4 cores"));
        assert!(s.contains("ram 8/unknown"));
        assert!(s.contains("load unknown"));
        assert!(s.contains("disk unknown MB free"));
        let known = HostResources {
            cpu_cores: Some(4),
            load_1m: Some(1.2),
            mem_total_mb: Some(32),
            mem_available_mb: Some(8),
            disk_free_mb: Some(100),
            disk_total_mb: Some(200),
        };
        assert_eq!(
            render_resources(&known),
            "cpu 4 cores, load 1.2; ram 8/32 MB free; disk 100 MB free"
        );
        let non_finite = HostResources {
            load_1m: Some(f64::NAN),
            ..known
        };
        assert!(render_resources(&non_finite).contains("load unknown"));
    }
    #[test]
    fn meminfo_parse() {
        assert_eq!(
            parse_meminfo("MemTotal: 32768 kB\nMemAvailable: 12288 kB\n"),
            (Some(32), Some(12))
        );
        assert_eq!(parse_meminfo("MemTotal: broken kB"), (None, None));
    }
}
