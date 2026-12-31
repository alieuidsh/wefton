//! ACCEPTANCE:
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn read_small(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).unwrap();
    let mut data = Vec::new();
    let mut buf = [0; 8192];
    loop {
        let count = file.read(&mut buf).unwrap();
        if count == 0 {
            break;
        }
        assert!(
            data.len() + count <= 65536,
            "fixture file exceeds its bound"
        );
        data.extend_from_slice(&buf[..count]);
    }
    data
}

fn program(name: &str) -> PathBuf {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    };
    let path = std::env::var_os("PATH").unwrap();
    assert!(path.to_str().unwrap().len() <= 32768);
    std::env::split_paths(&path)
        .take(256)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&file))
        .find(|p| p.is_file())
        .expect("fixture executable available")
}

fn invoke(program: &Path, args: &[&str], root: &Path) -> (i32, String) {
    invoke_with_path(program, args, root, None)
}

fn invoke_with_path(
    program: &Path,
    args: &[&str],
    root: &Path,
    path: Option<&str>,
) -> (i32, String) {
    let mut env: std::collections::BTreeMap<String, String> = Default::default();
    for key in [
        "PATH",
        "SystemRoot",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "LIB",
        "LIBPATH",
        "INCLUDE",
        "WindowsSdkDir",
        "WindowsSDKVersion",
        "VCToolsInstallDir",
        "VSINSTALLDIR",
        "SystemDrive",
        "WINDIR",
        "LOCALAPPDATA",
        "APPDATA",
        "PROCESSOR_ARCHITECTURE",
        "COMSPEC",
        "PATHEXT",
    ] {
        if let Ok(value) = std::env::var(key) {
            assert!(value.len() <= 32768 && !value.chars().any(char::is_control));
            env.insert(key.into(), value);
        }
    }
    if let Some(path) = path {
        assert!(path.len() <= 32768 && !path.chars().any(char::is_control));
        env.insert("PATH".into(), path.into());
    }
    if cfg!(windows)
        && std::env::var("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER").as_deref()
            == Ok("rust-lld.exe")
    {
        env.insert(
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER".into(),
            "rust-lld.exe".into(),
        );
    }
    env.insert("CARGO_NET_OFFLINE".into(), "true".into());
    env.insert("RUSTUP_AUTO_INSTALL".into(), "0".into());
    env.insert("RUSTUP_OFFLINE".into(), "1".into());
    env.insert(
        "CARGO_TARGET_DIR".into(),
        root.join("target/gate-build")
            .to_string_lossy()
            .into_owned(),
    );
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    env.insert("GIT_CONFIG_GLOBAL".into(), null.into());
    env.insert("GIT_CONFIG_COUNT".into(), "1".into());
    env.insert("GIT_CONFIG_KEY_0".into(), "core.hooksPath".into());
    env.insert("GIT_CONFIG_VALUE_0".into(), null.into());
    let result = run_bounded(BoundedSpec {
        program: program.to_string_lossy().into_owned(),
        args: args.iter().map(|v| (*v).into()).collect(),
        env,
        cwd: root.into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(300),
        cleanup: Duration::from_secs(3),
        max_output: 1024 * 1024,
        stdout_cap: 1024 * 1024,
        stderr_cap: 1024 * 1024,
        appcontainer_sid: None,
    });
    assert!(
        !result.timed_out && !result.output_overflow && result.spawn_error.is_none(),
        "the gate fixture `{}` {:?} never finished within 300 s \
         (timed_out={} output_overflow={} spawn_error={:?} {:?}); the gate \
         builds and runs checks, so on a slow or loaded machine rerun this \
         test alone on a free machine before calling it a product fault",
        program.display(),
        args,
        result.timed_out,
        result.output_overflow,
        result.spawn_error,
        result.spawn_detail,
    );
    assert!(matches!(result.cleanup, BoundedCleanup::VerifiedDead));
    let code = result.exit_code().unwrap();
    let mut text = String::from_utf8(result.stdout).unwrap();
    if code != 0 {
        text.push_str(&String::from_utf8_lossy(&result.stderr));
    }
    (code, text)
}

struct Repo(PathBuf, String);
impl Repo {
    fn new() -> Self {
        let mut owned = None;
        for _ in 0..32 {
            let token = format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let candidate = std::env::temp_dir().join(format!("rf m01 閘門-{token}"));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    owned = Some((candidate, token));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create fixture: {error}"),
            }
        }
        let (root, token) = owned.expect("fixture name bound exhausted");
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::write(root.join("target/.rf-m01-fixture-owner"), &token).unwrap();
        let repo = Self(root, token);
        let root = &repo.0;
        std::fs::create_dir_all(root.join("crates/wefton/src")).unwrap();
        std::fs::create_dir_all(root.join("xtask/src")).unwrap();
        std::fs::create_dir_all(root.join("architecture")).unwrap();
        let put = |path: &str, text: &str| std::fs::write(root.join(path), text).unwrap();
        put(".gitignore", "target/\n");
        put("LICENSE", "Apache License\nVersion 2.0, January 2004\n");
        put(
            "NOTICE",
            "wefton\nCopyright 2026 the wefton authors\n\nThird-party components shipped in the release bundle\n\nDevelopment tools (not shipped)\n\ncargo-nextest 0.9.151 (Apache-2.0 OR MIT)\n",
        );
        put(
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/wefton\", \"xtask\"]\nresolver = \"2\"\n[workspace.package]\nlicense = \"Apache-2.0\"\n",
        );
        put(
            "crates/wefton/Cargo.toml",
            "[package]\nname = \"wefton\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense.workspace = true\n[features]\npdf = []\n",
        );
        put("crates/wefton/src/main.rs", "fn main() {}\n");
        put(
            "xtask/Cargo.toml",
            "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense.workspace = true\n",
        );
        put("xtask/src/main.rs", "fn main() {}\n");
        put(
            "xtask/todo-baseline.json",
            "{\"wefton\": 0, \"xtask\": 0}\n",
        );
        put("xtask/release-behaviour-allowlist.json", "[]\n");
        put("xtask/test-env-allowlist.json", "[]\n");
        put(
            "architecture/crate-map.json",
            include_str!("fixtures/arch/seed-map.json"),
        );
        assert_eq!(
            invoke(&program("cargo"), &["generate-lockfile", "--offline"], root).0,
            0
        );
        let git = program("git");
        assert_eq!(invoke(&git, &["init", "-q"], root).0, 0);
        assert_eq!(invoke(&git, &["add", "--all"], root).0, 0);
        assert_eq!(
            invoke(
                &git,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-qm",
                    "fixture"
                ],
                root
            )
            .0,
            0
        );
        repo
    }
    fn gate(&self, args: &[&str]) -> (i32, String) {
        let mut argv = vec!["gate"];
        argv.extend_from_slice(args);
        invoke(Path::new(env!("CARGO_BIN_EXE_xtask")), &argv, &self.0)
    }
    fn verify(&self) -> (i32, String) {
        let (code, tip) = invoke(&program("git"), &["rev-parse", "HEAD"], &self.0);
        assert_eq!(code, 0);
        self.gate(&["verify", tip.trim()])
    }
    fn commit(&self) {
        let git = program("git");
        assert_eq!(invoke(&git, &["add", "--all"], &self.0).0, 0);
        assert_eq!(
            invoke(
                &git,
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-qm",
                    "change"
                ],
                &self.0
            )
            .0,
            0
        );
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        use std::io::Read;
        let root_ok =
            std::fs::symlink_metadata(&self.0).is_ok_and(|meta| meta.file_type().is_dir());
        let marker = self.0.join("target/.rf-m01-fixture-owner");
        let marker_ok = std::fs::symlink_metadata(&marker)
            .is_ok_and(|meta| meta.file_type().is_file() && meta.len() == self.1.len() as u64);
        let mut bytes = [0; 128];
        let same = root_ok
            && marker_ok
            && self.1.len() <= bytes.len()
            && std::fs::File::open(marker).is_ok_and(|mut file| {
                file.read_exact(&mut bytes[..self.1.len()]).is_ok()
                    && &bytes[..self.1.len()] == self.1.as_bytes()
            });
        if !same || std::fs::remove_dir_all(&self.0).is_err() {
            if std::thread::panicking() {
                eprintln!(
                    "fixture_cleanup_unconfirmed: fixture cleanup failed / 測試資料清理未確認"
                );
            } else {
                panic!("fixture_cleanup_unconfirmed: fixture cleanup failed / 測試資料清理未確認");
            }
        }
    }
}

#[test]
fn rf_m01_receipt_tracks_tip_tree_and_dirty_state() {
    let repo = Repo::new();
    // Exercise the pre-release flag through the real gate.
    std::fs::write(
        repo.0.join("crates/wefton/src/main.rs"),
        "// W1: example\nfn main() {}\n",
    )
    .unwrap();
    repo.commit();
    let (code, output) = repo.gate(&[]);
    if code != 0 {
        for name in ["check-size", "check-license", "check-release-features"] {
            let (check_code, detail) = invoke(
                Path::new(env!("CARGO_BIN_EXE_xtask")),
                &[name, "--root", repo.0.to_str().unwrap()],
                &repo.0,
            );
            eprintln!("fixture {name}: {check_code}");
            if check_code != 0 {
                for line in detail
                    .lines()
                    .filter(|line| line.contains("error") || line.contains("note:"))
                {
                    let safe: Vec<_> = line
                        .split_whitespace()
                        .map(|part| {
                            if part.contains('/') || part.contains('\\') {
                                "<path>"
                            } else {
                                part
                            }
                        })
                        .collect();
                    eprintln!("fixture diagnostic: {}", safe.join(" "));
                }
            }
            for marker in [
                "unclassified",
                "no counted files",
                "empty enumeration",
                "cargo metadata failed",
                "cannot run cargo metadata",
                "LICENSE header",
                "lacks `license.workspace = true`",
                "cannot read",
                "Usage:",
                "rustup",
                "toolchain",
                "no default toolchain",
                "Cargo.lock",
                "target/",
                "new-file",
                "architecture/crate-map.json",
            ] {
                if detail.contains(marker) {
                    eprintln!("fixture diagnostic: {marker}");
                }
            }
        }
    }
    assert_eq!(code, 0, "{output}");
    let receipt = repo.0.join("target/gate-receipt.json");
    let original = read_small(&receipt);
    let json: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let (tip_code, tip) = invoke(&program("git"), &["rev-parse", "HEAD"], &repo.0);
    let (tree_code, tree) = invoke(&program("git"), &["rev-parse", "HEAD^{tree}"], &repo.0);
    assert_eq!((tip_code, tree_code), (0, 0));
    assert_eq!(json["tip"], tip.trim());
    assert_eq!(json["tree"], tree.trim());
    let (list_code, list) = invoke(
        Path::new(env!("CARGO_BIN_EXE_xtask")),
        &["gate", "--list"],
        &repo.0,
    );
    assert_eq!(list_code, 0);
    let checks = json["checks"].as_array().unwrap();
    assert_eq!(checks.len(), list.lines().count());
    for (entry, name) in checks.iter().zip(list.lines()) {
        assert_eq!(entry[0], name);
        assert_eq!(entry[1], 0);
    }
    let (verify_code, verify_output) = repo.verify();
    assert_eq!(verify_code, 0);
    assert!(
        verify_output
            .contains("gate_receipt_valid: receipt matches repository / 閘門憑證符合儲存庫"),
        "{verify_output}"
    );
    let git_dir = program("git").parent().unwrap().to_owned();
    let mut dirs = vec![PathBuf::new(); 255];
    dirs.push(git_dir.clone());
    let path_at_cap = std::env::join_paths(&dirs).unwrap();
    let xtask = Path::new(env!("CARGO_BIN_EXE_xtask"));
    let expected_tip = tip.trim();
    assert_ne!(
        repo.gate(&["verify", "0000000000000000000000000000000000000000"])
            .0,
        0
    );
    assert_eq!(
        invoke_with_path(
            xtask,
            &["gate", "verify", expected_tip],
            &repo.0,
            Some(path_at_cap.to_str().expect("fixture PATH is UTF-8"))
        )
        .0,
        0
    );
    dirs.push(git_dir.clone());
    let path_over_cap = std::env::join_paths(&dirs).unwrap();
    assert_ne!(
        invoke_with_path(
            xtask,
            &["gate", "verify", expected_tip],
            &repo.0,
            Some(path_over_cap.to_str().expect("fixture PATH is UTF-8"))
        )
        .0,
        0
    );
    let separator = if cfg!(windows) { ';' } else { ':' };
    let prefix = format!("{}{}", git_dir.display(), separator);
    let filler = if cfg!(windows) { "C:\\" } else { "/" };
    let mut byte_path = format!("{prefix}{filler}");
    assert!(byte_path.len() < 16384);
    byte_path.push_str(&"x".repeat(16384 - byte_path.len()));
    assert_eq!(
        invoke_with_path(
            xtask,
            &["gate", "verify", expected_tip],
            &repo.0,
            Some(&byte_path)
        )
        .0,
        0
    );
    byte_path.push('x');
    assert_ne!(
        invoke_with_path(
            xtask,
            &["gate", "verify", expected_tip],
            &repo.0,
            Some(&byte_path)
        )
        .0,
        0
    );
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(repo.0.join("target/gate.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    assert_ne!(repo.verify().0, 0);
    drop(lock);
    assert_eq!(repo.verify().0, 0);
    let mut padded = original.clone();
    padded.resize(65536, b' ');
    std::fs::write(&receipt, &padded).unwrap();
    assert_eq!(repo.verify().0, 0);
    padded.push(b' ');
    std::fs::write(&receipt, &padded).unwrap();
    assert_ne!(repo.verify().0, 0);
    std::fs::write(&receipt, &original).unwrap();
    std::fs::write(repo.0.join("dirty"), "dirty").unwrap();
    assert_ne!(repo.gate(&[]).0, 0);
    assert!(
        receipt.exists(),
        "unconfirmed dirty state must not delete a receipt"
    );
    assert_ne!(repo.verify().0, 0);
    std::fs::remove_file(repo.0.join("dirty")).unwrap();
    assert_eq!(repo.verify().0, 0);
    let license = repo.0.join("LICENSE");
    let license_original = read_small(&license);
    std::fs::write(&license, b"changed").unwrap();
    assert_ne!(repo.verify().0, 0);
    let git = program("git");
    assert_eq!(invoke(&git, &["add", "--", "LICENSE"], &repo.0).0, 0);
    assert_ne!(repo.verify().0, 0);
    std::fs::write(&license, license_original).unwrap();
    assert_eq!(invoke(&git, &["add", "--", "LICENSE"], &repo.0).0, 0);
    assert_eq!(
        invoke(
            &git,
            &["update-index", "--assume-unchanged", "LICENSE"],
            &repo.0
        )
        .0,
        0
    );
    assert_ne!(repo.verify().0, 0);
    assert_eq!(
        invoke(
            &git,
            &["update-index", "--no-assume-unchanged", "LICENSE"],
            &repo.0
        )
        .0,
        0
    );
    assert_eq!(
        invoke(
            &git,
            &["update-index", "--skip-worktree", "LICENSE"],
            &repo.0
        )
        .0,
        0
    );
    assert_ne!(repo.verify().0, 0);
    assert_eq!(
        invoke(
            &git,
            &["update-index", "--no-skip-worktree", "LICENSE"],
            &repo.0
        )
        .0,
        0
    );
    let mut corrupt = json;
    corrupt["tip"] = "wrong".into();
    std::fs::write(&receipt, serde_json::to_vec(&corrupt).unwrap()).unwrap();
    assert_ne!(repo.verify().0, 0);
    corrupt["tip"] = tip.trim().into();
    corrupt["tree"] = "wrong".into();
    std::fs::write(&receipt, serde_json::to_vec(&corrupt).unwrap()).unwrap();
    assert_ne!(repo.verify().0, 0);
    std::fs::write(&receipt, original).unwrap();
    std::fs::write(repo.0.join("new-file"), "new commit").unwrap();
    repo.commit();
    assert_ne!(repo.verify().0, 0);
    std::fs::write(repo.0.join("LICENSE"), "invalid").unwrap();
    repo.commit();
    let (code, output) = repo.gate(&[]);
    assert_ne!(code, 0);
    assert!(
        output.contains("gate_check: check-license 1 check result / 檢查結果"),
        "{output}"
    );
    assert!(
        output.contains(
            "gate_receipt_invalid: gate or repository state is invalid / 閘門或儲存庫狀態無效"
        ),
        "{output}"
    );
    assert!(
        !receipt.exists(),
        "failure must not leave a passing receipt"
    );
    assert_ne!(repo.verify().0, 0);
    let manifest = repo.0.join("crates/wefton/Cargo.toml");
    let manifest_text = "[package]\nname = \"wefton\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense.workspace = true\n[features]\npdf = []\n[dependencies]\nmissing-rf-m01 = \"999.0.0\"\n";
    std::fs::write(&manifest, manifest_text).unwrap();
    repo.commit();
    let lockfile = read_small(&repo.0.join("Cargo.lock"));
    let (code, output) = repo.gate(&[]);
    assert_ne!(code, 0);
    assert!(
        output.contains(
            "gate_lockfile_unconfirmed: offline lockfile validation failed / 無法離線驗證鎖定檔"
        ),
        "{output}"
    );
    assert_eq!(read_small(&repo.0.join("Cargo.lock")), lockfile);
    assert!(!receipt.exists());
}

#[test]
fn rf_m01_gate_lists_all_merge_checks() {
    let (code, text) = invoke(
        Path::new(env!("CARGO_BIN_EXE_xtask")),
        &["gate", "--list"],
        Path::new(env!("CARGO_MANIFEST_DIR")),
    );
    assert_eq!(code, 0);
    let names: Vec<_> = text.lines().collect();
    for required in [
        "check-src",
        "check-layers",
        "check-size",
        "check-acceptance",
        "check-license",
        "check-todo",
        "check-release-features",
        "check-release-public",
    ] {
        assert!(names.contains(&required), "missing {required}");
    }
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len());
    let mut pending = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR"))];
    let mut scanned = 0usize;
    let mut total = 0usize;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            scanned += 1;
            assert!(scanned <= 4096, "source traversal exceeded its bound");
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            assert!(
                !kind.is_symlink(),
                "source symlink cannot be scanned safely"
            );
            if kind.is_dir() && entry.file_name() != "target" && entry.file_name() != ".git" {
                pending.push(entry.path());
            } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "rs") {
                use std::io::Read;
                let mut file = std::fs::File::open(entry.path()).unwrap();
                let mut bytes = Vec::new();
                let mut chunk = [0; 8192];
                loop {
                    let n = file.read(&mut chunk).unwrap();
                    if n == 0 {
                        break;
                    }
                    total += n;
                    assert!(total <= 16 * 1024 * 1024, "source scan exceeded its bound");
                    bytes.extend_from_slice(&chunk[..n]);
                }
                let source = String::from_utf8(bytes).unwrap();
                for (offset, _) in source.match_indices("\"check-") {
                    let rest = &source[offset + 1..];
                    if let Some((name, _)) = rest.split_once('"')
                        && name != "check-"
                        && name.bytes().all(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                        })
                    {
                        assert!(names.contains(&name), "unregistered check name {name}");
                    }
                }
            }
        }
    }
}

#[test]
fn rf_m01_each_real_check_can_reject_a_gate() {
    let repo = Repo::new();
    let (code, names) = invoke(
        Path::new(env!("CARGO_BIN_EXE_xtask")),
        &["gate", "--list"],
        &repo.0,
    );
    assert_eq!(code, 0);
    let count = names.lines().count();
    let cases: [(&str, &str, Vec<u8>); 7] = [
        ("check-src", "crates/wefton/tests/bad.rs", vec![0xff]),
        (
            "check-layers",
            "architecture/crate-map.json",
            b"invalid".to_vec(),
        ),
        // Size is warn-only and can no longer reject; an unclassified file still can.
        ("check-size", "crates/wefton/src/big.foo", b"x\n".to_vec()),
        (
            "check-acceptance",
            "crates/wefton/tests/bad.rs",
            b"//! ACCEPTANCE: DEMO\nstruct FakeStore;\n".to_vec(),
        ),
        ("check-license", "LICENSE", b"invalid".to_vec()),
        (
            "check-todo",
            "crates/wefton/src/bad.rs",
            b"pub fn f() { todo!() }\n".to_vec(),
        ),
        (
            "check-release-features",
            "crates/wefton/src/main.rs",
            b"fn main() { println!(\"test.stub\"); }\n".to_vec(),
        ),
    ];
    for (name, relative, changed) in cases {
        let path = repo.0.join(relative);
        let before = match std::fs::metadata(&path) {
            Ok(_) => Some(read_small(&path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("fixture metadata failed: {error}"),
        };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, changed).unwrap();
        repo.commit();
        let (code, output) = repo.gate(&[]);
        assert_ne!(code, 0, "{name} unexpectedly passed: {output}");
        assert_eq!(
            output
                .lines()
                .filter(|line| line.starts_with("gate_check: "))
                .count(),
            count,
            "{output}"
        );
        let expected = format!("gate_check: {name} ");
        let line = output
            .lines()
            .find(|line| line.starts_with(&expected))
            .unwrap_or_else(|| panic!("{name} did not run: {output}"));
        assert_ne!(line.split_whitespace().nth(2), Some("0"), "{line}");
        assert!(!repo.0.join("target/gate-receipt.json").exists());
        if let Some(bytes) = before {
            std::fs::write(&path, bytes).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
        repo.commit();
    }
}

#[test]
fn rf_m01_file_limit_is_enforced_through_gate() {
    let repo = Repo::new();
    let path = repo.0.join("large.txt");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(16 * 1024 * 1024).unwrap();
    drop(file);
    repo.commit();
    let (code, output) = repo.gate(&[]);
    assert_eq!(code, 0, "{output}");
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    drop(file);
    repo.commit();
    assert_ne!(repo.gate(&[]).0, 0);
    assert_ne!(repo.verify().0, 0);
}
