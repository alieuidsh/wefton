use base64::{
    Engine,
    alphabet::URL_SAFE,
    engine::{
        DecodePaddingMode,
        general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD},
    },
};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use wefton_foundation::core_error::{ErrorCode, WeftonError, wefton_error};
use wefton_state_ports::credentials::AgentTokenClaims;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentTokenRejection {
    Malformed,
    BadSignature,
    Expired,
}
fn error(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}
fn rejected(reason: AgentTokenRejection) -> WeftonError {
    let text = match reason {
        AgentTokenRejection::Malformed => "malformed",
        AgentTokenRejection::BadSignature => "bad signature",
        AgentTokenRejection::Expired => "expired",
    };
    error(
        ErrorCode::Forbidden,
        &format!("agent token rejected: {text}"),
    )
}
#[cfg(unix)]
fn io_error(_: std::io::Error) -> WeftonError {
    error(
        ErrorCode::IoError,
        "agent token secret file operation failed",
    )
}
#[cfg(unix)]
fn corrupt_error(path: &Path, len: usize) -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        &format!(
            "agent token secret is corrupt: {} has {len} bytes, expected 32, possibly truncated by a power loss or crash. Move the file away and restart; a new key will be created automatically. Previously issued tokens are invalid and agents must be issued new tokens. / 代理權杖密鑰已損毀：{} 只有 {len} 位元組，應為 32 位元組，可能因斷電或當機而截斷。請將該檔案移走並重新啟動；系統會自動建立新的金鑰。先前核發的所有權杖均已失效，代理需重新取得新的權杖。",
            path.display(),
            path.display(),
        ),
    )
}
#[cfg(unix)]
fn symlink_error(path: &Path) -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        &format!(
            "agent token secret is unsafe: {} is a symbolic link; refusing to follow it. Move the file away and restart; a new key will be created automatically. Previously issued tokens are invalid and agents must be issued new tokens. / 代理權杖密鑰不安全：{} 是符號連結，已拒絕跟隨。請將該檔案移走並重新啟動；系統會自動建立新的金鑰。先前核發的所有權杖均已失效，代理需重新取得新的權杖。",
            path.display(),
            path.display(),
        ),
    )
}
#[cfg(unix)]
fn atomic_error(data_dir: &Path, hard: &std::io::Error, rename: rustix::io::Errno) -> WeftonError {
    error(
        ErrorCode::IoError,
        &format!(
            "agent token secret cannot be created atomically in {}: filesystem does not support hard links or atomic rename without replacing, hard link failed with {hard}, rename failed with {rename}. Move the data directory to a filesystem that supports hard links or rename without replacing. / 無法在 {} 以原子方式建立代理權杖密鑰：檔案系統不支援硬連結或不可取代的原子重新命名，硬連結失敗為 {hard}，重新命名失敗為 {rename}。請將資料目錄移至支援硬連結或不可取代之重新命名的檔案系統。",
            data_dir.display(),
            data_dir.display(),
        ),
    )
}
#[cfg(unix)]
fn read_once_nofollow(path: &Path) -> Result<Vec<u8>, WeftonError> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                symlink_error(path)
            } else {
                io_error(e)
            }
        })?;
    let mut bytes = Vec::new();
    {
        use std::io::Read;
        file.read_to_end(&mut bytes).map_err(io_error)?;
    }
    Ok(bytes)
}
#[cfg(unix)]
fn read_key_with(path: &Path, mut wait: impl FnMut()) -> Result<Vec<u8>, WeftonError> {
    let mut last_len = 0usize;
    for attempt in 0..=20 {
        let key = read_once_nofollow(path)?;
        if key.len() == 32 {
            return Ok(key);
        }
        last_len = key.len();
        if attempt < 20 {
            wait();
        }
    }
    Err(corrupt_error(path, last_len))
}
#[cfg(unix)]
fn read_key(path: &Path) -> Result<Vec<u8>, WeftonError> {
    read_key_with(path, || {
        std::thread::sleep(std::time::Duration::from_millis(25))
    })
}
#[cfg(unix)]
fn cleanup_old_tmps(data_dir: &Path) {
    let entries = match std::fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if !text.starts_with("secret.key.") || !text.ends_with(".tmp") {
            continue;
        }
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|age| age.as_secs() >= 3600);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
#[cfg(unix)]
fn sync_dir(data_dir: &Path) -> std::io::Result<()> {
    let dir = std::fs::File::open(data_dir)?;
    dir.sync_all()
}
#[cfg(unix)]
fn rename_noreplace(
    dir: &std::fs::File,
    temp_name: &std::ffi::OsStr,
    target: &str,
) -> Result<(), rustix::io::Errno> {
    rustix::fs::renameat_with(
        dir,
        temp_name,
        dir,
        target,
        rustix::fs::RenameFlags::NOREPLACE,
    )
}

#[cfg(unix)]
pub fn load_or_create_secret(
    data_dir: &Path,
    on_warning: &mut dyn FnMut(&str),
) -> Result<Vec<u8>, WeftonError> {
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::unix::fs::{OpenOptionsExt, PermissionsExt},
    };
    if !data_dir.exists() {
        return Err(error(
            ErrorCode::NotFound,
            &format!("data directory not found: {}", data_dir.display()),
        ));
    }
    let path = data_dir.join("secret.key");
    cleanup_old_tmps(data_dir);
    let probe = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path);
    match probe {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(symlink_error(&path));
        }
        Err(e) => return Err(io_error(e)),
        Ok(handle) => {
            let mut existing = Vec::new();
            {
                use std::io::Read;
                let mut handle = handle;
                handle.read_to_end(&mut existing).map_err(io_error)?;
                if existing.len() == 32 {
                    if handle
                        .metadata()
                        .is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
                    {
                        on_warning(&format!(
                            "warning: {} is readable by group or others",
                            path.display()
                        ));
                    }
                    return Ok(existing);
                }
            }
            let key = read_key(&path)?;
            if OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&path)
                .ok()
                .and_then(|h| h.metadata().ok())
                .is_some_and(|m| m.permissions().mode() & 0o077 != 0)
            {
                on_warning(&format!(
                    "warning: {} is readable by group or others",
                    path.display()
                ));
            }
            return Ok(key);
        }
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key)
        .map_err(|_| error(ErrorCode::IoError, "agent token random generation failed"))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce)
        .map_err(|_| error(ErrorCode::IoError, "agent token random generation failed"))?;
    let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let temp = data_dir.join(format!("secret.key.{suffix}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temp)
        .map_err(io_error)?;
    let result = (|| {
        file.write_all(&key).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        match fs::hard_link(&temp, &path) {
            Ok(()) => {
                let sync_result = sync_dir(data_dir).map_err(io_error);
                let _ = fs::remove_file(&temp);
                sync_result?;
                Ok(key.to_vec())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&temp);
                read_key(&path)
            }
            Err(hard_err) => {
                let dir = std::fs::File::open(data_dir).map_err(io_error)?;
                let temp_name = temp.file_name().ok_or_else(|| {
                    io_error(std::io::Error::other("temporary key file has no name"))
                })?;
                match rename_noreplace(&dir, temp_name, "secret.key") {
                    Ok(()) => {
                        sync_dir(data_dir).map_err(io_error)?;
                        Ok(key.to_vec())
                    }
                    Err(rename_err) if rename_err.raw_os_error() == libc::EEXIST => {
                        let _ = fs::remove_file(&temp);
                        read_key(&path)
                    }
                    Err(rename_err) => {
                        let _ = fs::remove_file(&temp);
                        Err(atomic_error(data_dir, &hard_err, rename_err))
                    }
                }
            }
        }
    })();
    drop(file);
    let _ = fs::remove_file(&temp);
    result
}

#[cfg(not(unix))]
pub fn load_or_create_secret(
    _data_dir: &Path,
    _on_warning: &mut dyn FnMut(&str),
) -> Result<Vec<u8>, WeftonError> {
    Err(error(
        ErrorCode::Unsupported,
        "agent token owner-only ACL and shared-folder warning are unavailable on this platform",
    ))
}
fn check_secret(secret: &[u8]) -> Result<(), WeftonError> {
    if secret.len() < 32 {
        Err(error(
            ErrorCode::InvalidInput,
            "secret must be a Buffer of at least 32 bytes",
        ))
    } else {
        Ok(())
    }
}
fn seconds(now: SystemTime) -> i128 {
    match now.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::from(d.as_secs()),
        Err(e) => {
            -i128::from(e.duration().as_secs()) - i128::from(e.duration().subsec_nanos() != 0)
        }
    }
}
fn mac(secret: &[u8], head: &str) -> Result<Hmac<Sha256>, WeftonError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret)
        .map_err(|_| error(ErrorCode::InvalidInput, "invalid secret"))?;
    mac.update(head.as_bytes());
    Ok(mac)
}
pub fn issue_agent_token(
    secret: &[u8],
    agent_id: &str,
    project_id: &str,
    ttl_seconds: u64,
    now: SystemTime,
) -> Result<String, WeftonError> {
    check_secret(secret)?;
    if agent_id.is_empty() {
        return Err(error(
            ErrorCode::InvalidInput,
            "agentId must be a non-empty string",
        ));
    }
    if project_id.is_empty() {
        return Err(error(
            ErrorCode::InvalidInput,
            "projectId must be a non-empty string",
        ));
    }
    if !(1..=86400).contains(&ttl_seconds) {
        return Err(error(
            ErrorCode::InvalidInput,
            "ttlSeconds must be an integer from 1 to 86400",
        ));
    }
    let iat = seconds(now);
    let sub = serde_json::to_string(agent_id)
        .map_err(|_| error(ErrorCode::InvalidInput, "invalid agentId"))?;
    let pid = serde_json::to_string(project_id)
        .map_err(|_| error(ErrorCode::InvalidInput, "invalid projectId"))?;
    let payload = format!(
        "{{\"sub\":{sub},\"pid\":{pid},\"iat\":{iat},\"exp\":{}}}",
        iat + i128::from(ttl_seconds)
    );
    let head = format!("v1.{}", URL_SAFE_NO_PAD.encode(payload));
    let token = format!(
        "{head}.{}",
        URL_SAFE_NO_PAD.encode(mac(secret, &head)?.finalize().into_bytes())
    );
    // The redactor recognizes the v1 token format without retaining its value.
    Ok(token)
}

fn decode_base64url(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let clean: String = input
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => Some(byte as char),
            b'+' => Some('-'),
            b'/' => Some('_'),
            _ => None,
        })
        .collect();
    let end = clean.len() - usize::from(clean.len() % 4 == 1);
    GeneralPurpose::new(
        &URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    )
    .decode(&clean[..end])
}
pub fn verify_agent_token(
    secret: &[u8],
    token: &str,
    now: SystemTime,
) -> Result<AgentTokenClaims, WeftonError> {
    check_secret(secret)?;
    let parts: Vec<_> = token.split('.').collect();
    if parts.len() != 3 || parts[0] != "v1" {
        return Err(rejected(AgentTokenRejection::Malformed));
    }
    let signature =
        decode_base64url(parts[2]).map_err(|_| rejected(AgentTokenRejection::BadSignature))?;
    mac(secret, &format!("{}.{}", parts[0], parts[1]))?
        .verify_slice(&signature)
        .map_err(|_| rejected(AgentTokenRejection::BadSignature))?;
    let payload =
        decode_base64url(parts[1]).map_err(|_| rejected(AgentTokenRejection::Malformed))?;
    let value: serde_json::Value =
        serde_json::from_slice(&payload).map_err(|_| rejected(AgentTokenRejection::Malformed))?;
    let sub = value
        .get("sub")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| rejected(AgentTokenRejection::Malformed))?;
    let pid = value
        .get("pid")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| rejected(AgentTokenRejection::Malformed))?;
    let exp = value
        .get("exp")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && v.fract() == 0.0)
        .ok_or_else(|| rejected(AgentTokenRejection::Malformed))?;
    if exp <= seconds(now) as f64 {
        return Err(rejected(AgentTokenRejection::Expired));
    }
    Ok(AgentTokenClaims {
        agent_id: sub.to_owned(),
        project_id: pid.to_owned(),
    })
}
pub fn default_ttl_seconds() -> u64 {
    3600
}
pub fn min_ttl_seconds() -> u64 {
    1
}
pub fn max_ttl_seconds() -> u64 {
    86400
}
#[derive(Clone, PartialEq, Eq)]
pub struct HostAgentTokens {
    _data_dir: std::path::PathBuf,
}
impl std::fmt::Debug for HostAgentTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostAgentTokens")
            .field("_data_dir", &format_args!("<redacted>"))
            .finish()
    }
}
pub fn host_agent_tokens(data_dir: &Path) -> HostAgentTokens {
    HostAgentTokens {
        _data_dir: data_dir.to_path_buf(),
    }
}
fn wall_clock() -> SystemTime {
    SystemTime::now()
}
impl wefton_state_ports::credentials::AgentTokenIssuer for HostAgentTokens {
    fn issue_agent_token(
        &self,
        agent_id: &str,
        project_id: &str,
        ttl_seconds: u64,
    ) -> Result<String, WeftonError> {
        let key = load_or_create_secret(&self._data_dir, &mut |warning| {
            wefton_foundation::eprintln_clean!("{warning}")
        })?;
        issue_agent_token(&key, agent_id, project_id, ttl_seconds, wall_clock())
    }
}
impl wefton_state_ports::credentials::AgentTokenVerifier for HostAgentTokens {
    fn verify_agent_token(&self, token: &str) -> Result<AgentTokenClaims, WeftonError> {
        let key = load_or_create_secret(&self._data_dir, &mut |warning| {
            wefton_foundation::eprintln_clean!("{warning}")
        })?;
        verify_agent_token(&key, token, wall_clock())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn issued_token_is_redacted_without_registration() {
        let token = issue_agent_token(&[7; 32], "a", "p", 1, UNIX_EPOCH).unwrap();
        let output = wefton_foundation::redact::scrub_secrets(
            &format!("token is {token}"),
            &wefton_foundation::redact::held_value_registry(),
        );
        assert!(!output.contains(&token), "{output}");
        assert_eq!(output, "token is ***");
    }

    #[test]
    fn short_winner_is_retried_and_persistent_short_is_refused() {
        let mut nonce = [0u8; 16];
        assert!(getrandom::fill(&mut nonce).is_ok());
        let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("c5-key-{suffix}"));
        assert!(std::fs::write(&path, []).is_ok());
        let mut waits = 0;
        let result = read_key_with(&path, || {
            waits += 1;
            assert!(std::fs::write(&path, vec![7u8; 32]).is_ok());
        });
        assert!(
            matches!(&result, Ok(key) if key.len() == 32 && key.iter().all(|&b| b == 7)),
            "retry did not return the whole concurrent key"
        );
        assert_eq!(waits, 1);
        assert!(std::fs::write(&path, [1u8]).is_ok());
        let mut waits = 0;
        let error = read_key_with(&path, || waits += 1).unwrap_err();
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert!(
            error.message.contains(&path.display().to_string()),
            "corrupt error must name the file: {}",
            error.message
        );
        assert!(
            error.message.contains("Move the file away"),
            "corrupt error must tell how to recover: {}",
            error.message
        );
        assert!(
            error.message.contains("移走"),
            "corrupt error must include Traditional Chinese: {}",
            error.message
        );
        assert_eq!(waits, 20);
        assert!(std::fs::remove_file(path).is_ok());
    }

    fn unique_dir(prefix: &str) -> std::path::PathBuf {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).expect("random directory suffix");
        let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{suffix}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temporary data directory");
        dir
    }

    fn tmp_leftovers(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("secret.key.") && name.ends_with(".tmp") {
                    found.push(entry.path());
                }
            }
        }
        found.sort();
        found
    }

    fn set_mtime_old(path: &std::path::Path) {
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open leftover for mtime")
            .set_modified(old)
            .expect("set leftover mtime");
    }

    #[test]
    fn whole_key_is_read_unchanged() {
        let dir = unique_dir("c5-whole");
        let path = dir.join("secret.key");
        std::fs::write(&path, [0x5au8; 32]).expect("write whole key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .expect("restrict fixture permissions");
        }
        let mut warnings = Vec::new();
        let first = load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect("load whole key");
        assert!(
            first.len() == 32 && first.iter().all(|&b| b == 0x5a),
            "whole key was not read unchanged"
        );
        let second = load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect("reload whole key");
        assert!(first == second, "whole key changed between reads");
        let stored = std::fs::read(&path).expect("read stored key");
        assert!(stored == first, "stored key changed on read");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!(
            tmp_leftovers(&dir).is_empty(),
            "leftover temporary file after read"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn whole_key_keeps_permission_warning() {
        use std::os::unix::fs::PermissionsExt;
        let dir = unique_dir("c5-perm");
        let path = dir.join("secret.key");
        std::fs::write(&path, [0x11u8; 32]).expect("write whole key");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("loosen permissions");
        let mut warnings = Vec::new();
        let loaded = load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect("load key with loose permissions");
        assert!(loaded.len() == 32, "whole key was not returned");
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("readable by group or others"),
            "permission warning changed: {:?}",
            warnings
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn concurrent_makers_agree_on_one_key() {
        let dir = unique_dir("c5-race");
        let mut handles = Vec::new();
        for _ in 0..8 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                let mut warnings = Vec::new();
                load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            }));
        }
        let mut keys = Vec::new();
        for handle in handles {
            let key = handle
                .join()
                .expect("worker panicked")
                .expect("maker failed");
            assert!(key.len() == 32, "maker returned a short key");
            keys.push(key);
        }
        for key in keys.iter().skip(1) {
            assert!(*key == keys[0], "concurrent makers disagreed");
        }
        let stored = std::fs::read(dir.join("secret.key")).expect("read stored key");
        assert!(stored == keys[0], "stored key differs from makers");
        assert!(
            tmp_leftovers(&dir).is_empty(),
            "leftover temporary file after concurrent creation"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn short_key_gives_new_error_and_is_unchanged() {
        let dir = unique_dir("c5-short");
        let path = dir.join("secret.key");
        std::fs::write(&path, [1u8, 2, 3]).expect("write short key");
        let mut warnings = Vec::new();
        let error = load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect_err("short key must be refused");
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert!(
            error.message.contains(&path.display().to_string()),
            "short-key error must name the file: {}",
            error.message
        );
        assert!(
            error.message.contains("Move the file away"),
            "short-key error must tell how to recover: {}",
            error.message
        );
        assert!(
            error.message.contains("移走") && error.message.contains("重新啟動"),
            "short-key error must include Traditional Chinese: {}",
            error.message
        );
        let kept = std::fs::read(&path).expect("read kept key");
        assert!(
            kept.len() == 3 && kept == [1u8, 2, 3],
            "short key was changed instead of refused"
        );
        assert!(
            tmp_leftovers(&dir).is_empty(),
            "leftover temporary file after refused short key"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn symlink_in_place_of_key_is_refused() {
        let dir = unique_dir("c5-link");
        let outside = unique_dir("c5-link-target");
        let target = outside.join("real.key");
        std::fs::write(&target, [0x33u8; 32]).expect("write target key");
        let path = dir.join("secret.key");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &path).expect("plant symlink");
        let mut warnings = Vec::new();
        let error = load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect_err("symlink must be refused");
        assert!(
            std::fs::symlink_metadata(&path)
                .expect("stat link")
                .is_symlink(),
            "symlink was replaced instead of refused"
        );
        let kept = std::fs::read(&target).expect("read target");
        assert!(kept.len() == 32, "symlink target was changed");
        assert!(
            !error.message.contains("32 bytes")
                || error.message.contains(&path.display().to_string()),
            "link refusal must not leak key bytes: {}",
            error.message
        );
        assert!(
            tmp_leftovers(&dir).is_empty(),
            "leftover temporary file after refused symlink"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
        std::fs::remove_dir_all(&outside).expect("cleanup");
    }

    #[test]
    fn no_leftover_tmp_after_success_and_failure() {
        let dir = unique_dir("c5-clean");
        let mut warnings = Vec::new();
        let created =
            load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned())).expect("create key");
        assert!(created.len() == 32, "created key is short");
        assert!(
            tmp_leftovers(&dir).is_empty(),
            "leftover temporary file after success"
        );
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("list dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            entries == ["secret.key"],
            "unexpected files after success: {entries:?}"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");

        let dir = unique_dir("c5-clean-fail");
        std::fs::write(dir.join("secret.key"), [9u8; 7]).expect("write short key");
        let mut warnings = Vec::new();
        load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect_err("short key must be refused");
        assert!(
            tmp_leftovers(&dir).is_empty(),
            "leftover temporary file after failure"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn old_leftover_is_removed() {
        let dir = unique_dir("c5-gc");
        let stale = dir.join("secret.key.0123456789abcdef.tmp");
        let fresh = dir.join("secret.key.fedcba9876543210.tmp");
        std::fs::write(&stale, [0u8; 32]).expect("write stale leftover");
        std::fs::write(&fresh, [0u8; 32]).expect("write fresh leftover");
        set_mtime_old(&stale);
        let mut warnings = Vec::new();
        let created = load_or_create_secret(&dir, &mut |s| warnings.push(s.to_owned()))
            .expect("create key with leftovers present");
        assert!(created.len() == 32, "created key is short");
        assert!(!stale.exists(), "old leftover was not removed");
        assert!(fresh.exists(), "fresh leftover must be kept");
        assert!(
            tmp_leftovers(&dir).iter().all(|p| p != &stale),
            "stale leftover still listed"
        );
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
