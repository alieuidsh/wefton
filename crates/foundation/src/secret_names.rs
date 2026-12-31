//! File names that hold secrets: the one exclusion list every index uses.
//!
//! The code map and the document library skip the same names: one
//! list here, matched by one function, so the two can never drift apart.

/// Default secret-shaped filename globs (user-extendable table).
/// `id_*` means only private SSH key names, as in the sandbox scanner.
pub const DEFAULT_SECRET_PATTERNS: &[&str] = &[
    "*.pem",
    "*.key",
    "id_rsa*",
    "id_ed25519*",
    "id_ecdsa*",
    "id_dsa*",
    ".env*",
    "*.pfx",
    "*credentials*",
    "*.kdbx",
];

/// Whether the `/`-separated relative `path` names a file that holds
/// secrets: the lowercased basename or path matched against
/// [`DEFAULT_SECRET_PATTERNS`] with the code map's glob meaning (`*`
/// crosses folders, `**/` carries every pattern). Backslashes count as
/// separators, so Windows spellings match too.
#[must_use]
pub fn is_secret_name(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    if lower.ends_with(".pub") {
        return false;
    }
    // `*.pem`, `*.key`, `*.pfx`, `*.kdbx`: the `*` crosses folders, so any
    // path ending in the suffix matches.
    if [".pem", ".key", ".pfx", ".kdbx"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
    {
        return true;
    }
    // `*credentials*`: stars on both sides match every path holding it.
    if lower.contains("credentials") {
        return true;
    }
    // Match the private-key and environment prefixes in the shared list.
    lower.split('/').any(|segment| {
        DEFAULT_SECRET_PATTERNS.iter().any(|pattern| {
            pattern
                .strip_suffix('*')
                .is_some_and(|prefix| !prefix.starts_with('*') && segment.starts_with(prefix))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::is_secret_name;

    #[test]
    fn secret_names_match_by_stem_suffix_or_word() {
        for path in [
            ".env",
            ".env.local",
            "sub/.env.production",
            "id_rsa",
            "sub/id_ed25519",
            "key.pem",
            "sub/key.PEM",
            "a/b/server.key",
            "cert.pfx",
            "vault.kdbx",
            "my-credentials.json",
            "a/credentials/b",
            "CREDENTIALS",
        ] {
            assert!(is_secret_name(path), "{path}");
        }
        for path in [
            "env.txt",
            "a.envx",
            ".en",
            "id",
            "xid",
            "sub/valid.pem.txt",
            "pem",
            "notes.md",
            "src/main.rs",
        ] {
            assert!(!is_secret_name(path), "{path}");
        }
        assert!(is_secret_name("sub\\windows\\id_rsa"));
    }
}
