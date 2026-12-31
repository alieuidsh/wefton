use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_transports::windows_login::{
    DirIdentity, WindowsApproval, WindowsLaunch, WindowsLoginError, WindowsLoginHost,
    WindowsLoginKind, authorize_windows_launch, select_windows_login,
};

const NOW: u64 = 1_800_000_100;
const VOLUME: u64 = 0xCAFE_F00D;
const FILE_ID: u128 = 0xDEAD_BEEF_1234;

enum Fail {
    None,
    MissingDir,
    RefusedAuth,
}

struct ExternalHost {
    approval: WindowsApproval,
    fail: Fail,
    lock_held: bool,
}

impl ExternalHost {
    fn setup(case: &str, expires_in_secs: u64, fail: Fail) -> (PathBuf, Self) {
        let mut root = std::env::temp_dir();
        root.push(format!("winlift-g4-it-{case}-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create temp fixture root");
        let dedicated = root.join("dedicated");
        std::fs::create_dir_all(&dedicated).expect("create dedicated dir");
        let approval = WindowsApproval {
            runtime_id: "openai.codex".to_string(),
            approved_root: dedicated,
            volume_serial: VOLUME,
            file_id: FILE_ID,
            expires_at_utc_secs: NOW + expires_in_secs,
            allow_rw_rotate: true,
            descendant_access_accepted: true,
        };
        (
            root,
            ExternalHost {
                approval,
                fail,
                lock_held: true,
            },
        )
    }
}

impl WindowsLoginHost for ExternalHost {
    fn approval(&self) -> &WindowsApproval {
        &self.approval
    }

    fn exclusive_use_held(&self) -> bool {
        self.lock_held
    }

    fn canonical_dedicated_dir(&self) -> Result<PathBuf, WindowsLoginError> {
        match self.fail {
            Fail::MissingDir => Err(WindowsLoginError::not_found(
                "login_missing",
                "the dedicated directory is missing",
            )),
            _ => Ok(self.approval.approved_root.clone()),
        }
    }

    fn check_directory(&self, path: &Path) -> Result<DirIdentity, WindowsLoginError> {
        let _ = path;
        Ok(DirIdentity {
            volume_serial: self.approval.volume_serial,
            file_id: self.approval.file_id,
        })
    }

    fn check_auth_file(&self, auth_path: &Path) -> Result<(), WindowsLoginError> {
        let _ = auth_path;
        match self.fail {
            Fail::RefusedAuth => Err(WindowsLoginError::refused(
                "login_acl_unsafe",
                "the login file access list is not owner-only",
            )),
            _ => Ok(()),
        }
    }
}

fn cleanup(root: &Path) {
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn external_not_found_is_clean_refusal() {
    let (root, host) = ExternalHost::setup("not-found", 3_600, Fail::MissingDir);
    let error = select_windows_login("openai.codex", &BTreeMap::new(), NOW, &host)
        .expect_err("a host step reporting NOT_FOUND must end in a clean refusal");
    assert_eq!(error.kind(), WindowsLoginKind::NotFound);
    assert_eq!(error.reason(), "login_missing");
    println!("WINLIFT_IT external NOT_FOUND propagates as NOT_FOUND/login_missing");
    cleanup(&root);
}

#[test]
fn external_refusal_is_clean_refusal() {
    let (root, host) = ExternalHost::setup("refused", 3_600, Fail::RefusedAuth);
    let error = select_windows_login("openai.codex", &BTreeMap::new(), NOW, &host)
        .expect_err("a host step reporting refusal must end in a clean refusal");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "login_acl_unsafe");
    println!("WINLIFT_IT external refusal propagates as REFUSED/login_acl_unsafe");
    cleanup(&root);
}

#[test]
fn bilingual_error_text_via_selector() {
    let (root, host) = ExternalHost::setup("bilingual-missing", 3_600, Fail::None);
    let error = select_windows_login("meta.muse", &BTreeMap::new(), NOW, &host)
        .expect_err("missing Muse key must be refused through the production entry");
    assert_eq!(error.kind(), WindowsLoginKind::NotFound);
    assert_eq!(error.reason(), "login_missing");
    assert_eq!(error.message(), "META_API_KEY is absent or empty");
    let wefton = error.to_wefton_error();
    assert_eq!(wefton.code, ErrorCode::NotFound);
    assert_eq!(
        wefton.message,
        "META_API_KEY is absent or empty / META_API_KEY 不存在或為空。"
    );
    assert_eq!(
        wefton.details.get("reason"),
        Some(&JsonValue::String("login_missing".to_string()))
    );
    assert_eq!(
        wefton.details.get("message_zh_tw"),
        Some(&JsonValue::String(
            "META_API_KEY 不存在或為空。".to_string()
        ))
    );
    cleanup(&root);
    let (root, host) = ExternalHost::setup("bilingual-expired", 0, Fail::None);
    let error = select_windows_login("openai.codex", &BTreeMap::new(), NOW, &host)
        .expect_err("expired Codex approval must be refused through the production entry");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "approval_expired");
    assert_eq!(error.message(), "the disposable login approval has expired");
    let wefton = error.to_wefton_error();
    assert_eq!(wefton.code, ErrorCode::Forbidden);
    assert_eq!(
        wefton.message,
        "the disposable login approval has expired / 一次性登入核准已過期。"
    );
    assert_eq!(
        wefton.details.get("reason"),
        Some(&JsonValue::String("approval_expired".to_string()))
    );
    assert_eq!(
        wefton.details.get("message_zh_tw"),
        Some(&JsonValue::String("一次性登入核准已過期。".to_string()))
    );
    println!("WINLIFT_IT bilingual EN and zh-TW error text preserves code and reason");
    cleanup(&root);
}

#[cfg(windows)]
struct DriveHost {
    approval: WindowsApproval,
    dedicated: PathBuf,
    volume: u64,
}

#[cfg(windows)]
impl DriveHost {
    fn new(dedicated: PathBuf, volume: u64) -> Self {
        Self {
            approval: WindowsApproval {
                runtime_id: "openai.codex".to_string(),
                approved_root: dedicated.clone(),
                volume_serial: volume,
                file_id: FILE_ID,
                expires_at_utc_secs: NOW + 3_600,
                allow_rw_rotate: true,
                descendant_access_accepted: true,
            },
            dedicated,
            volume,
        }
    }
}

#[cfg(windows)]
impl WindowsLoginHost for DriveHost {
    fn approval(&self) -> &WindowsApproval {
        &self.approval
    }

    fn exclusive_use_held(&self) -> bool {
        true
    }

    fn canonical_dedicated_dir(&self) -> Result<PathBuf, WindowsLoginError> {
        Ok(self.dedicated.clone())
    }

    fn check_directory(&self, path: &Path) -> Result<DirIdentity, WindowsLoginError> {
        if path != self.dedicated {
            return Err(WindowsLoginError::refused(
                "alias_changed",
                "the dedicated directory differs from the approved record",
            ));
        }
        Ok(DirIdentity {
            volume_serial: self.volume,
            file_id: FILE_ID,
        })
    }

    fn check_auth_file(&self, auth_path: &Path) -> Result<(), WindowsLoginError> {
        if auth_path.is_file() {
            Ok(())
        } else {
            Err(WindowsLoginError::not_found(
                "login_missing",
                "the login file is missing",
            ))
        }
    }
}

#[cfg(windows)]
#[path = "../../src/windows_login/fixture_process.rs"]
mod fixture_process;

#[cfg(windows)]
#[test]
fn fixture_command_is_bounded() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use wefton_process::bounded::BoundedCleanup;

    const MODE: &str = "WINLIFT_FIXTURE_MODE";
    const READY: &str = "WINLIFT_FIXTURE descendant holds stdout";
    let mut fixture = Command::new(std::env::current_exe().expect("fixture test executable"));
    fixture.args([
        "--exact",
        "u_windows_login::fixture_command_is_bounded",
        "--nocapture",
    ]);
    match std::env::var(MODE).as_deref() {
        Ok("parent") => {
            #[allow(clippy::zombie_processes)]
            let _descendant = fixture
                .env(MODE, "descendant")
                .stdout(Stdio::inherit())
                .spawn()
                .expect("spawn fixture descendant");
            return;
        }
        Ok("descendant") => {
            println!("{READY}");
            std::thread::sleep(Duration::from_secs(3600));
            return;
        }
        _ => {}
    }
    fixture.env(MODE, "parent");
    let started = Instant::now();
    let outcome = fixture_process::run(fixture, Duration::from_secs(2));
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(60),
        "fixture read outlived the deadline with a descendant holding stdout: {elapsed:?}"
    );
    assert_eq!(outcome.spawn_error, None, "{outcome:?}");
    assert_eq!(outcome.exit_code(), Some(0), "root must exit successfully");
    assert!(
        outcome.timed_out,
        "descendant holding stdout must trigger timeout"
    );
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead, "{outcome:?}");
    assert!(String::from_utf8_lossy(&outcome.stdout).contains(READY));
    println!("WINLIFT_IT descendant terminated and stdout drained in {elapsed:?}");
    let volume = actual_volume_serial(&std::env::temp_dir()).expect("volume query must succeed");
    assert_ne!(volume, 0, "volume query must return the actual serial");
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn actual_volume_serial(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetVolumeInformationW;
    use windows::core::PCWSTR;

    let root: Vec<u16> = path
        .ancestors()
        .last()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut serial = 0;
    unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            None,
            Some(&mut serial),
            None,
            None,
            None,
        )
    }
    .ok()?;
    Some(u64::from(serial))
}

#[cfg(windows)]
#[test]
fn codex_external_different_drive() {
    use wefton_transports::windows_login::WindowsLogin;
    let mut default_root = std::env::temp_dir();
    default_root.push(format!(
        "winlift-g4-it-drive-default-{}",
        std::process::id()
    ));
    let default_dedicated = default_root.join("dedicated");
    std::fs::create_dir_all(&default_dedicated).expect("create default dedicated dir");
    std::fs::write(default_dedicated.join("auth.json"), "{\"fixture\":1}")
        .expect("write default auth");
    let default_volume =
        actual_volume_serial(&default_dedicated).expect("default actual volume serial");
    assert_ne!(
        default_volume, 0,
        "default volume must be actual and nonzero"
    );
    let default_host = DriveHost::new(default_dedicated.clone(), default_volume);
    let default_login = select_windows_login("openai.codex", &BTreeMap::new(), NOW, &default_host)
        .expect("default-volume login must pass through the production entry");
    let WindowsLogin::InPlace {
        volume_serial: seen_default,
        ..
    } = default_login
    else {
        panic!("Codex must yield InPlace");
    };
    assert_eq!(seen_default, default_volume);
    let default_letter = default_dedicated
        .ancestors()
        .last()
        .expect("default root")
        .to_string_lossy()
        .chars()
        .next()
        .expect("default drive letter");
    let mut second: Option<(PathBuf, PathBuf, u64)> = None;
    for letter in 'A'..='Z' {
        if letter == default_letter {
            continue;
        }
        let drive_root = PathBuf::from(format!("{letter}:\\"));
        if !drive_root.exists() {
            continue;
        }
        let Some(volume) = actual_volume_serial(&drive_root) else {
            continue;
        };
        if volume == 0 || volume == default_volume {
            continue;
        }
        let candidate =
            drive_root.join(format!("winlift-g4-it-drive-second-{}", std::process::id()));
        if std::fs::create_dir_all(&candidate).is_err() {
            continue;
        }
        let dedicated = candidate.join("dedicated ext");
        if std::fs::create_dir_all(&dedicated).is_err() {
            cleanup(&candidate);
            continue;
        }
        if std::fs::write(dedicated.join("auth.json"), "{\"fixture\":1}").is_err() {
            cleanup(&candidate);
            continue;
        }
        second = Some((candidate, dedicated, volume));
        break;
    }
    let Some((second_root, second_dedicated, second_volume)) = second else {
        println!(
            "WINLIFT_IT different-drive SKIPPED no second writable Windows volume default_volume={default_volume}"
        );
        cleanup(&default_root);
        return;
    };
    assert_ne!(second_volume, default_volume, "actual volumes must differ");
    assert_ne!(
        second_dedicated
            .ancestors()
            .last()
            .expect("second root")
            .to_string_lossy()
            .chars()
            .next()
            .expect("second drive letter"),
        default_letter,
        "dedicated directories must be on different drives"
    );
    let second_host = DriveHost::new(second_dedicated.clone(), second_volume);
    let login = select_windows_login("openai.codex", &BTreeMap::new(), NOW, &second_host)
        .expect("different-drive login must pass through the production entry");
    let WindowsLogin::InPlace {
        codex_home,
        volume_serial,
        file_id,
        ..
    } = login
    else {
        panic!("Codex must yield InPlace");
    };
    assert_eq!(codex_home, second_dedicated);
    assert_eq!(volume_serial, second_volume);
    assert_ne!(volume_serial, default_volume);
    assert_eq!(file_id, FILE_ID);
    println!(
        "WINLIFT_IT different-drive default_volume={default_volume} external_volume={second_volume} home={}",
        codex_home.display()
    );
    cleanup(&second_root);
    cleanup(&default_root);
}

#[test]
fn launch_refuses_expired_approval() {
    let (root, host) = ExternalHost::setup("launch-expiry", 100, Fail::None);
    let login = select_windows_login("openai.codex", &BTreeMap::new(), NOW, &host)
        .expect("selection while the grant is valid must pass");
    assert_eq!(login.expires_at_utc_secs(), Some(NOW + 100));
    let launch = authorize_windows_launch(&login, NOW + 99, &host)
        .expect("launch one second before expiry must be authorized");
    assert!(matches!(launch, WindowsLaunch::CodexDir { .. }));
    let error = authorize_windows_launch(&login, NOW + 100, &host)
        .expect_err("launch at the exact expiry second must be refused");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "approval_expired");
    println!(
        "WINLIFT_REAL_USE selection at {NOW} expires at {} launch at {} refused reason={} no process started",
        NOW + 100,
        NOW + 100,
        error.reason()
    );
    cleanup(&root);
}
