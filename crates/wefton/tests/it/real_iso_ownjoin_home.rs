//! Model discovery runs the vendor program on the host
//! with a throw-away home through the real capture path.
//!
//! The setup/setup-fetch/login legs run in the firstday vendor walks
//! (admitted stand-ins, fixture home, snapshot before and after);
//! the login/logout/usage/models/doctor/status legs run in the
//! firstday class tests (admitted stand-ins, asserted spawns, strict
//! home); the turn legs run in the isolation-backends authorization
//! tests (real authorized turn env and mounts, marker stand-in under
//! real bubblewrap). This file drives real model-discovery spawns:
//! every fake vendor writes a marker into `$HOME/<its default
//! folder>` when its sign-in variable is not honoured (agy: always,
//! like the real 1.5.30) plus what no variable moves (Grok's
//! `runtime/`, Copilot's package cache), so a leaked person's HOME
//! turns red here.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use wefton_contracts::child_env::ChildEnvironment;

fn sha256_hex(bytes: &[u8]) -> String {
    wefton_foundation::sha256_hex::sha256_hex(bytes)
}

/// Listing with sizes and hashes of every file below `home`.
fn snapshot_home(home: &Path) -> BTreeMap<String, (u64, String)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![home.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            seen += 1;
            assert!(seen <= 512, "fixture home too large to snapshot");
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let rel = path
                    .strip_prefix(home)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let bytes = fs::read(&path).unwrap_or_default();
                assert!(bytes.len() <= (1 << 20), "fixture file too large: {rel}");
                out.insert(rel, (bytes.len() as u64, sha256_hex(&bytes)));
            }
        }
    }
    out
}

/// The person's own vendor folders with decoy sign-ins: writable, so a
/// rewrite (the setup bug rewrote the agy token) changes the snapshot.
fn plant_person_vendor_home(home: &Path) {
    for (rel, body) in [
        (".codex/auth.json", "PERSON-CODEX-DO-NOT-TOUCH"),
        (".config/muse/auth.json", "PERSON-MUSE-DO-NOT-TOUCH"),
        (".grok/auth.json", "PERSON-GROK-DO-NOT-TOUCH"),
        (".copilot/config.json", "PERSON-COPILOT-DO-NOT-TOUCH"),
        (
            ".gemini/antigravity-cli/antigravity-oauth-token-unified",
            "PERSON-AGY-DO-NOT-TOUCH",
        ),
    ] {
        let path = home.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
    }
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fake vendor program: logs what it saw, leaves a marker below
/// `$HOME` when its sign-in variable is not honoured (agy: always),
/// plus what no variable moves (Grok's `runtime/`, Copilot's package
/// cache, like the real programs), then answers a models list. `var`
/// is `None` for agy.
fn marker_models_fake(path: &Path, log: &Path, var: Option<&str>, folder: &str) {
    let check = match var {
        Some(name) => format!("if [ -z \"${name}\" ]; then need_marker=1; else need_marker=0; fi"),
        None => "need_marker=1".to_owned(),
    };
    // Complete unpacks, like a real first start (Grok's own
    // SHA256SUMS, Copilot's `.extraction-complete`): a partial one
    // would fail the prepare.
    let always = match folder {
        ".grok" => {
            r#"(umask 077; mkdir -p "$HOME/.grok/runtime/standin-hash" && printf standin-marker > "$HOME/.grok/runtime/standin-hash/standin-marker" && printf 'ddf5e2448841b9e4f201b19d57fbfe56a3de9f4f863a6e9e552db51eacb215ea  standin-marker\n' > "$HOME/.grok/runtime/standin-hash/SHA256SUMS")"#
        }
        ".copilot" => {
            r#"cache="${XDG_CACHE_HOME:-$HOME/.cache}"; (umask 077; mkdir -p "$cache/copilot/pkg" && printf standin-marker > "$cache/copilot/pkg/standin-marker" && printf standin-extracted > "$cache/copilot/pkg/.extraction-complete")"#
        }
        ".config/muse" => {
            r#"if [ -z "$XDG_DATA_HOME" ]; then (umask 077; mkdir -p "$HOME/.local/share/muse" && printf standin-marker > "$HOME/.local/share/muse/standin-marker"); fi"#
        }
        _ => "true",
    };
    write_executable(
        path,
        &format!(
            r#"{{ echo "HOME=$HOME"; echo "BROWSER=${{BROWSER-unset}}"; echo "CODEX_HOME=${{CODEX_HOME-unset}}"; echo "XDG_CONFIG_HOME=${{XDG_CONFIG_HOME-unset}}"; echo "XDG_DATA_HOME=${{XDG_DATA_HOME-unset}}"; echo "XDG_CACHE_HOME=${{XDG_CACHE_HOME-unset}}"; echo "XDG_STATE_HOME=${{XDG_STATE_HOME-unset}}"; echo "GROK_HOME=${{GROK_HOME-unset}}"; echo "COPILOT_HOME=${{COPILOT_HOME-unset}}"; echo "GEMINI_HOME=${{GEMINI_HOME-unset}}"; }} > "{log}"
{check}
if [ "$need_marker" = 1 ]; then (umask 077; mkdir -p "$HOME/{folder}" && printf standin-marker > "$HOME/{folder}/standin-marker"); fi
{always}
printf '%s' '{{"models":[{{"slug":"fake-one","display_name":"Fake One"}}]}}'"#,
            log = log.display(),
        ),
    );
}

/// Real discovery spawns through the product capture path: the vendor
/// program sees a throw-away home and no vendor variable, and the
/// person's home stays byte-identical.
struct RealCapture;

impl wefton_models::models_sync_exec::DiscoveryCapture for RealCapture {
    fn capture(
        &self,
        request: &wefton_models::models_sync_exec::DiscoveryCaptureRequest<'_>,
    ) -> Result<
        wefton_models::models_sync_exec::DiscoveryCaptureOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_models::models_sync_exec::DiscoveryCaptureOutcome;
        let mut command = wefton_testkit::command_from(request.command);
        command
            .args(request.argv)
            .current_dir(request.cwd)
            .env_clear()
            .envs(request.exact_env.iter())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output =
            command
                .output()
                .map_err(|error| wefton_foundation::core_error::WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::IoError,
                    message: format!("stand-in spawn failed: {error}"),
                    details: Default::default(),
                })?;
        Ok(DiscoveryCaptureOutcome::Exited {
            exit_code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr_tail: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

#[test]
fn real_iso_ownjoin_home_discovery_leaves_person_home_clean() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    let bin = temp.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&bin).unwrap();
    plant_person_vendor_home(&home);
    let before = snapshot_home(&home);

    let process = std::sync::Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    // The parent carries the person's HOME and vendor folders, like the
    // daemon's environment: none of it may reach the vendor program.
    let mut parent = ChildEnvironment::new();
    parent.insert("HOME".into(), home.to_string_lossy().into_owned());
    parent.insert("PATH".into(), "/usr/bin:/bin".into());
    parent.insert(
        "CODEX_HOME".into(),
        home.join(".codex").to_string_lossy().into_owned(),
    );
    parent.insert(
        "XDG_CONFIG_HOME".into(),
        home.join(".config").to_string_lossy().into_owned(),
    );
    parent.insert(
        "XDG_DATA_HOME".into(),
        home.join(".local/share").to_string_lossy().into_owned(),
    );
    parent.insert(
        "GROK_HOME".into(),
        home.join(".grok").to_string_lossy().into_owned(),
    );
    parent.insert(
        "COPILOT_HOME".into(),
        home.join(".copilot").to_string_lossy().into_owned(),
    );
    parent.insert(
        "GEMINI_HOME".into(),
        home.join(".gemini/antigravity-cli")
            .to_string_lossy()
            .into_owned(),
    );

    for (runtime, program, argv) in [
        ("openai.codex", "codex", vec!["models".to_owned()]),
        (
            "meta.muse",
            "muse",
            vec!["exec".to_owned(), "--list-models".to_owned()],
        ),
        ("xai.grok", "grok", vec!["models".to_owned()]),
        ("github.copilot", "copilot", vec!["models".to_owned()]),
        ("google.agy", "antigravity", vec!["models".to_owned()]),
        ("google.agy", "antigravity", vec!["--help".to_owned()]),
    ] {
        let var = match runtime {
            "openai.codex" => Some("CODEX_HOME"),
            "meta.muse" => Some("XDG_CONFIG_HOME"),
            "xai.grok" => Some("GROK_HOME"),
            "github.copilot" => Some("COPILOT_HOME"),
            _ => None,
        };
        let folder = match runtime {
            "openai.codex" => ".codex",
            "meta.muse" => ".config/muse",
            "xai.grok" => ".grok",
            "github.copilot" => ".copilot",
            _ => ".gemini/antigravity-cli",
        };
        let log = temp.path().join(format!(
            "{program}-{}.env.log",
            argv.join("-").replace(' ', "_")
        ));
        marker_models_fake(&bin.join(program), &log, var, folder);
        let executor = wefton_models::models_sync_exec::DiscoveryExecutor {
            clock: std::sync::Arc::new(wefton_process::clock::NativeClock),
            process: process.clone(),
            capture: std::sync::Arc::new(RealCapture),
            environment: parent.clone(),
            cwd: data.clone(),
            data_dir: data.clone(),
            acp_session: None,
        };
        let out = wefton_models::models_sync_exec::execute(
            &executor,
            runtime,
            &bin.join(program).to_string_lossy(),
            &argv,
            Duration::from_secs(10),
        )
        .unwrap();
        assert!(out.contains("fake-one"), "{runtime} {argv:?}: {out}");
        let seen = fs::read_to_string(&log).unwrap();
        assert!(
            !seen.contains(&home.to_string_lossy().into_owned()),
            "{runtime} {argv:?} saw the person's home: {seen}"
        );
        // The same table as every host start: HOME and the XDG bases
        // below the throw-away home, the vendor's folder variables
        // gone, no browser of its own.
        let home_line = seen
            .lines()
            .find_map(|line| line.strip_prefix("HOME="))
            .unwrap();
        assert!(
            Path::new(home_line).starts_with(data.join("tmp")),
            "{runtime} {argv:?}: HOME is no throwaway: {seen}"
        );
        for (name, below) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            assert!(
                seen.contains(&format!(
                    "{name}={}",
                    Path::new(home_line).join(below).display()
                )),
                "{runtime} {argv:?}: {name} is not below the throwaway home: {seen}"
            );
        }
        for name in ["CODEX_HOME", "GROK_HOME", "COPILOT_HOME", "GEMINI_HOME"] {
            assert!(
                seen.contains(&format!("{name}=unset")),
                "{runtime} {argv:?} saw {name}: {seen}"
            );
        }
        assert!(
            seen.contains("BROWSER=/bin/true"),
            "{runtime} {argv:?} keeps a browser: {seen}"
        );
        assert_eq!(
            snapshot_home(&home),
            before,
            "{runtime} {argv:?} changed the person's home"
        );
    }
    // No throw-away home is left behind.
    let tmp = data.join("tmp");
    if tmp.is_dir() {
        assert!(
            fs::read_dir(&tmp).unwrap().next().is_none(),
            "throwaway homes left behind"
        );
    }
}
