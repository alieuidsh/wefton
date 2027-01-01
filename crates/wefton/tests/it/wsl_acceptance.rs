//! ACCEPTANCE: Windows (through WSL2) through the real entry
//! point: drive data dirs are refused, drive projects earn their hint,
//! and the leader-agent surfaces translate paths. Tests that need WSL
//! skip elsewhere with a visible reason.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Command;

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

/// A mounted Windows drive (any letter), or `None` off WSL. Decided by
/// what is mounted: 9p `aname=drvfs`, or `drvfs` (WSL1).
fn windows_drive() -> Option<PathBuf> {
    let table = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    for line in table.lines() {
        let (before, after) = line.split_once(" - ")?;
        let point = before.split(' ').nth(4)?;
        let mut rest = after.split(' ');
        let (filesystem, _source) = (rest.next()?, rest.next()?);
        let drive = filesystem == "drvfs"
            || (filesystem == "9p"
                && rest.any(|item| {
                    item.split(',')
                        .any(|option| option == "aname=drvfs" || option.starts_with("aname=drvfs;"))
                }));
        if drive {
            return Some(PathBuf::from(point));
        }
    }
    None
}

fn require_drive(test: &str) -> Option<PathBuf> {
    match windows_drive() {
        Some(drive) => Some(drive),
        None => {
            eprintln!("SKIP {test}: no Windows drive is mounted here");
            None
        }
    }
}

fn on_wsl() -> bool {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .is_ok_and(|text| text.to_lowercase().contains("microsoft"))
}

fn require_wsl(test: &str) -> bool {
    if on_wsl() {
        true
    } else {
        eprintln!("SKIP {test}: not running on WSL");
        false
    }
}

/// Distro-level facts (a mounted drive, the live interop rule, or the
/// distro runtime folder): the same precondition the product uses for
/// distro-only output. A container under the WSL kernel has none.
fn distro_signals() -> bool {
    windows_drive().is_some()
        || wefton_isolation_backends::wsl::windows_interop_active()
        || std::path::Path::new("/run/WSL").is_dir()
}

fn require_distro(test: &str) -> bool {
    if distro_signals() {
        true
    } else {
        eprintln!("SKIP {test}: no WSL distro signals here (no drive, interop rule, or /run/WSL)");
        false
    }
}

fn strict_data_dir() -> (wefton_testkit::ForceTempDir, PathBuf) {
    // A setup child unpacks read-only runtime snapshots below data; a bare
    // TempDir cannot remove those and stays behind silently.
    let guard = wefton_testkit::ForceTempDir::named("wsl-strict").unwrap();
    let data = guard.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    (guard, data)
}

#[test]
fn strict_data_dir_removes_read_only_snapshot_trees() {
    use std::os::unix::fs::PermissionsExt as _;
    // A setup child leaves read-only snapshot folders below data; the
    // guard takes those with it (a bare TempDir stays behind silently).
    let path = {
        let (guard, data) = strict_data_dir();
        let deep = data.join("runtimes/snapshots/abc123");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("codex"), b"x").unwrap();
        for folder in [
            &deep,
            &data.join("runtimes/snapshots"),
            &data.join("runtimes"),
        ] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        guard.path().to_path_buf()
    };
    assert!(
        !path.exists(),
        "the guard removes read-only trees: {path:?}"
    );
}

#[test]
fn drive_data_dir_is_refused_naming_a_linux_path() {
    let Some(drive) = require_drive("drive_data_dir_is_refused_naming_a_linux_path") else {
        return;
    };
    // Any command that would open SQLite refuses before touching the drive.
    let output = wefton_testkit::command_from(binary())
        .arg("status")
        .arg("--data-dir")
        .arg(drive.join("wefton-data"))
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "a drive data dir must be refused: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("must stay on the Linux side")
            && stderr.contains(&drive.display().to_string()),
        "the refusal names the drive path: {stderr}"
    );
    assert!(
        stderr.contains(".local/share/wefton"),
        "the refusal names a Linux path: {stderr}"
    );
    assert!(
        stderr.chars().any(|c| (c as u32) > 0x7F),
        "the refusal is bilingual: {stderr}"
    );
}

#[test]
fn doctor_faults_a_drive_data_dir() {
    let Some(drive) = require_drive("doctor_faults_a_drive_data_dir") else {
        return;
    };
    let data = drive.join(format!("wefton-doctor-data-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    let output = wefton_testkit::command_from(binary())
        .arg("doctor")
        .arg("--no-canary")
        .arg("--data-dir")
        .arg(&data)
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&data);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["ok"], false, "{report}");
    let faults = report["platform_faults"].as_array().unwrap();
    let fault = faults
        .iter()
        .find(|fault| fault["code"] == "data_dir_windows_drive")
        .expect("the drive fault");
    assert!(
        fault["detail"].as_str().unwrap().contains("Windows drive"),
        "{fault}"
    );
    assert!(
        fault["fix"]["en"].as_str().unwrap().contains("--data-dir"),
        "{fault}"
    );
    assert!(
        !fault["fix"]["zh-TW"].as_str().unwrap().is_ascii(),
        "{fault}"
    );
}

#[test]
fn doctor_hints_a_project_on_a_drive() {
    let Some(drive) = require_drive("doctor_hints_a_project_on_a_drive") else {
        return;
    };
    let (_guard, data) = strict_data_dir();
    let output = wefton_testkit::command_from(binary())
        .arg("doctor")
        .arg("--no-canary")
        .arg("--data-dir")
        .arg(&data)
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000")
        .current_dir(&drive)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let steps = report["human_steps"].as_array().unwrap();
    let step = steps
        .iter()
        .find(|step| step["code"] == "project_on_windows_drive")
        .expect("the drive hint");
    assert_eq!(step["detail"], drive.display().to_string(), "{step}");
    assert!(
        step["fix"]["en"].as_str().unwrap().contains("Linux side"),
        "{step}"
    );
    // From the Linux side the hint stays away.
    let output = wefton_testkit::command_from(binary())
        .arg("doctor")
        .arg("--no-canary")
        .arg("--data-dir")
        .arg(&data)
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000")
        .current_dir(Path::new("/tmp"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        report["human_steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["code"] != "project_on_windows_drive"),
        "{report}"
    );
}

#[test]
fn windows_data_dir_spelling_is_refused_naming_the_linux_path() {
    let Some(drive) = require_drive("windows_data_dir_spelling_is_refused_naming_the_linux_path")
    else {
        return;
    };
    // The leader on Windows hands over `C:\...`; the refusal must name
    // the Linux path it maps to. Derive the letter from the mounted drive.
    let letter = drive.file_name().and_then(|name| {
        let name = name.to_string_lossy();
        (name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic()).then(|| name.into_owned())
    });
    let Some(letter) = letter else {
        eprintln!(
            "SKIP windows_data_dir_spelling_is_refused_naming_the_linux_path: \
             drive mount {drive:?} has no single-letter name"
        );
        return;
    };
    let windows = format!(
        "{}:\\wefton-data-{}",
        letter.to_uppercase(),
        std::process::id()
    );
    let output = wefton_testkit::command_from(binary())
        .arg("status")
        .arg("--data-dir")
        .arg(&windows)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "a drive data dir must be refused: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let linux = drive.join(format!("wefton-data-{}", std::process::id()));
    assert!(
        stderr.contains("must stay on the Linux side")
            && stderr.contains(&linux.display().to_string()),
        "the refusal names the translated Linux path ({windows} -> {linux:?}): {stderr}"
    );
    assert!(
        stderr.chars().any(|c| (c as u32) > 0x7F),
        "the refusal is bilingual: {stderr}"
    );
}

#[test]
fn batch_agent_identity_still_refuses_a_drive_data_dir() {
    let Some(drive) = require_drive("batch_agent_identity_still_refuses_a_drive_data_dir") else {
        return;
    };
    // The agent-identity shortcut must not skip the drive refusal.
    let output = wefton_testkit::command_from(binary())
        .arg("batch")
        .arg("--data-dir")
        .arg(drive.join(format!("wefton-batch-{}", std::process::id())))
        .env("WEFTON_AGENT_ID", "worker-1")
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "a drive data dir must be refused: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("must stay on the Linux side"),
        "the refusal names the drive rule: {stderr}"
    );
}

#[test]
fn env_data_dir_spelling_is_translated_like_the_flag() {
    let Some(drive) = require_drive("env_data_dir_spelling_is_translated_like_the_flag") else {
        return;
    };
    let letter = drive.file_name().and_then(|name| {
        let name = name.to_string_lossy();
        (name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic()).then(|| name.into_owned())
    });
    let Some(letter) = letter else {
        eprintln!(
            "SKIP env_data_dir_spelling_is_translated_like_the_flag: \
             drive mount {drive:?} has no single-letter name"
        );
        return;
    };
    // `WEFTON_DATA_DIR` with a Windows spelling translates like
    // `--data-dir`; here it lands on the drive and is refused naming it.
    let windows = format!(
        "{}:\\wefton-env-{}",
        letter.to_uppercase(),
        std::process::id()
    );
    let output = wefton_testkit::command_from(binary())
        .arg("status")
        .env("WEFTON_DATA_DIR", &windows)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "a drive data dir must be refused: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let linux = drive.join(format!("wefton-env-{}", std::process::id()));
    assert!(
        stderr.contains("must stay on the Linux side")
            && stderr.contains(&linux.display().to_string()),
        "the refusal names the translated Linux path ({windows} -> {linux:?}): {stderr}"
    );
}

#[test]
fn mcp_refuses_a_drive_data_dir_before_serving() {
    let Some(drive) = require_drive("mcp_refuses_a_drive_data_dir_before_serving") else {
        return;
    };
    let data = drive.join(format!("wefton-mcp-{}", std::process::id()));
    let mut child = wefton_testkit::command_from(binary())
        .arg("mcp")
        .arg("--data-dir")
        .arg(&data)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"status\",\"arguments\":{}}}\r\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        !output.status.success(),
        "a drive data dir must be refused: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("must stay on the Linux side"),
        "the refusal names the drive rule: {stderr}"
    );
}

#[test]
fn mcp_flag_wins_over_unmounted_env_spelling() {
    // The flag wins: an unmounted drive spelling in the environment
    // must not stop the server when the flag names a valid data dir.
    // Needs no drive, so it runs on every Linux host.
    let drives = wefton_isolation_backends::wsl::host_windows_drives();
    let missing = ('c'..='z')
        .find(|letter| {
            wefton_isolation_backends::wsl::translate_drive_path(&format!("{letter}:/x"), &drives)
                .is_none()
        })
        .expect("an unmounted drive letter");
    let (_guard, data) = strict_data_dir();
    let mut child = wefton_testkit::command_from(binary())
        .arg("mcp")
        .arg("--data-dir")
        .arg(&data)
        .env("WEFTON_DATA_DIR", format!("{missing}:\\not-mounted"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\r\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the flag data dir must serve: {output:?}"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let frame: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(frame["id"], 1, "{frame}");
}

#[test]
fn mcp_refuses_relative_drive_data_dir() {
    let Some(drive) = require_drive("mcp_refuses_relative_drive_data_dir") else {
        return;
    };
    // A relative `--data-dir` resolves against the working directory
    // before the drive check, so it cannot slip past from a drive.
    let name = format!("wefton-r3-rel-{}", std::process::id());
    let mut child = wefton_testkit::command_from(binary())
        .arg("mcp")
        .arg("--data-dir")
        .arg(&name)
        .current_dir(&drive)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"status\",\"arguments\":{}}}\r\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(drive.join(&name));
    assert!(
        !output.status.success(),
        "a drive data dir must be refused: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("must stay on the Linux side"),
        "the refusal names the drive rule: {stderr}"
    );
}

#[test]
fn mcp_session_over_pipes_answers_and_exits_zero() {
    if !require_wsl("mcp_session_over_pipes_answers_and_exits_zero") {
        return;
    }
    // What `wsl.exe -d <name> -- wefton mcp` carries: CRLF frames in,
    // one JSON frame per call out, exit zero when stdin closes, even
    // when a call itself fails.
    let (_guard, data) = strict_data_dir();
    let mut child = wefton_testkit::command_from(binary())
        .args(["mcp", "--mcp-surface", "legacy"])
        .arg("--data-dir")
        .arg(&data)
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let input = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\r\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",",
        "\"params\":{\"name\":\"no-such-tool\",\"arguments\":{}}}\r\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",",
        "\"params\":{\"name\":\"doctor\",\"arguments\":{\"args\":[\"--no-canary\"]}}}\r\n",
    );
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "the session exits zero: {output:?}"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let frames: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 3, "{frames:?}");
    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[1]["id"], 2);
    assert!(
        frames[1].get("error").is_some(),
        "the unknown tool answers an error frame: {}",
        frames[1]
    );
    assert_eq!(frames[2]["id"], 3);
    let text = frames[2]["result"]["content"][0]["text"].as_str().unwrap();
    let doctor: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(doctor["wsl"]["detected"], true, "{doctor}");
    assert_eq!(doctor["wsl"]["version"], 2, "{doctor}");
}

#[test]
fn setup_prints_the_windows_leader_block() {
    if !require_distro("setup_prints_the_windows_leader_block") {
        return;
    }
    // The admission machine line is the first stdout line (~1 s); the
    // flow behind it walks the red list for a minute, so read the line
    // and stop our own child instead of waiting for it to finish.
    let (_guard, data) = strict_data_dir();
    let mut child = wefton_testkit::command_from(binary())
        .arg("setup")
        .arg("--machine")
        .arg("--data-dir")
        .arg(&data)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    // If the line never comes (a regression), the watchdog stops our own
    // child after a minute instead of hanging the suite; it only ever
    // kills before we reap, so the pid is still ours.
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watchdog_done = std::sync::Arc::clone(&done);
    let watchdog = std::thread::spawn(move || {
        for _ in 0..60 {
            if watchdog_done.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
    });
    let mut machine: Option<serde_json::Value> = None;
    let mut scanned = Vec::new();
    {
        use std::io::BufRead as _;
        let stdout = child.stdout.take().unwrap();
        // The first machine line: the admission host's when it settles,
        // else the route's missing report. Both carry the leader block.
        for line in std::io::BufReader::new(stdout).lines().take(4) {
            let line = line.unwrap();
            scanned.push(line.chars().take(160).collect::<String>());
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if value.get("front").and_then(|front| front.as_str()) == Some("machine") {
                machine = Some(value);
                break;
            }
        }
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = child.kill();
    let _ = child.wait();
    let _ = watchdog.join();
    let Some(machine) = machine else {
        panic!("the admission machine line with the leader block; scanned: {scanned:?}");
    };
    let leader = &machine["wslLeader"];
    assert!(leader.is_object(), "setup prints wslLeader: {machine}");
    let distro = std::env::var("WSL_DISTRO_NAME").unwrap_or_else(|_| "<distro>".to_owned());
    assert_eq!(leader["distro"], distro, "{leader}");
    // The whole command is fixed even though setup ran with a custom
    // data dir: identical setups print identical bytes.
    let program = leader["command"][4].as_str().unwrap();
    assert!(Path::new(program).is_absolute(), "{leader}");
    assert_eq!(Path::new(program), binary(), "{leader}");
    assert_eq!(
        leader["command"],
        serde_json::json!(["wsl.exe", "-d", distro, "--", program, "mcp"])
    );
    assert_eq!(
        leader["config"]["mcpServers"]["wefton"]["command"], "wsl.exe",
        "{leader}"
    );
    assert_eq!(
        leader["config"]["mcpServers"]["wefton"]["args"],
        serde_json::json!(["-d", distro, "--", program, "mcp"])
    );
    let args = leader["config"]["mcpServers"]["wefton"]["args"]
        .as_array()
        .unwrap();
    let linux_args: Vec<_> = args[4..].iter().map(|arg| arg.as_str().unwrap()).collect();
    super::mcp_stdio_roundtrip::check_setup_mcp(&linux_args);
    assert!(!leader["hintZh"].as_str().unwrap().is_ascii(), "{leader}");
}

#[test]
fn human_setup_shows_windows_leader_command() {
    if !require_wsl("human_setup_shows_windows_leader_command")
        || !require_distro("human_setup_shows_windows_leader_command")
    {
        return;
    }
    let (_guard, data) = strict_data_dir();
    let mut child = wefton_testkit::command_from(binary())
        .args(["setup", "--data-dir"])
        .arg(&data)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watchdog_done = done.clone();
    let watchdog = std::thread::spawn(move || {
        for _ in 0..60 {
            if watchdog_done.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
    });
    use std::io::BufRead as _;
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = child.kill();
    let _ = child.wait();
    let _ = watchdog.join();
    assert!(
        line.contains("Windows leader (PowerShell): wsl.exe -d '")
            && line.contains("Windows 端領導工具"),
        "{line}"
    );
}

#[test]
fn user_path_flags_refuse_an_unmounted_drive() {
    if !require_wsl("user_path_flags_refuse_an_unmounted_drive") {
        return;
    }
    let drives = wefton_isolation_backends::wsl::host_windows_drives();
    let letter = ('c'..='z')
        .find(|c| {
            wefton_isolation_backends::wsl::translate_drive_path(&format!("{c}:/missing"), &drives)
                .is_none()
        })
        .expect("an unmounted drive");
    let path = format!("{letter}:\\missing.json");
    let (_guard, data) = strict_data_dir();
    let cases: &[&[&str]] = &[
        &["setup", "--sandbox"],
        &["review", "ledger", "export", "--out"],
        &["review", "ledger", "verify", "--bundle"],
        &["review", "record", "--findings-file"],
        &["review", "assign", "--focus-file"],
        &["optimize", "--file"],
        &["setup", "--answers-file"],
        &["runtime", "community", "add", "--manifest"],
        &["runtime", "community", "add", "--runtime-binary"],
        &["runtime", "community", "login", "--import"],
    ];
    for args in cases {
        let output = wefton_testkit::command_from(binary())
            .args(*args)
            .arg(&path)
            .arg("--data-dir")
            .arg(&data)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("which is not mounted here"),
            "{args:?}: {text}"
        );
    }
}

#[test]
fn windows_leader_text_never_uses_bare_program() {
    fn check(label: &str, text: &str) {
        // Scan a flattened window after every `wsl.exe` so an invocation
        // wrapped across lines is still checked as one command.
        let windows = text.match_indices("wsl.exe").map(|(at, _)| {
            text[at..]
                .chars()
                .take(240)
                .collect::<String>()
                .replace(['\r', '\n'], " ")
        });
        for line in windows {
            let Some((_, command)) = line.split_once("wsl.exe") else {
                continue;
            };
            let Some((_, program)) = command.split_once(" -- ") else {
                continue;
            };
            let word = program
                .trim_start()
                .trim_start_matches(['\'', '"', '`'])
                .split(|c: char| c.is_whitespace() || c == '\'' || c == '"' || c == '`')
                .next()
                .unwrap_or("");
            let bare = word.trim_matches(|c: char| c.is_ascii_punctuation());
            assert_ne!(bare, "wefton", "{label} names the bare program: {line}");
        }
    }
    fn skills(dir: &Path) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                skills(&entry.path());
            } else if kind.is_file() && entry.file_name() == "SKILL.md" {
                let path = entry.path();
                check(
                    &path.display().to_string(),
                    &std::fs::read_to_string(&path).unwrap(),
                );
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for entry in std::fs::read_dir(&root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_file() && path.extension().is_some_and(|ext| ext == "md") {
            check(
                &path.display().to_string(),
                &std::fs::read_to_string(&path).unwrap(),
            );
        }
    }
    skills(&root.join("assets/skills"));
    let mut topics = vec![String::new(), "mcp".to_owned()];
    topics.extend(
        wefton_feature_ports::commands::flags::INSTALLED_ROUTES
            .iter()
            .map(|(route, _)| route.to_string()),
    );
    for topic in topics {
        let help = wefton_testkit::command_from(binary())
            .args(topic.split_whitespace())
            .arg("--help")
            .output()
            .unwrap();
        check(
            &format!("help {topic} stdout"),
            &String::from_utf8_lossy(&help.stdout),
        );
        check(
            &format!("help {topic} stderr"),
            &String::from_utf8_lossy(&help.stderr),
        );
    }
}
