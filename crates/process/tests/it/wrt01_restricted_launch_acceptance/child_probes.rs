//! Child-side probes: the restricted child reads its own token, station, desktop and handles.
use super::station_security::object_dacl;
use super::*;

/// Whether this process can open the owner's interactive station and desktops. `switch` also
/// tries WinSta0\Default through a station switch (child only: the test host never switches,
/// the product launch code switches stations under its own lock).
pub(super) fn interactive_access(switch: bool) -> String {
    let winsta0 = unsafe { OpenWindowStationW(wide("WinSta0").as_ptr(), 0, 0x0003) };
    let mut default_desktop = false;
    if !winsta0.is_null() {
        if switch {
            let previous = unsafe { GetProcessWindowStation() };
            if unsafe { SetProcessWindowStation(winsta0) } != 0 {
                let desktop = unsafe { OpenDesktopW(wide("Default").as_ptr(), 0, 0, 0x0001) };
                default_desktop = !desktop.is_null();
                if default_desktop {
                    unsafe { CloseDesktop(desktop) };
                }
                unsafe { SetProcessWindowStation(previous) };
            }
        }
        unsafe { CloseWindowStation(winsta0) };
    }
    let input = unsafe { OpenInputDesktop(0, 0, 0x0001) };
    if !input.is_null() {
        unsafe { CloseDesktop(input) };
    }
    format!(
        "winsta0={} default_desktop={} input_desktop={}",
        u8::from(!winsta0.is_null()),
        u8::from(default_desktop),
        u8::from(!input.is_null())
    )
}

fn message_window() -> RawHandle {
    unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            -3isize as RawHandle,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
}

/// Puts `text` on the clipboard; returns "ok" or the failing step with its Win32 error.
fn clipboard_put(window: RawHandle, text: &str) -> String {
    let units = wide(text);
    let error = || unsafe { windows::Win32::Foundation::GetLastError() }.0;
    unsafe {
        if window.is_null() {
            return format!("window:{}", error());
        }
        if OpenClipboard(window) == 0 {
            return format!("open:{}", error());
        }
        let memory = GlobalAlloc(0x2, units.len() * 2);
        let result = if EmptyClipboard() == 0 {
            format!("empty:{}", error())
        } else if memory.is_null() {
            "alloc".to_string()
        } else {
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                "lock".to_string()
            } else {
                std::ptr::copy_nonoverlapping(units.as_ptr(), target, units.len());
                GlobalUnlock(memory);
                if SetClipboardData(13, memory).is_null() {
                    format!("set:{}", error())
                } else {
                    "ok".to_string()
                }
            }
        };
        CloseClipboard();
        result
    }
}

/// The clipboard text, or the Win32 error of OpenClipboard.
fn clipboard_text(window: RawHandle) -> Result<Option<String>, u32> {
    unsafe {
        if OpenClipboard(window) == 0 {
            return Err(windows::Win32::Foundation::GetLastError().0);
        }
        let memory = GetClipboardData(13);
        let mut text = None;
        if !memory.is_null() {
            let source = GlobalLock(memory).cast::<u16>();
            if !source.is_null() {
                let mut len = 0usize;
                while *source.add(len) != 0 && len < 512 {
                    len += 1;
                }
                text = Some(String::from_utf16_lossy(std::slice::from_raw_parts(
                    source, len,
                )));
                GlobalUnlock(memory);
            }
        }
        CloseClipboard();
        Ok(text)
    }
}

/// Clipboard / global-atom probe: optionally puts WRT01_WRITE on the clipboard and in the global
/// atom table, then reports for each WRT01_READ marker whether it is visible (clipboard, atom).
pub(super) fn child_clip() -> String {
    let window = message_window();
    let station = user_object_name(unsafe { GetProcessWindowStation() });
    let mut line = format!("WRT01 clip station={station}");
    if let Ok(marker) = std::env::var("WRT01_WRITE") {
        let clip = clipboard_put(window, &marker);
        let atom = unsafe { GlobalAddAtomW(wide(&marker).as_ptr()) } != 0;
        line.push_str(&format!(
            " write_clip={} write_atom={} clip_step={clip}",
            u8::from(clip == "ok"),
            u8::from(atom)
        ));
    }
    if let Ok(markers) = std::env::var("WRT01_READ") {
        let current = clipboard_text(window);
        let text = current.clone().ok().flatten();
        let seen: Vec<String> = markers
            .split(',')
            .map(|marker| {
                let clip = text.as_deref() == Some(marker);
                let atom = unsafe { GlobalFindAtomW(wide(marker).as_ptr()) } != 0;
                format!("{}{}", u8::from(clip), u8::from(atom))
            })
            .collect();
        let open = match current {
            Ok(_) => "ok".to_string(),
            Err(code) => code.to_string(),
        };
        line.push_str(&format!(" clip_open={open} read={}", seen.join(",")));
    }
    line
}

/// From inside the boundary: which rights beyond what launch needs the child can open on its
/// OWN window station, and whether it can write the station's DACL (rewritten unchanged, so the
/// attempt is harmless even where it wrongly succeeds).
pub(super) fn child_own_station() -> String {
    let current = unsafe { GetProcessWindowStation() };
    let name = user_object_name(current);
    let mut line = format!("WRT01 own_station name={name}");
    for (label, right) in [
        ("write_dac", 0x0004_0000u32),
        ("write_owner", 0x0008_0000),
        ("delete", 0x0001_0000),
        ("clipboard", 0x0004),
        ("create_desktop", 0x0008),
        ("write_attributes", 0x0010),
        ("read_screen", 0x0200),
    ] {
        let handle = unsafe { OpenWindowStationW(wide(&name).as_ptr(), 0, right) };
        if !handle.is_null() {
            unsafe { CloseWindowStation(handle) };
        }
        line.push_str(&format!(" {label}={}", u8::from(!handle.is_null())));
    }
    // Try to write a NEW DACL (the current one plus a deny for a SID nobody has, so a wrongful
    // success leaves the station usable): through a WRITE_DAC handle if one opens, else through
    // the handle the process already holds.
    let reader = unsafe { OpenWindowStationW(wide(&name).as_ptr(), 0, 0x0002_0000) };
    let changed = format!(
        "{}(D;;0x1;;;S-1-5-21-1-2-3-4)",
        if reader.is_null() {
            String::from("D:")
        } else {
            object_dacl(reader)
        }
    );
    if !reader.is_null() {
        unsafe { CloseWindowStation(reader) };
    }
    let writer = unsafe { OpenWindowStationW(wide(&name).as_ptr(), 0, 0x0004_0000) };
    let target = if writer.is_null() { current } else { writer };
    let mut descriptor = std::ptr::null_mut();
    let (mut present, mut defaulted, mut acl) = (0i32, 0i32, std::ptr::null_mut());
    let built = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(&changed).as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) != 0
            && GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) != 0
            && present != 0
    };
    let null = std::ptr::null_mut();
    let wrote = built && unsafe { SetSecurityInfo(target, 7, 0x4, null, null, acl, null) } == 0;
    if !descriptor.is_null() {
        unsafe { LocalFree(descriptor) };
    }
    if !writer.is_null() {
        unsafe { CloseWindowStation(writer) };
    }
    line.push_str(&format!(" setdacl={}", u8::from(wrote)));
    line
}

/// The child's own view: token, job, station, desktop, console, cwd and inherited handles.
pub(super) fn child_report() -> String {
    let mut token = std::ptr::null_mut();
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), 0x8, &mut token) },
        0
    );
    let restricted = unsafe { IsTokenRestricted(token) } != 0;
    let label = token_buffer(token, 25);
    let label_sid = unsafe { *label.as_ptr().cast::<RawHandle>() };
    let integrity = unsafe {
        let count = *GetSidSubAuthorityCount(label_sid);
        *GetSidSubAuthority(label_sid, u32::from(count) - 1)
    };
    let groups = token_buffer(token, 11);
    let count = unsafe { *groups.as_ptr().cast::<u32>() } as usize;
    let entries = unsafe { groups.as_ptr().cast::<u8>().add(8).cast::<[usize; 2]>() };
    let mut sids: Vec<String> = (0..count)
        .map(|index| sid_text(unsafe { (*entries.add(index))[0] } as RawHandle))
        .collect();
    sids.sort();
    let container = token_buffer(token, 29)[0] as u32;
    unsafe { CloseHandle(token) };
    let mut in_job = 0i32;
    unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) };
    let station = user_object_name(unsafe { GetProcessWindowStation() });
    let desktop = user_object_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) });
    let std_handles: Vec<usize> = [-10i32, -11, -12]
        .iter()
        .map(|which| unsafe { GetStdHandle(*which as u32) } as usize)
        .collect();
    let sentinel = std::env::var("WRT01_SENTINEL").unwrap_or_default();
    let mut pipes = Vec::new();
    let mut sentinel_seen = false;
    for value in (4usize..0x4_0000).step_by(4) {
        let handle = value as RawHandle;
        let mut flags = 0u32;
        if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
            continue;
        }
        match unsafe { GetFileType(handle) } {
            3 => pipes.push(value),
            1 if !sentinel.is_empty() => {
                let mut path = [0u16; 1024];
                let len = unsafe { GetFinalPathNameByHandleW(handle, path.as_mut_ptr(), 1024, 0) };
                if len > 0
                    && (len as usize) < path.len()
                    && String::from_utf16_lossy(&path[..len as usize]).ends_with(&sentinel)
                {
                    sentinel_seen = true;
                }
            }
            _ => {}
        }
    }
    let mut expected = std_handles.clone();
    expected.sort_unstable();
    pipes.sort_unstable();
    let interactive = interactive_access(true);
    format!(
        "WRT01 restricted={} integrity={integrity} appcontainer={container} in_job={} station={station} desktop={desktop} console={} pipes={} std_pipes={} sentinel={} {interactive} cwd={} sids={}",
        u8::from(restricted),
        u8::from(in_job != 0),
        u8::from(unsafe { GetConsoleCP() } != 0),
        pipes.len(),
        u8::from(pipes == expected),
        u8::from(sentinel_seen),
        std::env::current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default(),
        sids.join(","),
    )
}

/// Inside a space: a nested restricted launch must be refused before any process exists.
pub(super) fn child_nested() -> String {
    let job = match create_restricted_job(&JobLimits::retained_defaults()) {
        Ok(job) => job,
        Err(error) => return format!("WRT01 nested=job_error:{}", error.message.replace(' ', "_")),
    };
    let root = system_root();
    let nested = request(
        format!(r"{root}\System32\cmd.exe"),
        vec!["/C".to_string(), "exit".to_string()],
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(&root)),
        environment(&[]),
    );
    let outcome = spawn_restricted_suspended(&job, &nested, &plan(false), &TestWindowLedger, None);
    let members = job
        .member_pids()
        .map(|pids| pids.len())
        .unwrap_or(usize::MAX);
    let children = child_processes(std::process::id())
        .map(|list| {
            list.iter()
                .filter(|(_, exe)| !exe.eq_ignore_ascii_case("conhost.exe"))
                .count()
        })
        .unwrap_or(usize::MAX);
    let result = match &outcome {
        Ok(_) => "started".to_string(),
        Err(error) => reason(error).to_string(),
    };
    format!("WRT01 nested={result} members={members} children={children}")
}
