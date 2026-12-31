use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::runtime_list::refresh::check_release_list;
use wefton_contracts::runtime_list::verify::{ListKey, production_list_keys};
use wefton_contracts::runtime_list::{
    LIST_EXPIRING, LIST_REJECTED, LIST_WARNING_DAYS, MAX_LIST_BYTES, production_floor,
};

/// Test-packaging trust root. `WEFTON_RELEASE_TEST_KEY` holds
/// `<key_id>:<base64 public key>`; only key ids that say `test` are
/// accepted, so a production-named key can never slip into a test run.
/// Absent without the variable: real releases verify against the pinned
/// production keys exactly as before.
fn test_key() -> Result<Option<ListKey>, &'static str> {
    let Some(value) = std::env::var("WEFTON_RELEASE_TEST_KEY")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    let (key_id, public) = value.split_once(':').ok_or(LIST_REJECTED)?;
    if !key_id.contains("test") {
        return Err(LIST_REJECTED);
    }
    use base64::Engine as _;
    let public_key = base64::engine::general_purpose::STANDARD
        .decode(public)
        .map_err(|_| LIST_REJECTED)?;
    if public_key.len() != 32 {
        return Err(LIST_REJECTED);
    }
    Ok(Some(ListKey {
        key_id: key_id.into(),
        public_key,
    }))
}

fn verify(path: &Path) -> Result<(), &'static str> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_LIST_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| LIST_REJECTED)?;
    let now = SystemTime::now();
    let now = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.parse().ok())
        .and_then(|seconds| UNIX_EPOCH.checked_add(Duration::from_secs(seconds)))
        .map_or(now, |epoch| epoch.max(now));
    let floor = production_floor().map_err(|_| LIST_REJECTED)?;
    if let Some(key) = test_key()? {
        return check_release_list(&floor, &[key], &bytes, now).map(|_| ());
    }
    check_release_list(&floor, &production_list_keys(), &bytes, now).map(|_| ())
}

/// Test-packaging pins. The compiled pins are zero on a development tip
/// (maintainers set them per SECURITY.md before a release), so test mode
/// takes the expected pins from `WEFTON_RELEASE_TEST_PINS` as
/// `<repository> <owner>`; the rehearsal bakes the same values into its
/// test tree. Both must be nonzero, like production pins.
fn test_pins() -> Result<Option<(u64, u64)>, &'static str> {
    if std::env::var("WEFTON_RELEASE_TEST_KEY")
        .ok()
        .filter(|v| !v.is_empty())
        .is_none()
    {
        return Ok(None);
    }
    let value = std::env::var("WEFTON_RELEASE_TEST_PINS").map_err(|_| LIST_REJECTED)?;
    let (repository, owner) = value.split_once(' ').ok_or(LIST_REJECTED)?;
    let pins = (
        repository.parse::<u64>().map_err(|_| LIST_REJECTED)?,
        owner.parse::<u64>().map_err(|_| LIST_REJECTED)?,
    );
    if pins.0 == 0 || pins.1 == 0 {
        return Err(LIST_REJECTED);
    }
    Ok(Some(pins))
}

/// A row whose bytes come from the rehearsal folder is never
/// releasable, however it is signed. Without a test key this reads the
/// envelope before any other check (see `rehearsal_hint`), so the
/// refusal names the row; a malformed envelope still falls through to
/// the pins and signature refusals below.
fn rehearsal_row_present() -> bool {
    use wefton_contracts::runtime_list::refresh::rehearsal_hint;
    let test_mode = std::env::var("WEFTON_RELEASE_TEST_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .is_some();
    if test_mode {
        return false;
    }
    std::env::args_os()
        .nth(1)
        .and_then(|path| {
            let mut bytes = Vec::new();
            File::open(Path::new(&path))
                .and_then(|file| file.take(MAX_LIST_BYTES + 1).read_to_end(&mut bytes))
                .ok()
                .map(|_| bytes)
        })
        .is_some_and(|bytes| rehearsal_hint(&bytes))
}

fn main() -> ExitCode {
    if rehearsal_row_present() {
        eprintln!(
            "{LIST_REJECTED}: a rehearsal stand-in row is never for release / 排練替身列絕不用於發行"
        );
        return ExitCode::FAILURE;
    }
    let test_mode = test_pins();
    let (repository, owner) = match test_mode {
        Ok(Some(pins)) => pins,
        Ok(None) => match wefton_contracts::runtime_list::verify::check_workflow_pins() {
            Ok(pins) => pins,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        },
        Err(_) => {
            eprintln!(
                "{LIST_REJECTED}: Test mode needs WEFTON_RELEASE_TEST_PINS as `<repository> <owner>`, both nonzero / 測試模式需要 WEFTON_RELEASE_TEST_PINS 為「<repository> <owner>」，兩者皆不得為零"
            );
            return ExitCode::FAILURE;
        }
    };
    let result = std::env::args_os()
        .nth(1)
        .ok_or(LIST_REJECTED)
        .and_then(|path| verify(Path::new(&path)));
    match result {
        Ok(()) => {
            println!("{repository} {owner}");
            ExitCode::SUCCESS
        }
        Err(LIST_EXPIRING) => {
            eprintln!(
                "{LIST_EXPIRING}: The signed runtime list must be valid for more than {LIST_WARNING_DAYS} days / 已簽署的執行階段清單須在 {LIST_WARNING_DAYS} 天後仍然有效"
            );
            ExitCode::FAILURE
        }
        Err(detail) if detail != LIST_REJECTED => {
            eprintln!("{LIST_REJECTED}: {detail}");
            ExitCode::FAILURE
        }
        Err(_) => {
            eprintln!(
                "{LIST_REJECTED}: The release needs a runtime list verified by a pinned signer / 發行版需要通過指定簽署者驗證的執行階段清單"
            );
            ExitCode::FAILURE
        }
    }
}
