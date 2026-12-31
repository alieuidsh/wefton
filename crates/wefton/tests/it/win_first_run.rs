#![cfg(windows)]

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

fn wefton(args: &[&str], data: &Path, env: &[(&str, Option<&Path>)]) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(args).arg("--data-dir").arg(data);
    for (name, value) in env {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
        .expect("run installed wefton")
}

fn setup_json(data: &Path, env: &[(&str, Option<&Path>)]) -> (i32, serde_json::Value) {
    let output = wefton(&["setup", "--json"], data, env);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value = serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
        panic!(
            "setup --json must print one JSON line: {error}: {stdout} {} ({:?})",
            String::from_utf8_lossy(&output.stderr),
            output.status
        )
    });
    (output.status.code().unwrap_or(-1), value)
}

fn grant_everyone(folder: &Path, rights: &str) {
    let mut command = Command::new("icacls");
    command
        .arg(folder)
        .arg("/grant")
        .arg(format!("*S-1-1-0:{rights}"));
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30))
        .expect("run icacls");
    assert!(
        output.status.success(),
        "icacls {rights} failed: {output:?}"
    );
}

#[test]
fn win_first_run_fresh_directory_is_created_and_idempotent() {
    let parent = tempfile::tempdir().unwrap();
    let data = parent.path().join("fresh-data");
    for created in [true, false] {
        let (exit, value) = setup_json(&data, &[]);
        assert_eq!(exit, 0, "setup failed: {value}");
        assert!(data.is_dir(), "setup must create the data directory");
        assert_eq!(value["dataDir"]["created"], created, "{value}");
        assert_eq!(value["dataDir"]["ready"], true, "{value}");
        // Without a human actor nothing is admitted; the next step names
        // the one command that admits the installed runtimes.
        assert_eq!(value["next"]["step"], "admit_runtimes", "{value}");
        assert_eq!(value["admission"], serde_json::json!([]), "{value}");
        let ids: Vec<_> = value["runtimes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["runtime"].as_str().unwrap().to_owned())
            .collect();
        assert!(ids.is_empty(), "{value}");
    }
    assert!(
        data.join("credentials").is_dir(),
        "the credential store must be initialized"
    );
    let status = wefton(&["status", "--json"], &data, &[]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert_eq!(
        status.status.code(),
        Some(0),
        "status after first run: {text}"
    );
    assert!(
        !text.contains("data_dir_missing"),
        "status after first run: {text}"
    );
}

#[test]
fn win_first_run_new_data_dir_does_not_inherit_open_parent_access() {
    let parent = tempfile::tempdir().unwrap();
    grant_everyone(parent.path(), "(OI)(CI)(IO)(M)");
    let data = parent.path().join("data");
    let (exit, value) = setup_json(&data, &[]);
    assert_eq!(
        value["dataDir"]["ready"], true,
        "a new data dir must get a private DACL instead of the parent's inheritable access: {value}"
    );
    assert_eq!(exit, 0, "{value}");
}

#[test]
fn win_first_run_names_the_folder_other_accounts_can_delete() {
    let parent = tempfile::tempdir().unwrap();
    grant_everyone(parent.path(), "(M)");
    let data = parent.path().join("data");
    let (exit, value) = setup_json(&data, &[]);
    assert_eq!(exit, 1, "{value}");
    assert!(data.is_dir(), "{value}");
    assert_eq!(value["dataDir"]["ready"], false, "{value}");
    assert_eq!(
        value["dataDir"]["reason"], "data_dir_folder_unsafe",
        "{value}"
    );
    assert_eq!(
        value["dataDir"]["detail"],
        parent.path().display().to_string(),
        "{value}"
    );
    assert!(
        value["dataDir"]["message_zh_tw"]
            .as_str()
            .is_some_and(|text| text.contains("資料夾")),
        "{value}"
    );
    assert_eq!(value["next"]["step"], "fix_data_dir", "{value}");
    assert_eq!(
        value["dataDir"]["folder"],
        parent.path().display().to_string(),
        "{value}"
    );
    assert_eq!(value["dataDir"]["sid"], "S-1-1-0", "{value}");
    assert!(
        value["dataDir"]["rights"]
            .as_str()
            .is_some_and(|rights| rights.contains("delete or rename it")),
        "{value}"
    );
    let folder = parent.path().display().to_string();
    for key in ["message", "message_zh_tw"] {
        let message = value["dataDir"][key].as_str().unwrap_or_default();
        assert!(
            message.contains(&folder) && message.contains("S-1-1-0"),
            "{key} must name the folder and the account: {value}"
        );
    }
}

/// `setup --machine` with a runtime to admit and the documented sign-in flags, on a data
/// folder that does not exist yet: one bilingual line names the Windows sign-in, then one
/// names plain setup, and nothing is created; after plain setup the same admission runs
/// (here it stops at the fixture list). It never ends in a generic credential store failure.
#[test]
fn win_setup_admission_with_sign_in_flags_on_a_fresh_data_dir() {
    let base = tempfile::tempdir().unwrap();
    let data = base.path().join("data");
    let login = base.path().join("login");
    std::fs::create_dir(&login).unwrap();
    std::fs::write(login.join("auth.json"), "{\"fixture\":true}").unwrap();
    let binary = base.path().join("fixture-codex.exe");
    std::fs::write(&binary, b"fixture").unwrap();
    let list = base.path().join("runtime-list.json");
    std::fs::write(&list, b"{}").unwrap();
    let answers = base.path().join("answers.json");
    std::fs::write(&answers, r#"{"runtime":"openai.codex","useDefaults":true}"#).unwrap();
    let admit = [
        "setup",
        "--machine",
        "--answers-file",
        answers.to_str().unwrap(),
        "--confirm",
        "--runtime",
        "openai.codex",
        "--runtime-binary",
        binary.to_str().unwrap(),
        "--runtime-list-file",
        list.to_str().unwrap(),
        "--actor",
        "human:test",
    ];
    let sign_in = [
        "--login-volume",
        login.to_str().unwrap(),
        "--login-file",
        "auth.json",
        "--login-not-before",
        "0",
    ];
    let one_line = |output: &std::process::Output, needles: &[&str]| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
        for needle in needles {
            assert!(stderr.contains(needle), "{needle} missing in: {stderr}");
        }
        assert!(!stderr.contains("credential store"), "{stderr}");
        assert!(!stderr.contains("reason="), "no internal id: {stderr}");
        assert!(output.stdout.is_empty(), "{output:?}");
    };

    let refused = wefton(&[&admit[..], &sign_in[..]].concat(), &data, &[]);
    one_line(
        &refused,
        &["`wefton login codex`", "--login-volume", "在 Windows 上"],
    );
    assert!(!data.exists(), "a refused setup creates nothing");

    let refused = wefton(&admit, &data, &[]);
    let shown = data.display().to_string();
    one_line(
        &refused,
        &[shown.as_str(), "`wefton setup --data-dir", "尚未設定"],
    );
    assert!(!data.exists(), "a refused setup creates nothing");

    let (_, prepared) = setup_json(&data, &[]);
    assert_eq!(prepared["dataDir"]["ready"], true, "{prepared}");
    let admitted = wefton(&admit, &data, &[]);
    let stdout = String::from_utf8_lossy(&admitted.stdout);
    let stderr = String::from_utf8_lossy(&admitted.stderr);
    let line: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|error| panic!("one admission line: {error}: {stdout} {stderr}"));
    assert_eq!(line["outcome"], "refused", "{line}");
    assert!(
        line["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("runtime_list")),
        "the fixture list stops the admission: {line}"
    );
    assert!(!stderr.contains("credential store"), "{stderr}");
}

fn message_of(value: &serde_json::Value) -> String {
    format!(
        "{} {}",
        value["dataDir"]["message"].as_str().unwrap_or_default(),
        value["dataDir"]["message_zh_tw"]
            .as_str()
            .unwrap_or_default()
    )
}

/// The DACL of `folder` itself in SDDL, as `icacls /save` writes it.
fn folder_sddl(folder: &Path) -> String {
    let save = tempfile::tempdir().unwrap();
    let file = save.path().join("acl.txt");
    let mut command = Command::new("icacls");
    command.arg(folder).arg("/save").arg(&file);
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30))
        .expect("run icacls");
    assert!(output.status.success(), "icacls /save: {output:?}");
    let bytes = std::fs::read(&file).unwrap();
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let text = String::from_utf16_lossy(&units);
    text.lines()
        .find(|line| line.starts_with("D:"))
        .unwrap_or_else(|| panic!("no DACL line: {text}"))
        .trim()
        .to_string()
}

/// The SID of the user running the tests, from `whoami /user /fo csv /nh`.
fn current_user_sid() -> String {
    let mut command = Command::new("whoami");
    command.args(["/user", "/fo", "csv", "/nh"]);
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30))
        .expect("run whoami");
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim()
        .rsplit(',')
        .next()
        .unwrap()
        .trim_matches('"')
        .to_string()
}

/// Sets `folder` to the user, SYSTEM and Administrators with full access on the folder only,
/// so a folder created inside it inherits nothing.
fn grant_nothing_inheritable(folder: &Path) {
    let mut command = Command::new("icacls");
    command
        .arg(folder)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("*{}:(F)", current_user_sid()))
        .arg("*S-1-5-18:(F)")
        .arg("*S-1-5-32-544:(F)");
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30))
        .expect("run icacls");
    assert!(output.status.success(), "icacls: {output:?}");
}

#[test]
fn win_first_run_never_recommends_a_refused_folder() {
    let parent = tempfile::tempdir().unwrap();
    grant_everyone(parent.path(), "(M)");
    let data = parent.path().join("data");
    // Protected (P), and full access inherited by everything inside for exactly the user,
    // SYSTEM and Administrators.
    let private = format!(
        "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)",
        current_user_sid()
    );

    // A default folder that passes the check is recommended, and setup then accepts it,
    // creating the missing `wefton` folder with the private access list: below a clean
    // folder, below a folder that passes another account's change rights on to new folders,
    // and below a folder that passes nothing on (where a folder created without a descriptor
    // would get the process token's default access).
    let clean = tempfile::tempdir().unwrap();
    let inheriting = tempfile::tempdir().unwrap();
    grant_everyone(inheriting.path(), "(OI)(CI)(IO)(M)");
    let bare = tempfile::tempdir().unwrap();
    grant_nothing_inheritable(bare.path());
    for local in [clean.path(), inheriting.path(), bare.path()] {
        let (exit, value) = setup_json(&data, &[("LOCALAPPDATA", Some(local))]);
        assert_eq!(exit, 1, "{value}");
        let default = local.join("wefton").join("data");
        assert_eq!(
            value["dataDir"]["recommended"],
            default.display().to_string(),
            "{value}"
        );
        assert!(
            message_of(&value).contains(&default.display().to_string()),
            "{value}"
        );
        // Readiness of the data directory only: the exit code also reflects the sandbox probe.
        let (_, accepted) = setup_json(&default, &[("LOCALAPPDATA", Some(local))]);
        assert_eq!(accepted["dataDir"]["ready"], true, "{accepted}");
        assert_eq!(accepted["dataDir"]["created"], true, "{accepted}");
        for created in [local.join("wefton"), default.clone()] {
            assert_eq!(folder_sddl(&created), private, "{}", created.display());
        }
    }

    // A default folder below the refused folder, and the refused folder itself, are never
    // recommended.
    let refused_default = parent.path().join("wefton").join("data");
    for (data_dir, local) in [(&data, parent.path()), (&refused_default, parent.path())] {
        let (exit, value) = setup_json(data_dir, &[("LOCALAPPDATA", Some(local))]);
        assert_eq!(exit, 1, "{value}");
        assert_eq!(
            value["dataDir"]["reason"], "data_dir_folder_unsafe",
            "{value}"
        );
        assert!(value["dataDir"]["recommended"].is_null(), "{value}");
        let message = message_of(&value);
        assert!(
            !message.contains(&local.join("wefton").display().to_string()),
            "a refused default must not be recommended: {value}"
        );
        assert!(
            message.contains("under your user profile that only you can change")
                && message.contains("使用者設定檔下只有您能變更的資料夾"),
            "{value}"
        );
    }
}

/// An app capability SID with full control on a folder above the data directory (as some
/// apps add to a profile's AppData) is matched only for app-container processes and grants
/// nothing on its own, so it does not make the data directory unsafe.
#[test]
fn win_first_run_accepts_app_capability_entries_above_the_data_dir() {
    let capability =
        "S-1-15-3-3557520199-3666692283-3112367039-3524159787-2791857073-3163583606-3692855932";
    let parent = tempfile::tempdir().unwrap();
    for rights in ["(F)", "(OI)(CI)(IO)(F)"] {
        let mut command = Command::new("icacls");
        command
            .arg(parent.path())
            .arg("/grant")
            .arg(format!("*{capability}:{rights}"))
            .arg("*S-1-15-2-1:(OI)(CI)(RX)");
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30))
                .expect("run icacls");
        assert!(output.status.success(), "icacls {rights}: {output:?}");
    }
    let data = parent.path().join("Local").join("wefton").join("data");
    // Readiness of the data directory only: the exit code also reflects the sandbox probe.
    let (_, value) = setup_json(&data, &[]);
    assert_eq!(value["dataDir"]["ready"], true, "{value}");
    assert!(data.join("credentials").is_dir(), "{value}");
    let status = wefton(&["status", "--json"], &data, &[]);
    assert_eq!(
        status.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// A pointer file left in the user's config folder that names a refused folder gets the same
/// refusal as a flag would, and names the pointer file.
#[test]
fn win_refused_data_dir_from_the_pointer_file_names_the_pointer() {
    let parent = tempfile::tempdir().unwrap();
    grant_everyone(parent.path(), "(M)");
    let data = parent.path().join("data");
    let (exit, _) = setup_json(&data, &[]);
    assert_eq!(exit, 1);
    let roaming = tempfile::tempdir().unwrap();
    std::fs::create_dir(roaming.path().join("wefton")).unwrap();
    let pointer = roaming.path().join("wefton").join("config.json");
    std::fs::write(
        &pointer,
        serde_json::json!({ "dataDir": data.display().to_string() }).to_string(),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .args(args)
            .env("APPDATA", roaming.path())
            .env_remove("WEFTON_DATA_DIR");
        crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
            .expect("run installed wefton")
    };
    let folder = parent.path().display().to_string();
    let pointer_text = pointer.display().to_string();
    let output = run(&["status", "--json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    for needle in [
        folder.as_str(),
        "S-1-1-0",
        "delete or rename it",
        pointer_text.as_str(),
        "此資料資料夾由",
    ] {
        assert!(stderr.contains(needle), "{needle} missing in: {stderr}");
    }
    assert!(!stderr.contains("identity or access mismatch"), "{stderr}");
    let output = run(&["setup", "--json"]);
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(value["dataDir"]["setBy"], pointer_text, "{value}");
    assert_eq!(value["dataDir"]["folder"], folder, "{value}");
    assert!(message_of(&value).contains(&pointer_text), "{value}");
}

struct FakeHost {
    _root: tempfile::TempDir,
    bin: PathBuf,
    home: PathBuf,
    local: PathBuf,
    roaming: PathBuf,
    marker: PathBuf,
}

fn fake_host(installed: bool, signed_in: bool) -> FakeHost {
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name);
    let (bin, home, local, roaming) = (path("bin"), path("home"), path("local"), path("roaming"));
    let marker = path("ran.txt");
    let muse_dir = local.join("Programs").join("muse");
    for dir in [&bin, &home, &roaming, &muse_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let shim = format!("@echo off\r\necho ran> \"{}\"\r\n", marker.display());
    if installed {
        std::fs::write(bin.join("codex.cmd"), &shim).unwrap();
        std::fs::write(muse_dir.join("muse.cmd"), &shim).unwrap();
    }
    if signed_in {
        for dir in [home.join(".codex"), home.join(".config").join("muse")] {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("auth.json"), "{}").unwrap();
        }
    }
    FakeHost {
        _root: root,
        bin,
        home,
        local,
        roaming,
        marker,
    }
}

fn host_env<'a>(
    host: &'a FakeHost,
    key: Option<&'a Path>,
) -> Vec<(&'static str, Option<&'a Path>)> {
    vec![
        ("PATH", Some(host.bin.as_path())),
        ("USERPROFILE", Some(host.home.as_path())),
        ("LOCALAPPDATA", Some(host.local.as_path())),
        ("APPDATA", Some(host.roaming.as_path())),
        ("CODEX_HOME", None),
        ("XDG_CONFIG_HOME", None),
        ("META_API_KEY", key),
    ]
}

#[test]
fn win_first_run_ignores_codex_and_muse_on_the_host() {
    let data_root = tempfile::tempdir().unwrap();
    let data = data_root.path().join("data");
    let ready = fake_host(true, true);
    let (exit, value) = setup_json(&data, &host_env(&ready, Some(Path::new("placeholder"))));
    assert_eq!(exit, 0, "{value}");
    assert_eq!(value["runtimes"], serde_json::json!([]), "{value}");
    assert!(!ready.marker.exists(), "setup must not start Codex or Muse");
    let bare = fake_host(true, false);
    let (_, value) = setup_json(&data, &host_env(&bare, None));
    assert_eq!(value["runtimes"], serde_json::json!([]), "{value}");
    let absent = fake_host(false, false);
    let output = wefton(&["setup"], &data, &host_env(&absent, None));
    let text = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["runtimes"], serde_json::json!([]), "{json}");
    let next = json["next"]["message"].as_str().unwrap();
    assert!(
        next.contains("--data-dir") && !next.contains(['<', '>']),
        "{text}"
    );
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(!absent.marker.exists() && !bare.marker.exists());
}
