use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{EntryKind, FilesystemBoundary};

pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
pub const DEFAULT_MAX_ENTRIES: usize = 10_000;
const SWEEP_OWNERSHIP_REF: &str = "dg-staging-sweep";
const TEMP_PREFIX: &str = ".wefton-http-";

#[derive(Debug, Clone)]
pub struct StagingSweepOptions {
    pub max_age: Duration,
    pub dry_run: bool,
    pub max_entries: usize,
}

impl Default for StagingSweepOptions {
    fn default() -> Self {
        StagingSweepOptions {
            max_age: STALE_AFTER,
            dry_run: false,
            max_entries: DEFAULT_MAX_ENTRIES,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagingSweepReport {
    pub removed_dirs: Vec<String>,
    pub removed_files: Vec<String>,
    pub kept_live: Vec<String>,
    pub kept_fresh: Vec<String>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
    pub entries_scanned: usize,
    pub bound_hit: bool,
    pub dry_run: bool,
}

pub fn sweep_staging(
    boundary: &dyn FilesystemBoundary,
    now: SystemTime,
    is_live: &dyn Fn(&Path) -> bool,
    options: &StagingSweepOptions,
) -> Result<StagingSweepReport, WeftonError> {
    let mut report = StagingSweepReport {
        dry_run: options.dry_run,
        ..Default::default()
    };
    let runtimes = Path::new("runtimes");
    let Some(_) = boundary.stat(runtimes)? else {
        return Ok(report);
    };
    for runtime in inventory(boundary, runtimes, options.max_entries, &mut report)? {
        if !is_single_name(&runtime) {
            report.skipped.push(show(&runtime));
            continue;
        }
        let staging = runtimes.join(&runtime).join("staging");
        match boundary.stat(&staging)? {
            Some(identity) if identity.kind == EntryKind::Directory => {}
            Some(_) => {
                report.skipped.push(show(&staging));
                continue;
            }
            None => continue,
        }
        for child in inventory(boundary, &staging, options.max_entries, &mut report)? {
            sweep_child(
                boundary,
                now,
                is_live,
                options,
                &staging,
                &child,
                &mut report,
            )?;
        }
        if report.bound_hit {
            break;
        }
    }
    sort_report(&mut report);
    Ok(report)
}

fn sweep_child(
    boundary: &dyn FilesystemBoundary,
    now: SystemTime,
    is_live: &dyn Fn(&Path) -> bool,
    options: &StagingSweepOptions,
    staging: &Path,
    child: &Path,
    report: &mut StagingSweepReport,
) -> Result<(), WeftonError> {
    if !is_single_name(child) {
        report.skipped.push(show(&staging.join(child)));
        return Ok(());
    }
    let relative = staging.join(child);
    match boundary.read_link(&relative) {
        Ok(Some(_)) => {
            report.skipped.push(show(&relative));
            return Ok(());
        }
        Ok(None) => {}
        Err(_) => {
            report.skipped.push(show(&relative));
            return Ok(());
        }
    }
    let Some(identity) = boundary.stat(&relative)? else {
        report.skipped.push(show(&relative));
        return Ok(());
    };
    let name = child.to_string_lossy();
    let temp = is_staging_temp_name(&name);
    let dir_candidate = identity.kind == EntryKind::Directory && !temp;
    let file_candidate = identity.kind == EntryKind::File && temp;
    if !dir_candidate && !file_candidate {
        report.skipped.push(show(&relative));
        return Ok(());
    }
    if !is_stale(identity.birth_time, now, options.max_age) {
        report.kept_fresh.push(show(&relative));
        return Ok(());
    }
    if is_live(&relative) {
        report.kept_live.push(show(&relative));
        return Ok(());
    }
    if options.dry_run {
        if dir_candidate {
            report.removed_dirs.push(show(&relative));
        } else {
            report.removed_files.push(show(&relative));
        }
        return Ok(());
    }
    if dir_candidate {
        match boundary.remove_tree_expect(&relative, &identity) {
            Ok(true) => report.removed_dirs.push(show(&relative)),
            Ok(false) => report.skipped.push(show(&relative)),
            Err(_) => report.failed.push(show(&relative)),
        }
    } else {
        match boundary.acquire_owned(&relative, &identity, SWEEP_OWNERSHIP_REF) {
            Ok(owned) => match owned.remove() {
                Ok(()) => report.removed_files.push(show(&relative)),
                Err(_) => report.failed.push(show(&relative)),
            },
            Err(_) => report.failed.push(show(&relative)),
        }
    }
    Ok(())
}

fn is_staging_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(TEMP_PREFIX) else {
        return false;
    };
    let Some((pid, id)) = rest.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && !id.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_stale(birth: SystemTime, now: SystemTime, max_age: Duration) -> bool {
    if birth == UNIX_EPOCH {
        return false;
    }
    now.duration_since(birth).is_ok_and(|age| age > max_age)
}

fn is_single_name(name: &Path) -> bool {
    !name.as_os_str().is_empty()
        && name
            .file_name()
            .is_some_and(|base| base == name.as_os_str())
}

fn show(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn inventory(
    boundary: &dyn FilesystemBoundary,
    path: &Path,
    limit: usize,
    report: &mut StagingSweepReport,
) -> Result<Vec<PathBuf>, WeftonError> {
    let remaining = limit - report.entries_scanned;
    if remaining == 0 {
        report.bound_hit = true;
        return Ok(Vec::new());
    }
    // Charge all names returned, including sibling runtimes not processed
    // yet. The host probes one further entry to detect overflow.
    match boundary.list_entries_bounded(path, remaining, remaining.saturating_mul(1024)) {
        Ok(entries) => {
            report.entries_scanned += entries.len();
            let mut names: Vec<_> = entries.into_iter().map(|e| e.name).collect();
            names.sort();
            Ok(names)
        }
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::LimitExceeded => {
            report.entries_scanned = limit;
            report.bound_hit = true;
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

fn sort_report(report: &mut StagingSweepReport) {
    report.removed_dirs.sort();
    report.removed_files.sort();
    report.kept_live.sort();
    report.kept_fresh.sort();
    report.skipped.sort();
    report.failed.sort();
}

pub fn staging_child_path(runtime: &str, child: &str) -> PathBuf {
    Path::new("runtimes")
        .join(runtime)
        .join("staging")
        .join(child)
}
