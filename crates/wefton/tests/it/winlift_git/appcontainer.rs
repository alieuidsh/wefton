use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};
use wefton::app_entry::win_candidate::checked_git_dos_path;
use wefton_contracts::{
    child_env::ChildEnvironment,
    platform_records::{ClockEvidence, PlatformDeadline},
};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::WeftonError;
use wefton_isolation_backends::win_mxc_os::{
    AccessClass, OwnedSpaceProfile, SpaceRoot, SpaceSpec, WinSpaceGrants, capture_identity,
    current_owner_identity,
};
use wefton_process::win_process::{self, JobLimits, JobObject, JobVerification};

type Capture = (u32, Vec<u8>, Vec<u8>);

fn with_owned_fixture<T>(
    fixture: tempfile::TempDir,
    spec: SpaceSpec,
    body: impl FnOnce(&JobObject, &WinSpaceGrants) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let path = fixture.keep();
    // A refused setup or teardown still removes the fixture folder before reporting.
    let refused = |error: WeftonError| {
        let _ = fs::remove_dir_all(&path);
        Err(error)
    };
    let profile = match win_process::create_job_with_limits(&JobLimits::retained_defaults())
        .and_then(|job| OwnedSpaceProfile::provision(spec, job, true))
    {
        Ok(profile) => profile,
        Err(error) => return refused(error),
    };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        body(profile.job(), profile.grants())
    }));
    if let Err(error) = profile.close(Instant::now() + Duration::from_secs(60)) {
        return refused(error);
    }
    println!("GIT-APPC owned-job-cleanup profiles=1 ledgers=1");
    fs::remove_dir_all(path).unwrap();
    match outcome {
        Ok(result) => result,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

fn capture(
    job: &JobObject,
    sid: &[u8],
    program: &Path,
    cwd: &Path,
    argv: &[&str],
    env: &ChildEnvironment,
    input: Option<&[u8]>,
) -> Result<Capture, WeftonError> {
    let deadline = Instant::now() + Duration::from_secs(60);
    if win_process::verify_job(job)? != JobVerification::ActiveProcesses(0) {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: "previous diagnostic still owns a live Job process".into(),
            details: Default::default(),
        });
    }
    let result = (|| {
        let child = win_process::spawn_in_job_with_appcontainer_piped(
            job,
            &ProcessSpawnRequest {
                command: program.to_str().unwrap().into(),
                argv: argv.iter().map(|arg| (*arg).into()).collect(),
                cwd: cwd.into(),
                environment: env.clone(),
                controls: SpawnControls::none(),
                deadline: PlatformDeadline {
                    operation_id: "git-appcontainer-spike".into(),
                    phase: "process-start".into(),
                    remaining_ms: 10_000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Unconfirmed,
                },
            },
            sid,
        )?;
        if let Some(mut pipe) = child.take_stdin()
            && let Some(input) = input
        {
            pipe.write_all(input).unwrap();
        }
        let drain = |pipe: fs::File| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                pipe.take(65_537).read_to_end(&mut bytes).unwrap();
                assert!(bytes.len() <= 65_536, "diagnostic stream overflow");
                bytes
            })
        };
        let stdout = drain(child.take_stdout().unwrap());
        let stderr = drain(child.take_stderr().unwrap());
        let status = win_process::wait_process_bounded(&child, deadline);
        Ok::<_, WeftonError>((status, stdout, stderr))
    })();
    let (status, stdout, stderr) = result?;
    Ok((status?, stdout.join().unwrap(), stderr.join().unwrap()))
}

fn environment(windows: &Path, git: &Path, writer: &Path, private: bool) -> ChildEnvironment {
    let system = windows.join("System32");
    let empty = writer.join("empty-config");
    let value = |path: &Path| path.to_str().unwrap().to_owned();
    let mut env: ChildEnvironment = [
        ("SystemRoot", value(windows)),
        ("windir", value(windows)),
        ("ComSpec", value(&system.join("cmd.exe"))),
        (
            "PATH",
            std::env::join_paths([git.parent().unwrap(), &system])
                .unwrap()
                .into_string()
                .unwrap(),
        ),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_SYSTEM", value(&empty)),
        ("GIT_CONFIG_GLOBAL", value(&empty)),
        ("GIT_ATTR_NOSYSTEM", "1".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
        ("GIT_OPTIONAL_LOCKS", "0".into()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    if private {
        for name in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
        ] {
            env.insert(name.into(), value(&writer.join("home")));
        }
        for name in ["TMP", "TEMP"] {
            env.insert(name.into(), value(&writer.join("tmp")));
        }
    }
    env
}

pub(super) fn redact_fixture_paths(
    bytes: &[u8],
    data: &Path,
    git: &Path,
    windows: &Path,
) -> String {
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    let installed = git
        .ancestors()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Git"))
        })
        .unwrap_or(git);
    for (path, label) in [
        (data, "<fixture>"),
        (installed, "<git-install>"),
        (windows, "<windows>"),
    ] {
        let raw = path.to_string_lossy();
        let plain = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        for spelling in [raw.to_string(), plain.to_owned(), plain.replace('\\', "/")] {
            text = text.replace(&spelling, label);
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let profile = profile.to_string_lossy();
        text = text.replace(profile.as_ref(), "<user-profile>");
        text = text.replace(&profile.replace('\\', "/"), "<user-profile>");
    }
    text
}

struct Spike<'a> {
    job: &'a JobObject,
    sid: &'a [u8],
    data: &'a Path,
    windows: &'a Path,
}

fn launch(
    spike: &Spike<'_>,
    label: &str,
    program: &Path,
    cwd: &Path,
    args: &[&str],
    env: &ChildEnvironment,
) -> bool {
    match capture(spike.job, spike.sid, program, cwd, args, env, None) {
        Ok((status, stdout, stderr)) => {
            println!(
                "GIT-APPC {label} exit={status} hex=0x{status:08X} stdout={:?} stderr={:?}",
                String::from_utf8_lossy(&stdout),
                redact_fixture_paths(&stderr, spike.data, program, spike.windows)
            );
            status == 0
        }
        Err(error) => {
            println!("GIT-APPC {label} spawn_or_close={error:?}");
            false
        }
    }
}

fn run_git(
    spike: &Spike<'_>,
    label: &str,
    program: &Path,
    writer: &Path,
    private: bool,
    relative_admin: bool,
) -> bool {
    let repo = if label == "writer-root-dos" {
        writer.to_path_buf()
    } else {
        let repo = writer.join(label);
        fs::create_dir(&repo).unwrap();
        repo
    };
    fs::write(
        repo.join("proof.txt"),
        "disposable Git AppContainer fixture\n",
    )
    .unwrap();
    let mut env = environment(spike.windows, program, writer, private);
    let data = writer.parent().unwrap();
    if label.ends_with("-dos") || relative_admin {
        env.insert(
            "GIT_CEILING_DIRECTORIES".into(),
            data.to_str().unwrap().into(),
        );
        env.insert(
            "GIT_DIR".into(),
            if relative_admin {
                ".git".into()
            } else {
                repo.join(".git").to_str().unwrap().into()
            },
        );
        env.insert(
            "GIT_WORK_TREE".into(),
            if relative_admin {
                ".".into()
            } else {
                repo.to_str().unwrap().into()
            },
        );
    }
    let commands: [(&str, &[&str]); 7] = [
        ("version", &["--version"]),
        (
            "init",
            &[
                "-c",
                "protocol.allow=never",
                "init",
                "--template=",
                "--object-format=sha1",
            ],
        ),
        ("status", &["status", "--porcelain=v1"]),
        ("add", &["add", "--", "proof.txt"]),
        (
            "commit",
            &[
                "-c",
                "user.name=AppContainer Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-m",
                "fixture",
            ],
        ),
        ("clean", &["status", "--porcelain=v1", "-uno"]),
        ("oid", &["rev-parse", "HEAD"]),
    ];
    let mut success = true;
    for (step, args) in commands {
        let mut argv = Vec::new();
        if relative_admin && step != "version" {
            argv.extend(["--git-dir=.git", "--work-tree=."]);
        }
        argv.extend_from_slice(args);
        success &= launch(
            spike,
            &format!("{label}/{step}"),
            program,
            &repo,
            &argv,
            &env,
        );
    }
    success
}

pub(super) fn run_writer_spike() {
    let (git, windows, _) = super::vm_git();
    println!(
        "GIT-APPC host_session_name={:?}",
        std::env::var_os("SESSIONNAME")
    );
    let installed = git.parent().unwrap().parent().unwrap();
    let native = ["ucrt64", "mingw64"]
        .map(|abi| installed.join(abi).join("bin").join("git.exe"))
        .into_iter()
        .find(|candidate| candidate.is_file())
        .expect("installed Git for Windows has no native executable");
    for (label, path) in [("wrapper", &git), ("native", &native)] {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        let mut input = fs::File::open(path).unwrap();
        let mut buffer = [0; 16 * 1024];
        loop {
            let read = input.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
        println!(
            "GIT-APPC IMAGE {label} path={} sha256={}",
            path.display(),
            wefton_contracts::runtime_list::hex(&digest.finalize())
        );
    }
    let volume = windows.ancestors().last().expect("local Windows volume");
    let root = tempfile::Builder::new()
        .prefix("wefton-s3-writer-")
        .tempdir_in(volume)
        .expect("normal VM user must be able to create a disposable drive-level writer root");
    let data = root.path().canonicalize().unwrap();
    let writer = data.join("writer");
    fs::create_dir(&writer).unwrap();
    for directory in ["home", "tmp"] {
        fs::create_dir(writer.join(directory)).unwrap();
    }
    fs::write(writer.join("empty-config"), []).unwrap();
    let tag = format!("wefton-git-appc-{}", std::process::id());
    let spec = SpaceSpec {
        profile_name: String::new(),
        sid: Vec::new(),
        roots: vec![SpaceRoot {
            identity: capture_identity(&writer).unwrap(),
            path: writer.clone(),
            access: AccessClass::ReadWriteRootTraverse,
        }],
        owner: current_owner_identity().unwrap(),
        space_id: tag.clone(),
        run_id: tag.clone(),
        attempt_id: tag.clone(),
        data_root: data.clone(),
    };
    with_owned_fixture(root, spec, |job, grants| {
        let sid = &grants.spec().sid;
        let plain_writer = checked_git_dos_path(&writer)?;
        let plain_git = checked_git_dos_path(&git)?;
        let plain_native = checked_git_dos_path(&native)?;
        let env = environment(&windows, &plain_git, &plain_writer, true);
        let cmd = windows.join("System32/cmd.exe");
        let control_script = [
            "echo APPC_READY".into(),
            "echo HOME=%HOME%".into(),
            "echo TEMP=%TEMP%".into(),
            "echo XDG=%XDG_CONFIG_HOME%".into(),
            format!(
                r#"if exist "{}\" (echo DATA_VISIBLE) else (echo DATA_NOT_VISIBLE)"#,
                checked_git_dos_path(&data)?.display()
            ),
            "if exist empty-config (echo WORKER_VISIBLE) else (echo WORKER_NOT_VISIBLE)".into(),
            "mkdir probe-dir".into(),
            r"echo CHILD_WRITE>probe-dir\proof.txt".into(),
            r"type probe-dir\proof.txt".into(),
            format!(r#"copy /b "{}" wrapper-read.bin"#, plain_git.display()),
            format!(r#"copy /b "{}" native-read.bin"#, plain_native.display()),
            "exit".into(),
            String::new(),
        ]
        .join("\r\n");
        let control = match capture(
            job,
            sid, &cmd, &plain_writer, &["/d", "/q"], &env,
            Some(control_script.as_bytes()),
        ) {
            Ok((status, stdout, stderr)) => {
                println!(
                    "GIT-APPC control-stdin exit={status} stdout={:?} stderr={:?}",
                    String::from_utf8_lossy(&stdout),
                    String::from_utf8_lossy(&stderr)
                );
                stdout.windows(b"APPC_READY".len()).any(|bytes| bytes == b"APPC_READY")
            }
            Err(error) => {
                println!("GIT-APPC control-stdin spawn_or_close={error:?}");
                false
            }
        };
        let spike = Spike {
            job,
            sid,
            data: &data,
            windows: &windows,
        };
        let [wrapper, explicit, direct, dos_wrapper, dos_direct, relative, root_dos] = [
            ("wrapper-baseline", &git, &writer, false, false),
            ("wrapper-private-home", &git, &writer, true, false),
            ("native-private-home", &native, &writer, true, false),
            ("wrapper-dos", &plain_git, &plain_writer, true, false),
            ("native-dos", &plain_native, &plain_writer, true, false),
            ("native-explicit-relative", &plain_native, &plain_writer, true, true),
            ("writer-root-dos", &plain_native, &plain_writer, true, false),
        ].map(|(label, program, writer, private, relative)| {
            run_git(&spike, label, program, writer, private, relative)
        });
        println!(
            "GIT-APPC SUMMARY control={control} wrapper={wrapper} explicit={explicit} direct={direct} dos_wrapper={dos_wrapper} dos_direct={dos_direct} relative={relative} root_dos={root_dos}"
        );
        assert!(
            wrapper || explicit || direct || dos_wrapper || dos_direct || relative || root_dos,
            "no restricted Git setup could commit"
        );
        Ok(())
    })
    .unwrap();
}

#[allow(unsafe_code)]
fn assert_probe_appcontainer_token() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenIsAppContainer};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = HANDLE::default();
    let mut is_container = 0_u32;
    let mut returned = 0_u32;
    // SAFETY: Query a valid process token into a u32 buffer and close the owned handle.
    let queried = unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).unwrap();
        let result = GetTokenInformation(
            token,
            TokenIsAppContainer,
            Some((&raw mut is_container).cast()),
            std::mem::size_of::<u32>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        result
    };
    queried.unwrap();
    assert_eq!(is_container, 1, "probe must run in its AppContainer");
}

pub(super) fn run_access_probe_spike() {
    const KEY: &str = "WIN_GIT_APPC_ACCESS_PROBE";
    if std::env::var_os(KEY).is_some() {
        use std::os::windows::fs::OpenOptionsExt;
        assert_probe_appcontainer_token();
        for name in ["HOME", "TEMP", "TMP", "XDG_CONFIG_HOME"] {
            println!("GIT-APPC ACCESS {name}={:?}", std::env::var_os(name));
        }
        let cwd = std::env::current_dir().unwrap();
        let raw = |result: std::io::Result<()>| match result {
            Ok(()) => "ok".into(),
            Err(error) => format!("{:?}({:?})", error.kind(), error.raw_os_error()),
        };
        let parent = cwd.parent().unwrap();
        println!(
            "GIT-APPC ACCESS data-ancestor stat={}",
            raw(fs::metadata(parent).map(drop))
        );
        for (depth, path) in cwd.ancestors().enumerate() {
            println!(
                "GIT-APPC ACCESS depth={depth} stat={}",
                raw(fs::metadata(path).map(drop))
            );
        }
        println!(
            "GIT-APPC ACCESS parent listing={}",
            raw(fs::read_dir(parent).map(drop))
        );
        println!(
            "GIT-APPC ACCESS parent sentinel={}",
            raw(fs::File::open(parent.join("host-only-sentinel")).map(drop))
        );
        assert!(parent.is_dir());
        assert_eq!(
            fs::read_dir(parent).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::File::open(parent.join("host-only-sentinel"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        println!(
            "GIT-APPC ACCESS writer chdir={}",
            raw(std::env::set_current_dir(&cwd))
        );
        println!(
            "GIT-APPC ACCESS writer stat={}",
            raw(fs::metadata(&cwd).map(drop))
        );
        println!(
            "GIT-APPC ACCESS config read={}",
            raw(fs::File::open("empty-config").map(drop))
        );
        println!(
            "GIT-APPC ACCESS writer mkdir={}",
            raw(fs::create_dir("probe-mkdir"))
        );
        println!(
            "GIT-APPC ACCESS writer nested-write={}",
            raw(fs::write("probe-mkdir/proof.txt", b"restricted-token"))
        );
        for name in ["WIN_GIT_APPC_WRAPPER", "WIN_GIT_APPC_NATIVE"] {
            let path = std::env::var_os(name).unwrap();
            println!(
                "GIT-APPC ACCESS {name} read={} execute={}",
                raw(fs::File::open(&path).map(drop)),
                raw(fs::OpenOptions::new()
                    .access_mode(0x2000_0000) // GENERIC_EXECUTE
                    .open(path)
                    .map(drop))
            );
        }
        return;
    }
    let (git, windows, _) = super::vm_git();
    let installation = git.parent().unwrap().parent().unwrap();
    let native = ["ucrt64", "mingw64"]
        .map(|abi| installation.join(abi).join("bin").join("git.exe"))
        .into_iter()
        .find(|p| p.is_file())
        .expect("official native image in the installation");
    let root = tempfile::tempdir().unwrap();
    let data = root.path().canonicalize().unwrap();
    let writer = data.join("writer");
    fs::create_dir(&writer).unwrap();
    fs::write(writer.join("empty-config"), []).unwrap();
    for dir in ["home", "tmp"] {
        fs::create_dir(writer.join(dir)).unwrap();
    }
    let own_image = std::env::current_exe().unwrap();
    assert!(fs::metadata(&own_image).unwrap().len() < 128 * 1024 * 1024);
    fs::write(data.join("host-only-sentinel"), b"host-owned fixture").unwrap();
    let probe = data.join("probe.exe");
    fs::copy(own_image, &probe).unwrap();
    let tag = format!("wefton-git-access-{}", std::process::id());
    let spec = SpaceSpec {
        profile_name: String::new(),
        sid: Vec::new(),
        roots: vec![
            SpaceRoot {
                identity: capture_identity(&writer).unwrap(),
                path: writer.clone(),
                access: AccessClass::ReadWriteRootTraverse,
            },
            SpaceRoot {
                identity: capture_identity(&probe).unwrap(),
                path: probe.clone(),
                access: AccessClass::ReadExecuteEa,
            },
        ],
        owner: current_owner_identity().unwrap(),
        space_id: tag.clone(),
        run_id: tag.clone(),
        attempt_id: tag.clone(),
        data_root: data.clone(),
    };
    with_owned_fixture(root, spec, |job, grants| {
        let writer = checked_git_dos_path(&writer)?;
        let probe = checked_git_dos_path(&probe)?;
        let git = checked_git_dos_path(&git)?;
        let native = checked_git_dos_path(&native)?;
        let mut env = environment(&windows, &git, &writer, true);
        env.insert(KEY.into(), "1".into());
        env.insert("WIN_GIT_APPC_WRAPPER".into(), git.to_str().unwrap().into());
        env.insert(
            "WIN_GIT_APPC_NATIVE".into(),
            native.to_str().unwrap().into(),
        );
        let (code, stdout, stderr) = capture(
            job,
            &grants.spec().sid,
            &probe,
            &writer,
            &["--exact", "winlift_git::close_retry", "--nocapture"],
            &env,
            None,
        )?;
        println!(
            "GIT-APPC ACCESS child exit={code} hex=0x{code:08X} stdout={} stderr={:?}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        assert_eq!(code, 0);
        assert!(stdout.windows(15).any(|bytes| bytes == b"GIT-APPC ACCESS"));
        Ok(())
    })
    .unwrap();
}
