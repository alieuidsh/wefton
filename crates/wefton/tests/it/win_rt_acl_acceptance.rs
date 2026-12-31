//! ACCEPTANCE:
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use wefton_contracts::win_acl_records::{
    AclRowKind, AclTarget, InstallPrefix, sid_bytes_to_text, sid_text_to_bytes,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_isolation_backends::win_rt_acl::ops::{self, AclProgress};
use wefton_isolation_backends::win_rt_acl::{LedgerRow, RowState, parse_ledger};
use wefton_isolation_rules::win_acl_plan::{StoreCatalogue, default_store_roots, space_rows};

const CHILD_TEST: &str = "win_rt_acl_acceptance::restricted_child";
const CRASH_TEST: &str = "win_rt_acl_acceptance::crash_child";

mod ledger_integrity;
mod space_lifecycle;

mod ffi {
    use std::ffi::c_void;
    pub type Handle = *mut c_void;

    #[repr(C)]
    pub struct SidAndAttributes {
        pub sid: *mut c_void,
        pub attributes: u32,
    }

    #[repr(C)]
    pub struct StartupInfo {
        pub cb: u32,
        pub reserved: *mut u16,
        pub desktop: *mut u16,
        pub title: *mut u16,
        pub dims: [u32; 7],
        pub flags: u32,
        pub show: u16,
        pub cb_reserved2: u16,
        pub reserved2: *mut u8,
        pub stdin: Handle,
        pub stdout: Handle,
        pub stderr: Handle,
    }

    #[repr(C)]
    pub struct ProcessInfo {
        pub process: Handle,
        pub thread: Handle,
        pub pid: u32,
        pub tid: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn CloseHandle(handle: Handle) -> i32;
        pub fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
        pub fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32;
        pub fn TerminateProcess(handle: Handle, code: u32) -> i32;
        pub fn GetCurrentProcess() -> Handle;
        pub fn LocalFree(memory: *mut c_void) -> *mut c_void;
        pub fn GetLastError() -> u32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        pub fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        pub fn GetTokenInformation(
            token: Handle,
            class: u32,
            buffer: *mut u32,
            size: u32,
            needed: *mut u32,
        ) -> i32;
        pub fn CreateRestrictedToken(
            existing: Handle,
            flags: u32,
            disable_count: u32,
            disable: *const SidAndAttributes,
            delete_count: u32,
            delete: *const c_void,
            restrict_count: u32,
            restrict: *const SidAndAttributes,
            new_token: *mut Handle,
        ) -> i32;
        pub fn SetTokenInformation(
            token: Handle,
            class: u32,
            info: *const c_void,
            size: u32,
        ) -> i32;
        pub fn CreateProcessAsUserW(
            token: Handle,
            application: *const u16,
            command_line: *mut u16,
            process_attributes: *const c_void,
            thread_attributes: *const c_void,
            inherit: i32,
            flags: u32,
            environment: *const c_void,
            directory: *const u16,
            startup: *const StartupInfo,
            info: *mut ProcessInfo,
        ) -> i32;
        pub fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            size: *mut u32,
        ) -> i32;
        pub fn GetSecurityDescriptorDacl(
            descriptor: *const c_void,
            present: *mut i32,
            dacl: *mut *mut c_void,
            defaulted: *mut i32,
        ) -> i32;
        pub fn RegCreateKeyExW(
            key: isize,
            subkey: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            access: u32,
            security: *const c_void,
            result: *mut isize,
            disposition: *mut u32,
        ) -> i32;
        pub fn RegOpenKeyExW(
            key: isize,
            subkey: *const u16,
            options: u32,
            access: u32,
            result: *mut isize,
        ) -> i32;
        pub fn RegSetKeySecurity(key: isize, info: u32, descriptor: *const c_void) -> i32;
        pub fn RegCloseKey(key: isize) -> i32;
        pub fn RegDeleteTreeW(key: isize, subkey: *const u16) -> i32;
        pub fn GetNamedSecurityInfoW(
            name: *const u16,
            object_type: u32,
            info: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        pub fn GetSecurityDescriptorControl(
            descriptor: *mut c_void,
            control: *mut u16,
            revision: *mut u32,
        ) -> i32;
        pub fn InitializeSecurityDescriptor(descriptor: *mut c_void, revision: u32) -> i32;
        pub fn SetSecurityDescriptorDacl(
            descriptor: *mut c_void,
            present: i32,
            dacl: *const c_void,
            defaulted: i32,
        ) -> i32;
        pub fn SetFileSecurityW(name: *const u16, info: u32, descriptor: *const c_void) -> i32;
    }

    pub const HKCU: isize = 0x8000_0001_u32 as i32 as isize;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn user_sid_text() -> String {
    let mut token: ffi::Handle = std::ptr::null_mut();
    let mut buffer = [0u64; 64];
    let mut needed = 0u32;
    // SAFETY: valid out-pointers; the 512-byte buffer holds TOKEN_USER and its SID; token closed once.
    unsafe {
        assert_ne!(
            ffi::OpenProcessToken(ffi::GetCurrentProcess(), 0x8, &mut token),
            0
        );
        assert_ne!(
            ffi::GetTokenInformation(token, 1, buffer.as_mut_ptr().cast(), 512, &mut needed),
            0
        );
        ffi::CloseHandle(token);
        let sid = *(buffer.as_ptr().cast::<*const u8>());
        let count = usize::from(*sid.add(1));
        sid_bytes_to_text(std::slice::from_raw_parts(sid, 8 + 4 * count)).expect("user sid")
    }
}

fn create_environment_shaped_key(key: &str) {
    let sddl = format!(
        "D:P(A;CI;KR;;;RC)(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KA;;;{})",
        user_sid_text()
    );
    // SAFETY: NUL-terminated inputs, valid out-pointers; key and descriptor released once.
    unsafe {
        let mut handle: isize = 0;
        let mut disposition = 0u32;
        let status = ffi::RegCreateKeyExW(
            ffi::HKCU,
            wide(key).as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            0x000f_003f | 0x0100,
            std::ptr::null(),
            &mut handle,
            &mut disposition,
        );
        assert_eq!(status, 0, "create test key");
        assert_eq!(disposition, 1, "test key must be new");
        let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
        assert_ne!(
            ffi::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&sddl).as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut()
            ),
            0
        );
        assert_eq!(ffi::RegSetKeySecurity(handle, 0x4, sd), 0, "shape test key");
        ffi::LocalFree(sd);
        ffi::RegCloseKey(handle);
    }
}

fn delete_key(key: &str) {
    // SAFETY: NUL-terminated subkey of HKCU.
    unsafe {
        ffi::RegDeleteTreeW(ffi::HKCU, wide(key).as_ptr());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ace {
    ace_type: u8,
    flags: u8,
    mask: u32,
    sid: String,
}

fn read_security(target: &AclTarget, label: bool) -> (Vec<Ace>, u16) {
    let (name, object_type) = match target {
        AclTarget::File(p) => (p.clone(), 1u32),
        AclTarget::RegistryKey(k) => (format!("CURRENT_USER\\{k}"), 4u32),
    };
    let mut dacl: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut sacl: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: NUL-terminated name, valid out-pointers; the descriptor is freed once.
    unsafe {
        let status = ffi::GetNamedSecurityInfoW(
            wide(&name).as_ptr(),
            object_type,
            if label { 0x10 } else { 0x4 },
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            &mut sacl,
            &mut sd,
        );
        assert_eq!(status, 0, "GetNamedSecurityInfoW {name}");
        let (mut control, mut revision) = (0u16, 0u32);
        assert_ne!(
            ffi::GetSecurityDescriptorControl(sd, &mut control, &mut revision),
            0
        );
        let acl = if label { sacl } else { dacl };
        let mut aces = Vec::new();
        if !acl.is_null() {
            let head = std::slice::from_raw_parts(acl.cast::<u8>(), 8);
            let size = usize::from(u16::from_le_bytes([head[2], head[3]]));
            let count = usize::from(u16::from_le_bytes([head[4], head[5]]));
            let bytes = std::slice::from_raw_parts(acl.cast::<u8>(), size);
            let mut at = 8;
            for _ in 0..count {
                let len = usize::from(u16::from_le_bytes([bytes[at + 2], bytes[at + 3]]));
                let raw = &bytes[at..at + len];
                if matches!(raw[0], 0 | 1 | 0x11) {
                    let n = usize::from(raw[9]);
                    aces.push(Ace {
                        ace_type: raw[0],
                        flags: raw[1],
                        mask: u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
                        sid: sid_bytes_to_text(&raw[8..16 + 4 * n]).expect("ace sid"),
                    });
                }
                at += len;
            }
        }
        ffi::LocalFree(sd);
        (aces, control)
    }
}

fn prefix_aces(prefix: &InstallPrefix, target: &AclTarget) -> Vec<(Ace, bool)> {
    let exists = match target {
        AclTarget::File(p) => Path::new(p).exists(),
        AclTarget::RegistryKey(_) => true,
    };
    if !exists {
        return Vec::new();
    }
    read_security(target, false)
        .0
        .into_iter()
        .filter(|a| prefix.rid_of_text(&a.sid).is_some())
        .map(|a| {
            let inherited = a.flags & 0x10 != 0;
            (a, inherited)
        })
        .collect()
}

fn label_text(path: &Path) -> String {
    let target = AclTarget::File(path.to_string_lossy().to_string());
    read_security(&target, true)
        .0
        .iter()
        .find(|a| a.ace_type == 0x11)
        .map_or_else(
            || "none".to_string(),
            |a| {
                let rid = a
                    .sid
                    .rsplit('-')
                    .next()
                    .and_then(|r| r.parse::<u32>().ok())
                    .expect("label rid");
                format!("{rid}:{}:{}", a.mask, a.flags & 0x0f)
            },
        )
}

fn run_restricted_child(sids: &[Vec<u8>], env: (&str, &str)) -> u32 {
    let mut all: Vec<Vec<u8>> = sids.to_vec();
    for well_known in ["S-1-5-12", "S-1-5-32-545", "S-1-1-0"] {
        all.push(sid_text_to_bytes(well_known).expect("well-known sid"));
    }
    let entries: Vec<ffi::SidAndAttributes> = all
        .iter()
        .map(|s| ffi::SidAndAttributes {
            sid: s.as_ptr() as *mut _,
            attributes: 0,
        })
        .collect();
    let low: Vec<u8> = vec![1, 1, 0, 0, 0, 0, 0, 16, 0, 0x10, 0, 0];
    let first = sid_bytes_to_text(&sids[0]).expect("first sid");
    let sddl = format!(
        "D:(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;{first})",
        user_sid_text()
    );
    let exe = std::env::current_exe().expect("test exe");
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in std::env::vars().filter(|(k, _)| !k.starts_with("ACL_TEST_")) {
        block.extend(format!("{k}={v}").encode_utf16());
        block.push(0);
    }
    block.extend(format!("{}={}", env.0, env.1).encode_utf16());
    block.extend([0, 0]);
    let mut command = wide(&format!(
        "\"{}\" --exact {CHILD_TEST} --nocapture --test-threads=1",
        exe.display()
    ));
    let directory = wide(&exe.parent().expect("exe dir").to_string_lossy());
    // SAFETY: every pointer refers to a live local buffer; handles are closed once.
    unsafe {
        let mut token: ffi::Handle = std::ptr::null_mut();
        assert_ne!(
            ffi::OpenProcessToken(ffi::GetCurrentProcess(), 0x8b, &mut token),
            0
        );
        let mut restricted: ffi::Handle = std::ptr::null_mut();
        let made = ffi::CreateRestrictedToken(
            token,
            1,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            entries.len() as u32,
            entries.as_ptr(),
            &mut restricted,
        );
        ffi::CloseHandle(token);
        assert_ne!(made, 0, "CreateRestrictedToken {}", ffi::GetLastError());
        let mut sd: *mut std::ffi::c_void = std::ptr::null_mut();
        assert_ne!(
            ffi::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(&sddl).as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut()
            ),
            0
        );
        let (mut present, mut defaulted) = (0i32, 0i32);
        let mut dacl: *mut std::ffi::c_void = std::ptr::null_mut();
        assert_ne!(
            ffi::GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted),
            0
        );
        assert_ne!(
            ffi::SetTokenInformation(restricted, 6, (&raw const dacl).cast(), 8),
            0,
            "default dacl"
        );
        let label = ffi::SidAndAttributes {
            sid: low.as_ptr() as *mut _,
            attributes: 0x20,
        };
        assert_ne!(
            ffi::SetTokenInformation(
                restricted,
                25,
                (&raw const label).cast(),
                (std::mem::size_of::<ffi::SidAndAttributes>() + low.len()) as u32
            ),
            0,
            "low integrity"
        );
        let startup = ffi::StartupInfo {
            cb: std::mem::size_of::<ffi::StartupInfo>() as u32,
            reserved: std::ptr::null_mut(),
            desktop: std::ptr::null_mut(),
            title: std::ptr::null_mut(),
            dims: [0; 7],
            flags: 0,
            show: 0,
            cb_reserved2: 0,
            reserved2: std::ptr::null_mut(),
            stdin: std::ptr::null_mut(),
            stdout: std::ptr::null_mut(),
            stderr: std::ptr::null_mut(),
        };
        let mut info = ffi::ProcessInfo {
            process: std::ptr::null_mut(),
            thread: std::ptr::null_mut(),
            pid: 0,
            tid: 0,
        };
        let started = ffi::CreateProcessAsUserW(
            restricted,
            wide(&exe.to_string_lossy()).as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0x0800_0000 | 0x400,
            block.as_ptr().cast(),
            directory.as_ptr(),
            &startup,
            &mut info,
        );
        let error = ffi::GetLastError();
        ffi::LocalFree(sd);
        ffi::CloseHandle(restricted);
        assert_ne!(started, 0, "CreateProcessAsUserW {error}");
        let waited = ffi::WaitForSingleObject(info.process, 60_000);
        if waited != 0 {
            ffi::TerminateProcess(info.process, 1);
            ffi::WaitForSingleObject(info.process, 10_000);
        }
        let mut code = 0u32;
        ffi::GetExitCodeProcess(info.process, &mut code);
        ffi::CloseHandle(info.thread);
        ffi::CloseHandle(info.process);
        assert_eq!(waited, 0, "restricted child timed out");
        code
    }
}

#[test]
fn restricted_child() {
    if let Ok(key) = std::env::var("ACL_TEST_CHILD_READ_KEY") {
        let mut handle: isize = 0;
        // SAFETY: NUL-terminated subkey; the key is closed when opened.
        let status = unsafe {
            ffi::RegOpenKeyExW(
                ffi::HKCU,
                wide(&key).as_ptr(),
                0,
                0x2_0019 | 0x0100,
                &mut handle,
            )
        };
        if status == 0 {
            // SAFETY: opened above.
            unsafe { ffi::RegCloseKey(handle) };
        }
        std::process::exit(status);
    }
    if let Ok(path) = std::env::var("ACL_TEST_CHILD_WRITE_FILE") {
        let code = match std::fs::write(&path, b"written by the agent token") {
            Ok(()) => 0,
            Err(e) => e.raw_os_error().unwrap_or(99),
        };
        std::process::exit(code);
    }
}

struct Hang {
    mark: PathBuf,
    at_ace: bool,
}

impl Hang {
    fn stop(&self, phase: &str) {
        std::fs::write(&self.mark, phase).expect("mark");
        std::thread::sleep(Duration::from_secs(120));
    }
}

impl AclProgress for Hang {
    fn intent_durable(&mut self, _row: &LedgerRow) {
        if !self.at_ace {
            self.stop("intent");
        }
    }

    fn ace_written(&mut self, _row: &LedgerRow) {
        if self.at_ace {
            self.stop("ace");
        }
    }
}

fn plan_refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: reason.to_string(),
        details: Default::default(),
    }
}

#[test]
fn crash_child() {
    let (Ok(data), Ok(mark)) = (
        std::env::var("ACL_TEST_CRASH_DATA"),
        std::env::var("ACL_TEST_CRASH_MARK"),
    ) else {
        return;
    };
    let planner = |(d, rid): &(String, u32)| {
        space_rows(d, "crash-1", *rid).map_err(|r| plan_refused(r.reason))
    };
    let outcome = ops::create_space(
        Path::new(&data),
        "crash-1",
        &planner,
        &mut Hang {
            mark: mark.into(),
            at_ace: std::env::var("ACL_TEST_CRASH_PHASE").as_deref() == Ok("ace"),
        },
    );
    eprintln!("crash child was not killed: {outcome:?}");
    std::process::exit(3);
}

struct Rig {
    root: PathBuf,
    data: PathBuf,
    key: String,
    _turn: super::win_sandbox_install::SessionTurn,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let turn = super::win_sandbox_install::SessionTurn::take();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let name = format!("acl-test-{tag}-{}-{nanos}", std::process::id());
        let root = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(root.join("home")).expect("rig root");
        let key = format!("Software\\wefton-test-{name}");
        create_environment_shaped_key(&key);
        Self {
            data: root.join("data"),
            root,
            key,
            _turn: turn,
        }
    }

    fn wefton(&self, args: &[&str]) -> (i32, serde_json::Value) {
        let out = self.root.join("out.txt");
        let err = self.root.join("err.txt");
        // Every command sees an empty profile folder of its own, never the real one.
        let home = self.root.join("home");
        let mut child = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(args)
            .args(["--data-dir", &self.data.to_string_lossy()])
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", home.join("AppData").join("Local"))
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(&out).expect("out"))
            .stderr(std::fs::File::create(&err).expect("err"))
            .spawn()
            .expect("spawn wefton");
        let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
        let deadline = Instant::now() + Duration::from_secs(120);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("wefton {args:?} timed out");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let stdout = std::fs::read_to_string(&out).unwrap_or_default();
        let stderr = std::fs::read_to_string(&err).unwrap_or_default();
        eprintln!(
            "wefton {} -> {:?}\n{stdout}{stderr}",
            args.join(" "),
            status.code()
        );
        let json = stdout
            .lines()
            .rev()
            .find_map(|l| serde_json::from_str(l).ok())
            .unwrap_or(serde_json::Value::Null);
        (status.code().unwrap_or(-1), json)
    }

    fn setup(&self) {
        let (code, json) = self.wefton(&["sandbox", "setup", "--registry-key", &self.key]);
        assert_eq!(code, 0, "{json}");
        assert_eq!(json["ok"], true, "{json}");
    }

    fn create(&self, agent: &str) -> serde_json::Value {
        let (code, json) = self.wefton(&["sandbox", "space", "create", "--agent", agent]);
        assert_eq!(code, 0, "{json}");
        json
    }

    fn ledger_bytes(&self) -> Vec<u8> {
        std::fs::read(self.data.join("control").join("acl-ledger")).expect("ledger")
    }

    fn ledger(&self) -> Vec<(LedgerRow, RowState)> {
        parse_ledger(&self.ledger_bytes())
            .expect("ledger parses")
            .rows
    }

    fn prefix(&self) -> InstallPrefix {
        parse_ledger(&self.ledger_bytes()).expect("ledger").prefix
    }

    fn space(&self, agent: &str) -> PathBuf {
        self.data.join("spaces").join(agent)
    }

    fn ancestors(&self) -> Vec<PathBuf> {
        self.data
            .ancestors()
            .skip(1)
            .map(Path::to_path_buf)
            .collect()
    }

    fn controls(&self) -> Vec<(PathBuf, u16)> {
        self.ancestors()
            .into_iter()
            .map(|p| {
                let target = AclTarget::File(p.to_string_lossy().to_string());
                let control = read_security(&target, false).1;
                (p, control)
            })
            .collect()
    }

    fn sid(&self, rid: u32) -> Vec<u8> {
        self.prefix().sid_bytes(rid)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if self.data.join("control").join("acl-install.json").exists()
            && let Err(error) = ops::revoke_all(&self.data, std::slice::from_ref(&self.key))
            && !std::thread::panicking()
        {
            panic!("rig teardown left grants behind: {error:?}");
        }
        delete_key(&self.key);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn assert_ledger_equals_disk(rig: &Rig) {
    let prefix = rig.prefix();
    let rows = rig.ledger();
    let live: Vec<&LedgerRow> = rows
        .iter()
        .filter(|(r, s)| {
            *s != RowState::Removed && matches!(r.kind, AclRowKind::Allow | AclRowKind::Deny)
        })
        .map(|(r, _)| r)
        .collect();
    for row in &live {
        let aces = prefix_aces(&prefix, &row.target);
        let want_type = u8::from(row.kind == AclRowKind::Deny);
        assert!(
            aces.iter().any(|(a, inherited)| !inherited
                && a.ace_type == want_type
                && Some(&a.sid) == row.sid.as_ref()
                && a.mask == row.mask
                && a.flags & 0x0f == row.inherit),
            "{row:?} not on disk: {aces:?}"
        );
    }
    let (code, json) = rig.wefton(&["doctor", "--registry-key", &rig.key]);
    assert_eq!(code, 0, "{json}");
    let ledger = &json["aclLedger"];
    assert_eq!(
        ledger["missing"].as_array().map(Vec::len),
        Some(0),
        "{json}"
    );
    assert_eq!(
        ledger["orphans"].as_array().map(Vec::len),
        Some(0),
        "{json}"
    );
    assert_eq!(
        ledger["explicitAces"].as_u64(),
        Some(live.len() as u64),
        "{json}"
    );
}
