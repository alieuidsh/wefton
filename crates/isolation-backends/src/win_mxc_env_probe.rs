use std::collections::BTreeMap;

enum EnvBlock {
    Null,
    Unicode(Vec<u16>),
    Ansi(Vec<u8>),
}

fn make_block(entries: &[(String, String)], case_insensitive: bool) -> Vec<u16> {
    let mut sorted: Vec<(String, String)> = entries.to_vec();
    if case_insensitive {
        sorted.sort_by_key(|a| a.0.to_uppercase());
    } else {
        sorted.sort();
    }
    let mut block = Vec::new();
    for (name, value) in &sorted {
        block.extend(name.encode_utf16());
        block.push('=' as u16);
        block.extend(value.encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

fn entry_names(entries: &[(String, String)]) -> String {
    entries
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

#[allow(unsafe_code)]
fn appcontainer_folder(sid_string: &str) -> Option<String> {
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{HRESULT, PCWSTR, PWSTR};
    type FolderFn = unsafe extern "system" fn(PCWSTR, *mut PWSTR) -> HRESULT;
    type FreeFn = unsafe extern "system" fn(*mut std::ffi::c_void);
    let wide: Vec<u16> = sid_string
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: every pointer below outlives its call; the returned string is
    unsafe {
        let lib = LoadLibraryExW(
            PCWSTR(
                "userenv.dll"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect::<Vec<u16>>()
                    .as_ptr(),
            ),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .ok()?;
        let address = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"GetAppContainerFolderPath".as_ptr() as *const u8),
        );
        let folder = match address {
            Some(function) => {
                let get_folder: FolderFn = std::mem::transmute_copy(&function);
                let mut out = PWSTR(std::ptr::null_mut());
                if (get_folder)(PCWSTR(wide.as_ptr()), &mut out).is_ok() && !out.0.is_null() {
                    let mut len = 0usize;
                    while *out.0.add(len) != 0 {
                        len += 1;
                    }
                    let text = String::from_utf16_lossy(std::slice::from_raw_parts(out.0, len));
                    if let Ok(ole32) = LoadLibraryExW(
                        PCWSTR(
                            "ole32.dll"
                                .encode_utf16()
                                .chain(std::iter::once(0))
                                .collect::<Vec<u16>>()
                                .as_ptr(),
                        ),
                        None,
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    ) {
                        if let Some(free_addr) =
                            windows::Win32::System::LibraryLoader::GetProcAddress(
                                ole32,
                                windows::core::PCSTR(c"CoTaskMemFree".as_ptr() as *const u8),
                            )
                        {
                            let free: FreeFn = std::mem::transmute_copy(&free_addr);
                            free(out.0.cast::<std::ffi::c_void>());
                        }
                        let _ = windows::Win32::Foundation::FreeLibrary(ole32);
                    }
                    Some(text)
                } else {
                    None
                }
            }
            None => None,
        };
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        folder
    }
}

fn sid_string(bytes: &[u8]) -> String {
    if bytes.len() < 8 {
        return String::new();
    }
    let count = usize::from(bytes[1]);
    let authority = bytes[2..8]
        .iter()
        .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
    let mut text = format!("S-{}-{}", bytes[0], authority);
    for index in 0..count {
        let at = 8 + 4 * index;
        if at + 4 > bytes.len() {
            break;
        }
        let sub = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        text.push_str(&format!("-{sub}"));
    }
    text
}

#[allow(unsafe_code)]
fn create_environment_block() -> Option<Vec<u16>> {
    use windows::Win32::Security::TOKEN_QUERY;
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PCWSTR;
    type CreateFn = unsafe extern "system" fn(
        *mut *mut std::ffi::c_void,
        windows::Win32::Foundation::HANDLE,
        windows::core::BOOL,
    ) -> windows::core::BOOL;
    type DestroyFn = unsafe extern "system" fn(*mut std::ffi::c_void) -> windows::core::BOOL;
    // SAFETY: the token is closed below; the block is copied, then destroyed.
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let lib = LoadLibraryExW(
            PCWSTR(
                "userenv.dll"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect::<Vec<u16>>()
                    .as_ptr(),
            ),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .ok()?;
        let create_addr = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"CreateEnvironmentBlock".as_ptr() as *const u8),
        );
        let destroy_addr = windows::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            windows::core::PCSTR(c"DestroyEnvironmentBlock".as_ptr() as *const u8),
        );
        let block = match (create_addr, destroy_addr) {
            (Some(create_addr), Some(destroy_addr)) => {
                let create: CreateFn = std::mem::transmute_copy(&create_addr);
                let destroy: DestroyFn = std::mem::transmute_copy(&destroy_addr);
                let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
                if create(&mut raw, token, windows::core::BOOL(0)).as_bool() && !raw.is_null() {
                    let units = raw.cast::<u16>();
                    let mut len = 0usize;
                    loop {
                        let first = *units.add(len);
                        if first == 0 && *units.add(len + 1) == 0 {
                            len += 2;
                            break;
                        }
                        len += 1;
                    }
                    let copied = std::slice::from_raw_parts(units, len).to_vec();
                    let _ = destroy(raw);
                    Some(copied)
                } else {
                    None
                }
            }
            _ => None,
        };
        let _ = windows::Win32::Foundation::FreeLibrary(lib);
        let _ = windows::Win32::Foundation::CloseHandle(token);
        block
    }
}

#[allow(unsafe_code)]
fn env_spawn(sid: &[u8], program: &str, env: &EnvBlock) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{IsValidSid, PSID, SECURITY_CAPABILITIES};
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTUPINFOEXW,
        STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
    };
    use windows::core::{PCWSTR, PWSTR};
    // SAFETY: `sid` outlives the create call below.
    if !unsafe { IsValidSid(PSID(sid.as_ptr() as *mut _)) }.as_bool() {
        return "invalid_appcontainer_sid".to_string();
    }
    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: PSID(sid.as_ptr() as *mut _),
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let mut attr_size: usize = 0;
    // SAFETY: a null list only queries the size.
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, Some(0), &mut attr_size) };
    if attr_size == 0 {
        return "attribute_sizing_failed".to_string();
    }
    let mut storage = vec![0u8; attr_size];
    // SAFETY: `storage` outlives the guarded list; deleted below once.
    let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr() as *mut _);
    // SAFETY: the list is sized above; deleted below on every path.
    if unsafe { InitializeProcThreadAttributeList(Some(attr_list), 1, Some(0), &mut attr_size) }
        .is_err()
    {
        return "attribute_init_failed".to_string();
    }
    // SAFETY: `capabilities` outlives the create call below.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
            Some(std::ptr::addr_of_mut!(capabilities).cast::<std::ffi::c_void>()),
            std::mem::size_of::<SECURITY_CAPABILITIES>(),
            None,
            None,
        )
    };
    if updated.is_err() {
        // SAFETY: GetLastError is read here, before any other OS call.
        let gle = unsafe { windows::Win32::Foundation::GetLastError() };
        // SAFETY: the list is deleted exactly once here.
        unsafe {
            DeleteProcThreadAttributeList(attr_list);
        }
        return format!("attribute_update_failed gle={gle:?}");
    }
    let command_line = format!("\"{program}\" /groups");
    let mut command_wide: Vec<u16> = command_line
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let program_wide: Vec<u16> = program.encode_utf16().chain(std::iter::once(0)).collect();
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = attr_list;
    let mut child: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let (env_ptr, unicode) = match env {
        EnvBlock::Null => (None, true),
        EnvBlock::Unicode(block) => (Some(block.as_ptr().cast::<std::ffi::c_void>()), true),
        EnvBlock::Ansi(bytes) => (Some(bytes.as_ptr().cast::<std::ffi::c_void>()), false),
    };
    let mut flags = CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT;
    if unicode {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }
    // SAFETY: every pointer below outlives the call; the child is terminated
    let created = unsafe {
        CreateProcessW(
            PCWSTR(program_wide.as_ptr()),
            Some(PWSTR(command_wide.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            env_ptr,
            PCWSTR::null(),
            std::ptr::addr_of!(startup).cast::<STARTUPINFOW>(),
            &mut child,
        )
    };
    // SAFETY: GetLastError is read here, immediately after the create call.
    let gle = unsafe { windows::Win32::Foundation::GetLastError() };
    // SAFETY: the list is deleted exactly once here on every path.
    unsafe {
        DeleteProcThreadAttributeList(attr_list);
    }
    match created {
        Err(error) => format!("spawn_failed code={:?} gle={gle:?}", error.code()),
        Ok(()) => {
            let pid = child.dwProcessId;
            // SAFETY: the child was just created above; closing here is exact.
            unsafe {
                let _ = TerminateProcess(child.hProcess, 1);
                let _ = CloseHandle(child.hThread);
                let _ = CloseHandle(child.hProcess);
            }
            format!("spawned pid={pid}")
        }
    }
}

#[test]
fn tree_guard_spawn_env_probe() {
    if !crate::win_probe_os::probe_appcontainer("w3lt-env").supported {
        wefton_foundation::println_clean!(
            "SKIP tree_guard_spawn_env_probe: appcontainer unsupported on this host"
        );
        return;
    }
    let tag = format!("w3lt-env-{}", std::process::id());
    if crate::win_mxc_os::create_profile(&tag).is_err() {
        wefton_foundation::println_clean!(
            "SKIP tree_guard_spawn_env_probe: appcontainer profile unavailable"
        );
        return;
    }
    let sid = match crate::win_mxc_os::derive_appcontainer_sid(&tag) {
        Ok(sid) => sid,
        Err(_) => {
            crate::win_mxc_os::delete_profile(&tag);
            wefton_foundation::println_clean!(
                "SKIP tree_guard_spawn_env_probe: appcontainer SID unavailable"
            );
            return;
        }
    };
    let program = r"C:\Windows\System32\whoami.exe";
    let parent: BTreeMap<String, String> = std::env::vars().collect();
    let get = |name: &str| parent.get(name).cloned();
    let system_root = get("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_string());
    let base: Vec<(String, String)> = vec![
        ("SystemRoot".into(), system_root.clone()),
        (
            "windir".into(),
            get("windir").unwrap_or_else(|| system_root.clone()),
        ),
        (
            "ComSpec".into(),
            get("ComSpec").unwrap_or_else(|| format!(r"{system_root}\System32\cmd.exe")),
        ),
        (
            "PATHEXT".into(),
            get("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string()),
        ),
        (
            "PATH".into(),
            get("PATH").unwrap_or_else(|| format!(r"{system_root}\System32;{system_root}")),
        ),
    ];
    wefton_foundation::println_clean!(
        "PROBE-ENV parent names={}",
        parent.keys().cloned().collect::<Vec<_>>().join(",")
    );
    wefton_foundation::println_clean!(
        "PROBE-ENV v0 null-env: {}",
        env_spawn(&sid, program, &EnvBlock::Null)
    );
    wefton_foundation::println_clean!(
        "PROBE-ENV v1 empty-block: {}",
        env_spawn(&sid, program, &EnvBlock::Unicode(vec![0, 0]))
    );
    let only_root = vec![base[0].clone()];
    wefton_foundation::println_clean!(
        "PROBE-ENV v2 names={} : {}",
        entry_names(&only_root),
        env_spawn(
            &sid,
            program,
            &EnvBlock::Unicode(make_block(&only_root, true))
        )
    );
    wefton_foundation::println_clean!(
        "PROBE-ENV v3 names={} : {}",
        entry_names(&base),
        env_spawn(&sid, program, &EnvBlock::Unicode(make_block(&base, true)))
    );
    let sid_text = sid_string(&sid);
    let folder = appcontainer_folder(&sid_text);
    wefton_foundation::println_clean!(
        "PROBE-ENV ac-folder sid={sid_text} folder={}",
        folder
            .clone()
            .unwrap_or_else(|| "<unavailable>".to_string())
    );
    if let Some(folder) = folder.clone() {
        let mut ac = base.clone();
        ac.push(("USERPROFILE".into(), folder.clone()));
        ac.push(("LOCALAPPDATA".into(), format!(r"{folder}\LocalCache\Local")));
        ac.push(("APPDATA".into(), format!(r"{folder}\LocalCache\Roaming")));
        ac.push(("TEMP".into(), format!(r"{folder}\TempState")));
        ac.push(("TMP".into(), format!(r"{folder}\TempState")));
        wefton_foundation::println_clean!(
            "PROBE-ENV v4 names={} : {}",
            entry_names(&ac),
            env_spawn(&sid, program, &EnvBlock::Unicode(make_block(&ac, true)))
        );
        wefton_foundation::println_clean!(
            "PROBE-ENV v5 ordinal-sort names={} : {}",
            entry_names(&ac),
            env_spawn(&sid, program, &EnvBlock::Unicode(make_block(&ac, false)))
        );
        let mut sorted = ac.clone();
        sorted.sort_by_key(|a| a.0.to_uppercase());
        let mut ansi: Vec<u8> = Vec::new();
        for (name, value) in &sorted {
            ansi.extend_from_slice(name.as_bytes());
            ansi.push(b'=');
            ansi.extend_from_slice(value.as_bytes());
            ansi.push(0);
        }
        ansi.push(0);
        wefton_foundation::println_clean!(
            "PROBE-ENV v6 ansi names={} : {}",
            entry_names(&ac),
            env_spawn(&sid, program, &EnvBlock::Ansi(ansi))
        );
    }
    let mut parent_profile = base.clone();
    for name in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP"] {
        if let Some(value) = get(name) {
            parent_profile.push((name.into(), value));
        }
    }
    wefton_foundation::println_clean!(
        "PROBE-ENV v7 parent-profile names={} : {}",
        entry_names(&parent_profile),
        env_spawn(
            &sid,
            program,
            &EnvBlock::Unicode(make_block(&parent_profile, true))
        )
    );
    let full: Vec<(String, String)> = parent
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    wefton_foundation::println_clean!(
        "PROBE-ENV v8 full-parent names={} : {}",
        entry_names(&full),
        env_spawn(&sid, program, &EnvBlock::Unicode(make_block(&full, true)))
    );
    match create_environment_block() {
        Some(block) => wefton_foundation::println_clean!(
            "PROBE-ENV v9 create-environment-block units={} : {}",
            block.len(),
            env_spawn(&sid, program, &EnvBlock::Unicode(block))
        ),
        None => {
            wefton_foundation::println_clean!("PROBE-ENV v9 create-environment-block: unavailable")
        }
    }
    crate::win_mxc_os::delete_profile(&tag);
    assert!(
        crate::win_mxc_os::no_leftovers(&tag),
        "env probe must leave nothing behind"
    );
}

#[allow(unsafe_code)]
#[test]
fn tree_guard_secret_env_not_visible_in_child() {
    // Both guard tests plant the same variable name in the process.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "tree_guard_secret_env_not_visible_in_child",
    ) {
        return;
    }
    let Some(program) =
        std::env::var_os("ComSpec").map(|value| value.to_string_lossy().into_owned())
    else {
        wefton_foundation::println_clean!(
            "SKIP tree_guard_secret_env_not_visible_in_child: no ComSpec on this host"
        );
        return;
    };
    if !crate::win_probe_os::probe_appcontainer("w3lt-secret").supported {
        wefton_foundation::println_clean!(
            "SKIP tree_guard_secret_env_not_visible_in_child: appcontainer unsupported on this host"
        );
        return;
    }
    // SAFETY: the planted name is unique to this test and removed below on
    unsafe {
        std::env::set_var("WEFTON_TEST_SECRET", "sk-TEST123");
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let parent: BTreeMap<String, String> = std::env::vars().collect();
        assert_eq!(
            parent.get("WEFTON_TEST_SECRET").map(String::as_str),
            Some("sk-TEST123"),
            "the secret must be planted in the parent first"
        );
        let allowlist: Vec<String> = [
            "SystemRoot",
            "PATH",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "TEMP",
            "TMP",
            "WEFTON_TEST_SECRET",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        let kept = crate::win_mxc_plan::filter_env(
            &parent,
            &allowlist,
            &["WEFTON_TEST_SECRET".to_string()],
        );
        let env: BTreeMap<String, String> = kept.into_iter().collect();
        let tag = format!("w3lt-secret-{}", std::process::id());
        let run = crate::win_mxc_os::with_throwaway_profile(&tag, || {
            crate::win_mxc_os::run_in_job_capture(
                &program,
                &["/C".to_string(), "set".to_string()],
                &env,
                &std::env::temp_dir(),
                15_000,
                &tag,
            )
        });
        let run = run.expect("attributed child must run and dump its environment");
        assert!(!run.timed_out);
        assert_eq!(run.exit_code, 0);
        let dump = String::from_utf8_lossy(&run.stdout).into_owned();
        assert!(
            dump.contains("SystemRoot="),
            "the child dump must be a real environment: {dump}"
        );
        assert!(
            !dump.contains("WEFTON_TEST_SECRET"),
            "secret name must not reach the child environment: {dump}"
        );
        assert!(
            !dump.contains("sk-TEST123"),
            "secret value must not reach the child environment: {dump}"
        );
        assert!(crate::win_mxc_os::no_leftovers(&tag));
    }));
    // SAFETY: same planted name as above; removal restores the parent env.
    unsafe {
        std::env::remove_var("WEFTON_TEST_SECRET");
    }
    assert!(outcome.is_ok(), "secret env assertion must hold");
}

#[allow(unsafe_code)]
#[test]
fn tree_guard_appcontainer_env_mapped_through_spawn() {
    // Both guard tests plant the same variable name in the process.
    if !crate::self_executable::tests::alone(
        module_path!(),
        "tree_guard_appcontainer_env_mapped_through_spawn",
    ) {
        return;
    }
    let Some(program) =
        std::env::var_os("ComSpec").map(|value| value.to_string_lossy().into_owned())
    else {
        wefton_foundation::println_clean!(
            "SKIP tree_guard_appcontainer_env_mapped_through_spawn: no ComSpec on this host"
        );
        return;
    };
    if !crate::win_probe_os::probe_appcontainer("w3lt-acenv").supported {
        wefton_foundation::println_clean!(
            "SKIP tree_guard_appcontainer_env_mapped_through_spawn: appcontainer unsupported on this host"
        );
        return;
    }
    // SAFETY: the planted name is unique to this test and removed below on
    unsafe {
        std::env::set_var("WEFTON_TEST_SECRET", "sk-TEST123");
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let parent: BTreeMap<String, String> = std::env::vars().collect();
        assert_eq!(
            parent.get("WEFTON_TEST_SECRET").map(String::as_str),
            Some("sk-TEST123"),
            "the secret must be planted in the parent first"
        );
        let allowlist: Vec<String> = [
            "SystemRoot",
            "PATH",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "TEMP",
            "TMP",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        let kept = crate::win_mxc_plan::filter_env(&parent, &allowlist, &[]);
        let mut env: BTreeMap<String, String> = kept.into_iter().collect();

        env.insert("WEFTON_TEST_SECRET".to_string(), "sk-TEST123".to_string());
        let tag = format!("w3lt-acenv-{}", std::process::id());
        let run = crate::win_mxc_os::with_throwaway_profile(&tag, || {
            crate::win_mxc_os::run_in_job_capture(
                &program,
                &["/C".to_string(), "set".to_string()],
                &env,
                &std::env::temp_dir(),
                15_000,
                &tag,
            )
        });
        let run = run.expect("attributed child must run and dump its environment");
        assert!(!run.timed_out);
        assert_eq!(run.exit_code, 0);
        let dump = String::from_utf8_lossy(&run.stdout).into_owned();
        let child: BTreeMap<String, String> = dump
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_uppercase(), value.to_string()))
            .collect();
        let value = |name: &str| child.get(&name.to_uppercase()).cloned().unwrap_or_default();
        assert!(
            child.contains_key("SYSTEMROOT"),
            "the child dump must be a real environment"
        );
        for name in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP"] {
            let seen = value(name);
            assert!(
                seen.contains(&tag),
                "{name} must be mapped into this run's AppContainer folder, saw: {seen}"
            );
        }
        // The child gets the local AppData root, which Windows rewrites to the
        // profile folder <root>\Packages\<name>\AC; roaming data lives under LocalCache.
        assert!(
            value("LOCALAPPDATA")
                .to_ascii_lowercase()
                .ends_with(&format!(r"\packages\{}\ac", tag.to_ascii_lowercase())),
            "LOCALAPPDATA must be this run's AppContainer folder, saw: {}",
            value("LOCALAPPDATA")
        );
        assert!(
            value("APPDATA").contains(r"\LocalCache\Roaming"),
            "APPDATA must be the container's LocalCache\\Roaming, saw: {}",
            value("APPDATA")
        );
        wefton_foundation::println_clean!("child env dump:\n{dump}");
        assert!(
            value("TEMP").contains("Temp"),
            "TEMP must point at the container temp folder, saw: {}",
            value("TEMP")
        );
        assert!(
            !dump.contains("WEFTON_TEST_SECRET"),
            "secret name must not reach the child environment"
        );
        assert!(
            !dump.contains("sk-TEST123"),
            "secret value must not reach the child environment"
        );
        assert!(crate::win_mxc_os::no_leftovers(&tag));
    }));
    // SAFETY: same planted name as above; removal restores the parent env.
    unsafe {
        std::env::remove_var("WEFTON_TEST_SECRET");
    }
    assert!(outcome.is_ok(), "mapped env assertion must hold");
}

#[allow(unsafe_code)]
fn sid_text(sid: windows::Win32::Security::PSID) -> String {
    use windows::Win32::Security::GetLengthSid;
    // SAFETY: `sid` comes from a live token buffer the caller owns.
    let len = unsafe { GetLengthSid(sid) } as usize;
    if len < 8 {
        return String::new();
    }
    // SAFETY: `sid` is a valid SID of `len` bytes for the token's lifetime.
    let bytes = unsafe { std::slice::from_raw_parts(sid.0 as *const u8, len) };
    let count = usize::from(bytes[1]);
    let authority = bytes[2..8]
        .iter()
        .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
    let mut text = format!("S-{}-{}", bytes[0], authority);
    for index in 0..count {
        let at = 8 + 4 * index;
        if at + 4 > bytes.len() {
            break;
        }
        let sub = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        text.push_str(&format!("-{sub}"));
    }
    text
}

#[allow(unsafe_code)]
pub(crate) fn token_group_sids(pid: u32) -> Vec<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_QUERY, TokenAppContainerSid, TokenGroups,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: handles are closed below on every path; the group buffer is
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .expect("the live child must be openable for its token");
        let mut token = HANDLE(std::ptr::null_mut());
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(process);
        opened.expect("the child token must be openable");
        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenGroups, None, 0, &mut size);
        assert!(size > 0, "the token groups size must be queryable");
        let mut buffer = vec![0u8; size as usize];
        let queried = GetTokenInformation(
            token,
            TokenGroups,
            Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
            size,
            &mut size,
        );
        queried.expect("the token groups must be readable");

        let mut ac_size = 0u32;
        let _ = GetTokenInformation(token, TokenAppContainerSid, None, 0, &mut ac_size);
        let mut appcontainer_sid = String::new();
        if ac_size >= 8 {
            let mut ac_buffer = vec![0u8; ac_size as usize];
            if GetTokenInformation(
                token,
                TokenAppContainerSid,
                Some(ac_buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
                ac_size,
                &mut ac_size,
            )
            .is_ok()
            {
                let ptr = usize::from_le_bytes([
                    ac_buffer[0],
                    ac_buffer[1],
                    ac_buffer[2],
                    ac_buffer[3],
                    ac_buffer[4],
                    ac_buffer[5],
                    ac_buffer[6],
                    ac_buffer[7],
                ]);
                if ptr != 0 {
                    appcontainer_sid = sid_text(windows::Win32::Security::PSID(ptr as *mut _));
                }
            }
        }
        let _ = CloseHandle(token);
        let count = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;

        let mut sids = Vec::new();
        let entry_size = 16usize;
        for index in 0..count {
            let at = 8 + index * entry_size;
            if at + 8 > buffer.len() {
                break;
            }
            let ptr = usize::from_le_bytes([
                buffer[at],
                buffer[at + 1],
                buffer[at + 2],
                buffer[at + 3],
                buffer[at + 4],
                buffer[at + 5],
                buffer[at + 6],
                buffer[at + 7],
            ]);
            if ptr == 0 {
                continue;
            }
            sids.push(sid_text(windows::Win32::Security::PSID(ptr as *mut _)));
        }
        if !appcontainer_sid.is_empty() {
            sids.push(appcontainer_sid);
        }
        sids
    }
}
