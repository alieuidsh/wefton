use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};

const CAP: usize = 1024 * 1024;
const RECEIPT_CAP: usize = 65536;
const FILE_CAP: u64 = 16 * 1024 * 1024;
const FILE_COUNT_CAP: usize = 65536;
const TOTAL_FILE_CAP: u64 = 512 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    tip: String,
    tree: String,
    platform: String,
    checks: Vec<(String, i32)>,
}

fn failure() -> i32 {
    eprintln!("gate_receipt_invalid: gate or repository state is invalid / 閘門或儲存庫狀態無效");
    1
}

fn executable(name: &str, root: &Path, deadline: Instant) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.into()
    };
    let root = root.canonicalize().ok()?;
    let path = std::env::var_os("PATH")?;
    if path.to_str()?.len() > 16384 {
        return None;
    }
    let dirs: Vec<_> = std::env::split_paths(&path).take(257).collect();
    if dirs.len() > 256 {
        return None;
    }
    dirs.into_iter()
        .take_while(|_| Instant::now() < deadline)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|path| {
            path.canonicalize()
                .is_ok_and(|resolved| resolved.is_file() && !resolved.starts_with(&root))
        })
}

fn command(
    program: &Path,
    args: Vec<String>,
    root: &Path,
    deadline: Instant,
) -> Result<(i32, Vec<u8>), ()> {
    let program = program.to_str().ok_or(())?;
    let root_text = root.to_str().ok_or(())?;
    if program.chars().any(char::is_control)
        || root_text.chars().any(char::is_control)
        || args.iter().any(|arg| arg.chars().any(char::is_control))
    {
        return Err(());
    }
    let remaining = deadline.checked_duration_since(Instant::now()).ok_or(())?;
    if remaining <= Duration::from_secs(2) {
        return Err(());
    }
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
            if value.len() > 32768 || value.chars().any(char::is_control) {
                return Err(());
            }
            env.insert(key.to_owned(), value);
        }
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
    env.insert("CARGO_BUILD_JOBS".into(), "1".into());
    env.insert("WEFTON_GATE_LOCKED".into(), "1".into());
    env.insert("RUSTUP_AUTO_INSTALL".into(), "0".into());
    env.insert("RUSTUP_OFFLINE".into(), "1".into());
    env.insert(
        "CARGO_TARGET_DIR".into(),
        root.join("target/gate-build")
            .to_string_lossy()
            .into_owned(),
    );
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env.insert("GIT_CONFIG_COUNT".into(), "1".into());
    env.insert("GIT_CONFIG_KEY_0".into(), "core.fsmonitor".into());
    env.insert("GIT_CONFIG_VALUE_0".into(), "false".into());
    let result = run_bounded(BoundedSpec {
        program: program.into(),
        args,
        env,
        cwd: root.to_owned(),
        stdin: BoundedStdin::Null,
        timeout: remaining - Duration::from_secs(1),
        cleanup: Duration::from_secs(1),
        max_output: CAP,
        stdout_cap: CAP,
        stderr_cap: CAP,
        appcontainer_sid: None,
    });
    if result.timed_out
        || result.output_overflow
        || result.spawn_error.is_some()
        || !matches!(result.cleanup, BoundedCleanup::VerifiedDead)
    {
        return Err(());
    }
    Ok((result.exit_code().ok_or(())?, result.stdout))
}

fn git(root: &Path, deadline: Instant, args: &[&str]) -> Result<String, ()> {
    let mut argv = vec![
        "-c".into(),
        "core.fsmonitor=false".into(),
        "--no-optional-locks".into(),
    ];
    argv.extend(args.iter().map(|v| (*v).to_owned()));
    let (code, stdout) = command(
        &executable("git", root, deadline).ok_or(())?,
        argv,
        root,
        deadline,
    )?;
    if code != 0 {
        return Err(());
    }
    String::from_utf8(stdout).map_err(|_| ())
}

fn charge(count: &mut usize, total: &mut u64, size: u64) -> Result<(), ()> {
    *count = count.checked_add(1).ok_or(())?;
    *total = total.checked_add(size).ok_or(())?;
    if *count > FILE_COUNT_CAP || size > FILE_CAP || *total > TOTAL_FILE_CAP {
        return Err(());
    }
    Ok(())
}

fn tracked_files_fit(root: &Path, flags: &str, deadline: Instant) -> Result<(), ()> {
    let mut count = 0usize;
    let mut total = 0u64;
    for entry in flags.split('\0').filter(|entry| !entry.is_empty()) {
        if Instant::now() >= deadline {
            return Err(());
        }
        let path = Path::new(entry.strip_prefix("H ").ok_or(())?);
        if !path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(());
        }
        let meta = std::fs::symlink_metadata(root.join(path)).map_err(|_| ())?;
        let size = if meta.file_type().is_file() {
            meta.len()
        } else if meta.file_type().is_symlink() || meta.file_type().is_dir() {
            0
        } else {
            return Err(());
        };
        charge(&mut count, &mut total, size)?;
    }
    if count == 0 {
        return Err(());
    }
    Ok(())
}

fn identity(root: &Path, deadline: Instant) -> Result<(String, String), ()> {
    let top = git(root, deadline, &["rev-parse", "--show-toplevel"])?;
    if Path::new(top.trim_end_matches(&['\r', '\n'][..]))
        .canonicalize()
        .map_err(|_| ())?
        != root.canonicalize().map_err(|_| ())?
    {
        return Err(());
    }
    let flags = git(root, deadline, &["ls-files", "-v", "-z"])?;
    if flags.is_empty()
        || flags
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .any(|entry| !entry.starts_with("H "))
    {
        return Err(());
    }
    tracked_files_fit(root, &flags, deadline)?;
    if !git(
        root,
        deadline,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?
    .is_empty()
    {
        return Err(());
    }
    let tip = git(root, deadline, &["rev-parse", "--verify", "HEAD"])?;
    let valid = |v: &str| matches!(v.len(), 40 | 64) && v.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid(tip.trim()) {
        return Err(());
    }
    let tree_ref = format!("{}^{{tree}}", tip.trim());
    let tree = git(root, deadline, &["rev-parse", "--verify", &tree_ref])?;
    if !valid(tree.trim())
        || git(root, deadline, &["rev-parse", "--verify", "HEAD"])?.trim() != tip.trim()
        || !git(
            root,
            deadline,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )?
        .is_empty()
        || git(root, deadline, &["ls-files", "-v", "-z"])? != flags
    {
        return Err(());
    }
    Ok((tip.trim().into(), tree.trim().into()))
}

fn read_receipt(path: &Path) -> Result<Receipt, ()> {
    if !std::fs::symlink_metadata(path)
        .map_err(|_| ())?
        .file_type()
        .is_file()
    {
        return Err(());
    }
    let mut file = std::fs::File::open(path).map_err(|_| ())?;
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) if bytes.len() + n <= RECEIPT_CAP => bytes.extend_from_slice(&buf[..n]),
            _ => return Err(()),
        }
    }
    serde_json::from_slice(&bytes).map_err(|_| ())
}

pub(crate) fn run(args: &[String]) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(3600);
    if crate::merge_checks::NAMES.len() > 256 {
        return failure();
    }
    if args == ["--list"] {
        for name in crate::merge_checks::NAMES {
            println!("{name}");
        }
        return 0;
    }
    if !matches!(std::env::consts::OS, "linux" | "windows") {
        return failure();
    }
    let expected_tip = match args {
        [] => None,
        [verify, tip]
            if verify == "verify"
                && matches!(tip.len(), 40 | 64)
                && tip.bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            Some(tip.as_str())
        }
        _ => return failure(),
    };
    let verify = expected_tip.is_some();
    let Ok(cwd) = std::env::current_dir() else {
        return failure();
    };
    let Ok(top) = git(&cwd, deadline, &["rev-parse", "--show-toplevel"]) else {
        eprintln!("gate_git_unavailable: Git root could not be confirmed / 無法確認 Git 根目錄");
        return failure();
    };
    let Ok(root) = Path::new(top.trim_end_matches(&['\r', '\n'][..])).canonicalize() else {
        return failure();
    };
    if Instant::now() >= deadline {
        return failure();
    }
    let target = root.join("target");
    if std::fs::create_dir_all(&target).is_err() {
        return failure();
    }
    let Ok(meta) = std::fs::symlink_metadata(&target) else {
        return failure();
    };
    if !meta.file_type().is_dir() {
        return failure();
    }
    let Ok(real_root) = root.canonicalize() else {
        return failure();
    };
    let Ok(real_target) = target.canonicalize() else {
        return failure();
    };
    if real_target.parent() != Some(real_root.as_path()) {
        return failure();
    }
    let lock_path = real_target.join("gate.lock");
    match std::fs::symlink_metadata(&lock_path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return failure(),
    }
    let lock = if verify {
        std::fs::OpenOptions::new().read(true).open(&lock_path)
    } else {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
    };
    let Ok(lock) = lock else { return failure() };
    let locked = if verify {
        lock.try_lock_shared()
    } else {
        lock.try_lock()
    };
    if locked.is_err() {
        eprintln!("gate_busy: another gate holds the receipt lock / 其他閘門正持有憑證鎖");
        return failure();
    }
    let path = real_target.join("gate-receipt.json");
    if verify {
        let Ok(receipt) = read_receipt(&path) else {
            return failure();
        };
        let Ok((tip, tree)) = identity(&root, deadline) else {
            return failure();
        };
        if receipt.tip != tip
            || expected_tip != Some(tip.as_str())
            || receipt.tree != tree
            || !matches!(receipt.platform.as_str(), "linux" | "windows")
            || receipt.checks.len() != crate::merge_checks::NAMES.len()
            || !receipt
                .checks
                .iter()
                .zip(crate::merge_checks::NAMES)
                .all(|((name, code), expected)| name == expected && *code == 0)
        {
            return failure();
        }
        println!("gate_receipt_valid: receipt matches repository / 閘門憑證符合儲存庫");
        return 0;
    }
    let Ok((tip, tree)) = identity(&root, deadline) else {
        return failure();
    };
    if Instant::now() >= deadline {
        return failure();
    }
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(meta) if meta.file_type().is_file() && read_receipt(&path).is_ok() => {
            if std::fs::remove_file(&path).is_err() {
                return failure();
            }
        }
        _ => return failure(),
    }
    let Some(cargo) = executable("cargo", &root, deadline) else {
        return failure();
    };
    let lock_args = [
        "tree",
        "--offline",
        "--locked",
        "--workspace",
        "--depth",
        "0",
        "--prefix",
        "none",
        "--format",
        "{p}",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if !matches!(command(&cargo, lock_args, &root, deadline), Ok((0, _))) {
        eprintln!(
            "gate_lockfile_unconfirmed: offline lockfile validation failed / 無法離線驗證鎖定檔"
        );
        return failure();
    }
    let Ok(exe) = std::env::current_exe() else {
        return failure();
    };
    let mut checks = Vec::new();
    for name in crate::merge_checks::NAMES {
        let mut args = vec![
            (*name).into(),
            "--root".into(),
            root.to_string_lossy().into_owned(),
        ];
        if *name == "check-release-public" {
            args.extend(crate::release_public::pre_release_args());
        }
        let Ok((code, _)) = command(&exe, args, &root, deadline) else {
            eprintln!("gate_check_unconfirmed: {name} could not be completed / 檢查未能完成");
            return failure();
        };
        println!("gate_check: {name} {code} check result / 檢查結果");
        checks.push(((*name).into(), code));
    }
    if checks.iter().any(|(_, code)| *code != 0)
        || identity(&root, deadline).ok() != Some((tip.clone(), tree.clone()))
    {
        return failure();
    }
    let receipt = Receipt {
        tip,
        tree,
        platform: std::env::consts::OS.into(),
        checks,
    };
    let Ok(bytes) = serde_json::to_vec(&receipt) else {
        return failure();
    };
    if std::fs::create_dir_all(path.parent().unwrap()).is_err() {
        return failure();
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    else {
        return failure();
    };
    if Instant::now() >= deadline || file.write_all(&bytes).is_err() {
        return failure();
    }
    println!("gate_receipt_written: checks passed / 閘門檢查通過");
    0
}

#[cfg(test)]
mod budget_tests {
    use super::{FILE_CAP, FILE_COUNT_CAP, TOTAL_FILE_CAP, charge};

    #[test]
    fn tracked_file_budgets_are_inclusive() {
        let check = |mut count, mut total, size| charge(&mut count, &mut total, size);
        assert!(check(0, 0, FILE_CAP).is_ok());
        assert!(check(0, 0, FILE_CAP + 1).is_err());
        assert!(check(FILE_COUNT_CAP - 1, 0, 0).is_ok());
        assert!(check(FILE_COUNT_CAP, 0, 0).is_err());
        assert!(check(0, TOTAL_FILE_CAP - FILE_CAP, FILE_CAP).is_ok());
        assert!(check(0, TOTAL_FILE_CAP - FILE_CAP + 1, FILE_CAP).is_err());
    }
}
