use std::{collections::BTreeMap, path::Path};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::disk_guard::{DiskLevel, disk_level, disk_message};
use wefton_state_ports::filesystem::FilesystemPort;

pub(crate) fn check_disk(
    fs: &dyn FilesystemPort,
    data_dir: &Path,
    host_limits: &JsonValue,
) -> Result<Option<String>, WeftonError> {
    let (total, free) = match fs.disk_space(data_dir) {
        Ok((total, free)) if total > 0 && free <= total => (total, free),
        _ => return Ok(Some("disk_space_unknown: unable to read disk space; continuing. / 無法讀取磁碟空間；繼續執行。".into())),
    };
    let level = disk_level(total, free, host_limits);
    match level {
        DiskLevel::Ok => Ok(None),
        DiskLevel::Warn => Ok(Some(disk_message(
            level,
            free,
            total,
            data_dir,
            host_limits,
        ))),
        DiskLevel::Floor => Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: disk_message(level, free, total, data_dir, host_limits),
            details: BTreeMap::from([
                ("reason".into(), JsonValue::String("disk_space_low".into())),
                (
                    "freeBytes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(free)),
                ),
                (
                    "totalBytes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(total)),
                ),
                (
                    "volume".into(),
                    JsonValue::String(data_dir.to_string_lossy().into_owned()),
                ),
            ]),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, PinnedEntry,
    };
    struct Fake(Option<(u64, u64)>);
    impl FilesystemPort for Fake {
        fn disk_space(&self, path: &Path) -> Result<(u64, u64), WeftonError> {
            assert_eq!(path, Path::new("資料 path"));
            self.0.ok_or(WeftonError {
                code: ErrorCode::Unsupported,
                message: String::new(),
                details: BTreeMap::new(),
            })
        }
        fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
            unreachable!()
        }
        fn real_path(&self, _: &Path) -> Result<std::path::PathBuf, WeftonError> {
            unreachable!()
        }
        fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
            unreachable!()
        }
        fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            unreachable!()
        }
        fn acquire(
            &self,
            _: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            unreachable!()
        }
        fn allocate_disposable_copy(
            &self,
            _: &AcquisitionRequest,
            _: &Path,
            _: &Path,
        ) -> Result<DisposableCopy, WeftonError> {
            unreachable!()
        }
    }
    #[test]
    fn dg_floor_a1_disk_admission() {
        const G: u64 = 1_073_741_824;
        let limits = wefton_policy_rules::policy_limits::retention_limits_of(&JsonValue::Object(
            BTreeMap::new(),
        ))
        .unwrap();
        let path = Path::new("資料 path");
        let error = check_disk(&Fake(Some((100 * G, G))), path, &limits).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("disk_space_low".into()))
        );
        assert!(
            check_disk(&Fake(Some((1000 * G, 15 * G))), path, &limits)
                .unwrap()
                .unwrap()
                .contains("disk_space_warning")
        );
        assert!(
            check_disk(&Fake(None), path, &limits)
                .unwrap()
                .unwrap()
                .starts_with("disk_space_unknown")
        );
        let limits = JsonValue::Object(BTreeMap::from([
            (
                "disk_floor_gb".into(),
                JsonValue::Number(JsonNumber::Float(0.5)),
            ),
            (
                "disk_warn_gb".into(),
                JsonValue::Number(JsonNumber::Signed(1)),
            ),
            (
                "disk_floor_percent".into(),
                JsonValue::Number(JsonNumber::Signed(1)),
            ),
            (
                "disk_warn_percent".into(),
                JsonValue::Number(JsonNumber::Signed(2)),
            ),
        ]));
        let project = JsonValue::Object(BTreeMap::from([("retention".into(), limits)]));
        let effective = wefton_policy_rules::policy_limits::retention_limits_of(&project).unwrap();
        assert!(check_disk(&Fake(Some((100 * G, 3 * G / 2))), path, &effective).is_ok());
    }
    #[test]
    fn dg_floor_defaults_refuse_low_large_volume() {
        const G: u64 = 1_073_741_824;
        let limits = wefton_policy_rules::policy_limits::retention_limits_of(&JsonValue::Object(
            BTreeMap::new(),
        ))
        .unwrap();
        let error =
            check_disk(&Fake(Some((1000 * G, G))), Path::new("資料 path"), &limits).unwrap_err();
        assert_eq!(error.code, ErrorCode::LimitExceeded);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("disk_space_low".into()))
        );
    }
}
