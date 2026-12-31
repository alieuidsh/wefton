//! The one host-start environment, exercised against the
//! disk (throw-away homes, the agy link) and against the workspace
//! sources (a new `Command` start of a vendor program that does not go
//! through it fails here). These tests touch the filesystem, so they
//! live here: the ports layer they serve must stay pure.

use std::path::{Path, PathBuf};
use wefton_execution_ports::person_login::{
    HARMLESS_BROWSER, THROWAWAY_REMOVE, VENDOR_HOST_REMOVE, VendorHomeNeed, prepare_vendor_host_env,
};

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "wefton-person-login-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn vendor_host_throwaway_is_an_empty_private_home() {
    let data = Scratch::new("throwaway");
    for runtime in [
        "openai.codex",
        "meta.muse",
        "xai.grok",
        "github.copilot",
        "google.agy",
        "pi.pi",
        "made.up",
    ] {
        let prepared =
            prepare_vendor_host_env(runtime, &data.path, VendorHomeNeed::Throwaway).unwrap();
        let home = PathBuf::from(prepared.env.get("HOME").expect("HOME is set"));
        assert!(home.starts_with(data.path.join("tmp")));
        assert!(home.is_dir());
        assert!(std::fs::read_dir(&home).unwrap().next().is_none());
        // The throw-away start uses the same table: HOME, the XDG
        // bases below it, no browser of its own.
        assert_eq!(
            prepared.env.get("XDG_CONFIG_HOME").map(PathBuf::from),
            Some(home.join(".config")),
            "{runtime}"
        );
        assert_eq!(
            prepared.env.get("XDG_DATA_HOME").map(PathBuf::from),
            Some(home.join(".local/share")),
            "{runtime}"
        );
        assert_eq!(
            prepared.env.get("XDG_CACHE_HOME").map(PathBuf::from),
            Some(home.join(".cache")),
            "{runtime}"
        );
        assert_eq!(
            prepared.env.get("XDG_STATE_HOME").map(PathBuf::from),
            Some(home.join(".local/state")),
            "{runtime}"
        );
        assert_eq!(
            prepared.env.get("BROWSER").map(String::as_str),
            Some(HARMLESS_BROWSER),
            "{runtime}"
        );
        assert_eq!(prepared.env.len(), 6, "{runtime}");
        for name in THROWAWAY_REMOVE {
            assert!(prepared.remove.iter().any(|key| key == name));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(home.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
        let kept = home.to_path_buf();
        drop(prepared);
        assert!(!kept.exists(), "throwaway home is removed on drop");
    }
}

/// One rule for all five: every own-sign-in start runs with a home
/// of wefton's own, the XDG bases below it, the vendor's own store
/// variable as before (an earlier build's sign-in stays valid), no
/// browser of its own, and none of the person's folder variables.
#[test]
fn vendor_host_own_sign_in_gives_every_vendor_its_home() {
    let data = Scratch::new("own");
    for (runtime, var) in [
        ("openai.codex", "CODEX_HOME"),
        ("meta.muse", "XDG_CONFIG_HOME"),
        ("xai.grok", "GROK_HOME"),
        ("github.copilot", "COPILOT_HOME"),
        ("google.agy", "HOME"),
    ] {
        if runtime == "google.agy" && cfg!(not(unix)) {
            continue;
        }
        let prepared =
            prepare_vendor_host_env(runtime, &data.path, VendorHomeNeed::OwnSignIn).unwrap();
        let store = data
            .path
            .join("logins")
            .join(wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime));
        let home = store.join("home");
        assert_eq!(
            prepared.env.get("HOME").map(PathBuf::from),
            Some(home.clone()),
            "{runtime}"
        );
        assert!(home.is_dir(), "{runtime}");
        // The vendor's own variable still names the store itself, as
        // an earlier build wrote it: no new sign-in is needed.
        if runtime == "meta.muse" {
            assert_eq!(
                prepared.env.get("XDG_CONFIG_HOME").map(PathBuf::from),
                Some(store.clone()),
                "{runtime}"
            );
            assert_eq!(
                prepared.env.get("XDG_DATA_HOME").map(PathBuf::from),
                Some(store.clone()),
                "{runtime}"
            );
        } else if runtime != "google.agy" {
            assert_eq!(
                prepared.env.get(var).map(PathBuf::from),
                Some(store.clone()),
                "{runtime}"
            );
            assert_eq!(
                prepared.env.get("XDG_CONFIG_HOME").map(PathBuf::from),
                Some(home.join(".config")),
                "{runtime}"
            );
            assert_eq!(
                prepared.env.get("XDG_DATA_HOME").map(PathBuf::from),
                Some(home.join(".local/share")),
                "{runtime}"
            );
        }
        assert_eq!(
            prepared.env.get("XDG_CACHE_HOME").map(PathBuf::from),
            Some(home.join(".cache")),
            "{runtime}"
        );
        assert_eq!(
            prepared.env.get("XDG_STATE_HOME").map(PathBuf::from),
            Some(home.join(".local/state")),
            "{runtime}"
        );
        assert_eq!(
            prepared.env.get("BROWSER").map(String::as_str),
            Some(HARMLESS_BROWSER),
            "{runtime}"
        );
        let remove: Vec<&str> = prepared.remove.iter().map(String::as_str).collect();
        assert_eq!(remove, VENDOR_HOST_REMOVE, "{runtime}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                home.metadata().unwrap().permissions().mode() & 0o777,
                0o700,
                "{runtime}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn vendor_host_own_sign_in_gives_agy_its_home_with_the_link() {
    let data = Scratch::new("agy");
    let prepared =
        prepare_vendor_host_env("google.agy", &data.path, VendorHomeNeed::OwnSignIn).unwrap();
    let home = data.path.join("logins/google.agy/home");
    assert_eq!(
        prepared.env.get("HOME").map(PathBuf::from),
        Some(home.clone())
    );
    let link = home.join(".gemini/antigravity-cli");
    assert_eq!(std::fs::read_link(&link).unwrap(), PathBuf::from("../.."));
    assert_eq!(
        link.canonicalize().unwrap(),
        data.path.join("logins/google.agy")
    );
    // A foreign link in that place is refused, not used.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("/tmp", &link).unwrap();
    assert!(prepare_vendor_host_env("google.agy", &data.path, VendorHomeNeed::OwnSignIn).is_err());
}

/// Point 2 tripwire: every host-side (unsandboxed) start of a vendor
/// program goes through [`prepare_vendor_host_env`]. A new `Command`
/// start that sets a vendor folder variable by hand fails here and
/// names its file and line.
#[test]
fn host_vendor_starts_go_through_the_one_function() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(
        root.join("Cargo.toml").is_file() && root.join("crates").is_dir(),
        "workspace root not found above {}",
        env!("CARGO_MANIFEST_DIR")
    );
    // The known builders route through the one function; if one is
    // ever unwired, its file names itself here.
    for rel in [
        "crates/wefton/src/login_command.rs",
        "crates/isolation-backends/src/codex_renew.rs",
        "crates/models/src/models_sync_exec.rs",
    ] {
        let src = std::fs::read_to_string(root.join(rel)).unwrap();
        assert!(
            src.contains("prepare_vendor_host_env"),
            "{rel} starts a vendor program on the host but no longer \
             goes through prepare_vendor_host_env"
        );
    }
    // No other product file sets a vendor folder variable on a
    // `Command` by hand. Test code is skipped: fixtures set these
    // for stand-ins on purpose.
    let markers = [
        ".env(\"CODEX_HOME\"",
        ".env(\"GROK_HOME\"",
        ".env(\"COPILOT_HOME\"",
        ".env(\"GEMINI_HOME\"",
        ".env(\"AGY_CLI_FORCE_FILE_TOKEN_STORAGE\"",
        ".env(\"CURSOR_CONFIG_DIR\"",
    ];
    let mut bad = Vec::new();
    let mut files = 0;
    visit_product_sources(&root.join("crates"), &mut |path| {
        files += 1;
        let bytes = std::fs::read(path).unwrap();
        assert!(
            bytes.len() <= 4 << 20,
            "{} is too large to scan",
            path.display()
        );
        let text = String::from_utf8_lossy(&bytes);
        let clean = blank_strings_and_comments(&text);
        let skipped = test_module_lines(&clean);
        // Markers match on the original lines (blanking erases string
        // contents); only the test-module ranges come from the cleaned
        // text. Both keep newlines, so line numbers agree.
        for (number, line) in text.lines().enumerate() {
            if skipped.contains(&(number + 1)) {
                continue;
            }
            if markers.iter().any(|marker| line.contains(marker))
                && !path.ends_with("crates/execution-ports/src/person_login.rs")
            {
                bad.push(format!(
                    "{}:{}: {}",
                    path.strip_prefix(&root).unwrap().display(),
                    number + 1,
                    line.trim()
                ));
            }
        }
    });
    assert!(files > 100, "source walk found only {files} files");
    assert!(
        bad.is_empty(),
        "new host-side vendor start(s) that do not go through \
         prepare_vendor_host_env:\n{}",
        bad.join("\n")
    );
}

fn visit_product_sources(dir: &Path, visit: &mut impl FnMut(&Path)) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "target" || name.starts_with('.') {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if name == "tests" {
                continue;
            }
            visit_product_sources(&path, visit);
        } else if kind.is_file()
            && name.ends_with(".rs")
            && !name.ends_with("_tests.rs")
            && !name.ends_with("_test.rs")
        {
            visit(&path);
        }
    }
}

/// Blanks strings, chars and comments, keeping newlines so line
/// numbers survive.
fn blank_strings_and_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let blank = |out: &mut Vec<u8>, byte: u8| {
        out.push(if byte == b'\n' { b'\n' } else { b' ' });
    };
    while index < bytes.len() {
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied().unwrap_or(0);
        if byte == b'/' && next == b'/' {
            blank(&mut out, byte);
            blank(&mut out, next);
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                blank(&mut out, bytes[index]);
                index += 1;
            }
        } else if byte == b'/' && next == b'*' {
            blank(&mut out, byte);
            blank(&mut out, next);
            index += 2;
            let mut depth = 1;
            while index < bytes.len() && depth > 0 {
                let here = bytes[index];
                let after = bytes.get(index + 1).copied().unwrap_or(0);
                if here == b'/' && after == b'*' {
                    depth += 1;
                    blank(&mut out, here);
                    blank(&mut out, after);
                    index += 2;
                } else if here == b'*' && after == b'/' {
                    depth -= 1;
                    blank(&mut out, here);
                    blank(&mut out, after);
                    index += 2;
                } else {
                    blank(&mut out, here);
                    index += 1;
                }
            }
        } else if byte == b'"' {
            blank(&mut out, byte);
            index += 1;
            while index < bytes.len() {
                let here = bytes[index];
                blank(&mut out, here);
                index += 1;
                if here == b'\\' && index < bytes.len() {
                    blank(&mut out, bytes[index]);
                    index += 1;
                } else if here == b'"' || here == b'\n' {
                    break;
                }
            }
        } else if byte == b'\'' && looks_like_char(bytes, index) {
            blank(&mut out, byte);
            index += 1;
            while index < bytes.len() {
                let here = bytes[index];
                blank(&mut out, here);
                index += 1;
                if here == b'\\' && index < bytes.len() {
                    blank(&mut out, bytes[index]);
                    index += 1;
                } else if here == b'\'' {
                    break;
                }
            }
        } else if byte == b'r'
            && matches!(next, b'"' | b'#')
            && let Some(end) = raw_string_end(bytes, index)
        {
            for byte in &bytes[index..end] {
                blank(&mut out, *byte);
            }
            index = end;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn looks_like_char(bytes: &[u8], index: usize) -> bool {
    // A lifetime (`'a`, `'static`) is not a char literal.
    let Some(after) = bytes.get(index + 1) else {
        return false;
    };
    if after.is_ascii_alphabetic() || *after == b'_' {
        let mut end = index + 1;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        return bytes.get(end) == Some(&b'\'') && end == index + 2;
    }
    true
}

fn raw_string_end(bytes: &[u8], index: usize) -> Option<usize> {
    let mut hashes = 0;
    let mut cursor = index + 1;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    cursor += 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes[cursor + 1..]
                .iter()
                .take(hashes)
                .all(|byte| *byte == b'#')
            && bytes.get(cursor + 1 + hashes) != Some(&b'#')
            && bytes.get(cursor + 1 + hashes) != Some(&b'"')
        {
            return Some(cursor + 1 + hashes);
        }
        cursor += 1;
    }
    None
}

/// Whether a cleaned line opens test-only code: `#[cfg(test)]`,
/// `#[cfg(all(test, ...))]` and the like. Runs on blanked text, so a
/// `"test-runtime"` feature string (product code!) is already spaces
/// and never matches; only a bare `test` predicate does.
fn is_cfg_test(line: &str) -> bool {
    let Some(start) = line.find("#[cfg(") else {
        return false;
    };
    let rest = &line[start + "#[cfg(".len()..];
    let bytes = rest.as_bytes();
    let mut at = 0;
    while let Some(found) = rest[at..].find("test") {
        let index = at + found;
        let before = index.checked_sub(1).map(|pos| bytes[pos]).unwrap_or(b'(');
        let after = bytes.get(index + 4).copied().unwrap_or(b')');
        let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
        if !word(before) && !word(after) {
            return true;
        }
        at = index + 4;
    }
    false
}

fn line_is_test_mod(line: &str) -> bool {
    if !is_cfg_test(line) {
        return false;
    }
    line.find(']')
        .is_some_and(|end| line[end..].contains("mod "))
}

/// Line numbers inside `#[cfg(test)] mod ... { ... }` blocks.
fn test_module_lines(clean: &str) -> std::collections::BTreeSet<usize> {
    let mut skipped = std::collections::BTreeSet::new();
    let lines: Vec<&str> = clean.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if is_cfg_test(line) {
            let mut cursor = index;
            if !line_is_test_mod(line) {
                cursor = index + 1;
                while cursor < lines.len() && lines[cursor].trim().is_empty() {
                    cursor += 1;
                }
            }
            if cursor < lines.len()
                && (lines[cursor].trim_start().starts_with("mod ")
                    || line_is_test_mod(lines[cursor]))
            {
                let mut depth = 0;
                let mut started = false;
                let mut end = cursor;
                while end < lines.len() {
                    for byte in lines[end].bytes() {
                        if byte == b'{' {
                            depth += 1;
                            started = true;
                        } else if byte == b'}' {
                            depth -= 1;
                        }
                    }
                    if started && depth == 0 {
                        break;
                    }
                    end += 1;
                }
                for number in index + 1..=end.min(lines.len() - 1) + 1 {
                    skipped.insert(number);
                }
                index = end + 1;
                continue;
            }
        }
        index += 1;
    }
    skipped
}
