#[cfg(target_os = "windows")]
mod windows_gate {
    use std::io::Read;
    use std::time::Duration;
    use std::time::Instant;
    use wefton_isolation_backends::win_egress::relay;

    fn fail(message: &str) -> ! {
        panic!("S1 FAIL: {message}");
    }

    fn blocked(message: &str) -> ! {
        println!("WINLIFT_GATE s1_product_path BLOCKED gate_inputs_unavailable");
        panic!("S1 BLOCKED gate_inputs_unavailable: {message}");
    }

    fn gate_root() -> std::path::PathBuf {
        match std::env::var_os("WINLIFT_GATE_ROOT").map(std::path::PathBuf::from) {
            Some(dir) => dir,
            None => blocked("WINLIFT_GATE_ROOT is not set"),
        }
    }

    fn helper_exe() -> std::path::PathBuf {
        match std::env::var_os("WINLIFT_GATE_RELEASE").map(std::path::PathBuf::from) {
            Some(path) if path.is_file() => path,
            _ => blocked("WINLIFT_GATE_RELEASE must point at the installed wefton.exe"),
        }
    }

    fn run_helper(
        helper: &std::path::Path,
        root: &std::path::Path,
        pipe_id: &str,
        env: &wefton_contracts::child_env::ChildEnvironment,
    ) -> (i32, Vec<u8>, String) {
        let mut child = wefton_testkit::command_from(helper)
            .arg(relay::INTERNAL_FLAG)
            .arg("--pipe-id")
            .arg(pipe_id)
            .arg("--space")
            .arg("space.s1")
            .current_dir(root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .spawn()
            .unwrap_or_else(|_| fail("helper spawn failed"));
        drop(child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(60);
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                _ => {
                    let _ = child.kill();
                    fail("helper did not exit promptly; something stayed resident");
                }
            }
        };
        let mut stdout = Vec::new();
        if let Some(mut pipe) = child.stdout.take() {
            let _ = pipe.read_to_end(&mut stdout);
        }
        let mut stderr = Vec::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_end(&mut stderr);
        }
        (code, stdout, String::from_utf8_lossy(&stderr).into_owned())
    }

    pub fn run() {
        let gate_mode = std::env::var_os("WINLIFT_GATE_ROOT").is_some()
            || std::env::var_os("WINLIFT_GATE_RELEASE").is_some();
        let root = if gate_mode {
            gate_root()
        } else {
            std::env::temp_dir().join(format!("winlift-g5b-suite-{}", std::process::id()))
        };
        let helper = if gate_mode {
            helper_exe()
        } else {
            std::path::PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
        };
        std::fs::create_dir_all(&root).unwrap_or_else(|_| fail("gate root"));
        let profile = root.join("g5b-profile");
        std::fs::create_dir_all(&profile).unwrap_or_else(|_| fail("profile dir"));
        let profile_text = profile.to_string_lossy().into_owned();
        let env = relay::build_helper_env(r"C:\Windows", r"C:\Windows\System32", &profile_text);
        relay::validate_helper_env(&env).unwrap_or_else(|_| fail("fixture env"));
        assert!(
            !env.keys().any(|k| {
                matches!(
                    k.to_uppercase().as_str(),
                    "META_API_KEY"
                        | "CODEX_HOME"
                        | "HTTPS_PROXY"
                        | "HTTP_PROXY"
                        | "NO_PROXY"
                        | "ALL_PROXY"
                )
            }),
            "S1 FAIL: fixture env carries secret or proxy keys"
        );

        let (code, stdout, stderr) = run_helper(&helper, &root, "g5b-s1-refuse", &env);
        assert_ne!(code, 0, "S1 FAIL: helper must refuse without G5A");
        assert!(
            stdout.is_empty(),
            "S1 FAIL: refused helper must emit no readiness record"
        );
        assert!(
            stderr.contains(relay::G5A_UNAVAILABLE_STAGE),
            "S1 FAIL: helper refusal must name g5a_endpoint_unavailable, got: {stderr}"
        );

        let mut poisoned = env.clone();
        poisoned.insert("META_API_KEY".to_string(), "[REDACTED]".to_string());
        let (code, stdout, _) = run_helper(&helper, &root, "g5b-s1-deny", &poisoned);
        assert_ne!(code, 0, "S1 FAIL: sentinel helper env must be refused");
        assert!(stdout.is_empty(), "S1 FAIL: denied helper emits nothing");

        let job = wefton_process::win_process::create_job().unwrap_or_else(|_| fail("job"));
        let request = relay::RelayStartRequest {
            job: &job,
            sid: &[1u8, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0],
            helper_exe: &helper,
            pipe_id: "g5b-s1-refuse",
            space: "space.s1",
            env: &env,
            deadline: Instant::now() + Duration::from_secs(60),
            authority: None,
        };
        let error = relay::WindowsRelay::start(&request).unwrap_err();
        assert_eq!(
            error.details.get("reason").and_then(|v| match v {
                wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
                _ => None,
            }),
            Some("relay_start_failed"),
            "S1 FAIL: product start refusal reason"
        );
        assert_eq!(
            error.details.get("stage").and_then(|v| match v {
                wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
                _ => None,
            }),
            Some(relay::G5A_UNAVAILABLE_STAGE),
            "S1 FAIL: product start must name the missing G5A endpoint"
        );
        println!(
            "WINLIFT_EVIDENCE s1_product_path blocked stage={} helper_exit={code} readiness_bytes=0",
            relay::G5A_UNAVAILABLE_STAGE
        );
        println!(
            "WINLIFT_GATE s1_product_path BLOCKED {}",
            relay::G5A_UNAVAILABLE_STAGE
        );
        if gate_mode {
            panic!(
                "S1 BLOCKED {}: G5A host endpoint is not on this branch; S1 product path not exercised, PASS not claimed",
                relay::G5A_UNAVAILABLE_STAGE
            );
        }
    }
}

#[cfg(target_os = "windows")]
#[test]
fn s1_product_path() {
    windows_gate::run();
}

#[cfg(not(target_os = "windows"))]
#[test]
fn s1_product_path() {
    use std::time::Duration;
    use std::time::Instant;
    let job = wefton_process::win_process::JobObject {};
    let exe = std::env::current_exe().expect("current exe is absolute and exists");
    let env = wefton_isolation_backends::win_egress::relay::build_helper_env(
        r"C:\Windows",
        r"C:\Windows\System32",
        r"C:\Profile\AC",
    );
    let request = wefton_isolation_backends::win_egress::relay::RelayStartRequest {
        job: &job,
        sid: &[1u8, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 1, 0, 0, 0],
        helper_exe: &exe,
        pipe_id: "g5b-linux-probe",
        space: "space.1",
        env: &env,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    let error =
        wefton_isolation_backends::win_egress::relay::WindowsRelay::start(&request).unwrap_err();
    assert_eq!(
        error.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("relay_start_failed"),
        "Linux relay start fails closed, never a fake success"
    );
    assert_eq!(
        error.details.get("stage").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some(wefton_isolation_backends::win_egress::relay::G5A_UNAVAILABLE_STAGE),
        "refusal names the missing G5A host endpoint"
    );
    let output = crate::harness::ext::wefton_command()
        .arg(wefton_isolation_backends::win_egress::relay::INTERNAL_FLAG)
        .arg("--pipe-id")
        .arg("g5b-linux-probe")
        .arg("--space")
        .arg("space.1")
        .output()
        .expect("run shipped binary helper dispatch");
    assert!(!output.status.success(), "helper dispatch must refuse");
    assert!(
        !output.stdout.windows(4).any(|w| w == b"WFR1"),
        "refused helper emits no readiness record"
    );
    let merged =
        wefton_isolation_backends::win_egress::relay::merge_proxy_env_case_insensitive(&env, 8080);
    assert_eq!(
        merged.get("HTTPS_PROXY").map(String::as_str),
        Some("http://127.0.0.1:8080")
    );
    println!(
        "WINLIFT_GATE s1_product_path BLOCKED {}",
        wefton_isolation_backends::win_egress::relay::G5A_UNAVAILABLE_STAGE
    );
}
