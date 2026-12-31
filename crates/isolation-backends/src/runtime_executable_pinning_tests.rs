#[test]
fn production_pin_rejects_an_unreviewed_binary() {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let digest = super::fingerprint(std::path::Path::new("/bin/sh"), end).unwrap();
    assert_ne!(
        digest,
        wefton_transports::session_rpc::reviewed_codex_identity().binary_hash
    );
    assert!(super::fingerprint(std::path::Path::new("/definitely/no/such/file"), end).is_none());
}

fn bubblewrap_usable(bwrap: &std::path::Path, test: &str) -> bool {
    use std::process::{Command, Stdio};
    let probe = std::env::var_os("WEFTON_TEST_BWRAP_PROBE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| bwrap.to_path_buf());
    let result = (|| -> Result<(), String> {
        let mut probe_cmd = Command::new(probe);
        probe_cmd
            .args([
                "--unshare-pid",
                "--unshare-net",
                "--ro-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--",
                "/bin/true",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut probe_cmd)
            .map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(_) => {
                    let output = child.wait_with_output().map_err(|e| e.to_string())?;
                    if output.status.success() {
                        return Ok(());
                    }
                    return Err(format!(
                        "{}: {}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
                None if std::time::Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("probe timed out".into());
                }
                None => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
    })();
    if let Err(reason) = result {
        eprintln!("bubblewrap probe: {reason}");
        if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            panic!("bubblewrap required: {reason}");
        }
        eprintln!("SKIP {test}: bubblewrap probe failed");
        return false;
    }
    true
}

#[test]
fn bound_fd_continues_to_name_hashed_file_after_path_swap() {
    use wefton_state_ports::filesystem::FilesystemPort;
    let root = std::env::temp_dir().join(format!(
        "wefton-fd-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("runtime");
    std::fs::write(&path, b"approved").unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap();
    let pin = fs.checked_path(&path, false).unwrap();
    let held = super::HeldFile::open(&path, pin.as_ref()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let digest = held.fingerprint(end).unwrap();
    std::fs::rename(&path, root.join("old")).unwrap();
    std::fs::write(&path, b"replacement").unwrap();
    assert_eq!(std::fs::read(&held.source).unwrap(), b"approved");
    assert_eq!(held.fingerprint(end).unwrap(), digest);
    assert_ne!(std::fs::read(&path).unwrap(), b"approved");
    let bwrap = std::path::Path::new("/usr/bin/bwrap");
    if bubblewrap_usable(
        bwrap,
        "bound_fd_continues_to_name_hashed_file_after_path_swap",
    ) {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
        let request = ProcessSpawnRequest {
            command: bwrap.to_string_lossy().into_owned(),
            argv: vec![
                "--die-with-parent".into(),
                "--unshare-pid".into(),
                "--unshare-net".into(),
                "--ro-bind".into(),
                "/".into(),
                "/".into(),
                "--proc".into(),
                "/proc".into(),
                "--tmpfs".into(),
                "/tmp".into(),
                "--ro-bind".into(),
                held.source.to_string_lossy().into_owned(),
                "/tmp/held".into(),
                "--".into(),
                "/bin/cat".into(),
                "/tmp/held".into(),
            ],
            cwd: root.clone(),
            environment: Default::default(),
            controls: SpawnControls {
                cgroup: None,
                inherited_fds: vec![held.inherited().unwrap()],
                stdio_null: false,
                systemd_scope_oom: false,
            },
            deadline: PlatformDeadline {
                operation_id: "test".into(),
                phase: "fd".into(),
                remaining_ms: 5000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let child = wefton_process::process_group::spawn_group_leader(&request).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "bubblewrap bind failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"approved");
    }
    drop(held);
    drop(pin);
    std::fs::remove_dir_all(root).unwrap();
}
