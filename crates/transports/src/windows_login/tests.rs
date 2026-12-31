use super::*;
use std::collections::BTreeMap;
use std::fs::{OpenOptions, create_dir_all, read_dir, rename, write};
use std::path::PathBuf;

const FIXTURE_NOW: u64 = 1_800_000_000;
const FIXTURE_VOLUME: u64 = 0xC0DE_1234;
const FIXTURE_FILE: u128 = 0xA11CE_00B1E5;

fn temp_root(case: &str) -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new(&format!("winlift-g4-{case}"))
}

#[cfg(windows)]
fn junction_dir(target: &Path, link: &Path) {
    use std::process::Command;
    use std::time::Duration;
    use wefton_process::bounded::BoundedCleanup;

    let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system root"))
            .join("System32/cmd.exe")
            .into_os_string()
    });
    let mut command = Command::new(comspec);
    command
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link)
        .arg(target);
    let outcome = fixture_process::run(command, Duration::from_secs(10));
    assert!(
        !outcome.timed_out
            && outcome.cleanup == BoundedCleanup::VerifiedDead
            && outcome.exit_code() == Some(0),
        "mklink /J must create fixture junction: {outcome:?}"
    );
}

#[cfg(unix)]
fn harden_fixture_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .expect("chmod fixture auth");
}

#[cfg(windows)]
fn harden_fixture_file(_path: &Path) {}

#[cfg(unix)]
fn loosen_fixture_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644))
        .expect("loosen fixture auth");
}

#[cfg(windows)]
fn loosen_fixture_file(_path: &Path) {}

struct FixtureHost {
    dedicated: PathBuf,
    override_dir: Option<PathBuf>,
    approval: WindowsApproval,
    lock_held: bool,
    force_unsafe_acl: bool,
    force_loose_mode: bool,
    volume: u64,
    file: u128,
    overlap_replace: bool,
    fail_overlap_auth: bool,
    overlap_sharing_errors: std::cell::Cell<u32>,
    overlap_attempts: std::cell::Cell<u32>,
}

impl FixtureHost {
    fn setup(case: &str, dedicated_leaf: &str) -> (wefton_testkit::TempDir, Self) {
        let root = temp_root(case);
        let dedicated = root.join(dedicated_leaf);
        create_dir_all(&dedicated).expect("create dedicated dir");
        let auth_path = dedicated.join(AUTH_FILE_NAME);
        write(&auth_path, "{\"fixture\":1}").expect("write fixture auth");
        harden_fixture_file(&auth_path);
        let approval = WindowsApproval {
            runtime_id: CODEX_RUNTIME_ID.to_string(),
            approved_root: dedicated.clone(),
            volume_serial: FIXTURE_VOLUME,
            file_id: FIXTURE_FILE,
            expires_at_utc_secs: FIXTURE_NOW + 3_600,
            allow_rw_rotate: true,
            descendant_access_accepted: true,
        };
        let host = FixtureHost {
            dedicated: dedicated.clone(),
            override_dir: None,
            approval,
            lock_held: true,
            force_unsafe_acl: false,
            force_loose_mode: false,
            volume: FIXTURE_VOLUME,
            file: FIXTURE_FILE,
            overlap_replace: false,
            fail_overlap_auth: false,
            overlap_sharing_errors: std::cell::Cell::new(0),
            overlap_attempts: std::cell::Cell::new(0),
        };
        (root, host)
    }

    fn has_reparse(path: &Path) -> bool {
        let meta = std::fs::symlink_metadata(path);
        let Ok(meta) = meta else { return false };
        if meta.file_type().is_symlink() {
            return true;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE: u32 = 0x400;
            if meta.file_attributes() & REPARSE != 0 {
                return true;
            }
        }
        false
    }

    fn walk_reparse(&self, path: &Path) -> Option<&'static str> {
        let mut current: Option<&Path> = Some(path);
        let mut is_leaf = true;
        while let Some(p) = current {
            if Self::has_reparse(p) {
                return Some(if is_leaf {
                    "reparse_dir"
                } else {
                    "reparse_ancestor"
                });
            }
            is_leaf = false;
            current = p.parent();
            if let Some(parent) = current
                && parent.as_os_str().is_empty()
            {
                break;
            }
            if current.is_none() {
                break;
            }
        }
        None
    }

    fn is_broad(path: &Path, dedicated: &Path) -> bool {
        if is_filesystem_root(path) {
            return true;
        }
        dedicated.starts_with(path) && path != dedicated
    }
}

impl WindowsLoginHost for FixtureHost {
    fn approval(&self) -> &WindowsApproval {
        &self.approval
    }

    fn exclusive_use_held(&self) -> bool {
        self.lock_held
    }

    fn canonical_dedicated_dir(&self) -> Result<PathBuf, WindowsLoginError> {
        if let Some(dir) = self.override_dir.clone() {
            return Ok(dir);
        }
        Ok(self.dedicated.clone())
    }

    fn check_directory(&self, path: &Path) -> Result<DirIdentity, WindowsLoginError> {
        if Self::is_broad(path, &self.dedicated) || is_filesystem_root(path) {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                "broad_root",
                "the dedicated directory must be the approved disposable path",
            ));
        }
        if let Some(reason) = self.walk_reparse(path) {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                reason,
                "the dedicated directory path traverses a reparse point",
            ));
        }
        if path != self.dedicated {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                "alias_changed",
                "the dedicated directory differs from the approved record",
            ));
        }
        if !path.is_dir() {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::NotFound,
                "login_missing",
                "the dedicated directory is missing",
            ));
        }
        Ok(DirIdentity {
            volume_serial: self.volume,
            file_id: self.file,
        })
    }

    fn check_auth_file(&self, auth_path: &Path) -> Result<(), WindowsLoginError> {
        if self.force_unsafe_acl || self.force_loose_mode {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                "login_acl_unsafe",
                "the login file access list is not owner-only",
            ));
        }
        let meta = match std::fs::symlink_metadata(auth_path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::NotFound,
                    "login_missing",
                    "the login file is missing",
                ));
            }
            Err(_) => {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::Refused,
                    "auth_unconfirmed",
                    "the login file could not be confirmed",
                ));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                "auth_reparse",
                "the login file is a reparse point",
            ));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE: u32 = 0x400;
            if meta.file_attributes() & REPARSE != 0 {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::Refused,
                    "auth_reparse",
                    "the login file is a reparse point",
                ));
            }
        }
        if !meta.is_file() {
            return Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                "auth_not_regular",
                "the login file is not a regular file",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = meta.mode();
            if self.force_loose_mode || mode & 0o077 != 0 {
                return Err(WindowsLoginError::new(
                    WindowsLoginKind::Refused,
                    "login_acl_unsafe",
                    "the login file access list is not owner-only",
                ));
            }
        }
        let _overlap_held = if self.overlap_replace {
            self.overlap_attempts.set(self.overlap_attempts.get() + 1);
            let mut opener = OpenOptions::new();
            opener.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                let _ = opener.share_mode(7);
            }
            match opener.open(auth_path) {
                Ok(held) => {
                    let staged = auth_path.with_file_name("auth.json.tmp");
                    let staged_ok = write(&staged, "{\"fixture\":1}").is_ok();
                    let renamed = staged_ok && rename(&staged, auth_path).is_ok();
                    if renamed {
                        harden_fixture_file(auth_path);
                    } else {
                        self.overlap_sharing_errors
                            .set(self.overlap_sharing_errors.get() + 1);
                        let _ = std::fs::remove_file(&staged);
                    }
                    if self.fail_overlap_auth {
                        return Err(WindowsLoginError::new(
                            WindowsLoginKind::Refused,
                            "auth_unconfirmed",
                            "the login file could not be confirmed",
                        ));
                    }
                    Some(held)
                }
                Err(_) => {
                    self.overlap_sharing_errors
                        .set(self.overlap_sharing_errors.get() + 1);
                    None
                }
            }
        } else {
            None
        };
        match OpenOptions::new().read(true).open(auth_path) {
            Ok(_handle) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(WindowsLoginError::new(
                WindowsLoginKind::NotFound,
                "login_missing",
                "the login file is missing",
            )),
            Err(_) => Err(WindowsLoginError::new(
                WindowsLoginKind::Refused,
                "auth_unconfirmed",
                "the login file could not be confirmed",
            )),
        }
    }
}

fn empty_env() -> BTreeMap<String, String> {
    BTreeMap::new()
}

fn muse_env(secret: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(META_API_KEY_NAME.to_string(), secret.to_string())])
}

fn debug_strings(login: &Result<WindowsLogin, WindowsLoginError>) -> Vec<String> {
    match login {
        Ok(value) => vec![format!("{value:?}")],
        Err(error) => vec![
            format!("{error:?}"),
            format!("kind={:?}", error.kind()),
            format!("reason={}", error.reason()),
            format!("message={}", error.message()),
            format!("wefton={:?}", error.to_wefton_error()),
        ],
    }
}

#[test]
fn codex_default() {
    let (root, host) = FixtureHost::setup("codex-default", "dedicated");
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    let login = result.expect("valid dedicated login must pass");
    assert_eq!(login.expires_at_utc_secs(), Some(FIXTURE_NOW + 3_600));
    let WindowsLogin::InPlace {
        codex_home,
        volume_serial,
        file_id,
        allow_rw_rotate,
        expires_at_utc_secs,
        timings,
    } = login
    else {
        panic!("Codex must yield InPlace");
    };
    assert_eq!(codex_home, host.dedicated);
    assert_eq!(volume_serial, FIXTURE_VOLUME);
    assert_eq!(file_id, FIXTURE_FILE);
    assert!(allow_rw_rotate);
    assert_eq!(expires_at_utc_secs, host.approval.expires_at_utc_secs);
    assert_eq!(
        host.approval.approved_root.join(AUTH_FILE_NAME),
        codex_home.join(AUTH_FILE_NAME)
    );
    let rebuilt = WindowsLogin::InPlace {
        codex_home: codex_home.clone(),
        volume_serial,
        file_id,
        allow_rw_rotate,
        expires_at_utc_secs,
        timings,
    };
    let evidence = rebuilt
        .retained_dir_evidence()
        .expect("directory evidence must be retained");
    assert_eq!(evidence.0, codex_home.as_path());
    assert_eq!((evidence.1, evidence.2), (FIXTURE_VOLUME, FIXTURE_FILE));
    eprintln!(
        "windows_login codex_default timings dir_ms={} auth_ms={} total_ms={}",
        timings.dir_ms, timings.auth_ms, timings.total_ms
    );
    assert!(timings.total_ms < 5_000);
    drop(root);
}

#[test]
fn codex_external() {
    let (root, host) = FixtureHost::setup("codex-external", "winlift switch extern al D");
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    let login = result.expect("external dedicated path with spaces must pass");
    let WindowsLogin::InPlace {
        codex_home,
        volume_serial,
        file_id,
        timings,
        ..
    } = login
    else {
        panic!("Codex must yield InPlace");
    };
    assert_eq!(codex_home, host.dedicated);
    assert!(codex_home.to_string_lossy().contains(' '));
    assert_eq!((volume_serial, file_id), (FIXTURE_VOLUME, FIXTURE_FILE));
    assert_ne!(volume_serial, 0, "external volume must be pinned");
    eprintln!(
        "windows_login codex_external timings dir_ms={} auth_ms={} total_ms={}",
        timings.dir_ms, timings.auth_ms, timings.total_ms
    );
    assert!(timings.total_ms < 5_000);
    drop(root);
}

#[test]
fn refusal_matrix() {
    let (root, base) = FixtureHost::setup("refusal-matrix", "dedicated");
    let broad_parent = root.to_path_buf();
    type RefusalCase = (
        &'static str,
        WindowsLoginKind,
        &'static str,
        Box<dyn Fn(&mut FixtureHost)>,
    );
    let cases: Vec<RefusalCase> = vec![
        (
            "missing auth file",
            WindowsLoginKind::NotFound,
            "login_missing",
            Box::new(|host: &mut FixtureHost| {
                let _ = std::fs::remove_file(host.dedicated.join(AUTH_FILE_NAME));
            }),
        ),
        (
            "broad root",
            WindowsLoginKind::Refused,
            "broad_root",
            Box::new(move |host: &mut FixtureHost| {
                host.override_dir = Some(broad_parent.clone());
            }),
        ),
        (
            "misplaced runtime",
            WindowsLoginKind::Unsupported,
            "login_mode_not_supported_on_windows",
            Box::new(|_: &mut FixtureHost| {}),
        ),
        (
            "unsafe login acl",
            WindowsLoginKind::Refused,
            "login_acl_unsafe",
            Box::new(|host: &mut FixtureHost| {
                host.force_unsafe_acl = true;
            }),
        ),
        (
            "loose mode bits",
            WindowsLoginKind::Refused,
            "login_acl_unsafe",
            Box::new(|host: &mut FixtureHost| {
                host.force_loose_mode = true;
                loosen_fixture_file(&host.dedicated.join(AUTH_FILE_NAME));
            }),
        ),
        (
            "expired approval",
            WindowsLoginKind::Refused,
            "approval_expired",
            Box::new(|host: &mut FixtureHost| {
                host.approval.expires_at_utc_secs = FIXTURE_NOW - 1;
            }),
        ),
        (
            "descendant access not accepted",
            WindowsLoginKind::Refused,
            "descendant_access_not_accepted",
            Box::new(|host: &mut FixtureHost| {
                host.approval.descendant_access_accepted = false;
            }),
        ),
        (
            "exclusive lock missing",
            WindowsLoginKind::Refused,
            "exclusive_use_not_held",
            Box::new(|host: &mut FixtureHost| {
                host.lock_held = false;
            }),
        ),
        (
            "identity changed",
            WindowsLoginKind::Refused,
            "alias_changed",
            Box::new(|host: &mut FixtureHost| {
                host.volume = FIXTURE_VOLUME + 1;
            }),
        ),
        (
            "runtime mismatch",
            WindowsLoginKind::Refused,
            "approval_mismatch",
            Box::new(|host: &mut FixtureHost| {
                host.approval.runtime_id = MUSE_RUNTIME_ID.to_string();
            }),
        ),
    ];
    for (name, kind, reason, mutate) in cases {
        if name == "misplaced runtime" {
            let result = select_windows_login("github.copilot", &empty_env(), FIXTURE_NOW, &base);
            let error = result.expect_err("misplaced runtime must fail");
            assert_eq!(error.kind(), kind, "{name}");
            assert_eq!(error.reason(), reason, "{name}");
            continue;
        }
        let auth_path = base.dedicated.join(AUTH_FILE_NAME);
        let existed = auth_path.exists();
        let mut host = FixtureHost {
            dedicated: base.dedicated.clone(),
            override_dir: None,
            approval: base.approval.clone(),
            lock_held: true,
            force_unsafe_acl: false,
            force_loose_mode: false,
            volume: FIXTURE_VOLUME,
            file: FIXTURE_FILE,
            overlap_replace: false,
            fail_overlap_auth: false,
            overlap_sharing_errors: std::cell::Cell::new(0),
            overlap_attempts: std::cell::Cell::new(0),
        };
        mutate(&mut host);
        let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
        let error = match result {
            Err(error) => error,
            Ok(login) => panic!("refusal case must fail: {name}: {login:?}"),
        };
        assert_eq!(error.kind(), kind, "{name}");
        assert_eq!(error.reason(), reason, "{name}");
        let rendered = format!("{error:?}{}", error.to_wefton_error().message);
        assert!(
            !rendered.contains("fixture-secret"),
            "refusal must not leak fixture values: {name}"
        );
        if !existed {
            write(&auth_path, "{\"fixture\":1}").expect("restore fixture auth");
            harden_fixture_file(&auth_path);
        }
    }
    eprintln!("windows_login refusal_matrix 10 cases refused as expected");
    drop(root);
}

fn dedicated_inventory(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in read_dir(&dir).expect("list dedicated recursively") {
            let path = entry.expect("dedicated entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .expect("dedicated relative path")
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, std::fs::read(&path).expect("read dedicated file")));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn no_credential_contents_or_copy() {
    let (root, host) = FixtureHost::setup("no-copy", "dedicated");
    create_dir_all(host.dedicated.join("nested")).expect("create nested dedicated dir");
    write(
        host.dedicated.join("nested").join("ordinary.txt"),
        "ordinary fixture",
    )
    .expect("write nested dedicated file");
    let dedicated_before = dedicated_inventory(&host.dedicated);
    let before: Vec<String> = read_dir(&root)
        .expect("list fixture root")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let sentinel = "WINLIFT-SENTINEL-9f31c4-no-copy";
    let muse_login = select_windows_login(MUSE_RUNTIME_ID, &muse_env(sentinel), FIXTURE_NOW, &host);
    let codex_login = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    let missing = select_windows_login(MUSE_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    let mut rendered = Vec::new();
    rendered.extend(debug_strings(&muse_login));
    rendered.extend(debug_strings(&Ok(codex_login.expect("codex passes"))));
    rendered.extend(debug_strings(&missing));
    for text in &rendered {
        assert!(
            !text.contains(sentinel),
            "observable output must not contain the secret"
        );
    }
    if let Ok(WindowsLogin::SecretEnv { value, .. }) = muse_login {
        assert_eq!(value.expose_for_host_bridge(), sentinel);
        let debug = format!("{value:?}");
        assert!(!debug.contains(sentinel));
    } else {
        panic!("Muse with a key must yield SecretEnv");
    }
    let after: Vec<String> = read_dir(&root)
        .expect("list fixture root")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(before, after, "selector must not copy credentials anywhere");
    assert_eq!(
        dedicated_before,
        dedicated_inventory(&host.dedicated),
        "selection must leave dedicated contents unchanged"
    );
    let auth_bytes = std::fs::read(host.dedicated.join(AUTH_FILE_NAME)).expect("read auth");
    assert_eq!(auth_bytes, b"{\"fixture\":1}");
    eprintln!("windows_login no_credential_contents_or_copy clean, no copies made");
    drop(root);
}

#[test]
fn reparse_or_replaced() {
    let (root, host) = FixtureHost::setup("reparse", "dedicated");
    let link_inside = root.join("link-dir");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&host.dedicated, &link_inside).expect("fixture symlink");
    #[cfg(windows)]
    junction_dir(&host.dedicated, &link_inside);
    let junction_host = FixtureHost {
        dedicated: link_inside.clone(),
        override_dir: None,
        approval: WindowsApproval {
            approved_root: link_inside.clone(),
            ..host.approval.clone()
        },
        lock_held: true,
        force_unsafe_acl: false,
        force_loose_mode: false,
        volume: FIXTURE_VOLUME,
        file: FIXTURE_FILE,
        overlap_replace: false,
        fail_overlap_auth: false,
        overlap_sharing_errors: std::cell::Cell::new(0),
        overlap_attempts: std::cell::Cell::new(0),
    };
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &junction_host);
    let error = result.expect_err("junction dir must be refused");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "reparse_dir");
    let ancestor_link = root.join("ancestor-link");
    let nested = ancestor_link.join("nested");
    let real_parent = root.join("real-parent");
    create_dir_all(real_parent.join("nested")).expect("real parent");
    let nested_auth = real_parent.join("nested").join(AUTH_FILE_NAME);
    write(&nested_auth, "{\"fixture\":1}").expect("write nested auth");
    harden_fixture_file(&nested_auth);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_parent, &ancestor_link).expect("ancestor symlink");
    #[cfg(windows)]
    junction_dir(&real_parent, &ancestor_link);
    let ancestor_host = FixtureHost {
        dedicated: nested.clone(),
        override_dir: None,
        approval: WindowsApproval {
            approved_root: nested.clone(),
            ..host.approval.clone()
        },
        lock_held: true,
        force_unsafe_acl: false,
        force_loose_mode: false,
        volume: FIXTURE_VOLUME,
        file: FIXTURE_FILE,
        overlap_replace: false,
        fail_overlap_auth: false,
        overlap_sharing_errors: std::cell::Cell::new(0),
        overlap_attempts: std::cell::Cell::new(0),
    };
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &ancestor_host);
    let error = result.expect_err("junction ancestor must be refused");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "reparse_ancestor");
    let auth_path = host.dedicated.join(AUTH_FILE_NAME);
    let auth_link_backup = root.join("auth-backup.json");
    rename(&auth_path, &auth_link_backup).expect("move auth aside");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&auth_link_backup, &auth_path).expect("auth symlink");
    #[cfg(windows)]
    junction_dir(&host.dedicated, &auth_path);
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    let error = result.expect_err("auth reparse must be refused");
    assert_eq!(error.reason(), "auth_reparse");
    #[cfg(unix)]
    let _ = std::fs::remove_file(&auth_path);
    #[cfg(windows)]
    std::fs::remove_dir(&auth_path).expect("remove fixture junction");
    rename(&auth_link_backup, &auth_path).expect("restore auth");
    harden_fixture_file(&auth_path);
    let mut replaced = FixtureHost {
        dedicated: host.dedicated.clone(),
        override_dir: None,
        approval: host.approval.clone(),
        lock_held: true,
        force_unsafe_acl: false,
        force_loose_mode: false,
        volume: FIXTURE_VOLUME,
        file: FIXTURE_FILE + 1,
        overlap_replace: false,
        fail_overlap_auth: false,
        overlap_sharing_errors: std::cell::Cell::new(0),
        overlap_attempts: std::cell::Cell::new(0),
    };
    let _ = &mut replaced;
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &replaced);
    let error = result.expect_err("replaced identity must be refused");
    assert_eq!(error.reason(), "alias_changed");
    eprintln!("windows_login reparse_or_replaced all substitutions refused");
    drop(root);
}

#[test]
fn replace_race() {
    let (root, mut host) = FixtureHost::setup("replace-race", "dedicated");
    host.overlap_replace = true;
    let auth_path = host.dedicated.join(AUTH_FILE_NAME);
    let mut sharing_errors = 0u32;
    let mut failures = 0u32;
    for round in 0..200u32 {
        let staged = host.dedicated.join("auth.json.tmp");
        write(&staged, format!("{{\"fixture\":{round}}}")).expect("stage replacement");
        rename(&staged, &auth_path).expect("atomic rotate-by-rename");
        harden_fixture_file(&auth_path);
        match select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host) {
            Ok(_) => {}
            Err(error) if error.reason() == "auth_unconfirmed" => sharing_errors += 1,
            Err(_) => failures += 1,
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let closed = OpenOptions::new().read(true).share_mode(0).open(&auth_path);
            assert!(
                closed.is_ok(),
                "handle must be closed after selector returns"
            );
        }
    }
    assert_eq!(
        sharing_errors, 0,
        "zero sharing errors across 200 replacements"
    );
    assert_eq!(
        failures, 0,
        "zero metadata failures across 200 replacements"
    );
    assert_eq!(host.overlap_attempts.get(), 200);
    assert_eq!(
        host.overlap_sharing_errors.get(),
        0,
        "zero sharing errors while replacement overlaps a held metadata handle"
    );
    host.fail_overlap_auth = true;
    let error = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host)
        .expect_err("selector must propagate an auth failure during overlapping replacement");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "auth_unconfirmed");
    host.fail_overlap_auth = false;
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    assert!(result.is_ok(), "login must pass after 200 rotations");
    eprintln!("windows_login replace_race 200 replacements, 0 sharing errors");
    drop(root);
}

#[test]
fn muse_secret() {
    let (root, host) = FixtureHost::setup("muse-secret", "dedicated");
    let secret = "\x57INLIFT-SENTINEL-7a02e1-muse";
    let result = select_windows_login(MUSE_RUNTIME_ID, &muse_env(secret), FIXTURE_NOW, &host);
    let login = result.expect("Muse with a key must pass");
    let WindowsLogin::SecretEnv { value, timings } = login else {
        panic!("Muse must yield SecretEnv");
    };
    assert_eq!(value.expose_for_host_bridge(), secret);
    assert!(login_retained_none(&WindowsLogin::SecretEnv {
        value: value.clone(),
        timings
    }));
    let debug = format!("{value:?}");
    assert!(!debug.contains(secret), "Debug must stay redacted");
    let missing = select_windows_login(MUSE_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    let error = missing.expect_err("absent key must be NOT_FOUND");
    assert_eq!(error.kind(), WindowsLoginKind::NotFound);
    assert_eq!(error.reason(), "login_missing");
    let blank = BTreeMap::from([(META_API_KEY_NAME.to_string(), "   ".to_string())]);
    let error = select_windows_login(MUSE_RUNTIME_ID, &blank, FIXTURE_NOW, &host)
        .expect_err("empty key must be NOT_FOUND");
    assert_eq!(error.reason(), "login_missing");
    let other = select_windows_login("agy", &muse_env(secret), FIXTURE_NOW, &host)
        .expect_err("other runtimes are unsupported");
    assert_eq!(other.kind(), WindowsLoginKind::Unsupported);
    assert_eq!(other.reason(), "login_mode_not_supported_on_windows");
    eprintln!(
        "windows_login muse_secret total_ms={} redacted_ok=true",
        timings.total_ms
    );
    assert!(timings.total_ms < 5_000);
    drop(root);
}

fn login_retained_none(login: &WindowsLogin) -> bool {
    login.retained_dir_evidence().is_none()
}

enum FailAt {
    Dir,
    CheckDir,
    Auth,
}

struct ExternalHost {
    approval: WindowsApproval,
    fail_at: FailAt,
}

impl ExternalHost {
    fn setup(case: &str, fail_at: FailAt) -> (wefton_testkit::TempDir, Self) {
        let root = temp_root(case);
        let dedicated = root.join("dedicated");
        create_dir_all(&dedicated).expect("create dedicated dir");
        let approval = WindowsApproval {
            runtime_id: CODEX_RUNTIME_ID.to_string(),
            approved_root: dedicated,
            volume_serial: FIXTURE_VOLUME,
            file_id: FIXTURE_FILE,
            expires_at_utc_secs: FIXTURE_NOW + 3_600,
            allow_rw_rotate: true,
            descendant_access_accepted: true,
        };
        (root, ExternalHost { approval, fail_at })
    }
}

impl WindowsLoginHost for ExternalHost {
    fn approval(&self) -> &WindowsApproval {
        &self.approval
    }

    fn exclusive_use_held(&self) -> bool {
        true
    }

    fn canonical_dedicated_dir(&self) -> Result<PathBuf, WindowsLoginError> {
        match self.fail_at {
            FailAt::Dir => Err(WindowsLoginError::not_found(
                "login_missing",
                "the dedicated directory is missing",
            )),
            _ => Ok(self.approval.approved_root.clone()),
        }
    }

    fn check_directory(&self, path: &Path) -> Result<DirIdentity, WindowsLoginError> {
        let _ = path;
        match self.fail_at {
            FailAt::CheckDir => Err(WindowsLoginError::refused(
                "broad_root",
                "the dedicated directory must be the approved disposable path",
            )),
            _ => Ok(DirIdentity {
                volume_serial: self.approval.volume_serial,
                file_id: self.approval.file_id,
            }),
        }
    }

    fn check_auth_file(&self, auth_path: &Path) -> Result<(), WindowsLoginError> {
        let _ = auth_path;
        match self.fail_at {
            FailAt::Auth => Err(WindowsLoginError::refused(
                "login_acl_unsafe",
                "the login file access list is not owner-only",
            )),
            _ => Ok(()),
        }
    }
}

#[test]
fn host_callback_error_surface() {
    let (dir_root, host) = ExternalHost::setup("external-dir", FailAt::Dir);
    let error = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host)
        .expect_err("a failing directory callback must refuse");
    assert_eq!(error.kind(), WindowsLoginKind::NotFound);
    assert_eq!(error.reason(), "login_missing");
    drop(dir_root);
    let (check_root, host) = ExternalHost::setup("external-checkdir", FailAt::CheckDir);
    let error = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host)
        .expect_err("a failing directory check must refuse");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "broad_root");
    drop(check_root);
    let (auth_root, host) = ExternalHost::setup("external-auth", FailAt::Auth);
    let error = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host)
        .expect_err("a failing auth check must refuse");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "login_acl_unsafe");
    drop(auth_root);
    let unsupported = WindowsLoginError::unsupported(
        "login_mode_not_supported_on_windows",
        "this runtime has no supported Windows login mode",
    );
    assert_eq!(unsupported.kind(), WindowsLoginKind::Unsupported);
    assert_eq!(unsupported.reason(), "login_mode_not_supported_on_windows");
    eprintln!("windows_login host_callback_error_surface external errors propagate");
}

#[test]
fn launch_authorization_expiry() {
    let (root, mut host) = FixtureHost::setup("launch-expiry", "dedicated");
    let login = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host)
        .expect("selection while the grant is valid must pass");
    assert_eq!(login.expires_at_utc_secs(), Some(FIXTURE_NOW + 3_600));
    let launch = authorize_windows_launch(&login, FIXTURE_NOW + 3_599, &host)
        .expect("launch one second before expiry must be authorized");
    let WindowsLaunch::CodexDir {
        codex_home,
        volume_serial,
        file_id,
        allow_rw_rotate,
    } = launch
    else {
        panic!("valid launch must authorize the dedicated directory");
    };
    assert_eq!(codex_home, host.dedicated);
    assert_eq!((volume_serial, file_id), (FIXTURE_VOLUME, FIXTURE_FILE));
    assert!(allow_rw_rotate);
    let error = authorize_windows_launch(&login, FIXTURE_NOW + 3_600, &host)
        .expect_err("launch at the exact expiry second must be refused");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "approval_expired");
    let error = authorize_windows_launch(&login, FIXTURE_NOW + 3_601, &host)
        .expect_err("launch after expiry must be refused");
    assert_eq!(error.reason(), "approval_expired");
    host.lock_held = false;
    let error = authorize_windows_launch(&login, FIXTURE_NOW, &host)
        .expect_err("launch without the exclusive lock must be refused");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "exclusive_use_not_held");
    eprintln!("windows_login launch_authorization_expiry deadline enforced at launch");
    drop(root);
}

#[test]
fn approval_expiry_boundary() {
    let (root, mut host) = FixtureHost::setup("expiry-boundary", "dedicated");
    host.approval.expires_at_utc_secs = FIXTURE_NOW + 1;
    let result = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host);
    assert!(result.is_ok(), "grant valid one second before expiry");
    host.approval.expires_at_utc_secs = FIXTURE_NOW;
    let error = select_windows_login(CODEX_RUNTIME_ID, &empty_env(), FIXTURE_NOW, &host)
        .expect_err("grant at its exact expiry second must be refused");
    assert_eq!(error.kind(), WindowsLoginKind::Refused);
    assert_eq!(error.reason(), "approval_expired");
    eprintln!("windows_login approval_expiry_boundary exclusive deadline enforced");
    drop(root);
}

#[test]
fn a_missing_codex_login_names_the_sign_in_step_in_both_languages() {
    for message in [CODEX_LOGIN_FOLDER_MISSING, CODEX_LOGIN_FILE_MISSING] {
        let error = WindowsLoginError::not_found("login_missing", message).to_wefton_error();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "login_missing".to_string()
            ))
        );
        assert!(!error.message.contains('\n'), "{}", error.message);
        let (english, chinese) = error.message.split_once(" / ").expect("bilingual");
        assert!(english.contains("wefton login codex"), "{english}");
        assert!(chinese.contains("wefton login codex"), "{chinese}");
    }
}
