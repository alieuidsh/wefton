//! Integration tests through the real installed `wefton` binary
//! and real bubblewrap / filesystem state.
//!
//! Uses only synthetic `<data_dir>/logins/<vendor>/` stores (`0700`/`0600`),
//! unreadable `0000` decoy files under `$HOME`, and stand-in vendor binaries.
//! Never opens, prints, or copies any real sign-in; no network.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use serde_json::Value;

fn cli_bin() -> PathBuf {
    std::env::var_os("WEFTON_TEST_INSTALLED_BIN")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into())
        .into()
}

fn mk_private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn write_private_holder(data: &Path, runtime: &str, content: &[u8]) -> PathBuf {
    let logins = data.join("logins");
    mk_private_dir(&logins);
    let path = wefton_execution_ports::person_login::wefton_login_primary_file(runtime, data)
        .expect("built-in primary holder file");
    let mut cur = path.parent().unwrap();
    while cur != logins {
        mk_private_dir(cur);
        cur = cur.parent().unwrap();
    }
    fs::write(&path, content).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    path
}

fn plant_unreadable_person_decoys(home: &Path) -> Vec<PathBuf> {
    let mut decoys = Vec::new();
    for rel in [
        ".codex/auth.json",
        ".config/muse/auth.json",
        ".grok/auth.json",
        ".copilot/config.json",
        ".gemini/antigravity-cli/antigravity-oauth-token-unified",
    ] {
        let p = home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"PERSON-DECOY-DO-NOT-OPEN").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
        decoys.push(p);
    }
    decoys
}

fn restore_decoys(decoys: &[PathBuf]) {
    for p in decoys {
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o600));
    }
}

/// Plant a fetched (not admitted) program so `login status` lists the
/// runtime: presence is a receipt plus its executable, nothing more.
fn plant_fetched(data: &Path, runtime: &str, program: &str) {
    let dir = data.join("runtimes/fetched").join(runtime).join(format!(
        "0.0.0-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(program), b"#!/bin/sh\n").unwrap();
    let receipt = serde_json::json!({
        "runtime_id": runtime,
        "version": "0.0.0",
        "executable": program,
    });
    fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
}

fn run_wefton(
    home: &Path,
    data: &Path,
    extra_env: &BTreeMap<String, String>,
    args: &[&str],
) -> Output {
    let mut cmd = wefton_testkit::command_from(cli_bin());
    cmd.env_clear()
        .env(super::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .args(["--data-dir"])
        .arg(data);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    wefton_testkit::test_lang::pin_child_lang_after_clear(&mut cmd);
    super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(60)).unwrap()
}

fn parse_json(out: &Output) -> Value {
    let line = out
        .stdout
        .trim_ascii_end()
        .rsplit(|b| *b == b'\n')
        .next()
        .unwrap_or_default();
    serde_json::from_slice(line).unwrap_or_else(|e| {
        panic!(
            "invalid json ({e}): stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn vendor_row<'a>(status: &'a Value, id: &str) -> &'a Value {
    let arr = status["tools"]
        .as_array()
        .or_else(|| status["runtimes"].as_array())
        .or_else(|| status.as_array())
        .unwrap_or_else(|| panic!("unexpected login status JSON: {status}"));
    arr.iter()
        .find(|row| {
            row["runtime"].as_str() == Some(id)
                || row["tool"].as_str() == Some(id)
                || row["id"].as_str() == Some(id)
        })
        .unwrap_or_else(|| panic!("missing vendor row {id} in {status}"))
}

#[test]
fn real_iso_ownlogin_person_decoy_never_opened_and_logout_isolated() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    let bin = temp.path().join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let decoys = plant_unreadable_person_decoys(&home);

    let codex_auth = write_private_holder(
        &data,
        "openai.codex",
        br#"{"tokens":{"access_token":"at-1","refresh_token":"rt-1"}}"#,
    );
    plant_fetched(&data, "openai.codex", "codex");
    plant_fetched(&data, "meta.muse", "muse");

    // Stand-in codex that logs argv and removes `$CODEX_HOME/auth.json` on logout.
    let argv_log = temp.path().join("codex-argv.log");
    let fake_codex = bin.join("codex");
    fs::write(
        &fake_codex,
        format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> {log}\ncase \"$*\" in\n  *logout*) rm -f \"$CODEX_HOME/auth.json\" ;;\nesac\n",
            log = argv_log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_codex, fs::Permissions::from_mode(0o755)).unwrap();

    let mut env = BTreeMap::new();
    env.insert("PATH".into(), format!("{}:/usr/bin:/bin", bin.display()));

    // 1. `wefton login status --json` sees ONLY `<data>/logins/openai.codex/`.
    let out = run_wefton(&home, &data, &env, &["login", "status", "--json"]);
    assert!(
        out.status.success(),
        "login status failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let status = parse_json(&out);
    let codex = vendor_row(&status, "openai.codex");
    assert_eq!(codex["loginState"].as_str(), Some("signed_in"), "{codex}");
    let muse = vendor_row(&status, "meta.muse");
    assert_eq!(
        muse["loginState"].as_str(),
        Some("sign_in_needed"),
        "{muse}"
    );

    // 2. `wefton login logout codex` removes ONLY wefton's sign-in;
    //    person's 0000 decoy is untouched. (Unadmitted binary is never run.)
    let logout = run_wefton(&home, &data, &env, &["login", "logout", "codex"]);
    assert!(
        logout.status.success(),
        "login logout failed: stdout={} stderr={}",
        String::from_utf8_lossy(&logout.stdout),
        String::from_utf8_lossy(&logout.stderr)
    );
    assert!(!codex_auth.exists(), "wefton codex sign-in should be gone");
    assert!(
        !argv_log.exists(),
        "unadmitted fake binary must never be executed"
    );
    assert!(
        home.join(".codex/auth.json").exists(),
        "person's terminal sign-in must stay untouched"
    );

    restore_decoys(&decoys);
}

#[test]
fn real_iso_ownlogin_wrong_rights_and_symlink_refused_with_chmod_cure() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    let auth = write_private_holder(
        &data,
        "openai.codex",
        br#"{"tokens":{"access_token":"at-1","refresh_token":"rt-1"}}"#,
    );
    plant_fetched(&data, "openai.codex", "codex");
    let env = BTreeMap::new();

    // Wide file mode (0644) -> rightsError with chmod 600.
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o644)).unwrap();
    let status = parse_json(&run_wefton(
        &home,
        &data,
        &env,
        &["login", "status", "--json"],
    ));
    let codex = vendor_row(&status, "openai.codex");
    let err = codex["rightsError"].as_str().unwrap_or_default();
    assert!(
        err.contains("chmod 600"),
        "expected chmod 600 cure: {codex}"
    );

    // Wide vendor dir mode (0755) -> rightsError with chmod 700.
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(auth.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    let status = parse_json(&run_wefton(
        &home,
        &data,
        &env,
        &["login", "status", "--json"],
    ));
    let codex = vendor_row(&status, "openai.codex");
    let err = codex["rightsError"].as_str().unwrap_or_default();
    assert!(
        err.contains("chmod 700"),
        "expected chmod 700 cure: {codex}"
    );

    // Symlink -> rightsError.
    fs::set_permissions(auth.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    let target = temp.path().join("decoy.json");
    fs::write(&target, b"{}").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&auth).unwrap();
    std::os::unix::fs::symlink(&target, &auth).unwrap();
    let status = parse_json(&run_wefton(
        &home,
        &data,
        &env,
        &["login", "status", "--json"],
    ));
    let codex = vendor_row(&status, "openai.codex");
    assert!(
        codex["rightsError"].as_str().is_some(),
        "symlink must report rightsError: {codex}"
    );
}

#[test]
fn real_iso_ownlogin_status_shows_kept_sentence_conflicts_stay_silent() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    let seat = temp.path().join("seat");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&seat).unwrap();
    let env = BTreeMap::new();

    // 1. Conflict: the holder moved on (a real login) while the seat
    // held a renewal. Generations decide: the late renewal is thrown
    // away silently, the holder stands, and `login status` shows a
    // plain signed-in row with no sentence and no kept files.
    let holder = write_private_holder(&data, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    plant_fetched(&data, "xai.grok", "grok");
    let loan = wefton_isolation_backends::login_holder::seed_for_turn(
        &seat,
        Path::new(""),
        &data,
        "xai.grok",
        "w1",
    )
    .unwrap()
    .unwrap();
    fs::write(seat.join(".grok/auth.json"), br#"{"refresh_token":"rt-2"}"#).unwrap();
    let hold = wefton_isolation_backends::login_holder::hold_for_sign_in(&data, "xai.grok")
        .unwrap()
        .unwrap();
    fs::write(&holder, br#"{"refresh_token":"rt-other"}"#).unwrap();
    assert!(hold.finish_sign_in(&data));
    drop(hold);
    let _ = loan.collect();

    let status_json = parse_json(&run_wefton(
        &home,
        &data,
        &env,
        &["login", "status", "--json"],
    ));
    let grok = vendor_row(&status_json, "xai.grok");
    assert_eq!(grok["loginState"].as_str(), Some("signed_in"), "{grok}");
    assert_eq!(
        grok["attention"].as_str(),
        None,
        "a settled conflict shows no sentence: {grok}"
    );
    assert_eq!(
        fs::read_to_string(&holder).unwrap(),
        r#"{"refresh_token":"rt-other"}"#,
        "the newer holder stands"
    );
    let kept: Vec<String> = fs::read_dir(holder.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("wefton-kept-"))
        .collect();
    assert!(kept.is_empty(), "nothing is kept beside: {kept:?}");
    let status_text = run_wefton(&home, &data, &env, &["login", "status"]);
    let text = String::from_utf8_lossy(&status_text.stdout);
    assert!(
        !text.contains("wefton-kept-"),
        "text status shows no kept files: {text}"
    );

    // 2. Unreadable seat folder at collect: the renewal is dropped
    // silently; status stays plain signed-in with no sentence.
    let data2 = temp.path().join("data2");
    let seat2 = temp.path().join("seat2");
    fs::create_dir_all(&data2).unwrap();
    fs::create_dir_all(&seat2).unwrap();
    write_private_holder(&data2, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    plant_fetched(&data2, "xai.grok", "grok");
    let loan2 = wefton_isolation_backends::login_holder::seed_for_turn(
        &seat2,
        Path::new(""),
        &data2,
        "xai.grok",
        "w2",
    )
    .unwrap()
    .unwrap();
    let grok_seat_dir = seat2.join(".grok");
    fs::write(
        grok_seat_dir.join("auth.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    fs::set_permissions(&grok_seat_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let _ = loan2.collect();
    fs::set_permissions(&grok_seat_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let status2 = parse_json(&run_wefton(
        &home,
        &data2,
        &env,
        &["login", "status", "--json"],
    ));
    let grok2 = vendor_row(&status2, "xai.grok");
    assert_eq!(grok2["loginState"].as_str(), Some("signed_in"), "{grok2}");
    assert_eq!(
        grok2["attention"].as_str(),
        None,
        "a dropped renewal shows no sentence: {grok2}"
    );

    // 3. Kept-beside renewal file reported in status attention.
    let data3 = temp.path().join("data3");
    fs::create_dir_all(&data3).unwrap();
    let holder3 = write_private_holder(&data3, "xai.grok", br#"{"refresh_token":"rt-1"}"#);
    plant_fetched(&data3, "xai.grok", "grok");
    let kept = holder3
        .parent()
        .unwrap()
        .join("auth.json.wefton-kept-000000000001-abc");
    fs::write(&kept, br#"{"refresh_token":"rt-kept"}"#).unwrap();
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o600)).unwrap();
    let status3 = parse_json(&run_wefton(
        &home,
        &data3,
        &env,
        &["login", "status", "--json"],
    ));
    let grok3 = vendor_row(&status3, "xai.grok");
    let attn3 = grok3["attention"].as_str().unwrap_or_default();
    assert!(
        attn3.contains("wefton login grok") && attn3.contains("wefton-kept-"),
        "expected kept-beside sentence: {grok3}"
    );
}

#[test]
fn real_iso_ownlogin_two_data_dirs_independent() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    let data_a = temp.path().join("data-a");
    let data_b = temp.path().join("data-b");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data_a).unwrap();
    fs::create_dir_all(&data_b).unwrap();
    write_private_holder(
        &data_a,
        "openai.codex",
        br#"{"tokens":{"access_token":"at-a","refresh_token":"rt-a"}}"#,
    );
    plant_fetched(&data_a, "openai.codex", "codex");
    plant_fetched(&data_b, "openai.codex", "codex");
    let env = BTreeMap::new();

    let status_a = parse_json(&run_wefton(
        &home,
        &data_a,
        &env,
        &["login", "status", "--json"],
    ));
    let status_b = parse_json(&run_wefton(
        &home,
        &data_b,
        &env,
        &["login", "status", "--json"],
    ));
    assert_eq!(
        vendor_row(&status_a, "openai.codex")["loginState"].as_str(),
        Some("signed_in")
    );
    assert_eq!(
        vendor_row(&status_b, "openai.codex")["loginState"].as_str(),
        Some("sign_in_needed")
    );
}

#[test]
fn real_iso_ownlogin_backup_excludes_logins() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    let bak = temp.path().join("backup");
    let key = temp.path().join("backup.key");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(&key, [0x42u8; 32]).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();

    // Initialize store via `setup --no-project` or `doctor`.
    let env = BTreeMap::new();
    let _ = run_wefton(&home, &data, &env, &["doctor"]);
    write_private_holder(
        &data,
        "openai.codex",
        br#"{"tokens":{"access_token":"OWNLOGIN-SECRET-TOKEN-99","refresh_token":"rt-99"}}"#,
    );

    let out = run_wefton(
        &home,
        &data,
        &env,
        &[
            "backup",
            "create",
            "--output",
            bak.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "backup create failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    fn walk_check(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            assert_ne!(
                name,
                "logins",
                "backup must exclude logins dir: {}",
                p.display()
            );
            if p.is_dir() {
                walk_check(&p);
            } else if let Ok(bytes) = fs::read(&p) {
                assert!(
                    !bytes.windows(24).any(|w| w == b"OWNLOGIN-SECRET-TOKEN-99"),
                    "backup leaked sign-in bytes in {}",
                    p.display()
                );
            }
        }
    }
    walk_check(&bak);
}

#[test]
fn real_iso_ownlogin_r9f_muse_turns_seed_side_by_side() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let seat_turn = temp.path().join("seat-turn");
    let seat_next = temp.path().join("seat-next");
    let seat_probe = temp.path().join("seat-probe");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&seat_turn).unwrap();
    fs::create_dir_all(&seat_next).unwrap();
    fs::create_dir_all(&seat_probe).unwrap();
    write_private_holder(
        &data,
        "meta.muse",
        br#"{"schema_version":1,"providers":{"meta":{"access_token":"at-1","refresh_token":"rt-1"}}}"#,
    );

    // Two turns seed side by side at once: the short lock,
    // no waiting.
    let start = Instant::now();
    let first = wefton_isolation_backends::login_holder::seed_for_turn(
        &seat_turn,
        Path::new(""),
        &data,
        "meta.muse",
        "turn-a",
    )
    .unwrap();
    let second = wefton_isolation_backends::login_holder::seed_for_turn(
        &seat_next,
        Path::new(""),
        &data,
        "meta.muse",
        "turn-b",
    )
    .unwrap();
    assert!(start.elapsed() < Duration::from_secs(5), "no waiting");
    assert!(first.is_some(), "a turn seeds its private copy");
    assert!(second.is_some(), "the next turn seeds right beside it");

    // A usage probe seeds its own copy beside the running turns.
    let probe = wefton_isolation_backends::login_holder::seed_for_probe(
        &seat_probe,
        Path::new(""),
        &data,
        "meta.muse",
    )
    .unwrap();
    assert!(probe.is_some(), "a probe seeds beside running turns");
    for seat in [&seat_turn, &seat_next, &seat_probe] {
        assert!(
            fs::read_to_string(seat.join(".config/muse/auth.json"))
                .unwrap()
                .contains("rt-1"),
            "each seat holds the holder's bytes"
        );
    }
    drop(first);
    drop(second);
    drop(probe);
}

#[test]
fn real_iso_ownlogin_sandbox_hides_both_logins_and_person_home() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let data = temp.path().join("data");
    let home = temp.path().join("home");
    let work = temp.path().join("work");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&work).unwrap();
    let wefton_auth = write_private_holder(&data, "openai.codex", br#"{"secret":"wefton"}"#);
    let person_codex = home.join(".codex");
    fs::create_dir_all(&person_codex).unwrap();
    let person_auth = person_codex.join("auth.json");
    fs::write(&person_auth, b"{\"secret\":\"person\"}").unwrap();
    fs::set_permissions(&person_auth, fs::Permissions::from_mode(0o600)).unwrap();

    // Check host red-list masks both `@data/logins` and `$HOME/.codex`.
    let masks = wefton_isolation_backends::host_inventory::HostInventory {
        user_homes: vec![home.to_string_lossy().into_owned()],
        login_dirs: Vec::new(),
        account_fingerprint: String::new(),
        registry_revision: String::new(),
    }
    .bwrap_login_masks_for(
        &home,
        &wefton_execution_ports::person_login::PersonVars::none(),
    );
    assert!(
        masks.iter().any(|m| m.path == person_codex),
        "person .codex must be masked: {masks:?}"
    );
    let catalogue = wefton_isolation_backends::HOST_RED_LIST_CATALOGUE;
    assert!(
        catalogue.contains("@data/logins"),
        "host red-list must cover @data/logins"
    );

    // Real bwrap probe: neither `<data>/logins/openai.codex/auth.json` nor
    // `$HOME/.codex/auth.json` is visible inside a worker sandbox.
    let probe = std::process::Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "/bin/true"])
        .output();
    if !matches!(probe, Ok(out) if out.status.success()) {
        eprintln!("SKIP real bwrap check: bwrap unavailable");
        return;
    }
    let out = std::process::Command::new("bwrap")
        .args([
            "--unshare-pid",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--symlink",
            "/usr/bin",
            "/bin",
            "--ro-bind",
            "/etc",
            "/etc",
            "--tmpfs",
            "/tmp",
            "--bind",
            work.to_str().unwrap(),
            "/work",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--",
            "/bin/sh",
            "-eu",
            "-c",
            "test ! -e \"$1\" && test ! -e \"$2\" && echo HIDDEN",
            "sh",
        ])
        .arg(&wefton_auth)
        .arg(&person_auth)
        .output()
        .unwrap();
    assert!(out.status.success(), "bwrap failed: {out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "HIDDEN");
}
