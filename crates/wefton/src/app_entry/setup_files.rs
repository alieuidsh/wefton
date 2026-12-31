//! Around a setup: one at a time on a data folder, and no broken file left by an earlier one
//! stands in its way.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// The files setup writes and reads again.
const SETUP_FILES: [&str; 5] = [
    "context.json",
    "sandbox.json",
    "sandbox/approved-roots.json",
    "sandbox/authority.json",
    "sandbox/git-metadata.json",
];
/// How long a second setup waits for the first before it says so.
const WAIT: Duration = Duration::from_secs(20);

fn failed(code: ErrorCode, reason: &str, message: String) -> WeftonError {
    WeftonError {
        code,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.into()))].into(),
    }
}

/// Holds the data folder for one setup until the returned handle is dropped. The lock is on
/// the folder itself, so it makes no file.
pub(crate) fn hold(data: &Path) -> Result<File, WeftonError> {
    let cannot = |error: std::io::Error| {
        failed(
            ErrorCode::IoError,
            "setup_lock_failed",
            format!(
                "cannot lock the data folder {0}: {error} / 無法鎖定資料目錄 {0}",
                data.display()
            ),
        )
    };
    let folder = File::open(data).map_err(cannot)?;
    let end = Instant::now() + WAIT;
    loop {
        match folder.try_lock() {
            Ok(()) => return Ok(folder),
            Err(std::fs::TryLockError::Error(error)) => return Err(cannot(error)),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(failed(
                    ErrorCode::Conflict,
                    "setup_already_running",
                    "another setup is running on this data folder; nothing was changed. Run this again when it ends / 另一個 setup 正在使用這個資料目錄；未做任何變更，請等它結束後再執行".into(),
                ));
            }
        }
    }
}

/// An empty or cut file is what a full disk or a stopped process left: it is kept under
/// another name and written again. A whole file that does not parse was changed by somebody
/// and is refused by name and line.
pub(crate) fn set_aside_cut(data: &Path) -> Result<(), WeftonError> {
    use wefton_state_ports::filesystem::EntryKind;
    let root = crate::context_command::boundary_for(data)?;
    for name in SETUP_FILES {
        let path = data.join(name);
        let relative = Path::new(name);
        if name.starts_with("sandbox/") && root.stat(Path::new("sandbox"))?.is_none() {
            continue;
        }
        let Some(id) = root.stat(relative)? else {
            continue;
        };
        if id.kind != EntryKind::File {
            return Err(failed(
                ErrorCode::InvalidInput,
                "setup_file_invalid",
                format!("{} is not a regular file", path.display()),
            ));
        }
        let mut file = root.acquire_owned(relative, &id, "setup-recovery")?;
        let bytes = file.read_bounded(1024 * 1024)?;
        let Err(error) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        if !error.is_eof() {
            let (line, column, shown) = (error.line(), error.column(), path.display());
            return Err(failed(
                ErrorCode::InvalidInput,
                "setup_file_invalid",
                format!(
                    "{shown} line {line} column {column} is not valid JSON; correct it, or delete it and run `wefton setup` again / {shown} 第 {line} 行第 {column} 欄不是有效的 JSON；請修正，或刪除後重新執行 `wefton setup`"
                ),
            ));
        }
        // Never replace an earlier interrupted run's copy, even if another
        // process creates a name while setup is looking for a free one.
        let mut saved = None;
        for index in 0..1024 {
            let mut aside = path.clone().into_os_string();
            aside.push(if index == 0 {
                ".cut".into()
            } else {
                format!(".cut.{index}")
            });
            let aside = std::path::PathBuf::from(aside);
            let target = aside.strip_prefix(data).expect("sibling of a setup file");
            let mut dest = match root.new_rename_destination(target) {
                Ok(dest) => dest,
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            };
            match file.rename(dest.as_mut()) {
                Ok(()) => {
                    file.sync()?;
                    saved = Some(aside);
                    break;
                }
                Err(error) if error.code == ErrorCode::Conflict => continue,
                Err(error) => return Err(error),
            }
        }
        let aside = saved.ok_or_else(|| failed(ErrorCode::Conflict, "setup_file_invalid", format!("too many saved copies of {}; move some aside and run setup again / {} 的保存副本太多；請移走部分副本後重新執行 setup", path.display(), path.display())))?;
        wefton_foundation::eprintln_clean!(
            "{0} was empty or cut short by an earlier run: kept as {1} and written again / {0} 是先前中斷的執行留下的空檔或不完整檔案：已改名為 {1} 並重新寫入",
            path.display(),
            aside.display()
        );
    }
    Ok(())
}
