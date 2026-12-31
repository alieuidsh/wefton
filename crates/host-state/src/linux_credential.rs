use std::ffi::CStr;
use std::io;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::credentials::{
    CredentialReference, credential_reference, credential_reference_text,
};

// Linux UAPI (linux/keyctl.h).
const USER_KEYRING: usize = -4isize as usize;
const READ: usize = 11;
const SEARCH: usize = 10;
const UNLINK: usize = 9;
const LINK: usize = 8;
const THREAD_KEYRING: usize = -1isize as usize;
/// How long a key store that is full for a moment is asked again.
const FULL_FOR: std::time::Duration = std::time::Duration::from_secs(3);
pub(crate) const MAX_BYTES: usize = 8192;

pub(crate) fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "The Linux keyring is unavailable. Restore access, then run wefton setup --operation api-paste again.".into(),
        details: [
            ("reason".into(), JsonValue::String("storageUnavailable".into())),
            ("messageZh".into(), JsonValue::String("無法使用 Linux 金鑰圈。請恢復存取權，然後重新執行 wefton setup --operation api-paste。".into())),
        ].into(),
    }
}

/// The kernel keeps a small number of keys for one user, and that is used up.
/// Not the same as a store that cannot be reached: the person can make room.
fn full(held: Option<usize>) -> WeftonError {
    let (count, count_zh) = held.map_or_else(Default::default, |held| {
        (
            format!(" ({held} of them are wefton's)"),
            format!("（其中 {held} 把屬於 wefton）"),
        )
    });
    WeftonError {
        code: ErrorCode::LimitExceeded,
        message: format!(
            "Linux keeps no more keys for this user, its key store is full{count}. Remove the providers you no longer use: `wefton api-route list`, then `wefton api-route remove --provider <name> --actor <you>`. That frees only keys of a data folder that still exists; keys of a folder that is gone are freed only by a restart of the machine (or `keyctl unlink`, with keyutils installed), which empties the store. Keys of other programs count too."
        ),
        details: [
            ("reason".into(), JsonValue::String("keyringFull".into())),
            ("messageZh".into(), JsonValue::String(format!(
                "Linux 無法再為此使用者保存金鑰，金鑰圈已滿{count_zh}。請移除不再使用的供應商：先執行 `wefton api-route list`，再執行 `wefton api-route remove --provider <name> --actor <you>`。上述指令只能清除仍存在的資料夾的金鑰；資料夾已刪除而留下的金鑰，只能重新開機清除（或用 keyutils 的 `keyctl unlink`），重新開機會清空金鑰圈。其他程式的金鑰也會計入。"
            ))),
        ].into(),
    }
}

fn refused(error: &io::Error) -> WeftonError {
    if error.raw_os_error() == Some(libc::EDQUOT) {
        full(held_keys("wefton:").map(|keys| keys.len()))
    } else {
        let mut refused = unavailable();
        let code = error.raw_os_error().map_or(0, i64::from);
        let code = JsonNumber::from_i64(code);
        refused
            .details
            .insert("osError".into(), JsonValue::Number(code));
        refused
    }
}

/// The user's keys whose description begins with `prefix`, by serial number.
/// `None` where the kernel does not list them.
fn held_keys(prefix: &str) -> Option<Vec<usize>> {
    let listed = std::fs::read("/proc/keys").ok()?;
    let listed = String::from_utf8_lossy(&listed);
    Some(keys_in(&listed, prefix))
}

/// Lines are: serial, flags, uses, expiry, permissions, uid, gid, type,
/// description. A key nobody uses any more stays listed until the kernel
/// collects it; one that is revoked, dead or invalidated is no longer held.
fn keys_in(listed: &str, prefix: &str) -> Vec<usize> {
    listed
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = usize::from_str_radix(words.next()?, 16).ok()?;
            let flags = words.next()?;
            let used = words.next()? != "0";
            let mut rest = words.skip(4);
            let ours = rest.next()? == "user" && rest.next()?.starts_with(prefix);
            (ours && used && !flags.contains(['R', 'D', 'i'])).then_some(serial)
        })
        .collect()
}

/// The names, never the keys, of what the kernel keeps for a data folder: where
/// it does not list its keys, they can still be asked for by name.
const NAMES: &str = "kernel-key-names";

/// The names noted for a data folder. Read them before the folder goes.
pub(crate) fn noted(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join(NAMES))
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Note a stored key's name. Names whose key is gone are dropped, so the file is
/// no longer than the kernel's store. A note that cannot be written is only
/// missed where the kernel does not list its keys.
fn note(root: &Path, name: &str) {
    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::unix::fs::OpenOptionsExt as _;
    // The scope "/" is no data folder.
    if root.parent().is_none() {
        return;
    }
    let write = || -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(root.join(NAMES))?;
        file.lock()?;
        let mut before = String::new();
        file.read_to_string(&mut before)?;
        if before.lines().any(|line| line == name) {
            return Ok(());
        }
        let mut names: Vec<&str> = before
            .lines()
            .filter(|line| {
                description(root, line)
                    .and_then(|key| KEYRING.find(&key))
                    .map_or(true, |held| held.is_some())
            })
            .collect();
        names.push(name);
        file.set_len(0)?;
        file.rewind()?;
        file.write_all((names.join("\n") + "\n").as_bytes())
    };
    let _ = write();
}

/// Forget every key kept for one data folder; how many there were, or how many
/// are still there. `names` is what was noted for it.
pub(crate) fn forget_all(root: &Path, names: &[String]) -> Result<usize, usize> {
    let listed = description(root, "")
        .ok()
        .and_then(|prefix| held_keys(prefix.to_str().ok()?));
    KEYRING.forget(root, listed, names)
}

pub(crate) fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "Provide an absolute data directory, a valid runtime ID and a nonempty UTF-8 key of at most 8192 bytes with no control characters.".into(),
        details: [
            ("reason".into(), JsonValue::String("invalidApiKeyInput".into())),
            ("messageZh".into(), JsonValue::String("請提供絕對資料目錄、有效的執行環境 ID，以及非空、無控制字元且最多 8192 位元組的 UTF-8 金鑰。".into())),
        ].into(),
    }
}

pub(crate) fn valid_value(value: &[u8]) -> bool {
    (1..=MAX_BYTES).contains(&value.len())
        && std::str::from_utf8(value).is_ok_and(|text| !text.chars().any(char::is_control))
}

fn description(root: &Path, name: &str) -> Result<std::ffi::CString, WeftonError> {
    if !root.is_absolute() {
        return Err(invalid());
    }
    // Use the bytes of the absolute scope, including non-UTF-8 path components.
    let root_id = wefton_foundation::sha256_hex::sha256_hex(root.as_os_str().as_encoded_bytes());
    std::ffi::CString::new(format!("wefton:{root_id}:{name}")).map_err(|_| invalid())
}

fn runtime_description(root: &Path, runtime: &str) -> Result<std::ffi::CString, WeftonError> {
    let mut bytes = runtime.bytes();
    if runtime.len() > 128
        || !bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(invalid());
    }
    description(root, runtime)
}

pub(crate) fn named(
    root: &Path,
    runtime: &str,
    operation: crate::signin_store::ApiKeyringOperation<'_>,
) -> Result<bool, WeftonError> {
    use crate::signin_store::ApiKeyringOperation;
    let description = runtime_description(root, runtime)?;
    match operation {
        ApiKeyringOperation::Paste(value) => {
            KEYRING.set(&description, value)?;
            note(root, runtime);
            Ok(true)
        }
        ApiKeyringOperation::Status => Ok(KEYRING.find(&description)?.is_some()),
        ApiKeyringOperation::Delete => {
            KEYRING.delete(&description)?;
            Ok(false)
        }
    }
}

pub(crate) fn read_named(root: &Path, name: &str) -> Result<Option<Vec<u8>>, WeftonError> {
    let description = runtime_description(root, name)?;
    if KEYRING.find(&description)?.is_none() {
        return Ok(None);
    }
    KEYRING.get(&description).map(Some)
}

pub(crate) fn save(root: &Path, value: &[u8]) -> Result<CredentialReference, WeftonError> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| unavailable())?;
    let hex: String = random.iter().map(|byte| format!("{byte:02X}")).collect();
    let reference = credential_reference(&format!("WEFTON_SAVED_API_{hex}"))?;
    let description = reference_description(root, &reference)?;
    KEYRING.set(&description, value)?;
    if let Some(name) = description
        .to_str()
        .ok()
        .and_then(|d| d.splitn(3, ':').nth(2))
    {
        note(root, name);
    }
    Ok(reference)
}

pub(crate) fn load(root: &Path, reference: &CredentialReference) -> Result<Vec<u8>, WeftonError> {
    KEYRING.get(&reference_description(root, reference)?)
}

fn reference_description(
    root: &Path,
    reference: &CredentialReference,
) -> Result<std::ffi::CString, WeftonError> {
    description(root, &format!(".{}", credential_reference_text(reference)))
}

enum Request<'a> {
    Add(&'a CStr, &'a [u8]),
    Search(&'a CStr),
    Read(usize, &'a mut [u8]),
    Unlink(usize),
    /// Hold the user's keyring from this thread, for its lifetime. The kernel
    /// lets only its holder read a key. A login's session holds the keyring;
    /// that of a service or of a container may not, and then finds a key and
    /// may not read it. The keys keep these narrow rights on purpose: wider
    /// ones would open them, by their number, to every sandbox of this user.
    Hold,
}

struct Keyring(fn(Request<'_>) -> io::Result<usize>);

const KEYRING: Keyring = Keyring(kernel_call);

impl Keyring {
    fn set(&self, description: &CStr, value: &[u8]) -> Result<(), WeftonError> {
        if !valid_value(value) {
            return Err(invalid());
        }
        // add_key creates or updates a matching user key atomically in this keyring.
        self.held(|call| call(Request::Add(description, value)))
            .map(|_| ())
    }

    /// Make a call that a session of its own may be refused: the keyring is
    /// then held from this thread and the call made once more. A store that is
    /// full only for a moment is asked again.
    fn held(
        &self,
        mut call: impl FnMut(fn(Request<'_>) -> io::Result<usize>) -> io::Result<usize>,
    ) -> Result<usize, WeftonError> {
        let end = std::time::Instant::now() + FULL_FOR;
        loop {
            let made = match call(self.0) {
                Err(error) if error.raw_os_error() == Some(libc::EACCES) => {
                    (self.0)(Request::Hold).and_then(|_| call(self.0))
                }
                made => made,
            };
            match made {
                Err(error)
                    if error.raw_os_error() == Some(libc::EDQUOT)
                        && std::time::Instant::now() < end =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(error) if missing(&error) => return Err(not_found()),
                made => return made.map_err(|error| refused(&error)),
            }
        }
    }

    fn find(&self, description: &CStr) -> Result<Option<usize>, WeftonError> {
        match (self.0)(Request::Search(description)) {
            Ok(serial) => Ok(Some(serial)),
            Err(error) if missing(&error) => Ok(None),
            Err(error) => Err(refused(&error)),
        }
    }

    fn get(&self, description: &CStr) -> Result<Vec<u8>, WeftonError> {
        let serial = self.find(description)?.ok_or_else(not_found)?;
        let mut value = vec![0; MAX_BYTES];
        match self.held(|call| call(Request::Read(serial, &mut value))) {
            Ok(size) if (1..=MAX_BYTES).contains(&size) => {
                value.truncate(size);
                Ok(value)
            }
            result => {
                value.fill(0);
                Err(result.err().unwrap_or_else(unavailable))
            }
        }
    }

    fn delete(&self, description: &CStr) -> Result<(), WeftonError> {
        let Some(serial) = self.find(description)? else {
            return Ok(());
        };
        self.unlink(serial).map(|_| ())
    }

    /// `listed` is the kernel's own list, `None` where it gives none: then each
    /// noted name is asked for. The list can still name a key that was removed a
    /// moment ago: that one is passed over.
    fn forget(
        &self,
        root: &Path,
        listed: Option<Vec<usize>>,
        names: &[String],
    ) -> Result<usize, usize> {
        let removed: Vec<Result<bool, WeftonError>> = match listed {
            Some(keys) => keys.into_iter().map(|key| self.unlink(key)).collect(),
            None => names
                .iter()
                .map(|name| match self.find(&description(root, name)?)? {
                    Some(key) => self.unlink(key),
                    None => Ok(false),
                })
                .collect(),
        };
        match removed.iter().filter(|one| one.is_err()).count() {
            0 => Ok(removed.iter().filter(|one| matches!(one, Ok(true))).count()),
            left => Err(left),
        }
    }

    /// False when the key was not there any more.
    fn unlink(&self, serial: usize) -> Result<bool, WeftonError> {
        match self.held(|call| call(Request::Unlink(serial))) {
            Err(error) if error.code == ErrorCode::NotFound => Ok(false),
            done => done.map(|_| true),
        }
    }
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::ENOKEY | libc::EKEYEXPIRED | libc::EKEYREVOKED | libc::ENOENT)
    )
}

fn not_found() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "The key is missing. Run wefton setup --operation api-paste again.".into(),
        details: [
            ("reason".into(), JsonValue::String("apiKeyMissing".into())),
            (
                "messageZh".into(),
                JsonValue::String(
                    "找不到金鑰。請重新執行 wefton setup --operation api-paste。".into(),
                ),
            ),
        ]
        .into(),
    }
}

#[allow(unsafe_code)]
fn kernel_call(request: Request<'_>) -> io::Result<usize> {
    let user = c"user".as_ptr() as usize;
    let mut request = request;
    let (number, args) = match &mut request {
        Request::Add(description, value) => (
            libc::SYS_add_key,
            [
                user,
                description.as_ptr() as usize,
                value.as_ptr() as usize,
                value.len(),
                USER_KEYRING,
            ],
        ),
        Request::Search(description) => (
            libc::SYS_keyctl,
            [SEARCH, USER_KEYRING, user, description.as_ptr() as usize, 0],
        ),
        Request::Read(serial, buffer) => (
            libc::SYS_keyctl,
            [READ, *serial, buffer.as_mut_ptr() as usize, buffer.len(), 0],
        ),
        Request::Unlink(serial) => (libc::SYS_keyctl, [UNLINK, *serial, USER_KEYRING, 0, 0]),
        Request::Hold => (libc::SYS_keyctl, [LINK, USER_KEYRING, THREAD_KEYRING, 0, 0]),
    };
    // SAFETY: The request borrows all C strings and read/write buffers for
    // the duration of the call and supplies the documented syscall arguments.
    let result = unsafe { libc::syscall(number, args[0], args[1], args[2], args[3], args[4]) };
    let result = usize::try_from(result).map_err(|_| io::Error::last_os_error())?;
    if number == libc::SYS_add_key && test_key_end() {
        end_test_key(result)?;
    }
    Ok(result)
}

/// The switch unit tests read: with `1`, every key the test binary stores
/// ends by itself, so a run that is killed leaves nothing for good. Builds
/// for integration tests end their keys through the `test-key-end` feature
/// and need no variable; a release build never reads this name at all.
#[cfg(test)]
const TEST_KEY_END_ENV: &str = "WEFTON_TEST_KEY_END";

/// Whether a key stored by this process must end by itself.
fn test_key_end() -> bool {
    cfg!(any(test, feature = "test-key-end")) || test_key_end_env()
}

/// Unit tests honour the rigs' switch; a release build does not know the name.
#[cfg(test)]
fn test_key_end_env() -> bool {
    std::env::var_os(TEST_KEY_END_ENV).is_some_and(|value| value == "1")
}

/// Outside unit tests the switch does not exist: without the `test-key-end`
/// feature no key gets an end, so a person's key never ends from this.
#[cfg(not(test))]
fn test_key_end_env() -> bool {
    false
}

/// In a test no key is for good: the kernel drops it half an hour
/// after it was stored, also when its test was killed. All tests share the small
/// store of one user. Only a holder of the keyring may set the end; a thread of
/// its own holds it, so that nothing else changes for the caller.
#[allow(unsafe_code)]
fn end_test_key(serial: usize) -> io::Result<()> {
    const SET_TIMEOUT: usize = 15;
    const SECONDS: usize = 30 * 60;
    std::thread::spawn(move || {
        kernel_call(Request::Hold)?;
        // SAFETY: The operation takes numbers only.
        let made = unsafe { libc::syscall(libc::SYS_keyctl, SET_TIMEOUT, serial, SECONDS, 0, 0) };
        if made == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    })
    .join()
    .unwrap_or_else(|_| Err(io::Error::other("the thread of the key's end failed")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct FakeKeyring {
        next: usize,
        keys: std::collections::BTreeMap<Vec<u8>, (usize, Vec<u8>)>,
    }

    thread_local! {
        static FAKE: RefCell<FakeKeyring> = RefCell::default();
    }

    fn fake_call(request: Request<'_>) -> io::Result<usize> {
        let absent = || io::Error::from_raw_os_error(libc::ENOKEY);
        FAKE.with_borrow_mut(|state| {
            let FakeKeyring { next, keys } = state;
            match request {
                Request::Add(name, value) => {
                    let key = keys.entry(name.to_bytes().to_vec()).or_insert_with(|| {
                        *next += 1;
                        (*next, Vec::new())
                    });
                    key.1 = value.to_vec();
                    Ok(key.0)
                }
                Request::Search(name) => keys
                    .get(name.to_bytes())
                    .map(|key| key.0)
                    .ok_or_else(absent),
                Request::Read(serial, buffer) => {
                    let (_, value) = keys
                        .values()
                        .find(|key| key.0 == serial)
                        .ok_or_else(absent)?;
                    if value.len() <= buffer.len() {
                        buffer[..value.len()].copy_from_slice(value);
                    }
                    Ok(value.len())
                }
                Request::Hold => Ok(0),
                Request::Unlink(serial) => {
                    keys.retain(|_, key| key.0 != serial);
                    Ok(0)
                }
            }
        })
    }

    #[test]
    fn keyring_overwrites_and_deletes_only_the_selected_key() {
        let keyring = Keyring(fake_call);
        let path = Path::new("/test/scope");
        let first = runtime_description(path, "openai.codex").unwrap();
        let second = runtime_description(path, "xai.grok").unwrap();
        let other_root = runtime_description(Path::new("/test/other"), "openai.codex").unwrap();
        assert_eq!(keyring.find(&first).unwrap(), None);
        assert_eq!(keyring.get(&first).unwrap_err().code, ErrorCode::NotFound);
        let mut key = [b'A'; MAX_BYTES];
        keyring.set(&first, &key).unwrap();
        keyring.set(&second, &key).unwrap();
        assert_eq!(keyring.find(&other_root).unwrap(), None);
        let serial = keyring.find(&first).unwrap().unwrap();
        key[0] = b'B';
        keyring.set(&first, &key).unwrap();
        assert_eq!(keyring.find(&first).unwrap(), Some(serial));
        assert!(keyring.get(&first).is_ok_and(|read| read == key));
        assert_eq!(
            keyring
                .set(&first, &[b'C'; MAX_BYTES + 1])
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        keyring.delete(&first).unwrap();
        keyring.delete(&first).unwrap();
        assert_eq!(keyring.find(&first).unwrap(), None);
        assert!(keyring.find(&second).unwrap().is_some());
    }

    #[test]
    fn a_full_store_is_told_from_one_that_cannot_be_reached() {
        fn quota(_: Request<'_>) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(libc::EDQUOT))
        }
        let error = Keyring(quota).set(c"test", b"fixture").unwrap_err();
        assert_eq!(error.code, ErrorCode::LimitExceeded);
        let reason = JsonValue::String("keyringFull".into());
        assert_eq!(error.details.get("reason"), Some(&reason));
        let counted = full(Some(12));
        assert!(counted.message.contains("12 of them are wefton's"));
        assert!(counted.message.contains("wefton api-route remove"));
        assert!(
            matches!(counted.details.get("messageZh"), Some(JsonValue::String(text)) if text.contains("其中 12 把屬於 wefton"))
        );
    }

    #[test]
    fn a_full_store_says_what_frees_the_keys_of_a_gone_folder() {
        let full = full(Some(3));
        assert!(
            full.message.contains("a folder that is gone")
                && full.message.contains("a restart of the machine"),
            "{}",
            full.message
        );
        assert!(
            matches!(full.details.get("messageZh"), Some(JsonValue::String(text)) if text.contains("已刪除") && text.contains("重新開機")),
            "{:?}",
            full.details.get("messageZh")
        );
    }

    #[test]
    fn a_store_that_is_full_for_a_moment_is_waited_for() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn flaky(_: Request<'_>) -> io::Result<usize> {
            if CALLS.fetch_add(1, Ordering::SeqCst) < 2 {
                Err(io::Error::from_raw_os_error(libc::EDQUOT))
            } else {
                Ok(1)
            }
        }
        CALLS.store(0, Ordering::SeqCst);
        assert!(Keyring(flaky).set(c"test", b"fixture").is_ok());
        assert_eq!(CALLS.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn the_rigs_switch_is_read_exactly() {
        // SAFETY: No other thread in this test binary reads this variable in
        // a way that could observe the change: unit tests already end their
        // keys through `cfg!(test)`.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var(TEST_KEY_END_ENV, "1");
            assert!(test_key_end_env());
            std::env::set_var(TEST_KEY_END_ENV, "yes");
            assert!(!test_key_end_env());
            std::env::remove_var(TEST_KEY_END_ENV);
            assert!(!test_key_end_env());
        }
    }

    #[test]
    fn without_the_kernels_list_only_noted_keys_can_be_left_behind() {
        fn refuse(_: Request<'_>) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(libc::EACCES))
        }
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        assert_eq!(Keyring(refuse).forget(root, None, &[]), Ok(0));
        let noted = ["api-route.a".to_owned(), "pi.pi".to_owned()];
        assert_eq!(Keyring(refuse).forget(root, None, &noted), Err(2));
    }

    #[test]
    fn a_noted_key_is_forgotten_by_name_where_the_kernel_lists_none() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        if no_store(root) {
            return;
        }
        use crate::signin_store::ApiKeyringOperation as Do;
        named(root, "api-route.gone", Do::Paste(b"made-up-0")).unwrap();
        named(root, "api-route.gone", Do::Delete).unwrap();
        named(root, "api-route.a", Do::Paste(b"made-up-1")).unwrap();
        named(root, "api-route.a", Do::Paste(b"made-up-2")).unwrap();
        let reference = save(root, b"made-up-3").unwrap();
        let names = noted(root);
        assert_eq!(
            names.len(),
            2,
            "each once, and none that is gone: {names:?}"
        );
        let text = std::fs::read_to_string(root.join(NAMES)).unwrap();
        assert!(!text.contains("made-up"), "names only: {text}");
        assert_eq!(KEYRING.forget(root, None, &names), Ok(2));
        assert!(!named(root, "api-route.a", Do::Status).unwrap());
        assert!(load(root, &reference).is_err());
    }

    #[test]
    fn the_kernels_list_is_read_by_owner_folder_and_state() {
        let listed = "\
0a1b2c3d I--Q---     1 perm 3f010000  2001  2001 user      wefton:aa:api-route.nim: 24
0a1b2c3e I--Q---     1  10m 3f010000  2001  2001 user      wefton:bb:pi.pi: 53
0a1b2c3f IR-Q---     1 perm 3f010000  2001  2001 user      wefton:aa:api-route.old: 24
0a1b2c42 I--Q---     0 perm 3f010000  2001  2001 user      wefton:aa:api-route.gone: 24
0a1b2c40 I--Q---     3 perm 1f3f0000  2001 65534 keyring   _uid.2001: 4
0a1b2c41 I--Q---     1 perm 3f010000  2001  2001 user      other:aa:x: 4
";
        assert_eq!(keys_in(listed, "wefton:"), [0x0a1b_2c3d, 0x0a1b_2c3e]);
        assert_eq!(keys_in(listed, "wefton:aa:"), [0x0a1b_2c3d]);
    }

    #[allow(unsafe_code)]
    fn keyctl(operation: usize, first: usize, second: usize) -> libc::c_long {
        // SAFETY: Only operations that take numbers are passed.
        unsafe { libc::syscall(libc::SYS_keyctl, operation, first, second, 0, 0) }
    }

    /// Whether this host keeps keys at all; without that the kernel's own
    /// behaviour cannot be shown here.
    fn no_store(root: &Path) -> bool {
        use std::io::Write as _;
        let probe = runtime_description(root, "probe").unwrap();
        if KEYRING.set(&probe, b"probe").is_ok() {
            KEYRING.delete(&probe).unwrap();
            return false;
        }
        assert!(
            std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
            "WEFTON_REQUIRE_REAL_BWRAP=1 but the kernel keeps no key for this user"
        );
        let thread = std::thread::current();
        let test = thread.name().unwrap_or("?");
        let _ = writeln!(
            io::stderr(),
            "KEYRING-SKIP {test}: the kernel keeps no key for this user"
        );
        true
    }

    /// Clears the folder's keys, also when the test fails. A test that is
    /// killed leaves them for ten minutes at most.
    struct Cleared(std::path::PathBuf);

    impl Cleared {
        fn expire(&self, names: &[&str]) {
            const SET_TIMEOUT: usize = 15;
            kernel_call(Request::Hold).unwrap();
            for name in names {
                let name = runtime_description(&self.0, name).unwrap();
                let serial = KEYRING.find(&name).unwrap().unwrap();
                let made = keyctl(SET_TIMEOUT, serial, 600);
                assert_eq!(made, 0, "{}", io::Error::last_os_error());
            }
        }
    }

    impl Drop for Cleared {
        fn drop(&mut self) {
            let _ = forget_all(&self.0, &[]);
        }
    }

    fn in_a_session_of_its_own<T: Send>(work: impl FnOnce() -> T + Send) -> T {
        const JOIN_SESSION: usize = 1;
        std::thread::scope(|scope| {
            let made = scope.spawn(|| {
                assert!(keyctl(JOIN_SESSION, 0, 0) > 0);
                work()
            });
            made.join().unwrap()
        })
    }

    /// A service or another login has a session keyring that does not hold the
    /// user's keys. What one of them stores the other reads, replaces and
    /// removes.
    #[test]
    fn keys_are_shared_between_the_sessions_of_one_user() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        if no_store(root) {
            return;
        }
        let cleared = Cleared(root.to_owned());
        let name = |name: &str| runtime_description(root, name).unwrap();
        let (here, there) = (name("api-route.here"), name("api-route.there"));
        KEYRING.set(&here, b"stored-here").unwrap();
        in_a_session_of_its_own(|| {
            assert_eq!(KEYRING.get(&here).unwrap(), b"stored-here");
            KEYRING.set(&here, b"replaced-there").unwrap();
            KEYRING.set(&there, b"stored-there").unwrap();
            assert_eq!(KEYRING.get(&there).unwrap(), b"stored-there");
        });
        cleared.expire(&["api-route.here", "api-route.there"]);
        assert_eq!(KEYRING.get(&here).unwrap(), b"replaced-there");
        assert_eq!(KEYRING.get(&there).unwrap(), b"stored-there");
        in_a_session_of_its_own(|| {
            assert_eq!(KEYRING.get(&here).unwrap(), b"replaced-there");
            KEYRING.delete(&there).unwrap();
        });
        assert_eq!(KEYRING.find(&there).unwrap(), None);
        assert_eq!(forget_all(root, &[]), Ok(1));
        assert_eq!(KEYRING.find(&here).unwrap(), None);
    }

    /// A program in a sandbox inherits the session of the login that started it,
    /// and that session holds the user's keys. It is the system-call filter that
    /// keeps them from the program, also by their number.
    #[test]
    fn real_iso_the_sandbox_filter_keeps_a_logins_keys_from_a_program() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        if no_store(root) {
            return;
        }
        let cleared = Cleared(root.to_owned());
        let name = runtime_description(root, "api-route.local").unwrap();
        KEYRING.set(&name, b"made-up-key").unwrap();
        cleared.expire(&["api-route.local"]);
        let serial = KEYRING.find(&name).unwrap().unwrap();
        let numbers = [libc::SYS_keyctl.to_string(), serial.to_string()];
        const PROBE: &str = "
import ctypes, errno, sys
libc = ctypes.CDLL(None, use_errno=True)
number, serial, name = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3].encode()
user, thread = ctypes.c_long(-4), ctypes.c_long(-1)
def call(*args):
    made = libc.syscall(number, *args)
    return 'OK' if made >= 0 else errno.errorcode[ctypes.get_errno()]
read = lambda: call(11, serial, None, 0, 0)
print(call(10, user, b'user', name, 0), read(), call(8, serial, thread), end=' ')
call(8, user, thread)
print(read())
";
        let filter = folder.path().join("filter");
        std::fs::write(&filter, wefton_foundation::seccomp_filter::program()).unwrap();
        const START: &str = "exec /usr/bin/bwrap --die-with-parent --unshare-pid \\
            --unshare-net --ro-bind / / --proc /proc --dev /dev --seccomp 3 \\
            -- /usr/bin/python3 -I -c \"$@\" 3< \"$0\"";
        let output = in_a_session_of_its_own(|| {
            const SESSION_KEYRING: usize = -3isize as usize;
            assert_eq!(keyctl(LINK, USER_KEYRING, SESSION_KEYRING), 0);
            std::process::Command::new("/bin/sh")
                .args(["-c", START])
                .arg(&filter)
                .arg(PROBE)
                .args(&numbers)
                .arg(name.to_str().unwrap())
                .output()
        });
        let Ok(output) = output else {
            println!("SKIP: no /bin/sh here");
            return;
        };
        let said = String::from_utf8_lossy(&output.stdout);
        let failed = String::from_utf8_lossy(&output.stderr);
        assert_eq!(said.trim(), "EPERM EPERM EPERM EPERM", "{failed}");
        assert_eq!(KEYRING.get(&name).unwrap(), b"made-up-key");
    }

    /// The user's quota is really used up, by small keys of this thread that go
    /// with it: a stored key is still read, a new one is refused in words that
    /// help, and a store that is full for a moment is waited for. This runs
    /// only where the runner owns the whole store: every work folder on one
    /// machine shares the one quota of one user, so no nextest group of its
    /// own can keep other folders out. Set `WEFTON_RUN_KEYRING_FILL=1` on a
    /// machine whose key store nothing else uses; everywhere else the injected
    /// [`Keyring`] below shows the same behaviour without touching the store.
    /// No job sets the variable today, so the real refusal is verified only by an explicit human run.
    #[test]
    fn a_store_that_is_really_full_still_reads_and_says_so() {
        if std::env::var_os("WEFTON_RUN_KEYRING_FILL").is_none_or(|value| value != "1") {
            eprintln!(
                "SKIP a_store_that_is_really_full_still_reads_and_says_so: set WEFTON_RUN_KEYRING_FILL=1 on a machine whose key store nothing else uses"
            );
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        if no_store(root) {
            return;
        }
        let cleared = Cleared(root.to_owned());
        let name = |name: &str| runtime_description(root, name).unwrap();
        let (kept, late) = (name("api-route.kept"), name("api-route.late"));
        KEYRING.set(&kept, b"kept-value").unwrap();
        cleared.expire(&["api-route.kept"]);
        let (is_full, full_now) = std::sync::mpsc::channel();
        let (let_go, wait) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                fill();
                let _ = is_full.send(());
                // Others on this host free a key now and then: fill again. The
                // loop ends when the test lets go, when the test is gone, and
                // after two minutes at the latest: a disconnect is not a
                // timeout, and `is_err` would run on after a failed assert.
                let end = std::time::Instant::now() + std::time::Duration::from_secs(120);
                loop {
                    match wait.recv_timeout(std::time::Duration::from_millis(1)) {
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                            if std::time::Instant::now() < end => {}
                        _ => break,
                    }
                    fill();
                }
            });
            full_now.recv().unwrap();
            assert_eq!(KEYRING.get(&kept).unwrap(), b"kept-value");
            let error = KEYRING.set(&late, b"late-value").unwrap_err();
            assert_eq!(error.code, ErrorCode::LimitExceeded, "{error:?}");
            let _ = let_go.send(());
        });
        KEYRING.set(&late, b"late-value").unwrap();
        cleared.expire(&["api-route.kept", "api-route.late"]);
    }

    #[allow(unsafe_code)]
    fn fill() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        for _ in 0..10_000 {
            let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = std::ffi::CString::new(format!("wefton-test-fill:{next}")).unwrap();
            // SAFETY: Both names and the one byte live for the whole call.
            let made = unsafe {
                libc::syscall(
                    libc::SYS_add_key,
                    c"user".as_ptr(),
                    name.as_ptr(),
                    c"x".as_ptr(),
                    1_usize,
                    THREAD_KEYRING,
                )
            };
            if made < 0 {
                return;
            }
        }
    }

    #[test]
    fn keyring_refuses_eperm_and_enosys_with_bilingual_reason() {
        fn eperm(_: Request<'_>) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(libc::EPERM))
        }
        fn enosys(_: Request<'_>) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(libc::ENOSYS))
        }
        for keyring in [Keyring(eperm), Keyring(enosys)] {
            for error in [
                keyring.set(c"test", b"fixture").unwrap_err(),
                keyring.find(c"test").unwrap_err(),
            ] {
                assert_eq!(error.code, ErrorCode::Unsupported);
                assert_eq!(
                    error.details.get("reason"),
                    Some(&JsonValue::String("storageUnavailable".into()))
                );
                assert!(error.message.contains("wefton setup --operation api-paste"));
                assert!(
                    matches!(error.details.get("messageZh"), Some(JsonValue::String(text)) if text.contains("無法使用 Linux 金鑰圈"))
                );
            }
        }
    }
}
