use super::*;
use wefton_contracts::runtime_list::community::{
    COMMUNITY_CONSENT, COMMUNITY_WARNING, CommunityLaunchCurrent, resolve_community_launch,
};

fn record(accepted: &str) -> CommunityAdmissionRecord {
    CommunityAdmissionRecord {
        runtime_id: "unverified.demo".into(),
        manifest_sha256: "a".repeat(64),
        executable_sha256: "b".repeat(64),
        pinned_files: vec![],
        os: "linux".into(),
        arch: "x86_64".into(),
        data_dir_identity: "/data".into(),
        machine_id: "machine".into(),
        agent_name: "demo".into(),
        binary_path: "/opt/demo".into(),
        models: vec![],
        protocol_version: 1,
        version: "1.0.0".into(),
        actor: "human:ann".into(),
        accepted_warning: accepted.into(),
        admitted_at: "unix:1".into(),
    }
}

fn current(record: &CommunityAdmissionRecord) -> CommunityLaunchCurrent {
    CommunityLaunchCurrent {
        runtime_id: record.runtime_id.clone(),
        os: record.os.clone(),
        arch: record.arch.clone(),
        data_dir_identity: record.data_dir_identity.clone(),
        machine_id: record.machine_id.clone(),
        executable_sha256: record.executable_sha256.clone(),
        pinned_files: vec![],
        manifest_sha256: record.manifest_sha256.clone(),
        denied: false,
        now_verified: false,
    }
}

#[test]
fn which_network_each_seat_gets() {
    use NetworkMode::{Full, None as Offline};
    let confirmed = record(COMMUNITY_CONSENT);
    let old = record(COMMUNITY_WARNING);
    // The program as it is now against the record a person confirmed.
    let unmatched = |change: fn(&mut CommunityLaunchCurrent)| {
        let mut now = current(&confirmed);
        change(&mut now);
        resolve_community_launch(&confirmed, &now)
            .expect_err("a changed program does not match")
            .reason
    };
    assert!(resolve_community_launch(&confirmed, &current(&confirmed)).is_ok());
    let hash_changed = unmatched(|now| now.executable_sha256 = "c".repeat(64));
    let new_version = unmatched(|now| {
        now.executable_sha256 = "d".repeat(64);
        now.manifest_sha256 = "e".repeat(64);
    });
    let rows: [(&str, Evidence<'_>, Result<&str, &str>); 6] = [
        (
            "vendor verified",
            Evidence::Vendor { verifiable: true },
            Ok("vendor_verified"),
        ),
        (
            "vendor id not verifiable",
            Evidence::Vendor { verifiable: false },
            Err("vendor_unverified"),
        ),
        (
            "community confirmed",
            Evidence::Community(&confirmed),
            Ok("community_confirmed"),
        ),
        (
            "community not confirmed",
            Evidence::Community(&old),
            Err("community_not_confirmed"),
        ),
        (
            "community hash changed",
            Evidence::CommunityUnmatched {
                reason: hash_changed,
            },
            Err("runtime_binary_changed"),
        ),
        (
            "community new version",
            Evidence::CommunityUnmatched {
                reason: new_version,
            },
            Err("runtime_binary_changed"),
        ),
    ];
    for (name, evidence, full) in rows {
        assert_eq!(
            decide(Full, &evidence).map(|seat| (seat.mode, seat.why)),
            full.map(|why| (Full, why)),
            "{name}, full"
        );
        assert_eq!(
            decide(Offline, &evidence),
            Ok(SeatNetwork {
                mode: Offline,
                why: "project_setting"
            }),
            "{name}, none"
        );
    }
}

#[test]
fn redfull_p1_old_consent_still_resolves_for_offline() {
    // An admission made with the previous consent sentence
    // (base d1a50fb9) must still launch offline ("gets no network"), not
    // fail as an incomplete record. Currently it fails with
    // selected_launch_unverified, breaking old data folders even for
    // isolated turns.
    let old_consent = "This runtime is community / unverified: neither wefton nor a vendor has checked it. In a project it can read the project and this computer's files except home folders, the temporary folder and the protected list (from home folders only the project, the tool chains it uses and folders you opened). It uses the project's network, which is full unless you set it to none, so it can send what it reads and can reach servers on this computer. In the project it writes only in its worktree.";
    let rec = record(old_consent);
    let now = current(&rec);
    let launched = resolve_community_launch(&rec, &now);
    assert!(
        launched.is_ok(),
        "old-consent record should still resolve (offline), got: {launched:?}"
    );
    // And it must NOT count as network-confirmed (Full still re-asks).
    assert!(
        !wefton_contracts::runtime_list::community::network_confirmed(&rec),
        "old consent must not grant Full network"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn redfull_p1_probe_survives_fd_exhaustion() {
    // Landlock_scoping_available() must ask
    // the kernel for its ABI (GET_ABI, no fd), not try create_ruleset (needs
    // an fd). Under per-process fd exhaustion (EMFILE) the current probe
    // reports false on a kernel that HAS scope (ABI 7 here), so a
    // shared-network turn would run UNSCOPED (fail-open) while doctor (run
    // later, fds freed) says scoped. GET_ABI stays correct under exhaustion.
    use rustix::process::{Resource, getrlimit, setrlimit};
    use wefton_isolation_backends::desktop_launch::landlock_scoping_available;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    const CHILD: &str = "WEFTON_TEST_EMFILE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // Lowering RLIMIT_NOFILE in this process would starve sibling tests.
        let name = "app_entry::seat_network::tests::redfull_p1_probe_survives_fd_exhaustion";
        let result = run_bounded(BoundedSpec {
            program: std::env::current_exe().unwrap().to_str().unwrap().into(),
            args: vec!["--exact".into(), name.into(), "--nocapture".into()],
            env: [(CHILD.into(), "1".into())].into(),
            cwd: std::env::current_dir().unwrap(),
            stdin: BoundedStdin::Null,
            timeout: std::time::Duration::from_secs(15),
            cleanup: std::time::Duration::from_secs(2),
            max_output: 8192,
            stdout_cap: 4096,
            stderr_cap: 4096,
            appcontainer_sid: None,
        });
        assert!(
            result.exit_code() == Some(0)
                && String::from_utf8_lossy(&result.stdout).contains("probe checked under EMFILE"),
            "child: {} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let before = landlock_scoping_available();
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = Some(limit.current.unwrap_or(128).min(128));
    setrlimit(Resource::Nofile, limit).unwrap();
    let mut held = Vec::new();
    let mut last_errno = None;
    for _ in 0..=128 {
        match std::fs::File::open("/dev/null") {
            Ok(file) => held.push(file),
            Err(error) => {
                last_errno = error.raw_os_error();
                break;
            }
        }
    }
    let during = landlock_scoping_available();
    drop(held);
    assert_eq!(last_errno, Some(libc::EMFILE));
    assert_eq!(during, before, "scoping probe changed under EMFILE");
    println!("probe checked under EMFILE");
}

#[test]
#[cfg(target_os = "linux")]
fn redfull_p1_non_utf8_helper_does_not_silently_skip_scope() {
    // A helper path that is not valid
    // UTF-8 (install dir with non-UTF8 bytes) makes helper_usable() false,
    // so wrap_shared_network_runtime() silently returns the argv unwrapped
    // on a kernel that HAS scope. The turn then runs UNSCOPED while doctor
    // (probe true) says scoped. Must not silently skip: either handle the
    // bytes or refuse the Full turn (fail closed).
    use std::os::unix::ffi::OsStrExt;
    use wefton_isolation_backends::desktop_launch::{
        landlock_scoping_available, wrap_shared_network_runtime,
    };
    if !landlock_scoping_available() {
        eprintln!("SKIP: kernel lacks Landlock scoping");
        return; // old kernel: no scope to skip
    }
    let bytes = b"/bin/wefton-\xff";
    let helper = std::path::Path::new(std::ffi::OsStr::from_bytes(bytes));
    assert!(helper.to_str().is_none(), "sanity: non-UTF8");
    let runtime = vec!["/opt/wefton/codex".to_owned(), "app-server".to_owned()];
    // The wrap fails closed, so the turn is refused with its
    // reason instead of running unscoped.
    let out = wrap_shared_network_runtime(helper, runtime, false);
    assert_eq!(
        out,
        Err("shared_network_helper_unusable"),
        "non-UTF8 helper must refuse the Full turn with its reason, not run it unscoped"
    );
}

#[test]
fn redfull_p1_en_consent_names_other_services_like_zh() {
    // The EN admission sentence lists
    // "(desktop, session bus)" without etc./other, while ZH has "等" and the
    // task lists X11, session bus, OTHER user services, wefton's own sockets.
    // EN is incomplete vs ZH and vs the threat list; add etc./other.
    use wefton_contracts::runtime_list::community::{COMMUNITY_CONSENT, COMMUNITY_CONSENT_ZH_TW};
    assert!(
        COMMUNITY_CONSENT_ZH_TW.contains("等"),
        "sanity: ZH names etc."
    );
    let en_has_etc = COMMUNITY_CONSENT.contains("etc")
        || COMMUNITY_CONSENT.contains("such as")
        || COMMUNITY_CONSENT.contains("other")
        || COMMUNITY_CONSENT.contains("including");
    assert!(
        en_has_etc,
        "EN consent omits other abstract-socket services (task: other user services, wefton's own sockets); ZH has 等, EN has only '(desktop, session bus)': {COMMUNITY_CONSENT:?}"
    );
}

#[test]
fn redfull_r2_older_confirmation_asks_again_only_for_full() {
    // An admission made with an earlier confirmation
    // number still resolves (turns without network start as before); only
    // the full network asks for the new confirmation, with one sentence
    // saying why. Never does a changed sentence stop a turn it does not
    // concern.
    use NetworkMode::{Full, None as Offline};
    use wefton_contracts::runtime_list::community::{COMMUNITY_CONSENT_V1, COMMUNITY_CONSENT_V2};
    for old in [COMMUNITY_CONSENT_V1, COMMUNITY_CONSENT_V2] {
        let rec = record(old);
        assert!(
            resolve_community_launch(&rec, &current(&rec)).is_ok(),
            "an earlier confirmation still resolves"
        );
        assert_eq!(
            decide(Full, &Evidence::Community(&rec)),
            Err("community_confirmation_outdated"),
            "full asks for the new confirmation"
        );
        assert_eq!(
            decide(Offline, &Evidence::Community(&rec)).map(|seat| seat.why),
            Ok("project_setting"),
            "offline starts as before"
        );
        let error = refused("unverified.demo", "community_confirmation_outdated");
        assert!(
            error
                .message
                .contains("now also names what the full network reaches"),
            "one sentence says why: {}",
            error.message
        );
        assert!(
            error.message.contains("wefton runtime community add"),
            "the refusal names the re-add command: {}",
            error.message
        );
        assert!(
            error.message.contains("完整網路"),
            "the refusal stays bilingual: {}",
            error.message
        );
    }
}
