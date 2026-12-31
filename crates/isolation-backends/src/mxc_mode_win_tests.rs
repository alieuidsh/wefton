use super::*;
use crate::mxc_mode::{
    REQUIRED_CHECKS, RecordRead, WeftonBuild, in_progress_json, read_record, required_check,
};
use crate::mxc_mode_judge::assemble;
use std::sync::atomic::AtomicUsize;

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn data_dir(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("wefton-mxc-{name}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const VM: OsBuild = OsBuild::new(26300, 10251);

fn build() -> WeftonBuild {
    WeftonBuild {
        version: "0.1.0".into(),
        source: "c".repeat(40),
        exe_sha256: "a".repeat(64),
    }
}

fn passing_record() -> ProbeRecord {
    ProbeRecord {
        os: VM,
        wefton: build(),
        probed_at_ms: 1,
        checks: REQUIRED_CHECKS
            .iter()
            .map(|check| CheckLine::new(check.id, format!("{}: seen", check.passing[0])))
            .collect(),
    }
}

fn marker() -> String {
    in_progress_json(VM, &build(), 2)
}

/// A data directory holding a passing record written the way the probe writes it.
fn with_passing_record(name: &str) -> PathBuf {
    let data = data_dir(name);
    let session = begin_probe(&data, &marker()).expect("begin");
    session.finish(&passing_record()).expect("finish");
    assert_eq!(read_record(&data), RecordRead::Present(passing_record()));
    data
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn record_state(error: &WeftonError) -> String {
    match error.details.get("record_state") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

#[test]
fn os_build_reads_on_this_host() {
    let os = read_os_build().expect("build and update number");
    assert!(os.build >= 10_240, "{os}");
}

/// A valid record behind a junctioned control folder is never read.
#[test]
fn a_junctioned_control_folder_is_never_read() {
    let elsewhere = with_passing_record("junction-target");
    let data = data_dir("junction");
    let status = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(data.join(CONTROL_DIR))
        .arg(elsewhere.join(CONTROL_DIR))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(read_record_bytes(&data).is_err());
    assert_eq!(read_record(&data), RecordRead::Unreadable);
    // The probe does not write through it either.
    let error = begin_probe(&data, &marker()).err().expect("refused");
    assert_eq!(reason(&error), "control_dir_unusable");
    assert_eq!(
        read_record(&elsewhere),
        RecordRead::Present(passing_record())
    );
    let _ = std::fs::remove_dir(data.join(CONTROL_DIR));
}

/// A hard-linked record (link count 2) is never read.
#[test]
fn a_hard_linked_record_is_never_read() {
    let data = with_passing_record("hardlink");
    std::fs::hard_link(record_path(&data), data.join("second-name.json")).unwrap();
    assert_eq!(read_record(&data), RecordRead::Unreadable);
    std::fs::remove_file(data.join("second-name.json")).unwrap();
    assert_eq!(read_record(&data), RecordRead::Present(passing_record()));
}

/// A symbolic link at the record's name is never followed (skipped when this account may
/// not create symbolic links).
#[test]
fn a_linked_record_is_never_followed() {
    let data = with_passing_record("symlink");
    let target = data.join("real.json");
    std::fs::rename(record_path(&data), &target).unwrap();
    if std::os::windows::fs::symlink_file(&target, record_path(&data)).is_err() {
        eprintln!("symbolic links not permitted for this account; skipped");
        return;
    }
    assert_eq!(read_record(&data), RecordRead::Unreadable);
}

/// A control folder that is not owner-only, or a record that did not come from the probe
/// (inherited permissions), is never read.
#[test]
fn a_folder_or_record_that_is_not_owner_only_is_never_read() {
    let data = data_dir("open-folder");
    std::fs::create_dir(data.join(CONTROL_DIR)).unwrap();
    std::fs::write(record_path(&data), passing_record().to_json().to_string()).unwrap();
    assert_eq!(read_record(&data), RecordRead::Unreadable);

    let data = with_passing_record("inherited");
    std::fs::remove_file(record_path(&data)).unwrap();
    std::fs::write(record_path(&data), passing_record().to_json().to_string()).unwrap();
    assert_eq!(read_record(&data), RecordRead::Unreadable);
}

/// A record the probe could not clear (read-only, or held open without delete sharing)
/// is not read either, so a re-probe that cannot start never leaves it in force.
#[test]
fn a_record_the_probe_cannot_clear_is_not_read() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let data = with_passing_record("held");
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(record_path(&data))
        .unwrap();
    assert_eq!(read_record(&data), RecordRead::Unreadable);
    let error = begin_probe(&data, &marker()).err().expect("refused");
    assert_eq!(reason(&error), "record_not_cleared");
    drop(held);

    let data = with_passing_record("readonly");
    let mut permissions = std::fs::metadata(record_path(&data)).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(record_path(&data), permissions.clone()).unwrap();
    assert_eq!(read_record(&data), RecordRead::Unreadable);
    let error = begin_probe(&data, &marker()).err().expect("refused");
    assert_eq!(reason(&error), "record_not_cleared");
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(record_path(&data), permissions).unwrap();
}

/// Starting a probe replaces an earlier pass with the in-progress marker before anything
/// runs; a probe that stops (dropped session), or whose result cannot be written, leaves the
/// marker, never the earlier pass.
#[test]
fn a_reprobe_never_leaves_an_earlier_pass_in_force() {
    let data = with_passing_record("reprobe");
    let session = begin_probe(&data, &marker()).expect("begin");
    assert_eq!(
        read_record(&data),
        RecordRead::Incomplete { started_at_ms: 2 }
    );
    drop(session);
    assert_eq!(
        read_record(&data),
        RecordRead::Incomplete { started_at_ms: 2 }
    );

    let session = begin_probe(&data, &marker()).expect("begin");
    crate::win_mxc_os::DURABILITY_FAIL.with(|flag| flag.set(true));
    let error = session.finish(&passing_record()).err();
    crate::win_mxc_os::DURABILITY_FAIL.with(|flag| flag.set(false));
    let error = error.expect("write refused");
    assert_eq!(reason(&error), "record_write_failed");
    assert_eq!(record_state(&error), "incomplete");
    assert_eq!(
        read_record(&data),
        RecordRead::Incomplete { started_at_ms: 2 }
    );

    // When even the marker cannot be written, the earlier pass is removed instead.
    let data = with_passing_record("no-marker");
    crate::win_mxc_os::DURABILITY_FAIL.with(|flag| flag.set(true));
    let error = begin_probe(&data, &marker()).err();
    crate::win_mxc_os::DURABILITY_FAIL.with(|flag| flag.set(false));
    let error = error.expect("refused");
    assert_eq!(reason(&error), "record_marker_failed");
    assert_eq!(record_state(&error), "cleared");
    assert_eq!(read_record(&data), RecordRead::Missing);
}

/// A folder planted at the old staging name does not stop a
/// re-probe from replacing an earlier pass.
#[test]
fn a_planted_staging_folder_does_not_keep_an_earlier_pass() {
    let data = with_passing_record("staging");
    std::fs::create_dir(data.join(CONTROL_DIR).join("mxc-probe.json.tmp")).unwrap();
    let session = begin_probe(&data, &marker()).expect("begin");
    assert!(matches!(read_record(&data), RecordRead::Incomplete { .. }));
    let mut failed = passing_record();
    failed.checks[1] = CheckLine::new("control_loopback", "failed: no listener");
    session.finish(&failed).expect("finish");
    match read_record(&data) {
        RecordRead::Present(record) => assert!(!record.passed()),
        other => panic!("{other:?}"),
    }
}

/// A second probe on the same data directory refuses while the first holds the lock, and
/// writes nothing.
#[test]
fn a_second_probe_refuses_while_one_runs() {
    let data = with_passing_record("busy");
    let first = begin_probe(&data, &marker()).expect("begin");
    let error = begin_probe(&data, &in_progress_json(VM, &build(), 3))
        .err()
        .expect("busy");
    assert_eq!(reason(&error), crate::mxc_mode::REASON_PROBE_BUSY);
    assert_eq!(record_state(&error), "unchanged");
    assert_eq!(
        read_record(&data),
        RecordRead::Incomplete { started_at_ms: 2 }
    );
    drop(first);
    assert!(begin_probe(&data, &marker()).is_ok());
}

struct Harness {
    scratch: PathBuf,
    control: PathBuf,
    outbound: String,
    _service: std::net::TcpListener,
}

fn harness(name: &str) -> Harness {
    let root = data_dir(name);
    let service = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let outbound = service.local_addr().unwrap().to_string();
    let scratch = root.join("scratch");
    let control = root.join(CONTROL_DIR);
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::create_dir_all(&control).unwrap();
    Harness {
        scratch,
        control,
        outbound,
        _service: service,
    }
}

fn inputs<'a>(h: &'a Harness, exe: &'a Path) -> CanaryInputs<'a> {
    CanaryInputs {
        scratch: &h.scratch,
        exe,
        outbound: &h.outbound,
        git: Some(PathBuf::from(r"C:\tools\git\cmd\git.exe")),
        control: &h.control,
    }
}

/// When the library does not confirm the tier, no fixture is written, no permission is
/// changed and nothing is launched.
#[test]
fn nothing_is_prepared_or_launched_before_the_tier_answer() {
    let h = harness("no-tier");
    let exe = std::env::current_exe().unwrap();
    let lines = run_canary_with(&inputs(&h, &exe), &|_| Err("tier none".into()), &|_, _| {
        panic!("launched without a tier")
    });
    assert!(!h.scratch.join("outside").exists());
    assert!(!h.scratch.join("outside-users").exists());
    let line = |id: &str| lines.iter().find(|l| l.id == id).expect(id).clone();
    assert!(!line("container_tier").ok);
    let fixtures = line("control_fixtures");
    assert!(!fixtures.ok);
    assert!(fixtures.observed.starts_with("not_run:"), "{fixtures:?}");
    assert!(!line("launch_network_open").ok);
}

/// The canary's own wiring yields exactly the required lines: with a library that answers
/// the tier and children that observe what is expected, the assembled record is complete and
/// passes; each launch carries its own nonce in the environment and its digest in the request.
#[test]
fn the_canary_emits_the_complete_record_shape() {
    let h = harness("shape");
    let exe = std::env::current_exe().unwrap();
    let fake_run = |request: mxc_sdk::v1::ContainerRequest, nonce: &str| {
        let env = request.environment.clone().unwrap_or_default();
        assert!(env.iter().any(|(k, v)| k == NONCE_ENV && v == nonce));
        let arg = request
            .command
            .split_whitespace()
            .last()
            .unwrap()
            .to_owned();
        let child = Request::from_arg(&arg).expect("request");
        assert_eq!(child.nonce_sha256, nonce_digest(nonce));
        let results = child
            .checks
            .iter()
            .map(|(id, _)| crate::mxc_mode_child::Observation {
                id: id.clone(),
                observed: format!("{}: fake", required_check(id).unwrap().passing[0]),
            })
            .collect();
        Ok(LaunchSeen {
            report: Report {
                results,
                nonce: nonce.to_owned(),
                token: "appContainer=true".into(),
            },
            warnings: Vec::new(),
            nonce: nonce.to_owned(),
        })
    };
    let lines = run_canary_with(&inputs(&h, &exe), &|_| Ok("tier fake".into()), &fake_run);
    assert!(
        h.scratch
            .join("outside-users")
            .join("users-readable.txt")
            .exists()
    );
    let mut all = vec![CheckLine::new("os_floor", "ok: 26300.10251")];
    all.extend(lines);
    let record = ProbeRecord {
        os: VM,
        wefton: build(),
        probed_at_ms: 1,
        checks: assemble(all),
    };
    assert_eq!(record.integrity(), Ok(()));
    assert!(record.passed(), "{:?}", record.first_failed());
}
