//! Trust roots for runtimes under the restricted token.
//!
//! The security packages in LSA (Schannel, NTLM, Kerberos, Negotiate) refuse a caller whose token
//! has restricting SIDs: `AcquireCredentialsHandle` returns `SEC_E_NO_CREDENTIALS` even when every
//! group of the user is in the restricting list, while an unrestricted low-integrity token with the
//! same job, desktop and environment succeeds. TLS done inside the process (rustls, OpenSSL) works
//! under the restricted token. So a runtime that would use Schannel for HTTPS cannot reach its
//! provider; one that lets the trust roots be named in its environment switches to its in-process
//! TLS stack.
//!
//! Each launch writes the signed-in user's trusted roots (the current-user `ROOT` store, which
//! includes the machine roots) as a PEM bundle into the agent's own space and names it in the
//! environment with the well-known variables (`CODEX_CA_CERTIFICATE`, `SSL_CERT_FILE`). The
//! bundle holds public certificates only. It is written to a fresh file with a random name and
//! renamed over the fixed name, so a link the agent left at that name is replaced, never followed.

use std::io::Write;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// The bundle's file name inside the space root.
pub const BUNDLE_FILE: &str = "tls-roots.pem";

/// The environment variables that name the bundle for the runtime.
pub const BUNDLE_ENV: [&str; 2] = ["CODEX_CA_CERTIFICATE", "SSL_CERT_FILE"];

/// Upper bound on certificates written (the store normally holds a few hundred).
const MAX_ROOTS: usize = 4096;

fn failure(reason: &str, en: &str, zh: &str) -> WeftonError {
    let mut error = WeftonError {
        code: ErrorCode::IoError,
        message: format!("{en} / {zh}"),
        details: Default::default(),
    };
    error.details.insert(
        "reason".into(),
        wefton_foundation::core_error::JsonValue::String(reason.into()),
    );
    error
}

/// The DER encodings of the current user's trusted root certificates.
#[allow(unsafe_code)]
pub fn trusted_roots() -> Result<Vec<Vec<u8>>, WeftonError> {
    use windows::Win32::Security::Cryptography::{
        CERT_CONTEXT, CertCloseStore, CertEnumCertificatesInStore, CertOpenSystemStoreW,
        X509_ASN_ENCODING,
    };
    use windows::core::w;
    let unreadable = || {
        failure(
            "tls_roots_unreadable",
            "the trusted root certificates could not be read",
            "無法讀取受信任的根憑證",
        )
    };
    // SAFETY: a valid constant store name; the handle is closed below exactly once.
    let store = unsafe { CertOpenSystemStoreW(None, w!("ROOT")) }.map_err(|_| unreadable())?;
    let mut out = Vec::new();
    let mut previous: *const CERT_CONTEXT = std::ptr::null();
    loop {
        // SAFETY: `previous` is null or the context this enumeration returned last; the call
        // frees it and returns the next one (or null at the end).
        let next = unsafe { CertEnumCertificatesInStore(store, Some(previous)) };
        if next.is_null() {
            break;
        }
        // SAFETY: a non-null context returned by the enumeration is valid until the next call.
        let context = unsafe { &*next };
        if context.dwCertEncodingType.0 & X509_ASN_ENCODING.0 != 0
            && !context.pbCertEncoded.is_null()
            && context.cbCertEncoded > 0
            && out.len() < MAX_ROOTS
        {
            // SAFETY: the encoded bytes live as long as the context.
            let der = unsafe {
                std::slice::from_raw_parts(context.pbCertEncoded, context.cbCertEncoded as usize)
            };
            out.push(der.to_vec());
        }
        previous = next;
    }
    // SAFETY: the store handle is open; the enumeration ended, so no context is held.
    let _ = unsafe { CertCloseStore(Some(store), 0) };
    if out.is_empty() {
        return Err(unreadable());
    }
    Ok(out)
}

/// PEM text for the given DER certificates.
pub fn pem_bundle(roots: &[Vec<u8>]) -> String {
    let mut text = String::new();
    for der in roots {
        text.push_str("-----BEGIN CERTIFICATE-----\n");
        let encoded = base64(der);
        for chunk in encoded.as_bytes().chunks(64) {
            text.push_str(std::str::from_utf8(chunk).unwrap_or_default());
            text.push('\n');
        }
        text.push_str("-----END CERTIFICATE-----\n");
    }
    text
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Writes the bundle into `space_root` (a folder the launch created and checked) and returns its
/// path. A fresh randomly named file is created (never opening an existing one) and renamed over
/// [`BUNDLE_FILE`], which replaces whatever entry the agent left at that name.
pub fn write_bundle(space_root: &Path) -> Result<PathBuf, WeftonError> {
    let failed = || {
        failure(
            "tls_roots_write_failed",
            "the trusted root bundle could not be written into the agent space",
            "無法將受信任根憑證寫入代理空間",
        )
    };
    let text = pem_bundle(&trusted_roots()?);
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| failed())?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let temp = space_root.join(format!(".{BUNDLE_FILE}.{suffix}.tmp"));
    let target = space_root.join(BUNDLE_FILE);
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, &target)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(failed());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn pem_wraps_at_64_columns_with_markers() {
        let pem = pem_bundle(&[vec![0u8; 100]]);
        let lines: Vec<&str> = pem.lines().collect();
        assert_eq!(lines.first(), Some(&"-----BEGIN CERTIFICATE-----"));
        assert_eq!(lines.last(), Some(&"-----END CERTIFICATE-----"));
        assert!(lines[1..lines.len() - 1].iter().all(|l| l.len() <= 64));
    }

    #[test]
    fn the_user_root_store_is_read_and_written_as_a_bundle() {
        let roots = trusted_roots().expect("the current user has trusted roots");
        assert!(!roots.is_empty());
        let dir = std::env::temp_dir().join(format!("wefton-tls-roots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = write_bundle(&dir).unwrap();
        let second = write_bundle(&dir).unwrap();
        assert_eq!(first, second);
        let text = std::fs::read_to_string(&second).unwrap();
        assert_eq!(text.matches("BEGIN CERTIFICATE").count(), roots.len());
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
