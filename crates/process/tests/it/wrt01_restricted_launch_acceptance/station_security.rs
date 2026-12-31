//! Window-station security: stamped DACL checks, revocation, live-install refusal and preflight.
use super::*;

/// A logon-session station that another process left open to other principals
/// is refused `session_station_unsafe` before any process exists, and is not used.
#[test]
fn looser_session_station_is_refused_before_any_process() {
    let _serial = serial();
    let dir = workdir("loose");
    let null = std::ptr::null_mut();
    // Create-or-open the same unnamed station the launch uses.
    let station = unsafe { CreateWindowStationW(std::ptr::null(), 0, 0x0006_0103, null) };
    assert!(
        !station.is_null(),
        "logon-session station opens with WRITE_DAC"
    );
    let mut original_dacl = null;
    let mut original = null;
    assert_eq!(
        unsafe {
            GetSecurityInfo(
                station,
                7,
                4,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut original_dacl,
                std::ptr::null_mut(),
                &mut original,
            )
        },
        0
    );
    let mut text = std::ptr::null_mut();
    assert_ne!(
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                original,
                1,
                4,
                &mut text,
                std::ptr::null_mut(),
            )
        },
        0
    );
    let mut len = 0usize;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    let current = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe { LocalFree(text.cast()) };
    let loose = format!("{current}(A;;0x2;;;WD)");
    let mut descriptor = null;
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&loose).as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        },
        0
    );
    let (mut present, mut defaulted, mut acl) = (0i32, 0i32, null);
    assert_ne!(
        unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) },
        0
    );
    assert_eq!(
        unsafe { SetSecurityInfo(station, 7, 4, null, null, acl, null) },
        0,
        "Everyone ACE added to the station"
    );

    let job = restricted_job();
    let outcome = spawn_restricted_suspended(
        &job,
        &child_request("sleep", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    );
    let restored = unsafe { SetSecurityInfo(station, 7, 4, null, null, original_dacl, null) };
    unsafe {
        LocalFree(descriptor);
        LocalFree(original);
        CloseWindowStation(station);
    }
    assert_eq!(restored, 0, "station DACL restored");
    let error = outcome.expect_err("a looser station must be refused");
    assert_eq!(reason(&error), "session_station_unsafe", "{error:?}");
    assert_eq!(
        error.details.get("field"),
        Some(&JsonValue::String("dacl".to_string()))
    );
    assert!(job.member_pids().unwrap().is_empty());
    assert_eq!(
        verify_job(&job).unwrap(),
        JobVerification::ActiveProcesses(0)
    );
    no_own_desktop_left();
}

/// DACL of a window station / desktop handle as `D:` SDDL (test fixture side).
pub(super) fn object_dacl(handle: RawHandle) -> String {
    object_security(handle, 0x4)
}

/// Security of a window station / desktop handle as SDDL for `info` (0x4 DACL, 0x10 label).
fn object_security(handle: RawHandle, info: u32) -> String {
    let mut descriptor = std::ptr::null_mut();
    let none: *mut RawHandle = std::ptr::null_mut();
    assert_eq!(
        unsafe { GetSecurityInfo(handle, 7, info, none, none, none, none, &mut descriptor) },
        0,
        "user object security readable"
    );
    let mut text = std::ptr::null_mut();
    assert_ne!(
        unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                1,
                info,
                &mut text,
                std::ptr::null_mut(),
            )
        },
        0
    );
    let mut len = 0usize;
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe {
        LocalFree(text.cast());
        LocalFree(descriptor);
    }
    value
}

/// How many ACEs of the SDDL name `sid`.
fn aces_naming(sddl: &str, sid: &str) -> usize {
    sddl.split('(')
        .skip(1)
        .filter(|ace| {
            ace.split(')')
                .next()
                .unwrap_or_default()
                .ends_with(&format!(";{sid}"))
        })
        .count()
}

/// Sets the DACL of a window station / desktop handle from `D:` SDDL (test fixture side).
fn set_object_dacl(handle: RawHandle, sddl: &str) {
    let mut descriptor = std::ptr::null_mut();
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        },
        0,
        "fixture SDDL {sddl}"
    );
    let (mut present, mut defaulted, mut acl) = (0i32, 0i32, std::ptr::null_mut());
    unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) };
    let null = std::ptr::null_mut();
    let code = unsafe { SetSecurityInfo(handle, 7, 0x4, null, null, acl, null) };
    unsafe { LocalFree(descriptor) };
    assert_eq!(code, 0, "fixture DACL set: {sddl}");
}

/// `D:` SDDL with every ACE naming `sid` removed, and a new first ACE `first` (fixture).
fn replace_sid_aces(sddl: &str, sid: &str, first: &str) -> String {
    let body = sddl.strip_prefix("D:").unwrap_or(sddl);
    let at = body.find('(').unwrap_or(body.len());
    let kept: String = body[at..]
        .split('(')
        .skip(1)
        .filter(|ace| !ace.trim_end_matches(')').ends_with(&format!(";{sid}")))
        .map(|ace| format!("({ace}"))
        .collect();
    format!("D:{}{first}{kept}", &body[..at])
}

fn install_environment_sid() -> String {
    let plan = plan(true);
    plan.restricting_sids()[1].clone()
}

/// A PARTIAL deny for E already first on WinSta0 / WinSta0\Default (rights the
/// child does not even ask for: READSCREEN on the station, SWITCHDESKTOP on the desktop) is not
/// protection. The production launch must put the full deny first before the child runs, so
/// the child still cannot open WinSta0 or Default; the stamped full deny is first afterwards.
#[test]
fn partial_interactive_deny_is_replaced_before_the_child_starts() {
    let _serial = serial();
    let environment = install_environment_sid();
    let station = unsafe { OpenWindowStationW(wide("WinSta0").as_ptr(), 0, 0x0006_0000) };
    assert!(!station.is_null(), "test host opens WinSta0 with WRITE_DAC");
    let desktop = unsafe { OpenDesktopW(wide("Default").as_ptr(), 0, 0, 0x0006_0000) };
    assert!(
        !desktop.is_null(),
        r"test host opens WinSta0\Default with WRITE_DAC"
    );
    for (handle, partial) in [
        (station, format!("(D;;0x200;;;{environment})")),
        (desktop, format!("(D;;0x100;;;{environment})")),
    ] {
        let planted = replace_sid_aces(&object_dacl(handle), &environment, &partial);
        set_object_dacl(handle, &planted);
    }
    let dir = workdir("partial-deny");
    let running = launch(
        restricted_job(),
        &plan(true),
        &child_request("report", dir.path().to_path_buf(), &[]),
    );
    let line = running.line("WRT01 restricted=");
    let station_after = object_dacl(station);
    let desktop_after = object_dacl(desktop);
    unsafe {
        CloseDesktop(desktop);
        CloseWindowStation(station);
    }
    assert_eq!(
        field(&line, "winsta0"),
        "0",
        "{line}; WinSta0 now {station_after}"
    );
    assert_eq!(
        field(&line, "default_desktop"),
        "0",
        "{line}; Default now {desktop_after}"
    );
    for (after, partial) in [
        (&station_after, ["0x200", "0x200"]),
        (&desktop_after, ["0x100", "CR"]),
    ] {
        let first: Vec<&str> = after
            .strip_prefix("D:")
            .and_then(|body| body.split('(').nth(1))
            .unwrap_or_default()
            .trim_end_matches(')')
            .split(';')
            .collect();
        assert!(
            first.len() == 6 && first[0] == "D" && first[5] == environment,
            "first ACE is a deny for E: {after}"
        );
        assert!(
            !partial.contains(&first[2]),
            "the first deny is the full one, not the planted partial: {after}"
        );
    }
    drop(running);
    no_own_desktop_left();
    // The row's own removal path takes the planted partial and the stamped full deny away again.
    revoke_window_objects(&environment).expect("revocation");
}

fn alternate_station() -> RawHandle {
    // Opens (never needs to create: a launch just used it) the logon-session station.
    let station =
        unsafe { CreateWindowStationW(std::ptr::null(), 0, 0x0002_0000, std::ptr::null_mut()) };
    assert!(!station.is_null(), "logon-session station opens");
    station
}

/// What restricted launches stamp (deny on WinSta0 and Default; deny + grant for
/// E on the alternate station, which keeps the medium label and gets no owner WRITE_OWNER entry)
/// never accumulates across launches, and the row's own removal path takes all of it away; a
/// launch afterwards stamps it again.
#[test]
fn revocation_removes_what_launches_stamped_and_launches_do_not_accumulate() {
    let _serial = serial();
    let environment = install_environment_sid();
    let owner = owner_sid();
    let dir = workdir("revoke");
    // Start from no stamps at all (earlier tests or runs may have left them for the session).
    revoke_window_objects(&environment).expect("start clean");
    // Keep the logon-session station alive for the whole test (on a host where nothing else holds
    // it, it would otherwise go away between launches and revocation would find nothing there).
    let held = hold_alternate_station();
    let counts = || {
        let winsta0 = unsafe { OpenWindowStationW(wide("WinSta0").as_ptr(), 0, 0x0002_0000) };
        let default = unsafe { OpenDesktopW(wide("Default").as_ptr(), 0, 0, 0x0002_0000) };
        let station = alternate_station();
        assert!(!winsta0.is_null() && !default.is_null());
        let station_dacl = object_dacl(station);
        let label = object_security(station, 0x10);
        let result = (
            aces_naming(&object_dacl(winsta0), &environment),
            aces_naming(&object_dacl(default), &environment),
            aces_naming(&station_dacl, &environment),
            station_dacl.contains(&format!("(A;;WO;;;{owner})")),
            label.contains("(ML;;NW;;;LW)"),
            format!(
                "WinSta0 {} | Default {} | station {station_dacl} {label}",
                object_dacl(winsta0),
                object_dacl(default)
            ),
        );
        unsafe {
            CloseDesktop(default);
            CloseWindowStation(winsta0);
            CloseWindowStation(station);
        }
        result
    };
    for round in 0..2 {
        let running = launch(
            restricted_job(),
            &plan(true),
            &child_request("report", dir.path().to_path_buf(), &[]),
        );
        let line = running.line("WRT01 restricted=");
        assert_eq!(field(&line, "winsta0"), "0", "{line}");
        let (winsta0, default, station, write_owner, low, text) = counts();
        assert_eq!(
            (winsta0, default, station),
            (1, 1, 2),
            "one E ACE on WinSta0 and Default, deny + grant on the station after launch {round}: {text}"
        );
        assert!(!low, "station keeps the medium label: {text}");
        assert!(!write_owner, "no owner WRITE_OWNER entry: {text}");
        drop(running);
    }
    no_own_desktop_left();
    let removed = revoke_window_objects(&environment).expect("revocation");
    assert!(
        removed >= 4,
        "deny x2 + station deny + grant removed, got {removed}"
    );
    let (winsta0, default, station, write_owner, low, text) = counts();
    assert_eq!(
        (winsta0, default, station),
        (0, 0, 0),
        "nothing naming E is left: {text}"
    );
    assert!(!write_owner, "owner WRITE_OWNER grant removed: {text}");
    assert!(!low, "Low label removed: {text}");
    assert_eq!(
        revoke_window_objects(&environment).expect("second revocation"),
        0,
        "revocation is idempotent"
    );
    let running = launch(
        restricted_job(),
        &plan(true),
        &child_request("report", dir.path().to_path_buf(), &[]),
    );
    let line = running.line("WRT01 restricted=");
    assert_eq!(
        field(&line, "winsta0"),
        "0",
        "stamped again after revocation: {line}"
    );
    drop(running);
    unsafe { CloseWindowStation(held) };
    no_own_desktop_left();
}

/// A restricted child that cannot initialise on its station / desktop
/// (STATUS_DLL_INIT_FAILED 0xc0000142) is reported by the launch primitive's wait as
/// `restricted_child_init_failed` naming the desktop, never as a plain exit code. Forced here by
/// denying E on the alternate station between create and resume.
#[test]
fn restricted_child_that_cannot_initialise_is_a_named_refusal() {
    let _serial = serial();
    let environment = install_environment_sid();
    let dir = workdir("init-fail");
    let job = restricted_job();
    let suspended = spawn_restricted_suspended(
        &job,
        &child_request("report", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    )
    .expect("restricted child created");
    let station =
        unsafe { OpenWindowStationW(wide(&alternate_station_name()).as_ptr(), 0, 0x0006_0000) };
    assert!(!station.is_null(), "alternate station opens with WRITE_DAC");
    let original = object_dacl(station);
    set_object_dacl(
        station,
        &replace_sid_aces(
            &original,
            "S-1-0-0",
            &format!("(D;;0xf037f;;;{environment})"),
        ),
    );
    let child = suspended.resume().expect("resume");
    let outcome = wait_process_bounded(&child, Instant::now() + Duration::from_secs(60));
    set_object_dacl(station, &original);
    unsafe { CloseWindowStation(station) };
    let error = outcome.expect_err("an init failure is not an exit code");
    assert_eq!(reason(&error), "restricted_child_init_failed", "{error:?}");
    assert_eq!(
        error.details.get("exit_code"),
        Some(&JsonValue::String("0xc0000142".to_string()))
    );
    assert!(
        matches!(error.details.get("desktop"), Some(JsonValue::String(desktop))
            if desktop.starts_with(&alternate_station_name()) && desktop.contains("wefton-rt-")),
        "{error:?}"
    );
    assert!(
        matches!(error.details.get("message_zh_tw"), Some(JsonValue::String(text)) if !text.is_ascii())
    );
    drop(child);
    assert!(matches!(
        terminate_job(&job, Instant::now() + Duration::from_secs(60)),
        Ok(JobVerification::ActiveProcesses(0))
    ));
    no_own_desktop_left();
}

/// Opens the logon-session station, creating it the way the product does (deny for E on all but
/// the agent mask first, owner, SYSTEM, E with the agent mask, medium label) when it does not
/// exist, and keeps it alive while the handle lives.
fn hold_alternate_station() -> RawHandle {
    let environment = install_environment_sid();
    let sddl = format!(
        "D:(D;;0xd031d;;;{environment})(A;;0xF037F;;;{})(A;;GA;;;SY)(A;;0x20062;;;{environment})",
        owner_sid(),
    );
    let mut descriptor = std::ptr::null_mut();
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&sddl).as_ptr(),
                1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        },
        0
    );
    let attributes = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor,
        inherit: 0,
    };
    let station = unsafe {
        CreateWindowStationW(
            std::ptr::null(),
            0,
            0x0006_0103,
            std::ptr::addr_of!(attributes) as RawHandle,
        )
    };
    unsafe { LocalFree(descriptor) };
    assert!(!station.is_null(), "logon-session station opens");
    station
}

#[test]
fn another_install_refuses_while_live_and_its_leftover_allow_is_dropped() {
    let _serial = serial();
    let other = "S-1-5-21-424242-424242-7001-1000";
    struct Revoke(&'static str);
    impl Drop for Revoke {
        fn drop(&mut self) {
            let _ = revoke_window_objects(self.0);
        }
    }
    let _revoke = Revoke(other);
    let held = hold_alternate_station();
    let dir = workdir("other");
    let other_plan =
        RestrictedTokenPlan::new("S-1-5-21-424242-424242-7001-100000", other, None).unwrap();
    let other_tree = launch(
        restricted_job(),
        &other_plan,
        &child_request("sleep", dir.path().to_path_buf(), &[]),
    );
    let station = || {
        let handle = alternate_station();
        let dacl = object_dacl(handle);
        unsafe { CloseWindowStation(handle) };
        dacl
    };
    assert_eq!(aces_naming(&station(), other), 2, "{}", station());

    let job = restricted_job();
    let error = match spawn_restricted_suspended(
        &job,
        &child_request("sleep", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    ) {
        Ok(_) => panic!("a launch beside another install's live agent must be refused"),
        Err(error) => error,
    };
    assert_eq!(reason(&error), "session_station_unsafe", "{error:?}");
    for (key, value) in [("field", "live_install"), ("principal", other)] {
        assert_eq!(
            error.details.get(key),
            Some(&JsonValue::String(value.to_string())),
            "{error:?}"
        );
    }
    assert!(
        matches!(error.details.get("pid"), Some(JsonValue::String(pid)) if pid.parse::<u32>().is_ok_and(|pid| pid != 0)),
        "{error:?}"
    );
    assert_eq!(
        wefton_process::win_process::install_sid_holders(&[other.to_string()]).unwrap(),
        vec![(other.to_string(), owned_process_id(&other_tree.child))],
        "the other install's live agent holds its SID"
    );

    // Job accounting can reach zero just before the process handle signals.
    let stop = |running: Running| {
        let end = Instant::now() + Duration::from_secs(60);
        terminate_job(running.job(), end).unwrap();
        wait_process_bounded(&running.child, end).unwrap();
    };
    stop(other_tree);
    assert_eq!(
        wefton_process::win_process::install_sid_holders(&[other.to_string()]).unwrap(),
        Vec::new(),
        "no process holds a dead install's SID"
    );
    let left = station();
    assert_eq!(aces_naming(&left, other), 2, "{left}");
    let running = launch(
        restricted_job(),
        &plan(true),
        &child_request("report", dir.path().to_path_buf(), &[]),
    );
    let line = running.line("WRT01 restricted=");
    assert_eq!(field(&line, "restricted"), "1", "{line}");
    let after = station();
    assert_eq!(
        aces_naming(&after, other),
        1,
        "the leftover allow went, its deny stayed: {after}"
    );
    assert!(
        after
            .to_ascii_lowercase()
            .contains(&format!("(d;;0xd031d;;;{other})").to_ascii_lowercase()),
        "{after}"
    );
    stop(running);
    let local = plan(true);
    for active in [&other_plan, &local].into_iter().cycle().take(8) {
        let running = launch(
            restricted_job(),
            active,
            &child_request("report", dir.path().to_path_buf(), &[]),
        );
        let line = running.line("WRT01 restricted=");
        assert_eq!(field(&line, "restricted"), "1", "{line}");
        assert_eq!(
            aces_naming(&station(), other),
            if std::ptr::eq(active, &local) { 1 } else { 2 }
        );
        stop(running);
    }
    unsafe { CloseWindowStation(held) };
}

/// If the agent token would not get what user32 needs on its station, the
/// launch refuses `restricted_window_access_denied` BEFORE any process exists (AccessCheck with
/// the restricted token), instead of creating a child that dies at DLL init.
#[test]
fn station_the_agent_cannot_attach_to_is_refused_before_any_process() {
    let _serial = serial();
    let environment = install_environment_sid();
    let dir = workdir("preflight");
    let station = hold_alternate_station();
    let original = object_dacl(station);
    set_object_dacl(
        station,
        &replace_sid_aces(&original, "S-1-0-0", &format!("(D;;0x40;;;{environment})")),
    );
    let job = restricted_job();
    let outcome = spawn_restricted_suspended(
        &job,
        &child_request("report", dir.path().to_path_buf(), &[]),
        &plan(true),
        &TestWindowLedger,
        None,
    );
    set_object_dacl(station, &original);
    unsafe { CloseWindowStation(station) };
    let error = outcome.expect_err("a station the agent cannot attach to is refused");
    assert_eq!(
        reason(&error),
        "restricted_window_access_denied",
        "{error:?}"
    );
    assert_eq!(
        error.details.get("field"),
        Some(&JsonValue::String("station".to_string()))
    );
    assert!(job.member_pids().unwrap().is_empty());
    assert_eq!(
        verify_job(&job).unwrap(),
        JobVerification::ActiveProcesses(0)
    );
    no_own_desktop_left();
}

/// Whatever DACL the logon-session station had (created by wefton,
/// or Windows' own template on a station that already existed), the restricted child cannot open
/// its own station for WRITE_DAC, WRITE_OWNER, DELETE or the other write-class rights, cannot
/// rewrite its DACL, and a later launch still starts.
#[test]
fn restricted_child_cannot_change_its_own_station() {
    let _serial = serial();
    let dir = workdir("own-station");
    let running = launch(
        restricted_job(),
        &plan(true),
        &child_request("own_station", dir.path().to_path_buf(), &[]),
    );
    let line = running.line("WRT01 own_station");
    let station = alternate_station();
    let sddl = object_security(station, 0x1 | 0x4 | 0x10);
    unsafe { CloseWindowStation(station) };
    for right in [
        "write_dac",
        "write_owner",
        "delete",
        "clipboard",
        "create_desktop",
        "write_attributes",
        "read_screen",
        "setdacl",
    ] {
        assert_eq!(field(&line, right), "0", "{right}: {line}; station {sddl}");
    }
    // The station is bounded for E only: the first ACE is the deny for E, the label stays medium,
    // and the user's own (non-agent) processes keep their full use of the shared station.
    let environment = install_environment_sid();
    assert!(
        sddl.contains(&format!("D:(D;;0xd031d;;;{environment})")),
        "deny for E first: {sddl}"
    );
    assert!(!sddl.contains("(ML;;NW;;;LW)"), "medium label: {sddl}");
    let user = unsafe { OpenWindowStationW(wide(field(&line, "name")).as_ptr(), 0, 0x000F_037F) };
    assert!(
        !user.is_null(),
        "the user's process still opens the station with every right"
    );
    unsafe { CloseWindowStation(user) };
    drop(running);
    let again = launch(
        restricted_job(),
        &plan(true),
        &child_request("report", dir.path().to_path_buf(), &[]),
    );
    let report = again.line("WRT01 restricted=");
    assert_eq!(field(&report, "restricted"), "1", "{report}");
    drop(again);
    no_own_desktop_left();
}
