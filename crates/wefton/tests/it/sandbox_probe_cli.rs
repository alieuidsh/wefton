//! `wefton sandbox probe --mode process-container`, `status --json` and `doctor` through the
//! built executable. Each test adapts to the host it runs on: below the OS floor it proves the
//! refusal (one bilingual line, the same reason in text and JSON, nothing written, nothing
//! started); above the floor it proves the probe writes one record bound to this OS build and
//! this executable, and that status reads it.

use std::path::{Path, PathBuf};
use std::process::Output;

use wefton_isolation_backends::mxc_mode::{
    self, CheckLine, OsBuild, ProbeRecord, REQUIRED_CHECKS, WeftonBuild, floor_verdict, record_path,
};
use wefton_isolation_backends::mxc_mode_child::{
    Action, CHILD_FLAG, NONCE_ENV, REFUSED_EXIT, Request, new_nonce, nonce_digest,
};
use wefton_isolation_backends::mxc_mode_win::{find_git, read_os_build};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wefton-sbx-probe-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn wefton(args: &[&str], data: &Path) -> Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command.args(args).arg("--data-dir").arg(data);
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("WEFTON_") || text == "META_API_KEY" {
            command.env_remove(&name);
        }
    }
    command
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_LANG", "en")
        .output()
        .expect("run wefton")
}

fn host_os() -> OsBuild {
    read_os_build().expect("this host's build and update number")
}

fn exe_sha256() -> String {
    use sha2::Digest as _;
    let bytes = std::fs::read(env!("CARGO_BIN_EXE_wefton")).unwrap();
    sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn status_sandbox(data: &Path) -> serde_json::Value {
    let output = wefton(&["status", "--json"], data);
    assert!(output.status.success(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("status JSON");
    value["sandbox"].clone()
}

/// Below the floor: the text refusal is exactly one stderr line naming the floor and this
/// build, English then Chinese, with the stable reason; `--json` prints the same reason as one
/// JSON line; neither writes a record, a mode or a probe folder. Above the floor the same
/// command must not refuse for the OS.
#[test]
fn probe_refuses_below_the_floor_in_text_and_json_and_writes_nothing() {
    let os = host_os();
    let verdict = floor_verdict(os);
    if verdict.is_at_or_above() {
        // Covered by `probe_above_the_floor_writes_one_bound_record`.
        return;
    }
    let data = scratch("below");
    let text = wefton(&["sandbox", "probe", "--mode", "process-container"], &data);
    assert_eq!(text.status.code(), Some(1), "{text:?}");
    assert!(text.stdout.is_empty(), "{text:?}");
    let stderr = String::from_utf8(text.stderr).unwrap();
    assert_eq!(stderr.trim_end().lines().count(), 1, "{stderr}");
    assert!(stderr.contains("mode_below_os_floor"), "{stderr}");
    assert!(stderr.contains(&os.to_string()), "{stderr}");
    if let Some(floor) = verdict.floor() {
        assert!(stderr.contains(&floor.to_string()), "{stderr}");
    }
    let english = stderr
        .find("process-container sandbox mode needs")
        .expect("English");
    let chinese = stderr.find("沙盒模式需要").expect("Chinese");
    assert!(english < chinese, "{stderr}");

    let json = wefton(
        &["sandbox", "probe", "--mode", "process-container", "--json"],
        &data,
    );
    assert_eq!(json.status.code(), Some(1), "{json:?}");
    let stdout = String::from_utf8(json.stdout).unwrap();
    assert_eq!(stdout.trim_end().lines().count(), 1, "{stdout}");
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["reason"], "mode_below_os_floor");
    assert_eq!(value["os"], os.to_string());
    assert_eq!(value["recordWritten"], false);
    assert_eq!(value["mode"], "restricted-token");

    let usage = wefton(&["sandbox", "probe", "--json", "--bogus"], &data);
    assert_eq!(usage.status.code(), Some(2), "{usage:?}");
    let stdout = String::from_utf8(usage.stdout).unwrap();
    assert_eq!(stdout.trim_end().lines().count(), 1, "{stdout}");
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["reason"], "usage_error");
    assert_eq!(value["recordState"], "unchanged");

    assert!(!record_path(&data).exists());
    assert!(!data.join("sandbox-probe").exists());
    assert_eq!(
        std::fs::read_dir(&data).unwrap().count(),
        0,
        "the refused probe wrote into the data directory"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// `status --json` and `doctor` name the base mode, `network_enforcement: none` and why the
/// process-container mode is not available.
#[test]
fn status_and_doctor_show_the_mode_and_the_reason() {
    let os = host_os();
    let data = scratch("status");
    let sandbox = status_sandbox(&data);
    assert_eq!(sandbox["mode"], "restricted-token", "{sandbox}");
    assert_eq!(sandbox["network_enforcement"], "none", "{sandbox}");
    let container = &sandbox["processContainer"];
    assert_eq!(container["os"], os.to_string(), "{sandbox}");
    let expected = if floor_verdict(os).is_at_or_above() {
        "mode_probe_missing"
    } else {
        "mode_below_os_floor"
    };
    assert_eq!(container["reason"], expected, "{sandbox}");
    assert_eq!(container["available"], false);

    let doctor = wefton(&["doctor"], &data);
    let value: serde_json::Value = serde_json::from_slice(&doctor.stdout).expect("doctor JSON");
    assert_eq!(
        value["sandbox"]["processContainer"]["reason"], expected,
        "{value}"
    );
    let human = wefton(&["status", "--human"], &data);
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(
        human.contains("Sandbox / 沙盒: restricted-token") && human.contains(expected),
        "{human}"
    );
    let _ = std::fs::remove_dir_all(&data);
}

/// A complete, passing record bound to this OS build and this executable, as a forger who
/// copies the format would write it.
fn forged(os: OsBuild) -> ProbeRecord {
    ProbeRecord {
        os,
        wefton: WeftonBuild {
            version: env!("CARGO_PKG_VERSION").into(),
            source: option_env!("WEFTON_BUILD_REVISION")
                .unwrap_or("unknown")
                .to_ascii_lowercase(),
            exe_sha256: exe_sha256(),
        },
        probed_at_ms: 1,
        checks: REQUIRED_CHECKS
            .iter()
            .map(|check| CheckLine::new(check.id, format!("{}: forged", check.passing[0])))
            .collect(),
    }
}

/// A record written by anything but the probe (plain file, inherited permissions) is never
/// trusted, even when its content is a complete pass for this OS and this executable.
#[test]
fn records_not_written_by_the_probe_are_never_trusted() {
    let os = host_os();
    let below = !floor_verdict(os).is_at_or_above();
    let data = scratch("planted");
    std::fs::create_dir_all(data.join(mxc_mode::CONTROL_DIR)).unwrap();
    std::fs::write(record_path(&data), forged(os).to_json().to_string()).unwrap();
    let sandbox = status_sandbox(&data);
    let container = &sandbox["processContainer"];
    assert_eq!(container["available"], false, "{sandbox}");
    let expected = if below {
        "mode_below_os_floor"
    } else {
        "mode_probe_invalid"
    };
    assert_eq!(container["reason"], expected, "{sandbox}");
    let _ = std::fs::remove_dir_all(&data);
}

/// The private child flag runs nothing outside a probe container, even when the caller
/// sets the nonce variable to match the request: exit 3, nothing on stdout, and the git action
/// (which would leave a repository behind) never ran.
#[test]
fn the_private_child_flag_refuses_outside_a_probe_container() {
    let folder = scratch("child-flag");
    let nonce = new_nonce().expect("nonce");
    let git = find_git(std::env::var_os("PATH"));
    let mut checks = vec![(
        "write".to_owned(),
        Action::Write {
            folder: folder.to_string_lossy().into_owned(),
        },
    )];
    if let Some(git) = &git {
        checks.push((
            "git".to_owned(),
            Action::Git {
                program: git.to_string_lossy().into_owned(),
                folder: folder.to_string_lossy().into_owned(),
            },
        ));
    }
    let request = Request {
        timeout_ms: 5000,
        nonce_sha256: nonce_digest(&nonce),
        checks,
    };
    for with_nonce in [false, true] {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command.arg(CHILD_FLAG).arg(request.to_arg());
        if with_nonce {
            command.env(NONCE_ENV, &nonce);
        } else {
            command.env_remove(NONCE_ENV);
        }
        let output = command.output().expect("run wefton");
        assert_eq!(output.status.code(), Some(REFUSED_EXIT), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
    assert!(!folder.join(".git").exists(), "the git action ran");
    let _ = std::fs::remove_dir_all(&folder);
}

/// Above the floor the probe runs the canary and writes one record bound to this OS build and
/// this executable; status reads it (available only when every check passed).
#[test]
fn probe_above_the_floor_writes_one_bound_record() {
    let os = host_os();
    if !floor_verdict(os).is_at_or_above() {
        return;
    }
    let data = scratch("above");
    let output = wefton(
        &["sandbox", "probe", "--mode", "process-container", "--json"],
        &data,
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("probe JSON");
    assert_eq!(value["recordWritten"], true, "{value}");
    assert_eq!(value["recordState"], "written", "{value}");
    let record = match mxc_mode::read_record(&data) {
        mxc_mode::RecordRead::Present(record) => record,
        other => panic!("no record: {other:?}"),
    };
    assert_eq!(record.os, os);
    assert_eq!(record.wefton.exe_sha256, exe_sha256());
    assert_eq!(record.integrity(), Ok(()));
    assert_eq!(output.status.success(), record.passed(), "{value}");
    let sandbox = status_sandbox(&data);
    assert_eq!(
        sandbox["processContainer"]["available"],
        record.passed(),
        "{sandbox}"
    );
    assert!(!data.join("sandbox-probe").read_dir().unwrap().any(|_| true));
    let _ = std::fs::remove_dir_all(&data);
}
