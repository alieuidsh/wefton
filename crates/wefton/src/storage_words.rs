//! The one place where a storage error becomes words a person can act on: a full disk or a
//! read-only file system, with the folder, the room left and what to do.

use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

/// Below this much free room a storage failure is taken for a full disk.
const FULL: u64 = 1 << 20;
const SQLITE_READONLY: i64 = 8;
const SQLITE_FULL: i64 = 13;

fn sqlite_code(error: &WeftonError) -> Option<i64> {
    match error.details.get("sqlite_primary_code") {
        Some(JsonValue::Number(JsonNumber::Signed(code))) => Some(*code),
        Some(JsonValue::Number(JsonNumber::Unsigned(code))) => i64::try_from(*code).ok(),
        _ => None,
    }
}

/// The free room and whether it is read-only, of the file system `dir` is (or would be) on.
fn room(dir: &Path) -> Option<(u64, bool, bool)> {
    let there = dir.ancestors().find(|path| path.is_dir())?;
    let stat = rustix::fs::statvfs(there).ok()?;
    Some((
        stat.f_bavail.saturating_mul(stat.f_frsize),
        stat.f_files != 0 && stat.f_favail == 0,
        stat.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY),
    ))
}

/// Says in plain words what a storage error means for the folders wefton writes to. Another
/// error stays as it is.
pub fn explain(error: &mut WeftonError, data_dir: &Path) {
    let code = sqlite_code(error);
    let reason = error.details.get("reason");
    let full = code == Some(SQLITE_FULL)
        || error.message.contains("(os error 28)")
        || (error.code == ErrorCode::IoError
            && matches!(reason, Some(JsonValue::String(s)) if s == wefton_foundation::disk_full::FULL_REASON));
    let quota = matches!(reason, Some(JsonValue::String(s)) if s == "storage_quota")
        || error
            .message
            .contains(&format!("(os error {})", libc::EDQUOT));
    let read_only = code == Some(SQLITE_READONLY) || error.message.contains("(os error 30)");
    let storage = quota || full || read_only || error.code == ErrorCode::IoError;
    if !storage || data_dir.as_os_str().is_empty() {
        return;
    }
    let Some((free, inodes_full, locked)) = room(data_dir) else {
        return;
    };
    let Some((en, zh, reason)) = words(data_dir, free, full, quota, read_only, inodes_full, locked)
    else {
        return;
    };
    error.message = format!("{en} / {zh}");
    error
        .details
        .insert("reason".into(), JsonValue::String(reason.into()));
}

/// Pure message selection: `explain` feeds it the live room reading, tests
/// feed it the room they need (no file system is touched here).
fn words(
    data_dir: &Path,
    free: u64,
    full: bool,
    quota: bool,
    read_only: bool,
    inodes_full: bool,
    locked: bool,
) -> Option<(String, String, &'static str)> {
    let shown = data_dir.display();
    let mib = free >> 20;
    Some(if read_only || locked {
        (
            format!(
                "{shown} is on a read-only file system, so nothing can be saved; make it writable and run the command again"
            ),
            format!("{shown} 位於唯讀的檔案系統，無法儲存；請改為可寫入後重新執行指令"),
            "storage_read_only",
        )
    } else if quota {
        (
            format!(
                "your disk quota on {shown} is exhausted. Delete files there or request a higher quota and retry"
            ),
            format!("{shown} 的使用者配額已用完，請刪除檔案或申請提高配額後重試"),
            "storage_quota",
        )
    } else if inodes_full {
        (
            format!(
                "the disk with {shown} has no free inodes ({mib} MiB free). Remove unused files there and retry"
            ),
            format!("{shown} 所在磁碟的 inode 已用完（剩餘 {mib} MiB），請刪除不用的檔案後重試"),
            "storage_inodes",
        )
    } else if full && free >= FULL {
        (
            format!(
                "the write destination is full. The data disk with {shown} reports {mib} MiB free. Check your user quota and free space on the project, Git or output disk, then retry"
            ),
            format!(
                "寫入目的地已滿。{shown} 所在磁碟剩餘 {mib} MiB，請檢查使用者配額及專案、Git 或輸出磁碟的空間後重試"
            ),
            "storage_full",
        )
    } else if full || free < FULL {
        (
            format!(
                "the disk with {shown} is full ({mib} MiB free); free some space there and run the command again"
            ),
            format!("{shown} 所在的磁碟已滿（剩餘 {mib} MiB）；請清出空間後重新執行指令"),
            "storage_full",
        )
    } else {
        return None;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_admission_floor_is_not_an_io_failure() {
        let mut refusal = wefton_foundation::disk_full::full_disk_error();
        refusal.code = ErrorCode::LimitExceeded;
        refusal.message = "raised retention floor".into();
        explain(&mut refusal, &std::env::temp_dir());
        assert_eq!(refusal.message, "raised retention floor");
        assert_eq!(
            refusal.details.get("reason"),
            Some(&JsonValue::String("disk_space_low".into()))
        );
    }

    #[test]
    fn quota_names_the_user_and_the_data_disk() {
        let dir = std::env::temp_dir();
        let mut error =
            wefton_foundation::disk_full::from_io(&std::io::ErrorKind::QuotaExceeded.into())
                .unwrap();
        explain(&mut error, &dir);
        assert!(error.message.contains("your disk quota"));
        assert!(error.message.contains(&dir.display().to_string()));
        assert!(error.message.contains("Delete files"));
    }

    #[test]
    fn a_full_disk_says_which_folder_and_how_much_is_free() {
        let dir = std::env::temp_dir();
        let mut error = WeftonError {
            code: ErrorCode::IoError,
            message: "storage I/O failed".into(),
            details: [(
                "sqlite_primary_code".to_owned(),
                JsonValue::Number(JsonNumber::Signed(SQLITE_FULL)),
            )]
            .into(),
        };
        explain(&mut error, &dir);
        for part in ["is full", "MiB free", "已滿", &dir.display().to_string()] {
            assert!(error.message.contains(part), "{}", error.message);
        }
        let mut other = WeftonError {
            code: ErrorCode::InvalidInput,
            message: "unknown argument".into(),
            details: Default::default(),
        };
        explain(&mut other, &dir);
        assert_eq!(other.message, "unknown argument");
    }

    #[test]
    fn out_of_inodes_names_the_disk_and_the_free_mib() {
        let dir = Path::new("/data");
        let (en, zh, reason) = words(dir, 48 << 20, true, false, false, true, false)
            .expect("the inodes branch answers");
        assert_eq!(reason, "storage_inodes");
        for part in [
            "/data",
            "no free inodes",
            "48 MiB free",
            "Remove unused files",
        ] {
            assert!(en.contains(part), "{en}");
        }
        for part in ["/data", "inode 已用完", "剩餘 48 MiB"] {
            assert!(zh.contains(part), "{zh}");
        }
        // Priority is unchanged: read-only still wins over out-of-inodes.
        let (_, _, reason) = words(dir, 48 << 20, true, false, true, true, false)
            .expect("the read-only branch answers");
        assert_eq!(reason, "storage_read_only");
    }
}
