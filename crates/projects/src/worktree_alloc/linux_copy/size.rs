//! How large a worker's copy will be, whether there is room, and what the person sees
//! while it is made.
//! 工人副本的大小、空間是否足夠，以及製作期間的顯示。

use super::super::{WorktreeAlloc, fixed_error};
use std::path::Path;
use std::time::Duration;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// Left free on the disk for everything else.
const RESERVE: u64 = 1024 * 1024 * 1024;

/// Bytes of the project's history and of the files of the commit, as far as git tells.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct History {
    stored: u64,
    files: u64,
}

pub(super) fn history_of(
    alloc: &WorktreeAlloc,
    repo: &str,
    base: &str,
    env: &ChildEnvironment,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> History {
    // These ask the person's repository, not the folder being made.
    let mut env = env.clone();
    env.remove("GIT_DIR");
    env.remove("GIT_WORK_TREE");
    let ask = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        alloc
            ._git_run
            .run_git_with_timeout(
                Path::new(repo),
                &args,
                &env,
                Duration::from_secs(120),
                whose,
            )
            .ok()
            .filter(|out| out.exit_code == 0)
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    };
    History {
        stored: stored_bytes(&ask(&["count-objects", "-v"])),
        files: file_bytes(&ask(&["ls-tree", "-r", "-l", "--full-tree", base])),
    }
}

/// `count-objects -v` gives loose and packed sizes in KiB.
fn stored_bytes(said: &str) -> u64 {
    said.lines()
        .filter_map(|line| {
            line.strip_prefix("size: ")
                .or_else(|| line.strip_prefix("size-pack: "))
        })
        .filter_map(|kib| kib.trim().parse::<u64>().ok())
        .fold(0_u64, u64::saturating_add)
        .saturating_mul(1024)
}

fn file_bytes(listing: &str) -> u64 {
    listing
        .lines()
        .filter_map(|line| line.split('\t').next())
        .filter_map(|header| header.split_ascii_whitespace().nth(3))
        .filter_map(|size| size.parse::<u64>().ok())
        .fold(0_u64, u64::saturating_add)
}

pub(super) fn require_room(
    alloc: &WorktreeAlloc,
    destination: &Path,
    history: &History,
    files_only: bool,
) -> Result<(), WeftonError> {
    let free = alloc
        ._paths
        .filesystem()
        .and_then(|files| files.disk_space(destination).ok())
        .map(|(_, free)| free);
    match free {
        Some(free) if files_only => room(
            &History {
                stored: 0,
                ..*history
            },
            free,
        ),
        Some(free) => room(history, free),
        None => Ok(()),
    }
}

fn room(history: &History, free: u64) -> Result<(), WeftonError> {
    let need = history.stored.saturating_add(history.files);
    if need <= free.saturating_sub(RESERVE) {
        return Ok(());
    }
    let (need, history, files, free) = (
        human(need),
        human(history.stored),
        human(history.files),
        human(free),
    );
    Err(fixed_error(
        ErrorCode::LimitExceeded,
        &format!(
            "Worker copy refused: it needs about {need} (history {history}, files {files}) and the disk has {free} free, of which 1 GB stays free. Free some disk space, then open the worker again / 無法建立工人副本：約需 {need}（歷史 {history}、檔案 {files}），磁碟剩餘 {free}，其中保留 1 GB。請清出空間後再開啟工人"
        ),
        "worker_git_copy_no_space",
    ))
}

fn human(bytes: u64) -> String {
    let (unit, size) = if bytes >= 1 << 30 {
        ("GB", 1_u64 << 30)
    } else {
        ("MB", 1 << 20)
    };
    format!("{:.1} {unit}", bytes as f64 / size as f64)
}

/// Highest observed progress per Git phase. Repeated lines cannot renew the idle clock.
pub(super) struct Watch {
    history: History,
    counters: [u64; 6],
    pack_bytes: u64,
    pending: Vec<u8>,
    percent: u8,
}

const PHASES: [&str; 6] = [
    "Enumerating objects",
    "Counting objects",
    "Compressing objects",
    "Receiving objects",
    "Resolving deltas",
    "Updating files",
];

impl Watch {
    pub(super) fn new(history: History) -> Self {
        Self {
            history,
            counters: [0; PHASES.len()],
            pack_bytes: 0,
            pending: Vec::new(),
            percent: 0,
        }
    }

    pub(super) fn budget(&self) -> Duration {
        // Ten minutes of setup and indexing, then a budget of one second per
        // 8 MiB of history or checked-out files. Keep the overall wait finite.
        let bytes = self.history.stored.saturating_add(self.history.files);
        Duration::from_secs((600 + bytes.div_ceil(8 << 20)).min(7200))
    }

    pub(super) fn max_file_bytes(&self) -> u64 {
        self.history
            .stored
            .saturating_mul(2)
            .max(self.history.files)
            .max(4 << 30)
    }

    pub(super) fn percent(&self) -> u8 {
        self.percent
    }

    pub(super) fn begin_step(&mut self) {
        self.counters.fill(0);
        self.pack_bytes = 0;
        self.pending.clear();
    }

    fn record(&mut self, line: &[u8]) -> bool {
        let Ok(line) = std::str::from_utf8(line) else {
            return false;
        };
        let line = line.trim().trim_start_matches("remote: ").trim_start();
        let Some((phase, value)) = line.split_once(':') else {
            return false;
        };
        let Some(index) = PHASES.iter().position(|name| *name == phase) else {
            return false;
        };
        let percent = value
            .trim_start()
            .split_once('%')
            .and_then(|(percent, _)| percent.parse::<u8>().ok())
            .filter(|percent| *percent <= 100);
        let count = value
            .split_once('(')
            .and_then(|(_, fraction)| fraction.split_once('/'))
            .and_then(|(count, _)| count.trim().parse::<u64>().ok())
            .or_else(|| {
                value
                    .trim_start()
                    .split(|character: char| !character.is_ascii_digit())
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or(0);
        if index == 3
            && let Some(percent) = percent
        {
            self.percent = self.percent.max(percent.min(99));
        }
        let advanced = count > self.counters[index];
        self.counters[index] = self.counters[index].max(count);
        advanced
    }

    pub(super) fn observe(&mut self, chunk: &[u8], bytes: Option<u64>) -> bool {
        let mut advanced = bytes.is_some_and(|bytes| bytes > self.pack_bytes);
        if let Some(bytes) = bytes {
            self.pack_bytes = self.pack_bytes.max(bytes);
            if let Some(percent) = self
                .pack_bytes
                .saturating_mul(100)
                .checked_div(self.history.stored)
            {
                self.percent = self.percent.max(percent.min(99) as u8);
            }
        }
        for part in chunk.split_inclusive(|byte| matches!(byte, b'\n' | b'\r')) {
            let available = 512_usize.saturating_sub(self.pending.len());
            self.pending
                .extend_from_slice(&part[..part.len().min(available)]);
            if part.ends_with(b"\r") || part.ends_with(b"\n") {
                let mut row = std::mem::take(&mut self.pending);
                advanced |= self.record(&row);
                row.clear();
                self.pending = row;
            }
        }
        advanced
    }

    pub(super) fn stopped(&self, args: &[String], limit: Duration, total: bool) -> WeftonError {
        let step = args
            .first()
            .map_or_else(|| "Git".to_owned(), |arg| format!("git {arg}"));
        let size = human(self.history.stored);
        let seconds = limit.as_secs();
        let percent = self.percent;
        let (reason, en, zh) = if total {
            (
                "worker_git_copy_total",
                "reached its total time limit",
                "已達總時間上限",
            )
        } else {
            (
                "worker_git_copy_stalled",
                "made no progress for 60 seconds",
                "連續 60 秒沒有進展",
            )
        };
        fixed_error(
            ErrorCode::IoError,
            &format!(
                "Worker copy stopped: {step} {en} (history {size}, {seconds} s elapsed, {percent}%). Check the disk and the project with `git fsck`, then open the worker again / 工人副本已停止：{step} {zh}（歷史 {size}，已過 {seconds} 秒，{percent}%）。請檢查磁碟並以 `git fsck` 檢查專案後再開啟工人"
            ),
            reason,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_comes_from_what_git_says() {
        assert_eq!(
            stored_bytes("count: 3\nsize: 2\nin-pack: 9\nsize-pack: 5\n"),
            7 * 1024
        );
        assert_eq!(
            file_bytes("100644 blob aa      10\ta\n160000 commit bb       -\ts\n"),
            10
        );
    }

    #[test]
    fn copy_budget_scales_with_history_and_has_a_ceiling() {
        let budget = |stored| Watch::new(History { stored, files: 0 }).budget().as_secs();
        assert_eq!(budget(0), 600);
        assert_eq!(budget(3 << 30), 984);
        assert_eq!(budget(u64::MAX), 7200);
    }

    #[test]
    fn only_new_git_objects_or_pack_bytes_advance_the_copy() {
        let mut watch = Watch::new(History {
            stored: 100,
            files: 0,
        });
        assert!(!watch.observe(b"Receiving ob", None));
        assert!(watch.observe(b"jects: 10% (12/120)\r", None));
        assert!(!watch.observe(b"Receiving objects: 10% (12/120)\r", None));
        assert!(!watch.observe(b"remote: some other message 99%\r", None));
        assert!(watch.observe(b"", Some(38)));
        assert_eq!(watch.percent, 38);
        assert!(!watch.observe(b"", Some(38)));
        assert!(!watch.observe(b"", Some(12)));
        assert!(watch.observe(b"Receiving objects: 40% (48/120)\r", None));
        assert_eq!(watch.percent, 40);
    }

    #[test]
    fn a_full_disk_is_said_with_the_sizes_in_both_languages() {
        let history = History {
            stored: 3 << 30,
            files: 1 << 30,
        };
        let error = room(&history, 4 << 30).unwrap_err();
        assert!(error.message.contains("needs about 4.0 GB"), "{error:?}");
        assert!(error.message.contains("has 4.0 GB free"), "{error:?}");
        assert!(error.message.contains("清出空間"), "{error:?}");
        assert!(room(&history, 6 << 30).is_ok());
    }
}
