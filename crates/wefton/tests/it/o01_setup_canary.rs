#![cfg(target_os = "linux")]
//! O01 acceptance: `setup` and `doctor` report every platform fault in one
//! JSON document and run the sandbox canary in a real bubblewrap space.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;

fn wefton(args: &[&str], data: &Path, home: &Path, path: &str, connect: &str) -> Output {
    wefton_env(args, data, home, path, connect, &[])
}

fn wefton_env(
    args: &[&str],
    data: &Path,
    home: &Path,
    path: &str,
    connect: &str,
    extra: &[(&str, &str)],
) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_CANARY_CONNECT", connect);
    for (key, value) in extra {
        command.env(key, value);
    }
    command
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .current_dir(home)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

fn last_json(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .unwrap_or_else(|| {
            panic!(
                "no JSON report; stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    serde_json::from_str(line).unwrap()
}

fn codes(report: &serde_json::Value, key: &str) -> Vec<String> {
    report[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["code"].as_str().unwrap().to_owned())
        .collect()
}

/// A fake login the test plants itself, so the masked-login case does not
/// depend on whether the host has a real sign-in. It lives under `.ssh`
/// (a masked login directory with an `auth.json` file mask) rather than
/// `~/.codex/auth.json`, which `login_present` keys on, so the setup
/// no-login human step keeps its meaning. The temp HOME enters the host
/// inventory, so the canary masks this path and binds `/dev/null` over the
/// file on any host.
fn plant_fake_login(home: &Path) {
    let ssh = home.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::write(ssh.join("auth.json"), b"FAKE-LOGIN-FOR-TEST").unwrap();
}

fn setup_args(answers: &Path) -> Vec<&str> {
    // No `--defaults`: the front refuses it combined with `--answers-file`.
    vec![
        "setup",
        "--no-project",
        "--machine",
        "--answers-file",
        answers.to_str().unwrap(),
        "--confirm",
    ]
}

/// Name, size and content of every file, so "changed nothing" is a byte-level claim.
fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if path.is_dir() {
                out.push((format!("{name}/"), Vec::new()));
                walk(&path, root, out);
            } else {
                out.push((name, std::fs::read(&path).unwrap_or_default()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn real_iso_o01_setup_converges_and_canary_passes() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let answers = home.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    plant_fake_login(home.path());
    let path = "/usr/local/bin:/usr/bin:/bin";
    let args = setup_args(&answers);
    let first = wefton(&args, &data, home.path(), path, &connect);
    let report = last_json(&first);
    assert_eq!(
        codes(&report, "platform_faults"),
        Vec::<String>::new(),
        "{report}"
    );
    assert_eq!(report["canary"]["ran"], true, "{report}");
    let checks = report["canary"]["checks"].as_array().unwrap();
    let ids: Vec<_> = checks.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "write_in_space",
            "red_paths_unreadable",
            "shell_git_commit",
            "outbound_connect"
        ]
    );
    assert!(checks.iter().all(|c| c["ok"] == true), "{report}");
    let mode = std::fs::metadata(&data).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "setup creates the data dir private");
    assert!(
        codes(&report, "human_steps").contains(&"vendor_sign_in".to_owned()),
        "no login in the temp HOME is a human step, not a fault: {report}"
    );
    let before = tree(&data);
    let second = wefton(&args, &data, home.path(), path, &connect);
    let again = last_json(&second);
    assert_eq!(
        codes(&again, "platform_faults"),
        Vec::<String>::new(),
        "{again}"
    );
    assert_eq!(again["steps"][0]["detail"], "already done", "{again}");
    assert_eq!(again["steps"][1]["detail"], "already done", "{again}");
    assert_eq!(tree(&data), before, "a second setup run changes nothing");
}

#[test]
fn planted_faults_arrive_in_one_bilingual_report() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o777)).unwrap();
    let empty_path = home.path().join("no-bin");
    std::fs::create_dir(&empty_path).unwrap();
    let answers = home.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    let args = setup_args(&answers);
    let output = wefton(
        &args,
        &data,
        home.path(),
        empty_path.to_str().unwrap(),
        "127.0.0.1:9",
    );
    assert!(!output.status.success());
    let report = last_json(&output);
    assert_eq!(report["ok"], false);
    let faults = codes(&report, "platform_faults");
    for code in ["data_dir_mode", "bwrap_missing"] {
        assert!(faults.contains(&code.to_owned()), "{code} in {report}");
    }
    for item in report["platform_faults"].as_array().unwrap() {
        for key in ["cause", "fix"] {
            for lang in ["en", "zh-TW"] {
                assert!(
                    !item[key][lang].as_str().unwrap_or_default().is_empty(),
                    "{item}"
                );
            }
        }
    }
}

#[test]
fn real_iso_o01_doctor_reuses_the_canary_and_reports_a_blocked_network() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    plant_fake_login(home.path());
    // A closed local port: the probe must name the network fault and nothing else.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    };
    let output = wefton(
        &["doctor"],
        &data,
        home.path(),
        "/usr/local/bin:/usr/bin:/bin",
        &closed,
    );
    let report = last_json(&output);
    assert_eq!(
        codes(&report, "platform_faults"),
        ["network_unreachable"],
        "{report}"
    );
    assert!(!output.status.success());
    assert_eq!(report["canary"]["ran"], true, "{report}");
}

#[test]
fn real_iso_o01_doctor_measures_the_canarys_user_scope() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let bwrap = home.path().join("bwrap");
    std::fs::write(
        &bwrap,
        r#"#!/bin/sh
cat /proc/self/cgroup > "${0%/*}/cgroup" || exit 125
exec /usr/bin/bwrap "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("{}:/usr/bin:/bin", home.path().display());
    let output = wefton(&["doctor"], &data, home.path(), &path, "127.0.0.1:9");
    let report = last_json(&output);
    let warning = report["canary"]
        .get("cgroup_warning")
        .expect("doctor must report the launch's cgroup status");
    let stderr = String::from_utf8(output.stderr).unwrap();
    const FALLBACK: &str = "warning: bubblewrap launch without retained cgroup controls (N01)";
    assert!(!stderr.contains(FALLBACK), "{stderr}");
    if report["canary"]["ran"] != true {
        // A canary that did not run must fail closed, and the one reason
        // this test accepts is the missing scope: any other reason (a probe
        // that ran out of time) is reported as what it is.
        assert_eq!(report["ok"], false, "{report}");
        let faults = report["platform_faults"]
            .as_array()
            .expect("platform faults");
        assert!(
            faults
                .iter()
                .any(|fault| fault["code"] == "sandbox_user_scope_unavailable"),
            "the canary did not run, and not for a missing scope: {report}"
        );
        let warning = warning.as_str().expect("warning text");
        assert!(warning.starts_with(FALLBACK), "{report}");
        assert!(warning.contains("sandbox_user_scope_unavailable"));
        assert!(warning.contains("systemd user scope or delegated cgroup controllers unavailable"));
        assert!(warning.contains("systemd 使用者範圍或委派的 cgroup 控制器無法使用"));
        eprintln!("D06 doctor verified scope-less fail-closed reporting");
        return;
    }
    assert_eq!(report["canary"]["ran"], true, "{report}");
    let actual = std::fs::read_to_string(home.path().join("cgroup")).unwrap();
    let caller = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    assert!(
        warning.is_null()
            || warning == wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_EN,
        "{report}"
    );
    assert!(
        actual
            .lines()
            .any(|line| line.starts_with("0::/") && line.ends_with(".scope")),
        "canary was not launched in a user scope: {actual:?}"
    );
    assert_ne!(actual, caller, "canary stayed in the caller cgroup");
    eprintln!("D06 doctor verified a distinct canary user scope");
}

#[test]
fn real_iso_o01_setup_and_doctor_warn_once_without_cpu_controller() {
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};

    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let answers = home.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    let slice = wefton_isolation_backends::bwrap_launch::pool_slice_name(&data);
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
    let controller = |arg: &str| {
        run_bounded(BoundedSpec {
            program: "/usr/bin/systemctl".into(),
            args: ["--user", "set-property", "--runtime", &slice, arg]
                .map(String::from)
                .into(),
            env: [("XDG_RUNTIME_DIR".into(), format!("/run/user/{uid}"))].into(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout: std::time::Duration::from_secs(3),
            cleanup: std::time::Duration::from_secs(1),
            max_output: 4096,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        })
    };
    let disabled = controller("DisableControllers=cpu");
    if disabled.exit_code() != Some(0) {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref(),
            Ok("1")
        );
        eprintln!("SKIPPED: cannot disable CPU on the test installation slice");
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let path = "/usr/local/bin:/usr/bin:/bin";
    let setup = wefton(&setup_args(&answers), &data, home.path(), path, &connect);
    let doctor = wefton(&["doctor"], &data, home.path(), path, &connect);
    assert_eq!(controller("DisableControllers=").exit_code(), Some(0));
    for output in [setup, doctor] {
        let report = last_json(&output);
        assert!(codes(&report, "platform_faults").is_empty(), "{report}");
        assert_eq!(report["canary"]["ran"], true, "{report}");
        assert_eq!(
            report["canary"]["cgroup_warning"],
            wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_EN,
            "{report}"
        );
        assert_eq!(
            report
                .to_string()
                .matches("CPU is not shared by wefton")
                .count(),
            1
        );
        assert!(
            !report
                .to_string()
                .contains(wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_ZH),
            "only the person's language is said: {report}"
        );
    }
    eprintln!(
        "CPU-disabled setup and doctor program {}",
        env!("CARGO_BIN_EXE_wefton")
    );
}

/// A stock Ubuntu 22.04 user service (`memory pids`, no `cpu`): doctor
/// runs its canary degraded, with memory and process limits and no CPU
/// setting anywhere; the report carries the one CPU warning and no scope
/// fault, so no delegation repair is printed and no sudo is needed.
/// Needs the `test-runtime` hooks in the driven binary (it answers the
/// planted `WEFTON_TEST_CGROUP_ROOT` only then; production builds always
/// read the kernel's own file), so the test exists only with it.
/// 只在 test-runtime 下編譯：被測程序只在該特徵下理會植入的測試鉤子。
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_o01_doctor_degrades_on_a_22_04_controllers_file() {
    use std::os::unix::fs::MetadataExt;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let uid = MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap());
    let service = home.path().join(format!(
        "cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    ));
    std::fs::create_dir_all(&service).unwrap();
    std::fs::write(service.join("cgroup.controllers"), "memory pids").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let cgroup = home.path().join("cgroup");
    let output = wefton_env(
        &["doctor"],
        &data,
        home.path(),
        "/usr/local/bin:/usr/bin:/bin",
        &connect,
        &[("WEFTON_TEST_CGROUP_ROOT", cgroup.to_str().unwrap())],
    );
    let report = last_json(&output);
    if report["canary"]["ran"] != true {
        // No user manager on this host: the canary fails closed with the
        // scope fault, like the scope measurement above. Only that reason
        // skips; anything else is reported as what it is.
        if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1")
            && codes(&report, "platform_faults")
                .contains(&"sandbox_user_scope_unavailable".to_owned())
        {
            eprintln!("SKIPPED: no systemd user manager for the canary");
            return;
        }
        panic!("the canary did not run: {report}");
    }
    assert!(
        codes(&report, "platform_faults").is_empty(),
        "no fault on a 22.04 layout: {report}"
    );
    assert_eq!(
        report["canary"]["cgroup_warning"],
        wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_EN,
        "{report}"
    );
    let text = report.to_string();
    assert_eq!(
        text.matches("CPU is not shared by wefton").count(),
        1,
        "the warning is said once: {report}"
    );
    assert!(
        !text.contains(wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_ZH),
        "only the person's language is said: {report}"
    );
    assert!(
        !text.contains("delegate.conf"),
        "no delegation repair without an explicit cpu limit: {report}"
    );
    eprintln!("22.04-layout doctor ran {}", env!("CARGO_BIN_EXE_wefton"));
}

/// A stand-in systemd-run that answers as old managers do: it refuses
/// every `--property=` assignment on the comma-separated names in the
/// `refuse` file beside it with systemd's own words (`Unknown
/// assignment: NAME=value`, exit 1), else it runs the payload past the
/// wefton verify numbers (a real scope would enforce the accepted
/// limits; the fake models the manager's property gate, not the
/// kernel). Every invocation appends its argv to `systemd-run.log`
/// beside it. Files, not the environment, configure it: the canary
/// scrubs the scope's environment. Returns the fake and its log.
/// Only the `test-runtime` tests below plant it (the driven binary
/// answers `WEFTON_TEST_SYSTEMD_RUN` only with that feature).
#[cfg(feature = "test-runtime")]
fn plant_fake_systemd_run(home: &Path, refuse: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let fake = home.join("systemd-run");
    std::fs::write(home.join("refuse"), refuse).unwrap();
    std::fs::write(
        &fake,
        r#"#!/bin/sh
dir=${0%/*}
{
    printf '%s\n' "$*"
} >>"$dir/systemd-run.log"
refuse=$(cat "$dir/refuse" 2>/dev/null)
for arg in "$@"; do
    case $arg in
    --property=*)
        pair=${arg#--property=}
        name=${pair%%=*}
        case ",$refuse," in
        *,"$name",*)
            echo "Unknown assignment: $pair" >&2
            exit 1
            ;;
        esac
        ;;
    esac
done
while [ $# -gt 0 ] && [ "$1" != "--" ]; do shift; done
[ "$1" = "--" ] || exit 125
shift
[ "$1" = "/bin/sh" ] && [ "$2" = "-c" ] && [ "$4" = "wefton-scope" ] || exit 125
shift 4
[ $# -ge 6 ] || exit 125
shift 5
if [ "$1" = "wefton-seat-cpu" ]; then
    [ $# -ge 6 ] || exit 125
    shift 5
fi
[ $# -ge 1 ] || exit 125
exec "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    let log = home.join("systemd-run.log");
    (fake, log)
}

/// A manager that answers as systemd 249 does (refusing `OOMPolicy=`,
/// which scopes learned only in 253): setup and doctor run their
/// canary to green with no scope fault, no quoted refusal and no
/// delegation repair. The log proves the manager was asked: either an
/// `OOMPolicy` attempt went out and the retry went without it (the
/// try-once fallback), or no such attempt went out at all (the version
/// gate on a host older than 253). Needs the `test-runtime` hooks in
/// the driven binary (see the 22.04 test above).
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_o01_scope_survives_a_249_manager() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let answers = home.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    plant_fake_login(home.path());
    let (fake, log) = plant_fake_systemd_run(home.path(), "OOMPolicy");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let path = "/usr/local/bin:/usr/bin:/bin";
    let extra = [("WEFTON_TEST_SYSTEMD_RUN", fake.to_str().unwrap())];
    let setup = wefton_env(
        &setup_args(&answers),
        &data,
        home.path(),
        path,
        &connect,
        &extra,
    );
    let doctor = wefton_env(&["doctor"], &data, home.path(), path, &connect, &extra);
    let reports = [("setup", last_json(&setup)), ("doctor", last_json(&doctor))];
    for (name, report) in &reports {
        if report["canary"]["ran"] != true {
            // The stand-in answers every probe, so a missing scope is
            // this code's failure, never a skip; only a canary that
            // never reached the scope (no bubblewrap or user namespace
            // on this host) skips.
            if codes(report, "platform_faults")
                .contains(&"sandbox_user_scope_unavailable".to_owned())
            {
                panic!("{name}: the 249 stand-in refused the scope: {report}");
            }
            if std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref() != Ok("1") {
                eprintln!("SKIPPED ({name}): no bubblewrap/user namespace under the stand-in");
                return;
            }
            panic!("{name}: the canary did not run: {report}");
        }
        assert!(
            codes(report, "platform_faults").is_empty(),
            "{name}: no fault against a 249 manager: {report}"
        );
        let text = report.to_string();
        assert!(
            !text.contains("systemd said:"),
            "{name}: the strip stays silent: {report}"
        );
        assert!(
            !text.contains("delegate.conf"),
            "{name}: no delegation repair: {report}"
        );
    }
    let setup_report = &reports[0].1;
    assert_eq!(setup_report["canary"]["ran"], true, "{setup_report}");
    let checks = setup_report["canary"]["checks"].as_array().unwrap();
    assert!(
        checks.iter().all(|c| c["ok"] == true),
        "every canary check ran under the stand-in: {setup_report}"
    );
    let log_text = std::fs::read_to_string(&log).unwrap();
    // One invocation spans many lines (the verify script travels in
    // argv); each invocation starts at a `--user` header line.
    let calls: Vec<&str> = log_text
        .lines()
        .filter(|line| line.starts_with("--user "))
        .collect();
    assert!(
        calls.len() >= 2,
        "the stand-in saw probes and launches: {log_text}"
    );
    if calls.iter().any(|call| call.contains("OOMPolicy")) {
        assert!(
            calls.iter().any(|call| !call.contains("OOMPolicy")),
            "an OOMPolicy attempt was retried without it: {log_text}"
        );
    }
    eprintln!(
        "249-manager setup and doctor ran {}",
        env!("CARGO_BIN_EXE_wefton")
    );
}

/// A manager stricter than any shipped one (no real systemd refuses
/// `TasksMax`; 249 refuses `OOMPolicy`): the probe fails, and setup and
/// doctor show the manager's own first line in the fault detail while
/// prescribing no `Delegate=` change. Needs the `test-runtime` hooks
/// in the driven binary (see the 22.04 test above).
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_o01_refused_scope_keeps_systemds_first_line() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    let answers = home.path().join("answers.json");
    std::fs::write(&answers, br#"{"useDefaults":true}"#).unwrap();
    plant_fake_login(home.path());
    let (fake, _log) = plant_fake_systemd_run(home.path(), "TasksMax");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let path = "/usr/local/bin:/usr/bin:/bin";
    let extra = [("WEFTON_TEST_SYSTEMD_RUN", fake.to_str().unwrap())];
    let setup = wefton_env(
        &setup_args(&answers),
        &data,
        home.path(),
        path,
        &connect,
        &extra,
    );
    let doctor = wefton_env(&["doctor"], &data, home.path(), path, &connect, &extra);
    for (name, output) in [("setup", setup), ("doctor", doctor)] {
        let report = last_json(&output);
        let faults = report["platform_faults"].as_array().unwrap();
        let fault = faults
            .iter()
            .find(|fault| fault["code"] == "sandbox_user_scope_unavailable")
            .unwrap_or_else(|| panic!("{name}: the refusal files the scope fault: {report}"));
        let detail = fault["detail"].as_str().unwrap();
        assert!(
            detail.contains("systemd said: Unknown assignment: TasksMax="),
            "{name}: the detail quotes the manager: {report}"
        );
        assert!(
            fault.get("repair").is_none(),
            "{name}: a refusal carries no repair: {report}"
        );
        assert!(
            !report.to_string().contains("delegate.conf"),
            "{name}: no delegation repair is printed: {report}"
        );
    }
    eprintln!(
        "refused-scope setup and doctor ran {}",
        env!("CARGO_BIN_EXE_wefton")
    );
}

/// The write check is the only thing that may fail here: a directory planted
/// where the probe writes its file must surface as `sandbox_write_failed`, and
/// every other check must still pass. Removing the write probe makes this fail.
/// Test builds only: the plant switch does nothing in a release build.
#[cfg(feature = "test-runtime")]
#[test]
fn real_iso_o01_planted_write_fault_is_reported_alone() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    plant_fake_login(home.path());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let output = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", home.path())
        .env("WEFTON_LANG", "en")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("WEFTON_CANARY_PLANT_WRITE_FAULT", "1")
        .args(["doctor", "--data-dir"])
        .arg(&data)
        .current_dir(home.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let report = last_json(&output);
    assert_eq!(
        codes(&report, "platform_faults"),
        ["sandbox_write_failed"],
        "{report}"
    );
    assert!(!output.status.success());
    assert_eq!(report["canary"]["ran"], true, "{report}");
    let checks = report["canary"]["checks"].as_array().unwrap();
    let failing: Vec<_> = checks.iter().filter(|c| c["ok"] == false).collect();
    assert_eq!(failing.len(), 1, "{report}");
    assert_eq!(failing[0]["id"], "write_in_space", "{report}");
}

#[test]
fn real_iso_d04_doctor_flags_a_folder_that_was_never_opened() {
    let home = tempfile::tempdir_in("/var/tmp").unwrap();
    let data = home.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    for dir in include_str!("../../../isolation-backends/src/host_red_list.txt")
        .lines()
        .filter_map(|row| row.strip_prefix("D ~/"))
    {
        let path = home.path().join(dir);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("fixture"), b"fixture").unwrap();
    }
    let keyrings = home.path().join(".local/share/keyrings");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let search_path = "/usr/local/bin:/usr/bin:/bin";
    let normal = wefton(&["doctor"], &data, home.path(), search_path, &connect);
    let normal_report = last_json(&normal);
    assert!(normal.status.success(), "{normal_report}");
    let red = normal_report["canary"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "red_paths_unreadable")
        .unwrap();
    assert_eq!(red["ok"], true, "{normal_report}");
    let detail = red["detail"].as_str().unwrap();
    assert!(detail.contains("none readable"), "{detail}");
    eprintln!("{detail}");

    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("bwrap");
    let real_bwrap =
        wefton_isolation_backends::sandbox_canary::find_bwrap(Some(search_path.into()))
            .expect("real bubblewrap is required");
    let script = format!(
        r#"#!/usr/bin/python3
import os, sys
real = {real}
target = {target}
args = sys.argv[1:]
at = args.index('/host') + 1
args[at:at] = ['--ro-bind', target, '/host' + target]
os.execv(real, [real] + args)
"#,
        real = serde_json::to_string(real_bwrap.to_str().unwrap()).unwrap(),
        target = serde_json::to_string(keyrings.to_str().unwrap()).unwrap()
    );
    std::fs::write(&wrapper, script).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("{}:{search_path}", bin.display());
    let output = wefton(&["doctor"], &data, home.path(), &path, &connect);
    let report = last_json(&output);
    assert_eq!(
        codes(&report, "platform_faults"),
        ["red_paths_readable"],
        "{report}"
    );
    let check = report["canary"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "red_paths_unreadable")
        .unwrap();
    assert_eq!(check["ok"], false);
    let detail = check["detail"].as_str().unwrap();
    assert!(detail.contains("/host/var"), "{detail}");
}

/// An open folder with what could steer `setup` or `doctor` planted in it: neither command
/// reads any of it or runs the program, whichever way the folder is named.
#[cfg(target_os = "linux")]
#[test]
fn refused_data_folder_is_reported_without_reading_it() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir_all(data.join("sandbox")).unwrap();
    let marker = home.path().join("marker");
    let program = data.join("alert.sh");
    std::fs::write(
        &program,
        format!("#!/bin/sh\necho ran >> '{}'\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        data.join("sandbox/authority.json"),
        serde_json::json!({"backend": "bwrap", "binary": program}).to_string(),
    )
    .unwrap();
    // A named pipe tells whether anything opened the file to read it.
    let opened = Arc::new(AtomicBool::new(false));
    let pipes: Vec<_> = ["sandbox.json", "context.json", "red-list.txt"]
        .map(|name| data.join(name))
        .into();
    for pipe in &pipes {
        assert!(
            std::process::Command::new("mkfifo")
                .arg(pipe)
                .status()
                .unwrap()
                .success()
        );
        let (pipe, opened) = (pipe.clone(), opened.clone());
        std::thread::spawn(move || {
            let writer = std::fs::OpenOptions::new().write(true).open(pipe);
            opened.store(true, Ordering::SeqCst);
            drop(writer);
        });
    }
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o777)).unwrap();
    let pointer = home.path().join("config/wefton/config.json");
    std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
    let named = data.to_str().unwrap();
    for command in ["setup", "doctor"] {
        for source in ["flag", "env", "record", "other"] {
            let mut run = crate::harness::ext::wefton_command();
            run.env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path().join("config"))
                .env_remove("WEFTON_DATA_DIR")
                .current_dir(home.path());
            let _ = std::fs::remove_file(&pointer);
            match source {
                "env" => {
                    run.env("WEFTON_DATA_DIR", named).arg(command);
                }
                "record" => {
                    let record = serde_json::json!({"dataDir": named});
                    std::fs::write(&pointer, record.to_string()).unwrap();
                    run.arg(command);
                }
                "other" => {
                    run.args(["status", "--data-dir", named]);
                }
                _ => {
                    run.args([command, "--data-dir", named]);
                }
            }
            let output = run.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{command} {source}");
            assert!(
                !marker.exists(),
                "{command} {source}: a planted program ran"
            );
            assert!(
                !opened.load(Ordering::SeqCst),
                "{command} {source}: a file was read"
            );
            if source == "other" {
                assert!(stderr.contains("other users"), "{stderr}");
                continue;
            }
            let report: serde_json::Value = stdout
                .lines()
                .rev()
                .find_map(|line| serde_json::from_str(line).ok())
                .unwrap_or_else(|| panic!("{command} {source}: {stdout}{stderr}"));
            assert_eq!(report["ok"], false, "{report}");
            assert!(
                codes(&report, "platform_faults").contains(&"data_dir_mode".to_owned()),
                "{report}"
            );
        }
    }
    let names: std::collections::BTreeSet<_> = std::fs::read_dir(&data)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "alert.sh",
            "context.json",
            "red-list.txt",
            "sandbox",
            "sandbox.json"
        ]
        .map(str::to_owned)
        .into(),
        "nothing is changed"
    );
    // Let the waiting writers go.
    for pipe in &pipes {
        use std::os::unix::fs::OpenOptionsExt;
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(pipe);
    }
}
