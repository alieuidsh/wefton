pub const REAL_ISO_FAKE_SOURCE: &str = r##"
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
fn extract_id(line: &str) -> i64 {
    let Some(rest) = line.split("\"id\":").nth(1) else { return 0 };
    let text: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    text.parse().unwrap_or(0)
}
fn extract_command(line: &str) -> Vec<String> {
    let Some(start) = line.find("\"command\":[").map(|i| i + 11) else { return Vec::new() };
    let mut out = Vec::new();
    let mut chars = line[start..].chars().peekable();
    while let Some(c) = chars.next() {
        if c == ']' { break }
        if c != '"' { continue }
        let mut value = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => value.push('\n'),
                    Some('r') => value.push('\r'),
                    Some('t') => value.push('\t'),
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) { value.push(ch) }
                    }
                    Some(other) => value.push(other),
                    None => break,
                },
                other => value.push(other),
            }
        }
        out.push(value);
    }
    out
}
fn main() {
    let argv0 = std::env::args().next().unwrap_or_default();
    if argv0.contains("code-mode-host") {
        println!("Usage: codex-code-mode-host [OPTIONS]");
        return;
    }
    let stdin = std::io::stdin();
    let mut lines = BufReader::new(stdin.lock()).lines();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    while let Some(Ok(line)) = lines.next() {
        if line.contains("\"method\":\"initialize\"") {
            let _ = writeln!(out, "{{\"id\":{},\"result\":{{}}}}", extract_id(&line));
            let _ = out.flush();
        } else if line.contains("\"method\":\"command/exec\"") {
            let command = extract_command(&line);
            let code = if command.is_empty() { 127 } else {
                Command::new(&command[0]).args(&command[1..]).stdin(Stdio::null()).status().map(|s| s.code().unwrap_or(1)).unwrap_or(1)
            };
            let _ = writeln!(out, "{{\"id\":{},\"result\":{{\"exitCode\":{}}}}}", extract_id(&line), code);
            let _ = out.flush();
        }
    }
}
"##;

#[cfg(target_os = "linux")]
pub struct RealIsoFixture {
    pub install: std::path::PathBuf,
    pub identity: wefton_transports::session_rpc::ReviewedCodexIdentity,
    pub synthetic: bool,
}

#[cfg(target_os = "linux")]
pub fn real_iso_fixture(env_var: &str, layout: &str) -> RealIsoFixture {
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};
    use wefton_transports::session_rpc::reviewed_codex_identity;
    if let Some(path) = std::env::var_os(env_var) {
        let install = PathBuf::from(&path);
        assert!(
            install.is_dir(),
            "{env_var}={} does not exist: stage the pinned Codex install there, or unset {env_var} to build the synthetic fixture in a temp dir",
            install.display()
        );
        return RealIsoFixture {
            install: fs::canonicalize(&install).unwrap_or_else(|error| {
                panic!(
                    "{env_var}={} cannot be canonicalized: {error}",
                    install.display()
                )
            }),
            identity: reviewed_codex_identity(),
            synthetic: false,
        };
    }
    let root =
        std::env::temp_dir().join(format!("wefton-real-iso-{layout}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let staging = root.join("staging");
    fs::create_dir_all(&staging).unwrap();
    let source = staging.join("fake-codex.rs");
    fs::write(&source, REAL_ISO_FAKE_SOURCE).unwrap();
    let built = staging.join("fake-codex");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let status = Command::new(&rustc)
        .arg(&source)
        .arg("-o")
        .arg(&built)
        .status()
        .unwrap_or_else(|error| {
            panic!("cannot run {rustc} to build the real_iso fixture: {error}")
        });
    assert!(
        status.success(),
        "building the real_iso fixture with {rustc} failed"
    );
    let executable = |relative: &str| -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(&built, &path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let script = |relative: &str, body: &str| -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let host_bwrap = |relative: &str| -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy("/usr/bin/bwrap", &path).unwrap_or_else(|error| {
            panic!("real_iso fixture needs /usr/bin/bwrap on this host: {error}")
        });
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let (codex, companion, bundle_bwrap, rg) = if layout == "r11" {
        fs::create_dir_all(root.join("npm")).unwrap();
        fs::write(root.join("npm/codex-package.json"), "{}").unwrap();
        (
            executable("codex"),
            executable("codex-code-mode-host"),
            host_bwrap("npm/codex-resources/bwrap"),
            script("npm/codex-path/rg", "#!/bin/sh\necho 'ripgrep 14.1.1'\n"),
        )
    } else {
        fs::write(root.join("codex-package.json"), "{}").unwrap();
        (
            executable("bin/codex"),
            executable("bin/codex-code-mode-host"),
            host_bwrap("codex-resources/bwrap"),
            script("codex-path/rg", "#!/bin/sh\necho 'ripgrep 14.1.1'\n"),
        )
    };
    if layout == "r11" {
        executable("npm/bin/codex");
        executable("npm/bin/codex-code-mode-host");
    }
    let mut identity = reviewed_codex_identity();
    identity.binary_hash =
        Box::leak(super::sha256_hex(&fs::read(&codex).unwrap()).into_boxed_str());
    identity.linux_code_mode_host_hash =
        Box::leak(super::sha256_hex(&fs::read(&companion).unwrap()).into_boxed_str());
    identity.linux_bwrap_hash =
        Box::leak(super::sha256_hex(&fs::read(&bundle_bwrap).unwrap()).into_boxed_str());
    identity.linux_rg_hash = Box::leak(super::sha256_hex(&fs::read(&rg).unwrap()).into_boxed_str());
    RealIsoFixture {
        install: fs::canonicalize(&root).unwrap(),
        identity,
        synthetic: true,
    }
}
