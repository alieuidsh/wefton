//! The probe's sandbox with a made-up sign-in and a stand-in program that
//! prints what it can see.
use std::os::unix::fs::PermissionsExt;
use wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest;
use wefton_foundation::core_error::{JsonValue, WeftonError};

struct Fixture {
    home: crate::test_scratch::Scratch,
    data: crate::test_scratch::Scratch,
    program: std::path::PathBuf,
}

fn sha_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn fixture() -> Fixture {
    let home = crate::test_scratch::Scratch::new("probe").unwrap();
    let data = crate::test_scratch::Scratch::new("probe-data").unwrap();
    let logins = data.join("logins");
    let codex = logins.join("openai.codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(codex.join("auth.json"), "made-up-sign-in\n").unwrap();
    std::fs::set_permissions(
        codex.join("auth.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    std::fs::write(home.join("notes"), "not for the probe\n").unwrap();
    let program = home.join("stand-in");
    let script = format!(
        "#!/bin/sh\n\
         echo home=$HOME codex=$CODEX_HOME\n\
         echo sees: $(ls -A \"$HOME\")\n\
         cat \"$HOME/auth.json\"\n\
         (echo more >> \"$HOME/auth.json\") 2>/dev/null && echo written || echo read-only\n\
         test -e {0} && echo person-home-seen || echo person-home-absent\n",
        home.join("notes").display()
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    Fixture {
        home,
        data,
        program,
    }
}

#[allow(unsafe_code)]
fn run(fixture: &Fixture, needs: &[&str]) -> Result<String, WeftonError> {
    // No scoping here: this unit binary owns no re-entry dispatch,
    // so it pins the pre-scoping guest behavior (the border test
    // pins the scoped shape with the real helper). SAFETY: every
    // caller runs in a process of its own (see above).
    unsafe {
        std::env::set_var(crate::desktop_launch::FORCE_NO_LANDLOCK_ENV, "1");
    }
    // A usage query names its install: the data folder whose lock file
    // guards it, and the digest of the program it starts.
    let digest = sha_hex(&std::fs::read(&fixture.program).unwrap());
    let out = crate::linux_bubblewrap::run_bubblewrap_usage_query(
        &crate::launch_table::Launch::usage_query(),
        Some(std::path::Path::new("/usr/bin/bwrap")),
        &UsageQueryLaunchRequest {
            project_id: "p".into(),
            runtime_id: "openai.codex".into(),
            launch_context_ref: "wefton-usage-launch:p".into(),
            effective_os_identity: "user".into(),
            executable: fixture.program.to_string_lossy().into_owned(),
            args: vec![],
            stdin: vec![],
            credential_reference: None,
            access_requirements: needs.iter().map(|need| need.to_string()).collect(),
            timeout_ms: 20_000,
            until: None,
            executable_digest: Some(digest),
            turn: None,
        },
        Some(&fixture.home),
        &crate::bwrap_launch::login::PersonVars::none(),
        Some(&fixture.data),
    );
    unsafe {
        std::env::remove_var(crate::desktop_launch::FORCE_NO_LANDLOCK_ENV);
    }
    out
}

fn reason(error: WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("{other:?}"),
    }
}

fn mk_private_dir(path: &std::path::Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn write_private(path: &std::path::Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        mk_private_dir(parent);
        let mut cur = parent;
        while let Some(name) = cur.file_name().and_then(|n| n.to_str()) {
            let _ = std::fs::set_permissions(cur, std::fs::Permissions::from_mode(0o700));
            if name == "logins" {
                break;
            }
            match cur.parent() {
                Some(next) => cur = next,
                None => break,
            }
        }
    }
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn agy_probe_uses_its_isolated_home() {
    let data = crate::test_scratch::Scratch::new("agy-probe-data").unwrap();
    mk_private_dir(&data.join("logins"));
    mk_private_dir(&data.join("logins/google.agy"));
    let probe = super::prepare("google.agy", &data).unwrap();
    assert!(probe.args.windows(3).any(|args| args
        == [
            "--setenv",
            "GEMINI_HOME",
            "/tmp/wefton-usage-home/.gemini/antigravity-cli"
        ]));
    assert!(
        probe
            .args
            .windows(2)
            .any(|args| args == ["--dir", "/tmp/wefton-usage-home/.gemini/antigravity-cli"])
    );
    assert!(
        probe
            .args
            .windows(3)
            .any(|args| args == ["--setenv", "AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1"])
    );
}

/// A usage probe beside a running agy turn is refused through the one
/// door: the turn's SHARED hold keeps the probe's EXCLUSIVE take out,
/// and the probe never waits.
#[test]
fn a_probe_beside_a_running_agy_turn_stays_out() {
    // A dropped lock stays held while a pre-exec child of any thread keeps
    // the descriptor, so this immediate re-take runs with no spawner beside.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "a_probe_beside_a_running_agy_turn_stays_out",
    ) {
        return;
    }
    let data = crate::test_scratch::Scratch::new("agy-probe-busy").unwrap();
    mk_private_dir(&data.join("logins"));
    mk_private_dir(&data.join("logins/google.agy"));
    let turn = crate::login_holder::lock_for_turn(&data, "google.agy").unwrap();
    assert!(turn.is_some(), "the turn holds the place");
    let error = super::prepare("google.agy", &data).map(|_| ()).unwrap_err();
    assert_eq!(reason(error), "usage_probe_sign_in_running");
    drop(turn);
    super::prepare("google.agy", &data).unwrap();
}

/// A probe excludes another probe. Only agy also excludes a turn:
/// Grok and Copilot turn with private copies beside the probe.
#[test]
fn a_turn_stays_out_until_the_probe_ends() {
    // A dropped lock stays held while a pre-exec child of any thread keeps
    // the descriptor, so this immediate re-take runs with no spawner beside.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "a_turn_stays_out_until_the_probe_ends",
    ) {
        return;
    }
    for (runtime, rel) in [
        ("google.agy", "logins/google.agy"),
        ("xai.grok", "logins/xai.grok"),
        ("github.copilot", "logins/github.copilot"),
    ] {
        let data = crate::test_scratch::Scratch::new("probe-first").unwrap();
        mk_private_dir(&data.join("logins"));
        mk_private_dir(&data.join(rel));
        if runtime == "xai.grok" {
            write_private(&data.join("logins/xai.grok/auth.json"), br#"{"token":"t"}"#);
        } else if runtime == "github.copilot" {
            write_private(
                &data.join("logins/github.copilot/config.json"),
                br#"{"token":"t"}"#,
            );
        }
        let probe = super::prepare(runtime, &data).unwrap();
        let error = super::prepare(runtime, &data).map(|_| ()).unwrap_err();
        assert_eq!(reason(error), "usage_probe_running");
        if runtime == "google.agy" {
            assert!(probe.folder_lock.is_some());
            assert!(crate::login_holder::try_lock_for_probe(&data, runtime).is_err());
        } else {
            assert!(probe.seeded.is_some());
            let turn = crate::test_scratch::Scratch::new("probe-beside-turn").unwrap();
            let _seed = crate::login_holder::seed_for_turn(
                &turn,
                std::path::Path::new(""),
                &data,
                runtime,
                "worker",
            )
            .unwrap()
            .unwrap();
            let file = if runtime == "xai.grok" {
                ".grok/auth.json"
            } else {
                ".copilot/config.json"
            };
            let copy = turn.join(file);
            assert_eq!(std::fs::read(&copy).unwrap(), br#"{"token":"t"}"#);
            std::fs::write(&copy, br#"{"token":"new"}"#).unwrap();
            let other = probe.seat_dir.as_ref().unwrap().join(file);
            assert_eq!(std::fs::read(other).unwrap(), br#"{"token":"t"}"#);
            // Private copies: no vendor lock is held during the probe.
            let lock_path = crate::login_holder::lock_path(&data, runtime);
            let file = std::fs::File::open(&lock_path).unwrap();
            use std::os::fd::AsRawFd;
            #[allow(unsafe_code)]
            let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            assert_eq!(free, 0, "{runtime}: lock free during probe");
        }
        drop(probe);
        if runtime == "google.agy" {
            let free = crate::login_holder::try_lock_for_probe(&data, runtime).unwrap();
            assert!(free.is_some(), "{runtime}: free after the probe");
        } else {
            let seat2 = crate::test_scratch::Scratch::new("probe-free").unwrap();
            let free = crate::login_holder::seed_for_probe(
                &seat2,
                std::path::Path::new(""),
                &data,
                runtime,
            )
            .unwrap();
            assert!(free.is_some(), "{runtime}: free after the probe");
        }
    }
    // agy turns hold the place SHARED: beside a running probe (which
    // holds it EXCLUSIVE) that hold cannot be taken without waiting.
    let data = crate::test_scratch::Scratch::new("probe-first-agy").unwrap();
    mk_private_dir(&data.join("logins"));
    mk_private_dir(&data.join("logins/google.agy"));
    let probe = super::prepare("google.agy", &data).unwrap();
    let lock_file =
        std::fs::File::open(crate::login_holder::lock_path(&data, "google.agy")).unwrap();
    use std::os::fd::AsRawFd;
    // SAFETY: flock on a descriptor this test owns.
    #[allow(unsafe_code)]
    let shared = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
    assert_ne!(shared, 0, "a shared turn hold stays out beside the probe");
    drop(probe);
    // SAFETY: as above.
    #[allow(unsafe_code)]
    let shared = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
    assert_eq!(shared, 0, "the turn hold goes after the probe");
}

#[test]
fn the_probe_sees_the_sign_in_and_nothing_else_of_the_home() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "the_probe_sees_the_sign_in_and_nothing_else_of_the_home",
    ) {
        return;
    }
    let fixture = fixture();
    let out = run(&fixture, &["isolated-usage-query", "login-beside-turns"]).unwrap();
    // The probe reads its own private copy (writable, like a
    // turn's); the person's file is not bound at all.
    assert_eq!(
        out,
        "home=/tmp/wefton-usage-home codex=/tmp/wefton-usage-home\n\
         sees: auth.json\n\
         made-up-sign-in\n\
         written\n\
         person-home-absent\n"
    );
    // A runtime without leave gets no sign-in at all.
    let without = run(&fixture, &["isolated-usage-query"]).unwrap();
    assert!(!without.contains("made-up-sign-in"), "{without}");
}

#[test]
fn the_probe_never_waits_for_a_sign_in_or_another_probe() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "the_probe_never_waits_for_a_sign_in_or_another_probe",
    ) {
        return;
    }
    let fixture = fixture();
    let locks = fixture.data.join("locks");
    std::fs::create_dir_all(&locks).unwrap();
    let needs = ["isolated-usage-query", "login-beside-turns"];
    for (file, expected) in [
        ("login-openai.codex.lock", "usage_probe_sign_in_running"),
        ("usage-openai.codex.lock", "usage_probe_running"),
    ] {
        let held = std::fs::File::create(locks.join(file)).unwrap();
        held.lock().unwrap();
        let error = run(&fixture, &needs).unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Unsupported
        );
        assert_eq!(reason(error), expected);
        held.unlock().unwrap();
    }
    run(&fixture, &needs).unwrap();
}

#[test]
#[allow(unsafe_code)]
fn the_source_input_stays_open_until_it_has_answered() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "the_source_input_stays_open_until_it_has_answered",
    ) {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    // Same guard as `run` below: no re-entry dispatch here.
    // SAFETY: this test runs in a process of its own (see above).
    unsafe {
        std::env::set_var(crate::desktop_launch::FORCE_NO_LANDLOCK_ENV, "1");
    }
    let home = crate::test_scratch::Scratch::new("heldwire").unwrap();
    let program = home.join("stand-in");
    std::fs::write(
        &program,
        "#!/bin/sh\nread request\nif timeout 0.3 cat >/dev/null; then exit 3; fi\necho '{\"id\":2}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let data = crate::test_scratch::Scratch::new("heldwire-data").unwrap();
    let digest = sha_hex(&std::fs::read(&program).unwrap());
    let out = crate::linux_bubblewrap::run_bubblewrap_usage_query(
        &crate::launch_table::Launch::usage_query(),
        Some(std::path::Path::new("/usr/bin/bwrap")),
        &UsageQueryLaunchRequest {
            project_id: "p".into(),
            runtime_id: "openai.codex".into(),
            launch_context_ref: "wefton-usage-launch:p".into(),
            effective_os_identity: "user".into(),
            executable: program.to_string_lossy().into_owned(),
            args: vec![],
            stdin: vec!["{\"ask\":1}".into()],
            credential_reference: None,
            access_requirements: vec!["isolated-usage-query".into()],
            timeout_ms: 20_000,
            until: Some("\"id\":2".into()),
            executable_digest: Some(digest),
            turn: None,
        },
        None,
        &crate::bwrap_launch::login::PersonVars::none(),
        Some(&data),
    )
    .unwrap();
    assert!(out.contains("\"id\":2"), "{out}");
    unsafe {
        std::env::remove_var(crate::desktop_launch::FORCE_NO_LANDLOCK_ENV);
    }
}

/// Over every runtime: the person's file is not bound at all; the
/// probe gets its own seeded copies in its seat folder. These
/// copies are removed when the probe ends.
#[test]
fn a_probe_never_writes_a_sign_in_that_renews() {
    let fixture = fixture();
    for (rel, content) in [
        ("logins/meta.muse/muse/auth.json", br#"{"token":"t"}"#),
        ("logins/xai.grok/auth.json", br#"{"token":"t"}"#),
        ("logins/github.copilot/config.json", br#"{"token":"t"}"#),
    ] {
        write_private(&fixture.data.join(rel), content);
    }
    let mut checked = 0;
    for runtime in [
        "openai.codex",
        "meta.muse",
        "xai.grok",
        "grok",
        "github.copilot",
        "copilot",
        "google.agy",
        "pi.pi",
        "unverified.demo",
    ] {
        if !crate::login_holder::uses_seat_copies(runtime) {
            continue;
        }
        checked += 1;
        let login = crate::usage_probe::prepare(runtime, &fixture.data).unwrap();
        let data_prefix = fixture.data.to_string_lossy().into_owned();
        let bound_from_holder = login.args.windows(2).any(|pair| {
            pair[0].ends_with("bind")
                && pair[1].starts_with(&data_prefix)
                && pair[1].contains("/logins/")
        });
        assert!(
            !bound_from_holder,
            "{runtime}: probe must never live-bind the holder directly: {:?}",
            login.args
        );
    }
    assert_eq!(checked, 6);
}

/// Between-turns probes find their sign-in where a turn would: Antigravity
/// under its own `GEMINI_HOME`, Copilot under its own `COPILOT_HOME`.
#[test]
fn between_turns_probes_carry_their_own_sign_in_home() {
    let fixture = fixture();
    write_private(
        &fixture
            .data
            .join("logins/google.agy/antigravity-oauth-token-unified"),
        br#"{"token":"t"}"#,
    );
    write_private(
        &fixture.data.join("logins/github.copilot/config.json"),
        br#"{"token":"t"}"#,
    );
    for (runtime, home, dirs) in [
        (
            "google.agy",
            (
                "GEMINI_HOME",
                "/tmp/wefton-usage-home/.gemini/antigravity-cli",
            ),
            vec![
                "/tmp/wefton-usage-home/.gemini",
                "/tmp/wefton-usage-home/.gemini/antigravity-cli",
            ],
        ),
        (
            "github.copilot",
            ("COPILOT_HOME", "/tmp/wefton-usage-home/.copilot"),
            vec!["/tmp/wefton-usage-home/.copilot"],
        ),
    ] {
        let login = crate::usage_probe::prepare(runtime, &fixture.data).unwrap();
        assert!(
            login
                .args
                .windows(3)
                .any(|a| a[0] == "--setenv" && a[1] == home.0 && a[2] == home.1),
            "{runtime}: {:?}",
            login.args
        );
        for dir in dirs {
            assert!(
                login
                    .args
                    .windows(2)
                    .any(|a| a[0] == "--dir" && a[1] == dir),
                "{runtime}: {dir} in {:?}",
                login.args
            );
        }
    }
}

/// The filter for the arguments of `usage_probe::prepare` comes from the start
/// of the usage query itself: the source gets none of the three key calls.
#[cfg(target_arch = "x86_64")]
#[test]
fn real_iso_keyring_usage_query_refuses_the_key_calls() {
    if !crate::self_executable::tests::alone(
        module_path!(),
        "real_iso_keyring_usage_query_refuses_the_key_calls",
    ) {
        return;
    }
    let fixture = fixture();
    let source = fixture.home.join("calls.c");
    // keyctl GET_KEYRING_ID of the session, add_key with nothing (a filtered
    // call answers EPERM before the kernel looks at it), request_key.
    std::fs::write(
        &source,
        "#include <errno.h>\n#include <stdio.h>\n#include <sys/syscall.h>\n#include <unistd.h>\n\
         static void say(const char *what, long r) { printf(\"%s %s\\n\", what, r < 0 && errno == EPERM ? \"EPERM\" : \"reached\"); }\n\
         int main(void) {\n\
         say(\"keyctl\", syscall(SYS_keyctl, 0, -3, 0));\n\
         say(\"add_key\", syscall(SYS_add_key, \"user\", 0, 0, 0, -3));\n\
         say(\"request_key\", syscall(SYS_request_key, \"user\", \"wefton-probe-absent\", 0, 0));\n\
         return 0; }\n",
    )
    .unwrap();
    let built = std::process::Command::new("cc")
        .arg("-o")
        .arg(&fixture.program)
        .arg(&source)
        .status();
    if !built.as_ref().is_ok_and(std::process::ExitStatus::success) {
        assert!(
            std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
            "WEFTON_REQUIRE_REAL_BWRAP=1 but the probe cannot be compiled"
        );
        eprintln!("SKIP usage query key calls: no C compiler");
        return;
    }
    // Positive control: outside the sandbox the calls reach the kernel.
    let open = std::process::Command::new(&fixture.program)
        .output()
        .unwrap();
    let open = String::from_utf8_lossy(&open.stdout).into_owned();
    assert!(open.contains("keyctl reached"), "{open}");
    let out = run(&fixture, &["isolated-usage-query", "login-beside-turns"]).unwrap();
    assert_eq!(out, "keyctl EPERM\nadd_key EPERM\nrequest_key EPERM\n");
}

#[test]
fn r4_step3_usage_probe_refuses_when_all_slots_full() {
    let data = crate::test_scratch::Scratch::new("r4-s3-usage-full").unwrap();
    write_private(
        &data.join("logins/xai.grok/auth.json"),
        br#"{"refresh_token":"rt-1"}"#,
    );
    let tmp = data.join("tmp");
    mk_private_dir(&tmp);
    let pid = std::process::id();
    for slot in 0..64u32 {
        mk_private_dir(&tmp.join(format!("usage-probe-{pid}-{slot}")));
    }
    let err = super::prepare("xai.grok", &data).map(|_| ()).unwrap_err();
    let msg = err.message.clone();
    assert_eq!(reason(err), "usage_probe_lock_unavailable");
    assert!(
        msg.contains("no durable probe folder"),
        "expected durable-folder refusal message, got: {msg}"
    );
    assert!(
        !data
            .join("logins/xai.grok/auth.json.wefton-pending")
            .exists(),
        "must not lend or leave pending record when all slots are full"
    );
}

/// A probe stays a probe in every
/// wait. While `wefton login` holds the vendor lock, dropping the
/// probe waits the 10 s finalize window (never 47 s behind its own
/// usage lock) and keeps its seat folder with the uncollected renewal,
/// which the next seed settles.
#[test]
fn twomuse_probe_drop_waits_ten_seconds_and_keeps_uncollected_seat() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let data = crate::test_scratch::Scratch::new("twomuse-probe-drop").unwrap();
    let holder = data.join("logins/xai.grok/auth.json");
    write_private(&holder, br#"{"refresh_token":"rt-1"}"#);
    let probe = super::prepare("xai.grok", &data).unwrap();
    let seat_dir = probe.seat_dir.clone().expect("probe seat folder");
    std::fs::write(
        seat_dir.join(".grok/auth.json"),
        br#"{"refresh_token":"rt-2"}"#,
    )
    .unwrap();
    // `wefton login` holds the vendor lock past the finalize window.
    let acquired = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let data_dir = data.to_path_buf();
    let (taken, free) = (Arc::clone(&acquired), Arc::clone(&release));
    let busy = std::thread::spawn(move || {
        let _lock = crate::login_holder::lock_holder(
            &data_dir,
            "xai.grok",
            true,
            Duration::ZERO,
            crate::login_holder::LockCaller::SignIn,
        )
        .unwrap();
        taken.store(true, Ordering::Release);
        let end = Instant::now() + Duration::from_secs(60);
        while !free.load(Ordering::Acquire) {
            assert!(Instant::now() < end, "release never came");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let end = Instant::now() + Duration::from_secs(10);
    while !acquired.load(Ordering::Acquire) {
        assert!(
            Instant::now() < end,
            "the holder thread never took the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    drop(probe);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(30),
        "the probe waited out its own usage lock: {elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(9),
        "the probe left before its finalize window: {elapsed:?}"
    );
    assert!(
        seat_dir.join(".grok/auth.json").exists(),
        "the uncollected seat folder is kept"
    );
    let seats_dir = data.join("logins/xai.grok/.wefton-seats");
    let records = std::fs::read_dir(&seats_dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
        .count();
    assert_eq!(records, 1, "the probe's record stays for recovery");
    release.store(true, Ordering::Release);
    busy.join().unwrap();
    // The next seed settles the kept renewal.
    let settle = crate::test_scratch::Scratch::new("twomuse-probe-drop-next").unwrap();
    let next = crate::login_holder::seed_for_turn(
        &settle,
        std::path::Path::new(""),
        &data,
        "xai.grok",
        "b",
    )
    .unwrap()
    .unwrap();
    assert!(
        std::fs::read_to_string(&holder).unwrap().contains("rt-2"),
        "the kept renewal reached the holder"
    );
    let _ = next.collect();
}

/// A bad first look is judged only under the vendor
/// lock, and the probe never waits. Wide rights with no renewal
/// running are still refused as bad permissions; the same file
/// beside a running renewal reports a running sign-in, never bad
/// permissions; and a good first look goes on as before.
#[test]
fn probe_judges_bad_rights_only_under_the_vendor_lock() {
    let data = crate::test_scratch::Scratch::new("probe-r5-rights").unwrap();
    write_private(
        &data.join("logins/openai.codex/auth.json"),
        br#"{"tokens":{"refresh_token":"rt-1","access_token":"a-1"}}"#,
    );
    // Good at the first look: the probe goes on (young file, no vendor call).
    super::prepare("openai.codex", &data).unwrap();
    // Really wrong with no renewal running: still bad permissions.
    std::fs::set_permissions(
        data.join("logins/openai.codex/auth.json"),
        std::fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    let error = super::prepare("openai.codex", &data)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(reason(error), crate::login_holder::BAD_RIGHTS);
    // The same file beside a running renewal: running, not bad rights.
    let renewal = crate::login_holder::lock_holder(
        &data,
        "openai.codex",
        true,
        std::time::Duration::from_secs(5),
        crate::login_holder::LockCaller::Turn,
    )
    .unwrap();
    let error = super::prepare("openai.codex", &data)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(reason(error), "usage_probe_sign_in_running");
    drop(renewal);
    // The lock free again: bad permissions once more.
    let error = super::prepare("openai.codex", &data)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(reason(error), crate::login_holder::BAD_RIGHTS);
}
