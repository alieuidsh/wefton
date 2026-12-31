//! ACCEPTANCE:
#![cfg(all(windows, feature = "test-runtime"))]

use std::path::PathBuf;
use std::time::{Duration, Instant};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_isolation_backends::win_mxc_plan as plan;
use wefton_process::bounded::{
    BoundedCleanup, BoundedOutcome, BoundedSpec, BoundedStdin, run_bounded,
};
use wefton_transports::windows_login::{WindowsApproval, WindowsLaunch};

struct Rig {
    _temporary: tempfile::TempDir,
    data: PathBuf,
    bin: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let temporary = tempfile::tempdir().expect("fixture root");
        let data = temporary.path().join("data");
        let bin = temporary.path().join("bin");
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let runtimes = data.join("runtimes");
        let programs = runtimes.join("fetched/openai.codex/fixture");
        std::fs::create_dir_all(&programs).unwrap();
        let executable = programs.join("codex.exe");
        std::fs::copy(env!("CARGO_BIN_EXE_wefton-test-stub"), &executable).unwrap();
        let digest = wefton_isolation_backends::file_digest::sha256_of(
            &std::fs::File::open(&executable).unwrap(),
            &mut |_| false,
        )
        .unwrap();
        let registry = serde_json::json!({"version":1, "runtimes":[{
            "id":"openai.codex", "state":"READY", "path":executable, "digest":digest, "plugin_version":"1.0.0"
        }]});
        std::fs::write(runtimes.join("registry.json"), registry.to_string()).unwrap();
        std::fs::write(bin.join("codex.exe"), b"never use the PATH program").unwrap();
        Self {
            _temporary: temporary,
            data,
            bin,
        }
    }

    fn run(&self, args: &[&str]) -> BoundedOutcome {
        self.run_with_data_dir(args, self.data.to_str().unwrap())
    }

    fn run_with_data_dir(&self, args: &[&str], data_dir: &str) -> BoundedOutcome {
        let mut argv = vec!["login".into()];
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        argv.extend(["--data-dir".into(), data_dir.into()]);
        let mut environment = wefton_contracts::child_env::ChildEnvironment::new();
        for name in [
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            if let Ok(value) = std::env::var(name) {
                environment.insert(name.into(), value);
            }
        }
        environment.insert("PATH".into(), self.bin.to_str().unwrap().into());
        environment.insert("WEFTON_RUNNER_AUTO_START".into(), "0".into());
        environment.insert("OPENAI_API_KEY".into(), "fixture-parent-key-canary".into());
        environment.insert("CODEX_HOME".into(), self.bin.to_str().unwrap().into());
        let result = run_bounded(BoundedSpec {
            program: env!("CARGO_BIN_EXE_wefton").into(),
            args: argv,
            env: environment,
            cwd: self.data.clone(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_secs(12),
            cleanup: Duration::from_secs(3),
            max_output: 64 * 1024,
            stdout_cap: 64 * 1024,
            stderr_cap: 64 * 1024,
            appcontainer_sid: None,
        });
        assert_eq!(result.cleanup, BoundedCleanup::VerifiedDead);
        assert!(!result.timed_out, "the outer test deadline elapsed");
        assert!(!result.output_overflow);
        result
    }

    fn login(&self) -> String {
        let result = self.run(&["codex", "--confirmed"]);
        let text = output(&result);
        assert_eq!(result.exit_code(), Some(0), "{text}");
        text
    }
}

fn reason(error: &WeftonError) -> &str {
    match &error.details["reason"] {
        JsonValue::String(text) => text,
        _ => panic!("reason must be a string"),
    }
}

fn output(result: &BoundedOutcome) -> String {
    let bytes = [result.stdout.as_slice(), result.stderr.as_slice()].concat();
    String::from_utf8(bytes).expect("UTF-8 output")
}

#[test]
fn windows_login_never_falls_back_to_path() {
    let rig = Rig::new();
    std::fs::remove_file(rig.data.join("runtimes/registry.json")).unwrap();
    let result = rig.run(&["codex", "--confirmed"]);
    assert_ne!(result.exit_code(), Some(0));
    assert!(
        output(&result).contains("wefton setup fetch --runtime openai.codex"),
        "{}",
        output(&result)
    );
}

#[test]
fn login_approval_survives_a_day_and_revoke_refuses_next_launch() {
    let rig = Rig::new();
    let now = plan::host_now_utc_secs();
    let text = rig.login();
    assert!(text.contains("https://auth.openai.com/codex/device"));
    assert!(text.contains("ABCD-12345"));
    assert!(text.contains("login approved until revoked"));
    assert!(text.contains("登入已核准，直到撤銷為止"));
    assert!(!text.contains("sk\x2dfixture-vendor-token"));
    assert!(!text.contains("fixture-parent-key-canary"));
    let dir = rig.data.join("login-codex");
    assert_login_dacl(&rig);
    assert!(dir.join("auth.json").is_file());
    let status = rig.run_with_data_dir(&["status"], ".");
    assert_eq!(status.exit_code(), Some(0), "{}", output(&status));
    assert!(output(&status).contains("approved / 已核准"));

    let later = now + 25 * 60 * 60;
    let lease = "winrf-codex-login-after-25-hours";
    let selection = plan::select_and_stage_codex_login(&rig.data, lease, later)
        .expect("approval must admit a launch after 25 hours");
    let staged = plan::take_staged_windows_login(lease, plan::host_now_ms()).unwrap();
    assert!(matches!(
        plan::authorize_staged_windows_launch(&staged, later),
        Ok(WindowsLaunch::CodexDir { .. })
    ));
    assert_eq!(selection.expires_at_utc_secs, WindowsApproval::NO_EXPIRY);
    let revoke = rig.run(&["revoke", "codex"]);
    assert_eq!(revoke.exit_code(), Some(0), "{}", output(&revoke));
    assert!(output(&revoke).contains("revoked. / 已撤銷"));
    assert_eq!(
        plan::authorize_staged_windows_launch(&staged, later)
            .unwrap_err()
            .reason(),
        "login_missing",
        "even a previously staged approval must be checked at launch"
    );
    drop(staged);
    assert_eq!(
        reason(&plan::select_and_stage_codex_login(&rig.data, lease, later).unwrap_err()),
        "login_missing"
    );
    assert!(dir.join("auth.json").is_file());
    assert!(!rig.data.join(plan::WINDOWS_LOGIN_APPROVAL_FILE).exists());
}

#[allow(unsafe_code)]
fn assert_login_dacl(rig: &Rig) {
    use std::os::windows::io::AsRawHandle;
    use wefton_host_state::WindowsLoginFiles;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl,
        PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
    };

    assert!(
        rig.data.join("login-codex").is_dir(),
        "the command must create the directory"
    );
    let files = WindowsLoginFiles::open(&rig.data).unwrap();
    let (directory, _) = files.open_directory("login-codex").unwrap();
    // SAFETY: The live directory handle supplies a descriptor that owns the ACL and ACE.
    unsafe {
        let mut dacl = std::ptr::null_mut::<ACL>();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        assert_eq!(
            GetSecurityInfo(
                HANDLE(directory.as_raw_handle()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl),
                None,
                Some(&mut descriptor)
            ),
            ERROR_SUCCESS
        );
        let mut control = 0;
        let mut revision = 0;
        GetSecurityDescriptorControl(descriptor, &mut control, &mut revision).unwrap();
        let mut ace = std::ptr::null_mut();
        GetAce(dacl, 0, &mut ace).unwrap();
        let header = *ace.cast::<ACE_HEADER>();
        let count = (*dacl).AceCount;
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        assert_eq!(count, 1);
        assert_eq!(header.AceType, 0);
        assert_eq!(header.AceFlags, 3);
        assert_ne!(control & SE_DACL_PROTECTED.0, 0);
    }
}

#[test]
fn legacy_expiry_and_replaced_directory_fail_closed() {
    let rig = Rig::new();
    rig.login();
    let approval = rig.data.join(plan::WINDOWS_LOGIN_APPROVAL_FILE);
    let original = std::fs::read(&approval).unwrap();
    let mut legacy: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let now = plan::host_now_utc_secs();
    legacy["expiresAtUtc"] = serde_json::json!((now - 1).to_string());
    std::fs::write(&approval, legacy.to_string()).unwrap();
    assert_eq!(
        reason(&plan::select_and_stage_codex_login(&rig.data, "legacy-expired", now).unwrap_err()),
        "approval_expired"
    );
    std::fs::write(&approval, &original).unwrap();

    let dir = rig.data.join("login-codex");
    std::fs::rename(&dir, rig.data.join("original-login")).unwrap();
    let files = wefton_host_state::WindowsLoginFiles::open(&rig.data).unwrap();
    let (replacement, _) = files.open_directory("login-codex").unwrap();
    drop(replacement);
    assert_eq!(
        reason(&plan::select_and_stage_codex_login(&rig.data, "swapped-folder", now).unwrap_err()),
        "alias_changed"
    );
}

#[test]
fn login_refuses_an_existing_folder_with_inherited_access() {
    let rig = Rig::new();
    let dir = rig.data.join("login-codex");
    std::fs::create_dir(&dir).unwrap();
    let result = rig.run(&["codex", "--confirmed"]);
    let text = output(&result);
    assert_ne!(result.exit_code(), Some(0), "{text}");
    assert!(text.contains("login_directory_unsafe"), "{text}");
    assert!(!dir.join("auth.json").exists());
    assert!(!rig.data.join(plan::WINDOWS_LOGIN_APPROVAL_FILE).exists());
}

#[test]
fn login_deadline_reaps_the_vendor_and_its_descendant() {
    let rig = Rig::new();
    std::fs::write(rig.data.join("hang-login"), "").unwrap();
    let start = Instant::now();
    let result = rig.run(&["codex", "--confirmed", "--timeout", "3"]);
    let text = output(&result);
    assert_ne!(result.exit_code(), Some(0), "{text}");
    assert!(text.contains("login_timeout"), "{text}");
    assert!(text.contains("已超過登入期限"), "{text}");
    assert!(text.contains("ABCD-12345"), "{text}");
    assert!(start.elapsed() < Duration::from_secs(60));
    let ids = std::fs::read_to_string(rig.data.join("login-codex/stub-processes")).unwrap();
    let pids: Vec<u32> = ids
        .split_ascii_whitespace()
        .map(|pid| pid.parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 2);
    for pid in pids {
        assert_eq!(
            wefton_process::win_process::process_creation_time(pid).unwrap(),
            None
        );
    }
    assert!(!rig.data.join(plan::WINDOWS_LOGIN_APPROVAL_FILE).exists());
}

#[test]
fn login_caps_vendor_output_and_cleans_up_at_the_limit() {
    let at_limit = Rig::new();
    std::fs::write(at_limit.data.join("fill-login-stderr"), "at").unwrap();
    at_limit.login();

    let over_limit = Rig::new();
    std::fs::write(over_limit.data.join("fill-login-stderr"), "over").unwrap();
    let result = over_limit.run(&["codex", "--confirmed"]);
    let text = output(&result);
    assert_ne!(result.exit_code(), Some(0), "{text}");
    assert!(text.contains("login_output_limit"), "{text}");
    assert!(text.contains("登入程序超過輸出上限"), "{text}");
    assert!(
        !over_limit
            .data
            .join(plan::WINDOWS_LOGIN_APPROVAL_FILE)
            .exists()
    );
}

#[test]
fn login_requires_the_owner_to_confirm() {
    let rig = Rig::new();
    let result = rig.run(&["codex"]);
    let text = output(&result);
    assert_ne!(result.exit_code(), Some(0), "{text}");
    assert!(text.contains("login_console_required"), "{text}");
    assert!(text.contains("請開啟 Windows 主控台以確認登入"), "{text}");
    assert!(!rig.data.join("login-codex").exists());
}

#[test]
fn login_refuses_a_reparse_folder_without_accessing_the_target() {
    let rig = Rig::new();
    let target = rig.data.join("target");
    std::fs::create_dir(&target).unwrap();
    let root = std::env::var("SystemRoot").unwrap();
    let result = run_bounded(BoundedSpec {
        program: format!(r"{root}\System32\cmd.exe"),
        args: ["/d", "/c", "mklink", "/j", "login-codex", "target"]
            .map(str::to_owned)
            .to_vec(),
        env: [("SystemRoot".into(), root)].into(),
        cwd: rig.data.clone(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(5),
        cleanup: Duration::from_secs(2),
        max_output: 4096,
        stdout_cap: 4096,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    assert_eq!(result.cleanup, BoundedCleanup::VerifiedDead);
    assert_eq!(result.exit_code(), Some(0), "junction fixture");
    let result = rig.run(&["codex", "--confirmed"]);
    let text = output(&result);
    assert_ne!(result.exit_code(), Some(0), "{text}");
    assert!(text.contains("reparse_dir"), "{text}");
    assert!(text.contains("專用登入資料夾為重解析點"), "{text}");
    assert!(target.read_dir().unwrap().next().is_none());
    assert!(!rig.data.join(plan::WINDOWS_LOGIN_APPROVAL_FILE).exists());
}
