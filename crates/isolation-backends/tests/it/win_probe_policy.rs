#![cfg(windows)]

use std::io::Read;
use std::time::{Duration, Instant};

#[allow(unsafe_code)]
fn child_report() -> String {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::IsProcessInJob;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass};
    use windows::core::BOOL;
    type InfoFn = unsafe extern "system" fn(
        *mut std::ffi::c_void,
        i32,
        *mut std::ffi::c_void,
        u32,
        *mut u32,
    ) -> i32;
    type HandleFn = unsafe extern "system" fn() -> *mut std::ffi::c_void;
    type ThreadDesktopFn = unsafe extern "system" fn(u32) -> *mut std::ffi::c_void;
    // SAFETY: every handle queried below is borrowed from the OS for this process only.
    unsafe {
        let lib =
            windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::w!("user32.dll"))
                .expect("user32");
        let addr = |name: &str| {
            windows::Win32::System::LibraryLoader::GetProcAddress(
                lib,
                windows::core::PCSTR(name.as_ptr()),
            )
            .expect("user32 export")
        };
        let get_info: InfoFn = std::mem::transmute_copy(&addr("GetUserObjectInformationW\0"));
        let get_station: HandleFn = std::mem::transmute_copy(&addr("GetProcessWindowStation\0"));
        let get_desktop: ThreadDesktopFn = std::mem::transmute_copy(&addr("GetThreadDesktop\0"));
        let name_of = |handle: *mut std::ffi::c_void| -> String {
            let mut buffer = [0u16; 128];
            let mut needed = 0u32;
            let ok = get_info(
                handle,
                2,
                buffer.as_mut_ptr().cast::<std::ffi::c_void>(),
                (buffer.len() * 2) as u32,
                &mut needed,
            );
            assert!(ok != 0, "UOI_NAME query failed");
            let len = buffer
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(buffer.len());
            String::from_utf16_lossy(&buffer[..len])
        };
        let station = get_station();
        let desktop = get_desktop(windows::Win32::System::Threading::GetCurrentThreadId());
        let mut flags: [u32; 3] = [0; 3];
        let mut needed = 0u32;
        let ok = get_info(
            station,
            1,
            flags.as_mut_ptr().cast::<std::ffi::c_void>(),
            std::mem::size_of_val(&flags) as u32,
            &mut needed,
        );
        assert!(ok != 0, "UOI_FLAGS query failed");
        let mut in_job = BOOL(0);
        let job_ok = IsProcessInJob(GetCurrentProcess(), None, &mut in_job).is_ok();
        let k32 =
            windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::w!("kernel32.dll"))
                .expect("kernel32");
        type GetInfoFn = unsafe extern "system" fn(HANDLE, i32, *mut std::ffi::c_void, u32) -> i32;
        let get_process_info: GetInfoFn = std::mem::transmute_copy(
            &windows::Win32::System::LibraryLoader::GetProcAddress(
                k32,
                windows::core::PCSTR(c"GetProcessInformation".as_ptr() as *const u8),
            )
            .expect("GetProcessInformation"),
        );
        let mut memory_priority: u32 = 0;
        let mem_ok = get_process_info(
            GetCurrentProcess(),
            0,
            std::ptr::addr_of_mut!(memory_priority).cast::<std::ffi::c_void>(),
            4,
        ) != 0;
        format!(
            "station={}\ndesktop={}\nwsf={}\npriority={}\nmemory_priority={} injob={}",
            name_of(station),
            name_of(desktop),
            flags[2] & 0x1,
            GetPriorityClass(GetCurrentProcess()),
            if mem_ok { memory_priority } else { 99 },
            job_ok && in_job.as_bool()
        )
    }
}

fn assert_report(report: &str) {
    let field = |key: &str| {
        report
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap_or_else(|| panic!("missing {key} in child report: {report}"))
    };
    assert!(
        field("station=").starts_with("Service-0x0-") && field("station=").ends_with('$'),
        "station must be the system-chosen private station: {report}"
    );
    assert!(
        field("desktop=").starts_with("WeftonDesk-"),
        "desktop must be private: {report}"
    );
    assert_eq!(field("wsf="), "0", "station must be non-visible: {report}");
    assert_eq!(
        field("priority="),
        "16384",
        "priority must be below normal: {report}"
    );
    assert_eq!(
        field("memory_priority="),
        "2 injob=true",
        "memory priority must be low and child in job: {report}"
    );
}

#[test]
fn windows_probe_child_reports_desktop_priority_cpu_and_job_limits() {
    if std::env::var_os("POLICY_CHILD_MARKER").is_some() {
        println!("{}", child_report());
        return;
    }
    let exe = std::env::current_exe().expect("test exe");
    let dir = std::env::temp_dir().join(format!("wefton-policy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let helper = dir.join("policy-helper.exe");
    std::fs::copy(&exe, &helper).expect("copy helper");

    let job = wefton_process::win_process::create_job().expect("job");
    let pinned = std::fs::File::open(&helper).expect("pinned helper");
    let mut env = wefton_contracts::child_env::ChildEnvironment::new();
    env.insert("POLICY_CHILD_MARKER".into(), "1".into());
    if let Some(root) = std::env::var_os("SystemRoot") {
        env.insert("SystemRoot".into(), root.to_string_lossy().into_owned());
    }
    env.insert("TEMP".into(), dir.to_string_lossy().into_owned());
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: helper.to_string_lossy().into_owned(),
        argv: vec![
            "win_probe_policy::windows_probe_child_reports_desktop_priority_cpu_and_job_limits"
                .into(),
            "--exact".into(),
            "--nocapture".into(),
        ],
        cwd: dir.clone(),
        environment: env.clone(),
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "policy-test".into(),
            phase: "run".into(),
            remaining_ms: 30_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let handle = wefton_process::win_process::spawn_in_job_checked(&job, &request, Some(&pinned))
        .expect("checked spawn must succeed");
    let (flags, rate) = wefton_process::win_process::job_cpu_rate(&job).expect("job cpu rate");
    assert!(flags & 0x1 != 0 && flags & 0x4 != 0, "cpu flags {flags:#x}");
    assert_eq!(rate, 1250);
    let (limit_flags, active, memory) =
        wefton_process::win_process::job_limits(&job).expect("job limits");
    assert!(
        limit_flags & 0x8 != 0 && limit_flags & 0x200 != 0,
        "limit flags {limit_flags:#x}"
    );
    assert_eq!(active, 32);
    assert_eq!(memory, 6 * 1024 * 1024 * 1024);
    let mut stdout = handle.take_stdout().expect("stdout");
    let mut stderr = handle.take_stderr().expect("stderr");
    let deadline = Instant::now() + Duration::from_secs(60);
    let code = wefton_process::win_process::wait_process_bounded(&handle, deadline)
        .expect("child must exit");
    let mut report = String::new();
    stdout.read_to_string(&mut report).expect("read report");
    let mut child_stderr = String::new();
    stderr
        .read_to_string(&mut child_stderr)
        .expect("read stderr");
    assert_eq!(
        code, 0,
        "child stdout: {report} child stderr: {child_stderr}"
    );
    assert_report(&report);
    match wefton_process::win_process::terminate_job(&job, Instant::now() + Duration::from_secs(60))
    {
        Ok(wefton_process::win_process::JobVerification::ActiveProcesses(0)) => {}
        other => panic!("job must be empty after child exit: {other:?}"),
    }
    drop(handle);
    drop(job);

    for target in [&helper, &dir] {
        let grant = std::process::Command::new("icacls")
            .arg(target)
            .args(["/grant", "*S-1-15-2-1:RX"])
            .output()
            .expect("icacls must run");
        assert!(
            grant.status.success(),
            "icacls failed: {}",
            String::from_utf8_lossy(&grant.stderr)
        );
    }
    let tag = format!("wefton-policy-{}", std::process::id());
    let mut capture_env = std::collections::BTreeMap::new();
    capture_env.insert("POLICY_CHILD_MARKER".to_string(), "1".to_string());
    let run = wefton_isolation_backends::win_mxc_os::with_throwaway_profile(&tag, || {
        wefton_isolation_backends::win_mxc_os::run_in_job_capture(
            &helper.to_string_lossy(),
            &[
                "win_probe_policy::windows_probe_child_reports_desktop_priority_cpu_and_job_limits"
                    .to_string(),
                "--exact".to_string(),
                "--nocapture".to_string(),
            ],
            &capture_env,
            &dir,
            30_000,
            &tag,
        )
    })
    .expect("appcontainer capture must succeed");
    assert!(!run.timed_out);
    assert_eq!(
        run.exit_code,
        0,
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_report(&String::from_utf8_lossy(&run.stdout));
    assert!(wefton_isolation_backends::win_mxc_os::no_leftovers(&tag));
    let _ = std::fs::remove_dir_all(&dir);
}
